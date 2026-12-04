//! Point-To-Point connectivity
use crate::{
    ObjectPath,
    channel::SendError,
    message::{Message, MessageBody},
    node::{
        Handler, HandlerId, NodePtr, ProcessingCtx, Ptr, schedule_message,
        timer::{TimerCallback, Timers},
    },
    time::SimTime,
};
use std::{cell::RefCell, collections::VecDeque, fmt::Debug, time::Duration};

mod api;
mod helper;

pub use self::api::*;
pub use self::helper::*;

/// A P2P network adapter
pub struct PointToPointDevice {
    key: String,
    dispatch: RefCell<HandlerId>,
    conn: RefCell<Option<Connection>>,
}

#[derive(Debug)]
struct Connection {
    metrics: PointToPointChannelMetrics,
    busy_till: Option<SimTime>,
    remote: Ptr<PointToPointDevice>,
    queue: VecDeque<Message>,
    queue_fill_state: usize,
}

/// Metrics for a P2P channel
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct PointToPointChannelMetrics {
    /// The number of bytes that can be transmitted per second.
    /// If set to `None`, the datarate is infinite thus the transmission delay is `0`.
    pub datarate: Option<usize>,
    /// Propagation delay of the P2P link
    pub latency: Duration,
    /// Configuration for a local FIFO queue
    pub queue_limit: Option<usize>,
    /// The minimum gap between frames
    pub interfame_gap: Duration,
}

impl NodePtr {
    /// Returns a unstructured list of all gates from the current module.
    #[must_use]
    pub fn gates(&self) -> Vec<Ptr<PointToPointDevice>> {
        self.get_objects::<PointToPointDevice>()
    }

    /// Creates or retrieves a PTR gate
    #[must_use]
    pub fn gate(&self, key: &str) -> Option<Ptr<PointToPointDevice>> {
        self.gates()
            .into_iter()
            .find(|p| p.container().registration().is_some_and(|v| v == key))
    }

    /// Creates or retrieves a PTR gate
    #[allow(clippy::must_use_candidate)]
    pub fn create_gate(&self, key: &str) -> Ptr<PointToPointDevice> {
        let gate = Ptr::create_gate(key.to_owned());
        self.attach(&gate);
        gate.register_as_handler(key.into());
        gate
    }
}

impl Ptr<PointToPointDevice> {
    fn create_gate(key: String) -> Self {
        Ptr::new(PointToPointDevice {
            key,
            conn: RefCell::new(None),
            dispatch: RefCell::new(HandlerId::NULL),
        })
    }

    /// The fully quialified path of the gate
    #[must_use]
    pub fn path(&self) -> ObjectPath {
        self.node().path().appended_gate(&self.key)
    }

    /// Simple connection.
    pub fn connect(&self, peer: &Self) {
        self.connect_with(
            peer,
            PointToPointChannelMetrics {
                datarate: None,
                latency: Duration::ZERO,
                queue_limit: Some(0),
                interfame_gap: Duration::ZERO,
            },
        );
    }

    /// Connects two devices into a point to point connection
    ///
    /// # Panics
    ///
    /// This function panics if the peers are already part of a connection.
    pub fn connect_with(&self, peer: &Self, metrics: PointToPointChannelMetrics) {
        assert!(self.conn.borrow().is_none());
        assert!(peer.conn.borrow().is_none());

        *self.conn.borrow_mut() = Some(Connection {
            metrics: metrics.clone(),
            busy_till: None,
            remote: peer.clone(),
            queue: VecDeque::default(),
            queue_fill_state: 0,
        });

        *peer.conn.borrow_mut() = Some(Connection {
            metrics,
            busy_till: None,
            remote: self.clone(),
            queue: VecDeque::default(),
            queue_fill_state: 0,
        });
    }

    // TODO: disconnect with packets in queue

    /// Disconnects the gate from its peer, if there is any.
    pub fn disconnect(&self) {
        let brw = self.conn.borrow();
        if let Some(conn) = brw.as_ref() {
            let peer = conn.remote.clone();
            drop(brw);
            self.disconnect_from_peer(&peer);
        }
    }

    /// Disconnects a peer to peer chain
    ///
    /// # Panics
    ///
    /// This function panics if the peers are not connected to each other
    pub fn disconnect_from_peer(&self, peer: &Self) {
        assert!(
            self.conn
                .borrow()
                .as_ref()
                .is_some_and(|v| Ptr::ptr_eq(&v.remote, peer))
        );
        assert!(
            peer.conn
                .borrow()
                .as_ref()
                .is_some_and(|v| Ptr::ptr_eq(&v.remote, self))
        );

        *self.conn.borrow_mut() = None;
        *peer.conn.borrow_mut() = None;
    }

