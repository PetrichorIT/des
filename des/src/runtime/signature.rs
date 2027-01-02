//! Run signatures: a rolling hash over dispatched events and message arrivals.

use std::num::NonZeroU64;
use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Bump whenever the hashed bytes change; old baselines are then rejected.
const VERSION: u32 = 1;

const TAG_EVENT: u8 = 1;
const TAG_ARRIVAL: u8 = 2;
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
    Every(NonZeroU64),
    /// Store every event signature.
    Full,
}

impl SignatureKind {
    fn stride(self) -> u64 {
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
    pub stride: u64,
    /// `trace[i]` is the rolling hash after event `(i + 1) * stride`.
    pub trace: Vec<u64>,
    /// The number of events
    pub events: u64,
    /// The final output.
    pub value: u64,
}

/// Where a run left the expected signature. Events are counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Divergence {
    /// First and last event of the window containing the first visible difference.
    pub first: u64,
    pub last: u64,
    /// Time and node of the most recent event of this run.
    pub time_ns: u64,
    pub node: u32,
    pub kind: DivergenceKind,
}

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
fn signature_diverged(d: Divergence) -> ! {
    panic!("run signature diverged: {d:?}");
}

/// A message copy at its arrival time.
#[derive(Debug, Clone, Copy)]
pub struct Arrival {
    /// `(owner node, owner seq, channel, endpoint id)`
    pub receiver: (u32, u32, u64, u64),
    pub src: Option<(u32, u32, u64, u64)>,
    pub dst: Option<(u32, u32, u64, u64)>,
    pub send_time_ns: u64,
    pub kind: u16,
    pub delivered: bool,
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

    fn endpoint(&mut self, ep: Option<(u32, u32, u64, u64)>) {
        self.put(&[ep.is_some() as u8]);
        if let Some((node, seq, chan, id)) = ep {
            self.put(&node.to_le_bytes());
            self.put(&seq.to_le_bytes());
            self.put(&chan.to_le_bytes());
            self.put(&id.to_le_bytes());
        }
    }

    fn chain(&self, state: u64) -> u64 {
        xxh3_64_with_seed(&self.buf[..self.len], state)
    }
}

pub(crate) struct SignatureRecorder {
    state: u64,
    events: u64,
    stride: u64,
    trace: Vec<u64>,
    expected: Option<Signature>,
    last: (u64, u32),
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
            last: (0, 0),
        })
    }

    /// Call before an event is executed. `object` is the `seq` of the handler, if any.
    pub(crate) fn event(&mut self, time_ns: u64, node: u32, object: Option<u32>, kind: u8) {
        let mut r = Record::new(TAG_EVENT);
        r.put(&time_ns.to_le_bytes());
        r.put(&node.to_le_bytes());
        r.put(&[object.is_some() as u8]);
        r.put(&object.unwrap_or(0).to_le_bytes());
        r.put(&[kind]);
        self.state = r.chain(self.state);
        self.last = (time_ns, node);
    }

    /// Call for each message copy, during the event that delivers it.
    pub(crate) fn arrival(&mut self, a: &Arrival) {
        let mut r = Record::new(TAG_ARRIVAL);
        r.endpoint(Some(a.receiver));
        r.endpoint(a.src);
        r.endpoint(a.dst);
        r.put(&a.send_time_ns.to_le_bytes());
        r.put(&a.kind.to_le_bytes());
        r.put(&[a.delivered as u8]);
        self.state = r.chain(self.state);
    }

    /// Call after an event has been executed.
    pub(crate) fn event_done(&mut self) {
        self.events += 1;
        if self.stride != 0 && self.events % self.stride == 0 {
            self.trace.push(self.state);
        }
        let Some(e) = &self.expected else { return };
        if self.events > e.events {
            self.fail(self.events, self.events, DivergenceKind::Longer);
        }
        if e.stride != 0 && self.events % e.stride == 0 {
            let i = (self.events / e.stride - 1) as usize;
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
            let checked = if e.stride == 0 {
                0
            } else {
                self.events / e.stride * e.stride
            };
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

    fn fail(&self, first: u64, last: u64, kind: DivergenceKind) -> ! {
        let (time_ns, node) = self.last;
        signature_diverged(Divergence {
            first,
            last,
            time_ns,
            node,
            kind,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;

    fn run(mode: SignatureKind, expected: Option<Signature>, times: &[u64]) -> Signature {
        let mut rec = SignatureRecorder::new(mode, expected).unwrap();
        for &t in times {
            rec.event(t, 1, Some(0), 0);
            rec.arrival(&Arrival {
                receiver: (1, 0, 2, 3),
                src: None,
                dst: Some((1, 0, 2, 3)),
                send_time_ns: t,
                kind: 7,
                delivered: true,
            });
            rec.event_done();
        }
        rec.finish([(1, 42)])
    }

    fn every(n: u64) -> SignatureKind {
        SignatureKind::Every(NonZeroU64::new(n).unwrap())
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
    #[should_panic(expected = "first: 7, last: 7, time_ns: 70")]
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
