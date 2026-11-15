//! Point-To-Point connectivity
use crate::{
    Error,
    message::{Message, MessageBody},
    node::{
        Handler, HandlerId, ProcessingCtx, Ptr, schedule_node_activation_with_handler,
        timer::{TimerCallback, Timers},
    },
    time::SimTime,
};
use std::{cell::RefCell, collections::VecDeque, io, time::Duration};

/// A P2P network adapter
#[derive(Debug)]
pub struct PointToPointDevice {
    channel: RefCell<PointToPointChannel>,
}

#[derive(Debug)]
struct PointToPointChannel {
    metrics: PointToPointChannelMetrics,
    busy_till: Option<SimTime>,
    local: HandlerId,
    remote: Option<Ptr<PointToPointDevice>>,
    queue: VecDeque<Message>,
    queue_fill_state: usize,
}

/// Metrics for a P2P channel
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PointToPointChannelMetrics {
    /// The number of bytes that can be transmitted per second.
    /// If set to `None`, the datarate is infinite thus the transmission delay is `0`.
    pub datarate: Option<usize>,
    /// Propagation delay of the P2P link
    pub latency: Duration,
    /// Configuration for a local FIFO queue
    pub queue_limit: Option<usize>,
}

impl Ptr<PointToPointDevice> {
    /// Connects two devices
    pub fn pair(
        local_handler: HandlerId,
        remote_handler: HandlerId,
        metrics: PointToPointChannelMetrics,
    ) -> (Self, Self) {
        let lhs = Ptr::new(PointToPointDevice {
            channel: RefCell::new(PointToPointChannel {
                metrics: metrics.clone(),
                busy_till: None,
                local: local_handler,
                remote: None,
                queue: VecDeque::default(),
                queue_fill_state: 0,
            }),
        });

        let rhs = Ptr::new(PointToPointDevice {
            channel: RefCell::new(PointToPointChannel {
                metrics: metrics.clone(),
                busy_till: None,
                local: remote_handler,
                remote: Some(lhs.clone()),
                queue: VecDeque::default(),
                queue_fill_state: 0,
            }),
        });

        lhs.channel.borrow_mut().remote = Some(rhs.clone());

        (lhs, rhs)
    }
}

// TODO:
// bundle queue and limit in one data-structure

impl PointToPointDevice {
    fn on_send(
        &self,
        _: HandlerId,
        timers: Timers,
        msg: Message,
        now: SimTime,
    ) -> Result<(), Error> {
        let mut channel = self.channel.borrow_mut();

        if let Some(busy_till) = channel.busy_till
            && busy_till > now
        {
            let queue_fill = channel.queue_fill_state + msg.byte_len();
            if channel
                .metrics
                .queue_limit
                .map_or(false, |limit| queue_fill > limit)
            {
                return Err(Error::other(io::Error::other("queue full")));
            } else {
                tracing::debug!(target: "gate/p2p", scheduled=channel.queue.is_empty(), "queue packet");
                if channel.queue.is_empty() {
                    timers.schedule(Message::default(), busy_till);
                }
                channel.queue_fill_state += msg.byte_len();
                channel.queue.push_back(msg);
                return Ok(());
            }
        }

        if !channel.queue.is_empty() {
            tracing::debug!(target: "gate/p2p", scheduled=channel.queue.is_empty(), "queue packet");
            channel.queue_fill_state += msg.byte_len();
            channel.queue.push_back(msg);
            return Ok(());
        }

        channel.transmit(msg, now);
        Ok(())
    }

    fn on_send_wakeup(&self, timers: Timers) {
        let mut channel = self.channel.borrow_mut();

        let Some(pkt) = channel.queue.pop_front() else {
            return;
        };
        channel.queue_fill_state -= pkt.byte_len();

        channel.transmit(pkt, SimTime::now());

        if !channel.queue.is_empty() {
            timers.schedule(Message::default(), channel.busy_till.unwrap());
        }
    }

    fn on_receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
        let channel = self.channel.borrow();
        ctx.dispatch(msg, channel.local.clone());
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
            msg,
            now + transmission_delay + propagation_delay,
            self.remote.as_ref().expect("illegal state").as_handler(),
        );

        self.busy_till = Some(now + transmission_delay);
    }
}

impl ProcessingCtx {
    /// Sends a packet using a p2p link
    pub fn send_using(&self, gate: &'static str, msg: Message) -> Result<(), Error> {
        self.with_harness(gate.into(), |ctx, handler| handler.receive(ctx, msg))
    }
}

impl Handler for PointToPointDevice {
    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), crate::Error> {
        match ctx.src().as_ref() {
            "" => self.on_receive(ctx, msg),
            _ => self.on_send(
                ctx.call_signature(),
                ctx.timers::<Self>(),
                msg,
                SimTime::now(),
            ),
        }
    }
}

impl TimerCallback for PointToPointDevice {
    fn on_timeout(&self, ctx: ProcessingCtx, _: Message) {
        self.on_send_wakeup(ctx.timers::<Self>());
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

        let a = sim.xnode("a").attach("appl", Ptr::new(EchoViaGate));
        let b = sim.xnode("b").attach("appl", Ptr::new(EchoViaGate));

        let (ga, gb) = Ptr::<PointToPointDevice>::pair(
            "appl".into(),
            "appl".into(),
            PointToPointChannelMetrics {
                datarate: Some(4_000_000),
                latency: Duration::from_millis(10),
                queue_limit: None,
            },
        );

        a.attach("gate/lan", ga);
        b.attach("gate/lan", gb);

        let _ = sim.build().run().assert_no_err().into_result();
    }

    struct EchoViaGate;
    impl Handler for EchoViaGate {
        fn at_sim_start(&self, ctx: ProcessingCtx) {
            if ctx.node().path() == "a" {
                println!("disptach");
                let _ = ctx.send_using("gate/lan", Message::default());
            }
        }
        fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
            println!("received");
            // ctx.send_using("gate/lan", msg.clone())?;
            ctx.send_using("gate/lan", msg)
        }
    }
}
