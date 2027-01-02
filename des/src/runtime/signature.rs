//! Run signatures: a rolling hash over dispatched events and message arrivals.

use std::{hash::Hasher, num::NonZeroUsize};
use xxhash_rust::xxh3::{Xxh3, xxh3_64_with_seed};

use crate::{node::NodeId, time::SimTime};

/// Bump whenever the hashed bytes change; old baselines are then rejected.
const VERSION: u32 = 1;

const TAG_EVENT: u8 = 1;
const TAG_USER: u8 = 2;
const TAG_END: u8 = 3;

/// What is recorded. The final value is the same in every mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignatureKind {
    /// Capture no signatures (cheapest).
    #[default]
    None,
    /// Store only the final signature, no per-event signatures.
    Final,
    /// Store every n-th signature.
    Every(NonZeroUsize),
    /// Store every event signature.
    Full,
}

impl SignatureKind {
    fn stride(self) -> usize {
        match self {
            SignatureKind::None | SignatureKind::Final => 0,
            SignatureKind::Every(n) => n.get(),
            SignatureKind::Full => 1,
        }
    }
}

/// The signature of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Signature {
    /// The simulation version.
    pub version: u32,
    /// Events per trace entry, 0 = no trace.
    pub stride: usize,
    /// `trace[i]` is the rolling hash after event `(i + 1) * stride`.
    pub trace: Vec<u64>,
    /// The number of events
    pub events: usize,
    /// The final output.
    pub value: u64,
}

/// Where a run left the expected signature. Events are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divergence {
    /// First and last event of the window containing the first visible difference.
    pub first: usize,
    /// The last event.
    pub last: usize,
    /// Time and node of the most recent event of this run.
    pub time: SimTime,
    /// The node which diverged.
    pub node: u32,
    /// The kind of divergance
    pub kind: DivergenceKind,
}

/// The kind of divergence that occured in this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivergenceKind {
    /// A checkpoint differs.
    Checkpoint,
    /// This run dispatched more events than expected.
    Longer,
    /// This run ended early.
    Shorter,
    /// All checkpoints match, the final value does not.
    Final,
}

/// Set a breakpoint here to stop at the first detected divergence.
#[inline(never)]
#[track_caller]
fn signature_diverged(d: Divergence) -> ! {
    panic!("run signature diverged: {d:?}");
}

/// Fixed-width little-endian record, independent of `std::hash`.
struct Record {
    buf: [u8; 128],
    len: usize,
}

impl Record {
    fn new(tag: u8) -> Self {
        let mut r = Record {
            buf: [0; 128],
            len: 0,
        };
        r.put(&[tag]);
        r
    }

    fn put(&mut self, bytes: &[u8]) {
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    fn chain(&self, state: u64) -> u64 {
        xxh3_64_with_seed(&self.buf[..self.len], state)
    }
}

pub(crate) struct SignatureRecorder {
    state: u64,
    events: usize,
    stride: usize,
    trace: Vec<u64>,
    expected: Option<Signature>,
    last: (SimTime, NodeId),
}

impl SignatureRecorder {
    /// `None` if nothing has to be hashed.
    ///
    /// # Panics
    /// If `expected` was produced by another signature version.
    pub(crate) fn new(mode: SignatureKind, expected: Option<Signature>) -> Option<Self> {
        if mode == SignatureKind::None && expected.is_none() {
            return None;
        }
        if let Some(e) = &expected {
            assert_eq!(e.version, VERSION, "expected signature has another version");
        }
        Some(SignatureRecorder {
            state: u64::from(VERSION),
            events: 0,
            stride: mode.stride(),
            trace: Vec::new(),
            expected,
            last: (SimTime::ZERO, 0),
        })
    }

    /// Call before an event is executed. `object` is the `seq` of the handler, if any.
    pub(crate) fn event(&mut self, time: SimTime, node: u32, object: Option<u32>, kind: u8) {
        let mut r = Record::new(TAG_EVENT);
        r.put(&time.0.to_le_bytes());
        r.put(&node.to_le_bytes());
        r.put(&[u8::from(object.is_some())]);
        r.put(&object.unwrap_or(0).to_le_bytes());
        r.put(&[kind]);
        self.state = r.chain(self.state);
        self.last = (time, node);
    }

    /// Call after an event has been executed.
    pub(crate) fn event_done(&mut self, mixin: u64) {
        let mut record = Record::new(TAG_USER);
        record.put(&mixin.to_le_bytes());
        self.state = record.chain(self.state);

        self.events += 1;
        if self.stride != 0 && self.events.is_multiple_of(self.stride) {
            self.trace.push(self.state);
        }

        let Some(e) = &self.expected else { return };
        if self.events > e.events {
            self.fail(self.events, self.events, DivergenceKind::Longer);
        }

        if e.stride != 0 && self.events.is_multiple_of(e.stride) {
            let i = self.events / e.stride - 1;
            if e.trace.get(i).is_some_and(|&h| h != self.state) {
                self.fail(
                    self.events - e.stride + 1,
                    self.events,
                    DivergenceKind::Checkpoint,
                );
            }
        }
    }

