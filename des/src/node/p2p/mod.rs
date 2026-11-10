//! Point-To-Point connectivity
use crate::{
    Error,
    gate::Connection,
    message::{Message, MessageBody},
    node::{
        Handler, HandlerId, ProcessingCtx, Ptr, schedule_node_activation_with_handler,
        timer::Timers,
    },
    time::SimTime,
};
use fxhash::FxHashMap;
use std::{cell::RefCell, collections::VecDeque, io, time::Duration};

/// A P2P network adapter
#[derive(Debug, Default)]
pub struct PointToPointDevice {
    connections: RefCell<FxHashMap<HandlerId, PointToPointChannel>>,
}

#[derive(Debug)]
struct PointToPointChannel {
    metrics: PointToPointChannelMetrics,
    busy_till: Option<SimTime>,
    local: HandlerId,
    remote: Ptr<PointToPointDevice>,
    remote_name: HandlerId,
    queue: VecDeque<Message>,
    queue_fill_state: usize,
}

/// Metrics for a P2P channel
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointToPointChannelMetrics {
    pub datarate: Option<usize>,
    pub latency: Duration,
    pub queue_limit: Option<usize>,
}

struct PointToPointTransitExtension {
    receive_name: HandlerId,
}

impl Ptr<PointToPointDevice> {
    /// Connects two devices
    pub fn connect(
        &self,
        local_name: HandlerId,
        local_handler: HandlerId,
        remote: &Ptr<PointToPointDevice>,
        remote_name: HandlerId,
        remote_handler: HandlerId,
        metrics: PointToPointChannelMetrics,
    ) {
        assert!(!self.connections.borrow().contains_key(&local_name));
        assert!(!remote.connections.borrow().contains_key(&remote_name));

        self.connections.borrow_mut().insert(
            local_name.clone(),
            PointToPointChannel {
                metrics: metrics.clone(),
                busy_till: None,
                local: local_handler,
                remote: remote.clone(),
                remote_name: remote_name.clone(),
                queue: VecDeque::default(),
                queue_fill_state: 0,
            },
        );

        remote.connections.borrow_mut().insert(
            remote_name,
            PointToPointChannel {
                metrics: metrics.clone(),
                busy_till: None,
                local: remote_handler,
                remote: self.clone(),
                remote_name: local_name,
                queue: VecDeque::default(),
                queue_fill_state: 0,
            },
        );
    }
}

// TODO:
// bundle queue and limit in one data-structure

impl PointToPointDevice {
    fn on_send(
        &self,
        sig: HandlerId,
        timers: Timers,
        msg: Message,
        now: SimTime,
    ) -> Result<(), Error> {
        let sig: HandlerId = sig.as_ref().trim_start_matches("gate/p2p/").into();

        let mut connections = self.connections.borrow_mut();
        let Some(connection) = connections.get_mut(&sig) else {
            todo!("{sig:?}")
        };

        if let Some(busy_till) = connection.busy_till
            && busy_till > now
        {
            let queue_fill = connection.queue_fill_state + msg.byte_len();
            if connection
                .metrics
                .queue_limit
                .map_or(false, |limit| queue_fill > limit)
            {
                return Err(Error::other(io::Error::other("queue full")));
            } else {
                tracing::debug!(target: "gate/p2p", scheduled=connection.queue.is_empty(), "queue packet");
                if connection.queue.is_empty() {
                    timers.schedule(Message::default().with_content(sig), busy_till);
                }
                connection.queue_fill_state += msg.byte_len();
                connection.queue.push_back(msg);
                return Ok(());
            }
        }

        if !connection.queue.is_empty() {
            tracing::debug!(target: "gate/p2p", scheduled=connection.queue.is_empty(), "queue packet");
            connection.queue_fill_state += msg.byte_len();
            connection.queue.push_back(msg);
            return Ok(());
        }

        connection.transmit(msg, now);
        Ok(())
    }

