//! Point-To-Point connectivity
use crate::{
    ObjectPath,
    channel::SendError,
    message::{Message, MessageBody},
    node::{Me, Node, Object, Ptr, current},
    time::SimTime,
};
use std::{cell::RefCell, collections::VecDeque, fmt::Debug, sync::Arc, time::Duration};

mod api;
mod helper;

pub use self::api::*;
pub use self::helper::*;

/// A P2P network adapter
pub struct PointToPointDevice {
    me: Me<Self>,
    key: String,
    dispatch_ptr: RefCell<Option<Ptr<dyn Object>>>,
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

impl Node {
    /// Returns a unstructured list of all gates from the current module.
    #[must_use]
    pub fn gates(self: &Arc<Self>) -> Vec<Ptr<PointToPointDevice>> {
        self.get_all::<PointToPointDevice>()
    }

    /// Creates or retrieves a PTR gate
    #[must_use]
    pub fn gate(self: &Arc<Self>, key: &str) -> Option<Ptr<PointToPointDevice>> {
        self.gates().into_iter().find(|p| p.key == key)
    }

    /// Creates or retrieves a PTR gate
    #[allow(clippy::must_use_candidate)]
    pub fn create_gate(self: &Arc<Self>, key: &str) -> Ptr<PointToPointDevice> {
        let gate = self.add(PointToPointDevice::create_gate(key.to_owned()));
        // gate.register_as_handler(key.into());
        gate
    }
}

impl PointToPointDevice {
    fn create_gate(key: String) -> Self {
        PointToPointDevice {
            me: Me::new(),
            key,
            conn: RefCell::new(None),
            dispatch_ptr: RefCell::new(None),
        }
    }
}

impl PointToPointDevice {
    /// The fully quialified path of the gate
    #[must_use]
    pub fn path(&self) -> ObjectPath {
        self.me.node().path().appended_gate(&self.key)
    }

    /// Simple connection.
    pub fn connect(&self, peer: &Ptr<Self>) {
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
    pub fn connect_with(&self, peer: &Ptr<Self>, metrics: PointToPointChannelMetrics) {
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
            remote: self.me.this(),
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
                .is_some_and(|v| Ptr::ptr_eq(&v.remote, &peer.me.this()))
        );
        assert!(
            peer.conn
                .borrow()
                .as_ref()
                .is_some_and(|v| Ptr::ptr_eq(&v.remote, &self.me.this()))
        );

        *self.conn.borrow_mut() = None;
        *peer.conn.borrow_mut() = None;
    }

    /// Connects two devices
    #[must_use]
    pub fn pair(
        local_handler: Ptr<dyn Object>,
        remote_handler: Ptr<dyn Object>,
        metrics: PointToPointChannelMetrics,
    ) -> (Ptr<Self>, Ptr<Self>) {
        let l = Node::create();
        let r = Node::create();

        let lhs = l.add(PointToPointDevice::create_gate("gate/local".to_owned()));
        let rhs = r.add(PointToPointDevice::create_gate("gate/local".to_owned()));

        *lhs.dispatch_ptr.borrow_mut() = Some(local_handler);
        *rhs.dispatch_ptr.borrow_mut() = Some(remote_handler);
        lhs.connect_with(&rhs, metrics);
        (lhs, rhs)
    }
}

// TODO:
// bundle queue and limit in one data-structure

impl PointToPointDevice {
    /// The local dispatch of the point to point device
    pub fn dispatch_ptr(&self) -> Option<Ptr<dyn Object>> {
        self.dispatch_ptr.borrow().clone()
    }

    /// Sets the local dispatch of the point to point device
    pub fn set_dispatch_ptr(&self, reader: Ptr<dyn Object>) {
        self.dispatch_ptr.borrow_mut().replace(reader);
    }

    /// Returns the peered network device
    pub fn peer(&self) -> Option<Ptr<PointToPointDevice>> {
        self.conn.borrow().as_ref().map(|v| v.remote.clone())
    }