    /// Connects two devices
    #[must_use]
    pub fn pair(
        local_handler: HandlerId,
        remote_handler: HandlerId,
        metrics: PointToPointChannelMetrics,
    ) -> (Self, Self) {
        let lhs = Ptr::create_gate("gate/local".to_owned());
        *lhs.dispatch.borrow_mut() = local_handler;
        let rhs = Ptr::create_gate("gate/local".to_owned());
        *rhs.dispatch.borrow_mut() = remote_handler;
        lhs.connect_with(&rhs, metrics);
        (lhs, rhs)
    }
}

// TODO:
// bundle queue and limit in one data-structure

impl PointToPointDevice {
    /// Returns the peered network device
    pub fn peer(&self) -> Option<Ptr<PointToPointDevice>> {
        self.conn.borrow().as_ref().map(|v| v.remote.clone())
    }

    fn send_start(
        &self,
        caller: &HandlerId,
        timers: &Timers,
        ctx: &ProcessingCtx,
        msg: Message,
        now: SimTime,
    ) -> Result<(), SendError> {
        let mut conn = self.conn.borrow_mut();
        let Some(conn) = conn.as_mut() else {
            ctx.dispatch_message(caller.as_ref(), msg);
            return Ok(());
        };

        if let Some(busy_till) = conn.busy_till
            && busy_till > now
        {
            let queue_fill = conn.queue_fill_state + msg.byte_len();
            if conn
                .metrics
                .queue_limit
                .is_some_and(|limit| queue_fill > limit)
            {
                return Err(SendError {
                    msg,
                    reason: "queue limit exceeded".into(),
                });
            }

            tracing::debug!(target: "gate/p2p", scheduled=conn.queue.is_empty(), "queue packet");
            if conn.queue.is_empty() {
                timers.schedule(Message::default(), busy_till);
            }
            conn.queue_fill_state += msg.byte_len();
            conn.queue.push_back(msg);
            return Ok(());
        } else if !conn.queue.is_empty() {
            tracing::debug!(target: "gate/p2p", scheduled=conn.queue.is_empty(), "queue packet");
            conn.queue_fill_state += msg.byte_len();
            conn.queue.push_back(msg);
            return Ok(());
        }

        conn.transmit(msg, now);
        Ok(())
    }

    fn on_send_wakeup(&self, timers: &Timers) {
        let mut conn = self.conn.borrow_mut();
        let Some(conn) = conn.as_mut() else {
            todo!("dispatch self");
        };
        let Some(pkt) = conn.queue.pop_front() else {
            return;
        };
        conn.queue_fill_state -= pkt.byte_len();

        conn.transmit(pkt, SimTime::now());

        if !conn.queue.is_empty() {
            timers.schedule(Message::default(), conn.busy_till.unwrap());
        }
    }

    fn on_receive(&self, ctx: &ProcessingCtx, msg: Message) {
        let dispatch = self.dispatch.borrow();
        ctx.dispatch_message(dispatch.as_ref(), msg);
    }
}

impl Connection {
    #[allow(clippy::cast_precision_loss)]
    fn transmit(&mut self, msg: Message, now: SimTime) {
        let transmission_delay = self
            .metrics
            .datarate
            .map_or(0.0, |dr| msg.byte_len() as f64 / dr as f64);
        let propagation_delay = self.metrics.latency;

        tracing::debug!(target: "gate/p2p", "send packet");

        schedule_message(
            msg,
            now + transmission_delay + propagation_delay,
            self.remote.as_handler(),
        );

        if self.metrics.interfame_gap + Duration::from_secs_f64(transmission_delay) > Duration::ZERO
        {
            self.busy_till = Some(now + transmission_delay + self.metrics.interfame_gap);
        }
    }
}

impl ProcessingCtx {
    /// Sends a packet using a p2p link
    ///
    /// # Errors
    ///
    /// Returns an error if the gate cannot send using this gate
    ///
    /// # Panics
    ///
    /// TODO: Return Error if is not gate
    pub fn send_using(&self, gate: &'static str, msg: Message) -> Result<(), SendError> {
        let Some(handler) = self.get_handler(gate) else {
            return Err(SendError {
                msg,
                reason: "no such handler".into(),
            });
        };

        let Some(gate) = handler.typed::<PointToPointDevice>() else {
            return Err(SendError {
                msg,
                reason: "handler is not a PointToPointDevice".into(),
            });
        };

        gate.execute(|gate, ctx| {
            gate.send_start(
                ctx.src(),
                &ctx.timers::<PointToPointDevice>(),
                &ctx,
                msg,
                SimTime::now(),
            )
        })
    }
}

