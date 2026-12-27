use std::sync::atomic::{AtomicUsize, Ordering};

use crate::net::{SendError, WeakChannel, medium::Medium};

use super::*;

/// Hook order within one send, recorded by the medium.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Ev {
    Send,
    Delay(Endpoint),
    Receive(Endpoint),
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Ev>>,
}
object!(Recorder: Medium);

impl Medium for Recorder {
    fn on_send(&self, _: &Endpoint, _: &Message) -> Result<(), SendError> {
        self.events.lock().unwrap().push(Ev::Send);
        Ok(())
    }
    fn delay(&self, _: &Endpoint, dst: &Endpoint, _: &mut Message) -> Duration {
        self.events.lock().unwrap().push(Ev::Delay(*dst));
        DELAY
    }
    fn on_receive(&self, _: &Endpoint, dst: &Endpoint, _: &mut Message) -> bool {
        self.events.lock().unwrap().push(Ev::Receive(*dst));
        true
    }
}

#[test]
#[serial]
fn hooks_run_in_order_once_per_send_and_once_per_receiver() {
    let t = Trio::new(Recorder::default());
    t.alice_sends(vec![(
        Message::default().with_kind(101),
        Some(t.tx_b.endpoint()),
    )]);
    t.alice_sends(vec![(Message::default().with_kind(101), None)]);
    let t = t.run();

    let (b, c) = (t.tx_b.endpoint(), t.tx_c.endpoint());
    assert_eq!(
        *t.ch.medium().events.lock().unwrap(),
        [
            Ev::Send,
            Ev::Delay(b),
            //
            Ev::Send,
            Ev::Delay(b),
            Ev::Delay(c),
            //
            Ev::Receive(b),
            Ev::Receive(b),
            Ev::Receive(c)
        ]
    );
}

/// `on_send` can veto: the sender is told, no `delay` call happens and nothing is delivered.
struct Censor {
    vetoed: u16,
    delay_called_counter: AtomicUsize,
}
object!(Censor: Medium);

impl Medium for Censor {
    fn on_send(&self, _: &Endpoint, msg: &Message) -> Result<(), SendError> {
        if msg.kind == self.vetoed {
            Err(SendError::Rejected)
        } else {
            Ok(())
        }
    }
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        self.delay_called_counter.fetch_add(1, Ordering::SeqCst);
        DELAY
    }
    fn on_receive(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> bool {
        true
    }
}

#[test]
#[serial]
fn on_send_can_reject_with_sync_error() {
    let t = Trio::new(Censor {
        vetoed: 666,
        delay_called_counter: AtomicUsize::new(0),
    });

    let results = Arc::default();
    t.rx_a.node().add(ProbeOnSimStart {
        tx: t.tx_a.erased(),
        msgs: TakeOnce::new(vec![
            (Message::default().with_kind(666), None),
            (Message::default().with_kind(666), Some(t.tx_b.endpoint())),
            (Message::default().with_kind(1), None),
        ]),
        detach_first: false,
        results: Arc::clone(&results),
    });

    let t = t.run();

    assert_eq!(
        *results.lock().unwrap(),
        [Err(SendError::Rejected), Err(SendError::Rejected), Ok(())]
    );
    assert_eq!(
        t.ch.medium().delay_called_counter.load(Ordering::SeqCst),
        2,
        "delay ran only for the accepted broadcast (two receivers)"
    );
    assert_eq!(kinds(&t.log_b), [1]);
    assert_eq!(kinds(&t.log_c), [1]);
}

/// The hooks run without the channel lock: a medium may inspect and change the channel from inside them.
struct Reentrant {
    chan: OnceLock<WeakChannel<Reentrant>>,
    victim: OnceLock<Endpoint>,
    endpoints_seen_in_delay: Mutex<Vec<usize>>,
}
object!(Reentrant: Medium);

impl Medium for Reentrant {
    fn on_send(&self, _: &Endpoint, _: &Message) -> Result<(), SendError> {
        Ok(())
    }
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        let ch = self.chan.get().unwrap().upgrade().unwrap();
        self.endpoints_seen_in_delay
            .lock()
            .unwrap()
            .push(ch.endpoints().len());
        DELAY
    }
    fn on_receive(&self, _: &Endpoint, dst: &Endpoint, _: &mut Message) -> bool {
        if Some(dst) == self.victim.get() {
            assert!(self.chan.get().unwrap().upgrade().unwrap().detach(dst));
        }
        true
    }
}

#[test]
#[serial]
fn medium_may_call_back_into_the_channel_from_its_hooks() {
    let t = Trio::new(Reentrant {
        chan: OnceLock::new(),
        victim: OnceLock::new(),
        endpoints_seen_in_delay: Mutex::default(),
    });
    t.ch.medium().chan.set(t.ch.downgrade()).ok();
    t.ch.medium().victim.set(t.tx_b.endpoint()).ok();
    t.alice_sends(vec![
        (Message::default().with_kind(101), None),
        (Message::default().with_kind(102), None),
    ]);
    let t = t.run();

    assert_eq!(
        *t.ch.medium().endpoints_seen_in_delay.lock().unwrap(),
        [3, 3, 3, 3],
        "endpoints() works inside delay"
    );
    // bob is detached from inside on_receive of the first message: that one is still delivered, the second is not
    assert_eq!(kinds(&t.log_b), [101]);
    assert_eq!(kinds(&t.log_c), [101, 102]);
    assert!(!t.tx_b.is_attached());
}

/// `overhears`: a unicast is offered to every other endpoint and `dst` still names the intended one.
/// `delay` cannot drop a message, so range is decided in `on_receive`.
struct Radio {
    out_of_range: OnceLock<Endpoint>,
}
object!(Radio: Medium);

impl Medium for Radio {
    fn overhears(&self) -> bool {
        true
    }
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        DELAY
    }
    fn on_receive(&self, _: &Endpoint, dst: &Endpoint, _: &mut Message) -> bool {
        Some(dst) != self.out_of_range.get()
    }
}

#[test]
#[serial]
fn overheard_unicast_keeps_its_destination() {
    let t = Trio::new(Radio {
        out_of_range: OnceLock::new(),
    });
    t.alice_sends(vec![(
        Message::default().with_kind(102),
        Some(t.tx_b.endpoint()),
    )]);
    let t = t.run();

    assert!(t.log_a.lock().unwrap().is_empty());
    let (b, c) = (t.log_b.lock().unwrap(), t.log_c.lock().unwrap());
    assert_eq!((b.len(), c.len()), (1, 1), "carol overhears bob's message");
    assert_eq!(b[0].1.dst, Some(t.tx_b.endpoint()));
    assert_eq!(
        c[0].1.dst,
        Some(t.tx_b.endpoint()),
        "dst is still bob, so carol can tell it is not hers"
    );
    assert_eq!(c[0].1.src, Some(t.tx_a.endpoint()));
}

#[test]
#[serial]
fn out_of_range_listeners_are_dropped_by_on_receive() {
    let t = Trio::new(Radio {
        out_of_range: OnceLock::new(),
    });
    t.ch.medium().out_of_range.set(t.tx_c.endpoint()).ok();
    t.alice_sends(vec![
        (Message::default().with_kind(102), Some(t.tx_b.endpoint())),
        (Message::default().with_kind(103), None),
    ]);
    let t = t.run();

    assert_eq!(kinds(&t.log_b), [102, 103]);
    assert!(
        t.log_c.lock().unwrap().is_empty(),
        "carol is out of range for both"
    );
}
