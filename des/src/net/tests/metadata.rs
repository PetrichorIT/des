use crate::net::{SendError, medium::Medium};

use super::*;

// already written: delay_of_medium_is_applied_in_tx
//   covers: send_time is the send time, arrival is one delay later, and a send made inside
//   `receive` is stamped with the outer message's arrival time.

/// One broadcast has one send time even when the receivers' arrivals differ.
struct PerReceiverDelay {
    bob: OnceLock<Endpoint>,
}
object!(PerReceiverDelay: Medium);

impl Medium for PerReceiverDelay {
    fn delay(&self, _: &Endpoint, dst: &Endpoint, _: &mut Message) -> Duration {
        if Some(dst) == self.bob.get() {
            Duration::from_micros(100)
        } else {
            Duration::from_micros(300)
        }
    }
    fn on_receive(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> bool {
        true
    }
}

#[test]
#[serial]
fn one_broadcast_has_one_send_time_but_per_receiver_arrivals() {
    // crate::tracing::init();

    let t = Trio::new(PerReceiverDelay {
        bob: OnceLock::new(),
    });
    t.ch.medium().bob.set(t.tx_b.endpoint()).unwrap();
    t.alice_sends(vec![(Message::default().with_kind(101), None)]);

    let t = t.run();

    let (b, c) = (t.log_b.lock().unwrap(), t.log_c.lock().unwrap());
    assert_eq!((b.len(), c.len()), (1, 1));
    assert_eq!(b[0].1.send_time, SimTime::ZERO);
    assert_eq!(c[0].1.send_time, SimTime::ZERO);
    assert_eq!(b[0].0, Duration::from_micros(100));
    assert_eq!(c[0].0, Duration::from_micros(300));
}

/// A change made to a message in `delay` is what `on_receive` and the receiver see, for that receiver only.
/// `kind` is used as the scratch field.
struct TagBob {
    bob: OnceLock<Endpoint>,
    at_receive: Mutex<Vec<(Endpoint, u16)>>,
}
object!(TagBob: Medium);

impl Medium for TagBob {
    fn on_send(&self, _: &Endpoint, _: &Message) -> Result<(), SendError> {
        Ok(())
    }
    fn delay(&self, _: &Endpoint, dst: &Endpoint, msg: &mut Message) -> Duration {
        if Some(dst) == self.bob.get() {
            msg.kind += 900;
        }
        DELAY
    }
    fn on_receive(&self, _: &Endpoint, dst: &Endpoint, msg: &mut Message) -> bool {
        self.at_receive.lock().unwrap().push((*dst, msg.kind));
        true
    }
}

#[test]
#[serial]
fn changes_made_in_delay_reach_on_receive_and_only_one_receiver() {
    let t = Trio::new(TagBob {
        bob: OnceLock::new(),
        at_receive: Mutex::default(),
    });
    t.ch.medium().bob.set(t.tx_b.endpoint()).ok();
    t.alice_sends(vec![(Message::default().with_kind(101), None)]);
    let t = t.run();

    assert_eq!(
        *t.ch.medium().at_receive.lock().unwrap(),
        [(t.tx_b.endpoint(), 1001), (t.tx_c.endpoint(), 101)],
        "on_receive sees the per-receiver copy"
    );
    assert_eq!(kinds(&t.log_b), [1001]);
    assert_eq!(kinds(&t.log_c), [101], "carol's copy is untouched");
    assert!(t.log_a.lock().unwrap().is_empty());
}

#[test]
#[serial]
fn kind_src_and_dst_survive_delivery_unchanged() {
    let t = Trio::new(FixedDelay(DELAY));
    t.alice_sends(vec![
        (Message::default().with_kind(7), Some(t.tx_b.endpoint())),
        (Message::default().with_kind(8), None),
    ]);
    let t = t.run();

    assert_eq!(kinds(&t.log_b), [7, 8]);
    let b = t.log_b.lock().unwrap();
    assert_eq!(
        (b[0].1.src, b[0].1.dst),
        (Some(t.tx_a.endpoint()), Some(t.tx_b.endpoint()))
    );
    assert_eq!((b[1].1.src, b[1].1.dst), (Some(t.tx_a.endpoint()), None));
}