impl Debug for PointToPointDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PointToPointDevice")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Handler for PointToPointDevice {
    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), crate::Error> {
        match ctx.src().as_ref() {
            "" => self.on_receive(&ctx, msg),
            _ => self
                .send_start(
                    ctx.call_signature(),
                    &ctx.timers::<Self>(),
                    &ctx,
                    msg,
                    SimTime::now(),
                )
                .unwrap(),
        }
        Ok(())
    }
}

impl TimerCallback for PointToPointDevice {
    fn on_timeout(&self, ctx: ProcessingCtx, _: Message) {
        self.on_send_wakeup(&ctx.timers::<Self>());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::{Error, Sim};

    use super::*;
    use serial_test::serial;

    #[test]
    #[serial]
    fn connectivty() {
        let mut sim = Sim::new(());
        let ga = sim
            .xnode_simple("alice", SendOnce)
            .node()
            .create_gate("gate");
        let b = sim.xnode_simple("bob", ReceiveAndCount::default());
        let gb = b.node().create_gate("gate");

        ga.connect_with(
            &gb,
            PointToPointChannelMetrics {
                datarate: Some(1000),
                latency: Duration::from_millis(10),
                queue_limit: None,
                interfame_gap: Duration::ZERO,
            },
        );

        let res = sim.build().run().assert_no_err();

        assert_eq!(1, b.0.load(Ordering::SeqCst));
        assert_eq!(
            res.time,
            SimTime::from_duration(Duration::from_millis(
                (10 + Message::default().byte_len()) as u64
            ))
        );
    }

    struct SendOnce;
    impl Handler for SendOnce {
        fn at_sim_start(&mut self, _: ProcessingCtx) {
            let _ = send(Message::default(), "gate");
        }
    }

    #[derive(Debug, Default)]
    struct ReceiveAndCount(AtomicUsize);
    impl Handler for ReceiveAndCount {
        fn receive(&self, _: ProcessingCtx, _: Message) -> Result<(), Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    #[serial]
    fn self_send_when_not_connected() {
        let mut sim = Sim::new(());
        let alice = sim
            .xnode("alice")
            .attach("sender", SendOnce.into())
            .attach("", ReceiveAndCount::default().into())
            .finish();

        alice.create_gate("gate");

        let bob = sim.xnode_simple("bob", SendOnceReceiveCount::default());

        bob.node().create_gate("gate");

        let res = sim.build().run().assert_no_err();
        assert_eq!(
            0,
            alice
                .get_object::<ReceiveAndCount>()
                .unwrap()
                .0
                .load(Ordering::SeqCst)
        );
        assert_eq!(1, bob.0.load(Ordering::SeqCst));
        assert_eq!(res.time, 0.0);
    }

    #[derive(Debug, Default)]
    struct SendOnceReceiveCount(AtomicUsize);
    impl Handler for SendOnceReceiveCount {
        fn at_sim_start(&mut self, _: ProcessingCtx) {
            let _ = send(Message::default(), "gate");
        }

        fn receive(&self, _: ProcessingCtx, _: Message) -> Result<(), Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    #[serial]
    fn disconnect_re_establishes_self_send() {}

    // TBD

    #[test]
    #[serial]
    fn simple_connector() {
        // crate::tracing::init();

        let mut sim = Sim::new(()).max_itr(100);

        let a = sim.xnode("a").attach("appl", Ptr::new(EchoViaGate));
        let b = sim.xnode("b").attach("appl", Ptr::new(EchoViaGate));

        let (ga, gb) = Ptr::<PointToPointDevice>::pair(
            "appl".into(),
            "appl".into(),
            PointToPointChannelMetrics {
                datarate: Some(4_000_000),
                latency: Duration::from_millis(10),
                queue_limit: None,
                ..Default::default()
            },
        );

        a.attach("gate/lan", ga);
        b.attach("gate/lan", gb);

        let _ = sim.build().run().assert_no_err().into_result();
    }

    struct EchoViaGate;
    impl Handler for EchoViaGate {
        fn at_sim_start(&mut self, ctx: ProcessingCtx) {
            if ctx.node().path() == "a" {
                println!("disptach");
                let _ = ctx.send_using("gate/lan", Message::default());
            }
        }
        fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
            println!("received");
            let _ = ctx.send_using("gate/lan", msg);
            Ok(())
        }
    }
}