    /// Call after `at_sim_end`, with one RNG draw per node, sorted by node id.
    pub(crate) fn finish(mut self, draws: impl IntoIterator<Item = (u32, u64)>) -> Signature {
        for (node, draw) in draws {
            let mut r = Record::new(TAG_END);
            r.put(&node.to_le_bytes());
            r.put(&draw.to_le_bytes());
            self.state = r.chain(self.state);
        }

        let mut end = Record::new(TAG_END);
        end.put(&self.events.to_le_bytes());
        let value = end.chain(self.state);

        if let Some(e) = &self.expected {
            // Events up to the last checkpoint are known to match.
            let checked = self
                .events
                .checked_div(e.stride)
                .map_or(0, |n| n * e.stride);
            if self.events < e.events {
                self.fail(checked + 1, e.events, DivergenceKind::Shorter);
            }
            if value != e.value {
                self.fail(checked + 1, self.events, DivergenceKind::Final);
            }
        }
        Signature {
            version: VERSION,
            stride: self.stride,
            trace: self.trace,
            events: self.events,
            value,
        }
    }

    #[track_caller]
    fn fail(&self, first: usize, last: usize, kind: DivergenceKind) -> ! {
        let (time, node) = self.last;
        signature_diverged(Divergence {
            first,
            last,
            time,
            node,
            kind,
        })
    }
}

#[derive(Default)]
pub(crate) struct SigHasher(Xxh3);

impl Hasher for SigHasher {
    fn write(&mut self, b: &[u8]) {
        self.0.update(b);
    }
    fn finish(&self) -> u64 {
        self.0.digest()
    }

    // Overrides to be NE independent

    fn write_u16(&mut self, v: u16) {
        self.write(&v.to_le_bytes());
    }
    fn write_u32(&mut self, v: u32) {
        self.write(&v.to_le_bytes());
    }
    fn write_u64(&mut self, v: u64) {
        self.write(&v.to_le_bytes());
    }
    fn write_u128(&mut self, v: u128) {
        self.write(&v.to_le_bytes());
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn write_isize(&mut self, v: isize) {
        #[allow(clippy::cast_sign_loss)]
        self.write_u64(v as i64 as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    fn run(mode: SignatureKind, expected: Option<Signature>, times: &[u64]) -> Signature {
        let mut rec = SignatureRecorder::new(mode, expected).unwrap();
        for &t in times {
            rec.event(SimTime(t), 1, Some(0), 0);
            // stands in for whatever the event adds, such as an arrival
            // world.mix_sig(&[7, (t % 256) as u8]);
            rec.event_done(t as u64);
        }
        rec.finish([(1, 42)])
    }

    fn every(n: usize) -> SignatureKind {
        SignatureKind::Every(NonZeroUsize::new(n).unwrap())
    }

    const BASE: [u64; 7] = [1, 2, 3, 4, 5, 6, 7];

    #[test]
    #[serial]
    fn value_is_independent_of_mode() {
        let a = run(SignatureKind::Final, None, &BASE);
        let b = run(every(3), None, &BASE);
        let c = run(SignatureKind::Full, None, &BASE);
        assert_eq!((a.value, a.value), (b.value, c.value));
        assert_eq!((a.trace.len(), b.trace.len(), c.trace.len()), (0, 2, 7));
    }

    #[test]
    #[serial]
    fn matching_run_passes() {
        for mode in [SignatureKind::Final, every(3), SignatureKind::Full] {
            let e = run(mode, None, &BASE);
            run(SignatureKind::Final, Some(e), &BASE);
        }
    }

    #[test]
    #[serial]
    #[should_panic(expected = "first: 5, last: 5")]
    fn full_trace_finds_exact_event() {
        let e = run(SignatureKind::Full, None, &BASE);
        run(SignatureKind::Final, Some(e), &[1, 2, 3, 4, 50, 6, 7]);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "first: 4, last: 6")]
    fn stride_finds_window() {
        let e = run(every(3), None, &BASE);
        run(SignatureKind::None, Some(e), &[1, 2, 3, 4, 50, 6, 7]);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "Longer")]
    fn longer_run_fails() {
        let e = run(SignatureKind::Full, None, &BASE[..5]);
        run(SignatureKind::Final, Some(e), &BASE);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "Shorter")]
    fn shorter_run_fails() {
        let e = run(SignatureKind::Full, None, &BASE);
        run(SignatureKind::Final, Some(e), &BASE[..5]);
    }

    #[test]
    #[serial]
    #[should_panic(expected = "first: 7, last: 7, time: 70ns")]
    fn tail_after_last_checkpoint() {
        let e = run(every(3), None, &BASE);
        run(SignatureKind::Final, Some(e), &[1, 2, 3, 4, 5, 6, 70]);
    }

    #[cfg(feature = "serde")]
    #[test]
    #[serial]
    fn serde_round_trip() {
        let a = run(every(2), None, &BASE);
        let json = serde_json::to_string(&a).unwrap();
        assert_eq!(a, serde_json::from_str(&json).unwrap());
    }
}