    // Only intended for direct calls, so error reporting via return type
    fn send_start(&self, msg: Message, now: SimTime) -> Result<(), SendError> {
        let mut conn = self.conn.borrow_mut();
        let Some(conn) = conn.as_mut() else {
            tracing::info!("sending onnected gate");
            self.dispatch_ptr
                .borrow()
                .as_ref()
                .expect("no gate dispatch set")
                .schedule_activation(move |v| v.receive_from(msg));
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
                self.me
                    .this()
                    .schedule_activation_at(|this| this.on_send_wakeup(), busy_till);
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

    fn on_send_wakeup(&self) {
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
            self.me
                .this()
                .schedule_activation_at(|this| this.on_send_wakeup(), conn.busy_till.unwrap());
        }
    }

    fn on_receive(&self, mut msg: Message) {
        msg.header.last_device = Some(self.me.this());

        tracing::trace!("receive packet");
        self.dispatch_ptr
            .borrow()
            .as_ref()
            .expect("no gate dispatch set")
            .execute(move |v| v.receive_from(msg))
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

        self.remote.schedule_activation_at(
            move |v| v.on_receive(msg),
            now + transmission_delay + propagation_delay,
        );

        if self.metrics.interfame_gap + Duration::from_secs_f64(transmission_delay) > Duration::ZERO
        {
            self.busy_till = Some(now + transmission_delay + self.metrics.interfame_gap);
        }
    }
}

impl Node {
    /// Sends a packet using a p2p link
    ///
    /// # Errors
    ///
    /// Returns an error if the gate cannot send using this gate
    ///
    /// # Panics
    ///
    /// TODO: Return Error if is not gate
    pub fn send_using(self: &Arc<Self>, gate: &'static str, msg: Message) -> Result<(), SendError> {
        let Some(handler) = self.gate(gate) else {
            return Err(SendError {
                msg,
                reason: "no such handler".into(),
            });
        };

        handler.execute(|gate| gate.send_start(msg, SimTime::now()))
    }
}

impl Debug for PointToPointDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PointToPointDevice")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Object for PointToPointDevice {
    fn at_sim_start(&self) {
        if self.dispatch_ptr.borrow().is_none() {
            let Some(handler) =
                current().get_first_by::<dyn Object>(|v| v.cast::<PointToPointDevice>().is_none())
            else {
                return;
            };

            tracing::trace!("setting auto-dispatch {:?}", handler.uid(),);
            self.dispatch_ptr.borrow_mut().replace(handler);
        }
    }

    fn views(registrar: &mut crate::node::Registrar<Self>)
    where
        Self: Sized,
    {
        registrar.attr("key", String::default, |v| v.key.clone(), |_, _| todo!());
    }
}

unsafe impl Send for PointToPointDevice {}
unsafe impl Sync for PointToPointDevice {}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::{Sim, node::current};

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
    impl Object for SendOnce {
        fn at_sim_start(&self) {
            let _ = send(Message::default(), "gate");
        }
    }

    #[derive(Debug, Default)]
    struct ReceiveAndCount(AtomicUsize);
    impl Object for ReceiveAndCount {
        fn receive_from(&self, _msg: Message) {
            println!("rec");
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    #[serial]
    fn self_send_when_not_connected() {
        let mut sim = Sim::new(());
        let alice = sim
            .xnode("alice")
            .attach(SendOnce)
            .attach(ReceiveAndCount::default())
            .finish();

        let ga = alice.create_gate("gate");
        ga.set_dispatch_ptr(
            alice
                .get_unique::<ReceiveAndCount>()
                .unwrap()
                .cast::<dyn Object>()
                .unwrap(),
        );

        let bob = sim.xnode_simple("bob", SendOnceReceiveCount::default());

        bob.node().create_gate("gate");

        let res = sim.build().run().assert_no_err();
        assert_eq!(
            1,
            alice
                .get_unique::<ReceiveAndCount>()
                .unwrap()
                .0
                .load(Ordering::SeqCst)
        );
        assert_eq!(1, bob.0.load(Ordering::SeqCst));
        assert_eq!(res.time, 0.0);
    }

    #[derive(Debug, Default)]
    struct SendOnceReceiveCount(AtomicUsize);
    impl Object for SendOnceReceiveCount {
        fn at_sim_start(&self) {
            current().gate("gate").unwrap().set_dispatch_ptr(
                current()
                    .get_unique::<Self>()
                    .unwrap()
                    .cast::<dyn Object>()
                    .unwrap(),
            );
            let _ = send(Message::default(), "gate");
        }

        fn receive_from(&self, _msg: Message) {
            self.0.fetch_add(1, Ordering::SeqCst);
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

        let a = sim.xnode("a").attach(EchoViaGate);
        let b = sim.xnode("b").attach(EchoViaGate);

        let (ga, gb) = PointToPointDevice::pair(
            a.get_unique::<EchoViaGate>()
                .unwrap()
                .cast::<dyn Object>()
                .unwrap(),
            a.get_unique::<EchoViaGate>()
                .unwrap()
                .cast::<dyn Object>()
                .unwrap(),
            PointToPointChannelMetrics {
                datarate: Some(4_000_000),
                latency: Duration::from_millis(10),
                queue_limit: None,
                ..Default::default()
            },
        );

        a.attach_ptr(&ga);
        b.attach_ptr(&gb);

        let _ = sim.build().run().assert_no_err().into_result();
    }

    struct EchoViaGate;
    impl Object for EchoViaGate {
        fn at_sim_start(&self) {
            if current().path() == "a" {
                println!("disptach");
                let _ = current().send_using("gate/lan", Message::default());
            }
        }

        fn receive_from(&self, msg: Message) {
            println!("received");
            let _ = current().send_using("gate/lan", msg);
        }
    }
}
