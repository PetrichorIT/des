use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use des_sync_utils::TakeOnce;
use serial_test::serial;
use tokio::sync::mpsc;

use crate::{
    Sim, SimBuilder,
    net::{
        AttachError, Channel, Receiver, SendError, Tx,
        medium::{FixedDelay, InstantTransmission, Medium},
        message::{Endpoint, Message},
    },
    node::{Node, Object, Ptr},
    time::SimTime,
    world::World,
};

mod attach;
mod delivery;
mod hooks;
mod metadata;
mod misc;
mod rt;

struct LogReceiver(Log);
object!(LogReceiver: Receiver);

impl Receiver for LogReceiver {
    fn receive(&self, msg: Message) {
        self.0.lock().unwrap().push((SimTime::now(), msg));
    }
}

struct SendOnSimStart(Tx, TakeOnce<Vec<(Message, Option<Endpoint>)>>);

object!(SendOnSimStart; {
    fn at_sim_start(&self) {

        for (msg, ep) in self.1.take().unwrap() {
                 println!("sim start {msg:?}");
            if let Some(ep) = ep {
                self.0.send_to(ep, msg).unwrap();
            } else {
                self.0.send(msg).unwrap();
            }
        }
    }
});

struct EchoReceiver {
    log: Log,
    tx: OnceLock<Tx>,
}
object!(EchoReceiver: Receiver);

impl Receiver for EchoReceiver {
    fn receive(&self, msg: Message) {
        self.log.lock().unwrap().push((SimTime::now(), msg.clone()));
        if msg.kind == 101 {
            self.tx
                .get()
                .unwrap()
                .send_to(msg.src.unwrap(), Message::default().with_kind(202))
                .unwrap();
        }
    }
}

type Log = Arc<Mutex<Vec<(SimTime, Message)>>>;

const DELAY: Duration = Duration::from_micros(250);

/// Everything of the three-node topology that is still needed after the simulation ran.
#[allow(unused)]
struct Parts<M> {
    ch: Channel<M>,
    log_a: Log,
    log_b: Log,
    log_c: Log,
    rx_a: Ptr<LogReceiver>,
    rx_b: Ptr<LogReceiver>,
    rx_c: Ptr<LogReceiver>,
    tx_a: Tx<M>,
    tx_b: Tx<M>,
    tx_c: Tx<M>,
}

/// The same topology in every test: alice, bob and carol on one channel, not yet run.
struct Trio<M> {
    sim: SimBuilder,
    parts: Parts<M>,
}
/// The topology after `run`: the same accessors, the builder is gone.
struct Ran<M>(Parts<M>);

impl<M> std::ops::Deref for Trio<M> {
    type Target = Parts<M>;
    fn deref(&self) -> &Parts<M> {
        &self.parts
    }
}
impl<M> std::ops::Deref for Ran<M> {
    type Target = Parts<M>;
    fn deref(&self) -> &Parts<M> {
        &self.0
    }
}

impl<M: Medium + Object> Trio<M> {
    fn new(medium: M) -> Self {
        let mut sim = Sim::new();
        let (log_a, log_b, log_c) = (Log::default(), Log::default(), Log::default());

        let rx_a = sim.simple_node("alice", LogReceiver(log_a.clone()));
        let rx_b = sim.simple_node("bob", LogReceiver(log_b.clone()));
        let rx_c = sim.simple_node("carol", LogReceiver(log_c.clone()));

        let ch = sim.channel("trio-chan", medium);
        let tx_a = ch.attach(&rx_a).unwrap();
        let tx_b = ch.attach(&rx_b).unwrap();
        let tx_c = ch.attach(&rx_c).unwrap();

        Trio {
            sim,
            parts: Parts {
                ch,
                log_a,
                log_b,
                log_c,
                rx_a,
                rx_b,
                rx_c,
                tx_a,
                tx_b,
                tx_c,
            },
        }
    }

    /// Alice sends these at start-up (`None` = broadcast).
    fn alice_sends(&self, msgs: Vec<(Message, Option<Endpoint>)>) {
        self.rx_a
            .node()
            .add(SendOnSimStart(self.tx_a.erased(), TakeOnce::new(msgs)));
    }