    fn on_send_wakeup(&self, sig: HandlerId, timers: Timers) {
        let mut connections = self.connections.borrow_mut();
        let Some(connection) = connections.get_mut(&sig) else {
            return;
        };

        let Some(pkt) = connection.queue.pop_front() else {
            return;
        };
        connection.queue_fill_state -= pkt.byte_len();

        connection.transmit(pkt, SimTime::now());

        if !connection.queue.is_empty() {
            timers.schedule(
                Message::default().with_content(sig),
                connection.busy_till.unwrap(),
            );
        }
    }

    fn on_receive(&self, ctx: ProcessingCtx, mut msg: Message) -> Result<(), Error> {
        let Some(ext) = msg.extensions.get::<PointToPointTransitExtension>() else {
            todo!()
        };

        let connections = self.connections.borrow();
        let Some(connection) = connections.get(&ext.receive_name) else {
            todo!()
        };

        msg.extensions.remove::<PointToPointTransitExtension>();
        ctx.dispatch(msg, connection.local.clone());

        Ok(())
    }
}

impl PointToPointChannel {
    fn transmit(&mut self, msg: Message, now: SimTime) {
        let transmission_delay = self
            .metrics
            .datarate
            .map_or(0.0, |dr| msg.byte_len() as f64 / dr as f64);
        let propagation_delay = self.metrics.latency;

        tracing::debug!(target: "gate/p2p", "send packet");
        schedule_node_activation_with_handler(
            msg.with_extension(PointToPointTransitExtension {
                receive_name: self.remote_name.clone(),
            }),
            now + transmission_delay + propagation_delay,
            self.remote.untyped(),
        );

        self.busy_till = Some(now + transmission_delay);
    }
}

impl ProcessingCtx {
    /// Sends a packet using a p2p link
    pub fn send_using(&self, gate: &'static str, msg: Message) -> Result<(), Error> {
        let mut v: HandlerId = "gate/p2p/".into();
        v.push_str(gate);
        self.with_harness(v, |ctx, handler| handler.receive(ctx, msg))
    }
}

impl Handler for PointToPointDevice {
    fn id(&self) -> HandlerId {
        "gate/p2p/".into()
    }

    fn on_timeout(&self, ctx: ProcessingCtx, token: Message) {
        self.on_send_wakeup(token.body.into_content::<HandlerId>(), ctx.timers());
    }

    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), crate::Error> {
        match ctx.src().as_ref() {
            "" => self.on_receive(ctx, msg),
            _ => self.on_send(ctx.call_signature(), ctx.timers(), msg, SimTime::now()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Sim;

    use super::*;
    use serial_test::serial;

    #[test]
    #[serial]
    fn simple_connector() {
        // crate::tracing::init();

        let sim = Sim::new(()).max_itr(100);

        let a = sim.xnode("a").attach(Ptr::new_handler(EchoViaGate));
        let b = sim.xnode("b").attach(Ptr::new_handler(EchoViaGate));

        let (ga, gb) = (
            Ptr::new_handler(PointToPointDevice::default()),
            Ptr::new_handler(PointToPointDevice::default()),
        );

        ga.connect(
            "lan".into(),
            "appl".into(),
            &gb,
            "lan".into(),
            "appl".into(),
            PointToPointChannelMetrics {
                datarate: Some(4_000_000),
                latency: Duration::from_millis(10),
                queue_limit: None,
            },
        );

        a.attach(ga);
        b.attach(gb);

        let _ = sim.build().run().assert_no_err().into_result();
    }

    struct EchoViaGate;
    impl Handler for EchoViaGate {
        fn id(&self) -> HandlerId {
            "appl".into()
        }
        fn at_sim_start(&self, ctx: ProcessingCtx) {
            if ctx.node().path() == "a" {
                println!("disptach");
                let _ = ctx.send_using("lan", Message::default());
            }
        }
        fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
            println!("received");
            ctx.send_using("lan", msg.clone())?;
            ctx.send_using("lan", msg)
        }
    }
}