    /// Runs the simulation; it must finish without errors.
    fn run(self) -> Ran<M> {
        #[allow(unused_mut)]
        let Trio { mut sim, parts } = self;
        let _ = sim.build().run().assert_no_err();
        Ran(parts)
    }
}

fn kinds(log: &Log) -> Vec<u16> {
    log.lock().unwrap().iter().map(|e| e.1.kind).collect()
}

/// Like `SendOnSimStart`, but records every send result and can detach first.
struct ProbeOnSimStart {
    tx: Tx,
    msgs: TakeOnce<Vec<(Message, Option<Endpoint>)>>,
    detach_first: bool,
    results: Arc<Mutex<Vec<Result<(), SendError>>>>,
}

object!(ProbeOnSimStart; {
    fn at_sim_start(&self) {
        if self.detach_first { self.tx.detach(); }
        for (msg, dst) in self.msgs.take().unwrap() {
            let r = match dst { None => self.tx.send(msg), Some(d) => self.tx.send_to(d, msg) };
            self.results.lock().unwrap().push(r.map(|_| ()));
        }
    }
});

/// Answers every message with `kind < limit` by sending `kind + 1` back to its source.
struct PingPong {
    log: Log,
    tx: OnceLock<Tx>,
    limit: u16,
}

impl Receiver for PingPong {
    fn receive(&self, msg: Message) {
        self.log.lock().unwrap().push((SimTime::now(), msg.clone())); // ASSUMED: same as LogReceiver
        if msg.kind < self.limit {
            self.tx
                .get()
                .unwrap()
                .send_to(msg.src.unwrap(), Message::default().with_kind(msg.kind + 1))
                .unwrap();
        }
    }
}
object!(PingPong: Receiver);

/// A device without a `Sim`, for tests that only look at structure.
fn device(name: &str, world: &Arc<World>) -> (Arc<Node>, Ptr<LogReceiver>) {
    let node = Node::new_in(name.into(), world);
    let rx = node.add(LogReceiver(Log::default()));
    (node, rx)
}

/// Detaches itself while receiving, after answering with kind 99.
struct LeaveOnReceive {
    log: Log,
    tx: OnceLock<Tx>,
}

impl Receiver for LeaveOnReceive {
    fn receive(&self, msg: Message) {
        self.log.lock().unwrap().push((SimTime::now(), msg.clone())); // ASSUMED: same entry type as LogReceiver
        let tx = self.tx.get().unwrap();
        tx.send_to(msg.src.unwrap(), Message::default().with_kind(99))
            .unwrap();
        tx.detach();
    }
}
object!(LeaveOnReceive: Receiver);

/// Forwards every message to `next`, directly or from a spawned task.
struct Forward {
    tx: OnceLock<Tx>,
    next: OnceLock<Endpoint>,
    spawned: bool,
}

impl Receiver for Forward {
    fn receive(&self, msg: Message) {
        let (tx, next) = (self.tx.get().unwrap().clone(), *self.next.get().unwrap());
        let out = Message::default().with_kind(msg.kind);
        if self.spawned {
            tokio::spawn(async move {
                tx.send_to(next, out).unwrap();
            });
        } else {
            tx.send_to(next, out).unwrap();
        }
    }
}
object!(Forward: Receiver);

/// Hands every message to a task running on the node's runtime, which logs it with the time it ran.
struct Mailbox {
    tx: mpsc::UnboundedSender<Message>,
    rx: TakeOnce<mpsc::UnboundedReceiver<Message>>,
    log: Log,
}
impl Receiver for Mailbox {
    fn receive(&self, msg: Message) {
        let _ = self.tx.send(msg);
    }
}
object!(Mailbox: Receiver; {
    fn at_sim_start(&self) {
        let (mut rx, log) = (self.rx.take().unwrap(), self.log.clone());
        tokio::spawn(async move { while let Some(m) = rx.recv().await { log.lock().unwrap().push((SimTime::now(), m)); } });
    }
});

/// Remembers what `on_attach` was shown.
#[derive(Default)]
struct RecordAttach {
    seen: Mutex<Vec<Vec<Endpoint>>>,
}
object!(RecordAttach: Medium);

impl Medium for RecordAttach {
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        DELAY
    }
    fn on_attach(&self, existing: &[Endpoint], _: &Endpoint) -> Result<(), AttachError> {
        self.seen.lock().unwrap().push(existing.to_vec());
        Ok(())
    }
}
