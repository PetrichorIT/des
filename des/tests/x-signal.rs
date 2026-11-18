use std::{cell::Cell, time::Duration};

use des::{
    Error, Failure, Sim,
    message::{Body, Message},
    node::{
        Handler, ProcessingCtx, current, schedule_at, schedule_in,
        signal::{SignalCallback, SignalSubscriptionScope::AllNodes},
    },
};
use serial_test::serial;

#[test]
#[serial]
fn connectivty() {
    let mut sim = Sim::new(());

    let emit = sim.xnode_simple("emitter", EmitSignal::<1>(Cell::new(3)));
    let emit_alt = sim.xnode_simple("emitter-alt", EmitSignal::<2>(Cell::new(3)));
    let expect = sim.xnode_simple("expecter", ExpectNSignal::<1>(Cell::new(3)));

    emit.node()
        .subscribe_to_with(1, expect.cast::<dyn SignalCallback>(|v| v));

    emit_alt
        .node()
        .subscribe_to_with(1, expect.cast::<dyn SignalCallback>(|v| v));

    let _ = sim.build().run().assert_no_err();
}

/// Needs to subscribe externall
struct ExpectNSignal<const SIGNAL: usize>(Cell<i32>);
impl<const SIGNAL: usize> Handler for ExpectNSignal<SIGNAL> {
    fn at_sim_end(&mut self, _: ProcessingCtx) -> Result<(), Error> {
        assert_eq!(self.0.get(), 0, "expected {} more messages", self.0.get());
        Ok(())
    }
}

impl<const SIGNAL: usize> SignalCallback for ExpectNSignal<SIGNAL> {
    fn on_signal(&self, _: ProcessingCtx, signal: des::node::signal::Signal) {
        if signal.code == SIGNAL {
            println!("received signal");
            self.0.set(self.0.get() - 1);
        }
    }
}

struct EmitSignal<const SIGNAL: usize>(Cell<i32>);
impl<const SIGNAL: usize> Handler for EmitSignal<SIGNAL> {
    fn at_sim_start(&mut self, _: ProcessingCtx) {
        assert!(self.0.get() > 0);
        schedule_in(Message::default(), Duration::from_secs(1));
    }

    fn receive(&self, ctx: ProcessingCtx, _: Message) -> Result<(), Error> {
        ctx.signal().emit(SIGNAL, Body::empty());
        self.0.set(self.0.get() - 1);
        if self.0.get() > 0 {
            schedule_in(Message::default(), Duration::from_secs(1));
        }
        Ok(())
    }
}

#[test]
#[serial]
fn dispatched_signals_are_not_cancelled() -> Result<(), Failure> {
    let mut sim = Sim::new(());

    let emit = sim.xnode_simple("emitter", EmitSignal::<1>(Cell::new(3)));
    let expect = sim.xnode_simple("expecter", ExpectNSignal::<1>(Cell::new(1)));

    emit.node()
        .subscribe_to_with(1, expect.cast::<dyn SignalCallback>(|v| v));

    let mut rt = sim.build();
    rt.start()?;
    rt.dispatch_n_events(1)?;

    emit.node()
        .unsubscribe_from_with(1, &expect.cast::<dyn SignalCallback>(|v| v));

    rt.dispatch_all()?;
    let _ = rt.finish().assert_no_err();

    Ok(())
}

#[test]
#[serial]
fn multiple_sources() {
    let mut sim = Sim::new(());

    let emit = sim.xnode_simple("emitter", EmitSignal::<1>(Cell::new(3)));
    let emit_alt = sim.xnode_simple("emitter-alt", EmitSignal::<1>(Cell::new(3)));
    let expect = sim.xnode_simple("expecter", ExpectNSignal::<1>(Cell::new(6)));

    emit.node()
        .subscribe_to_with(1, expect.cast::<dyn SignalCallback>(|v| v));

    emit_alt
        .node()
        .subscribe_to_with(1, expect.cast::<dyn SignalCallback>(|v| v));

    let _ = sim.build().run().assert_no_err();
}

#[test]
#[serial]
fn subscription_all() {
    let mut sim = Sim::new(());

    sim.xnode_simple("emitter", EmitSignal::<1>(Cell::new(3)));
    sim.xnode_simple("emitter-alt", EmitSignal::<1>(Cell::new(5)));
    sim.xnode_simple("expecter", ExpectNSignalFromSubscription::<1>(Cell::new(8)));

    let _ = sim.build().run().assert_no_err();
}

/// Needs to subscribe externall
struct ExpectNSignalFromSubscription<const SIGNAL: usize>(Cell<i32>);
impl<const SIGNAL: usize> Handler for ExpectNSignalFromSubscription<SIGNAL> {
    fn at_sim_start(&mut self, _: ProcessingCtx) {
        current().subscription::<Self>(SIGNAL, AllNodes);
    }
    fn at_sim_end(&mut self, _: ProcessingCtx) -> Result<(), Error> {
        assert_eq!(self.0.get(), 0, "expected {} more messages", self.0.get());
        Ok(())
    }
}

impl<const SIGNAL: usize> SignalCallback for ExpectNSignalFromSubscription<SIGNAL> {
    fn on_signal(&self, _: ProcessingCtx, signal: des::node::signal::Signal) {
        if signal.code == SIGNAL {
            println!("received signal");
            self.0.set(self.0.get() - 1);
        }
    }
}

#[test]
#[serial]
fn signal_unsubscribe() -> Result<(), Failure> {
    const SIGNAL: usize = 32;

    let mut sim = Sim::new(());
    sim.xnode_simple(
        "parent",
        ExpectNSignalThenUnsubscribe::<SIGNAL>(Cell::new(10)),
    );
    sim.xnode_simple("parent.child", EmitSignal::<SIGNAL>(Cell::new(3)));
    sim.xnode_simple(
        "parent.child.grandchild",
        EmitSignal::<SIGNAL>(Cell::new(17)),
    );

    sim.xnode_simple("parent.observer-child", Observer);

    sim.seeded(123).build().run().into_result().map(|_| ())
}

struct Observer;

impl Handler for Observer {
    fn at_sim_start(&mut self, _: ProcessingCtx) {
        schedule_at(Message::default().with_id(1), 1.0.into());
        schedule_at(Message::default().with_id(2), 10.0.into());
    }

    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
        match msg.id {
            1 => assert!(ctx.signal().has_subscribers(32)),
            2 => assert!(!ctx.signal().has_subscribers(32)),
            _ => unreachable!(),
        }
        Ok(())
    }
}

struct ExpectNSignalThenUnsubscribe<const SIGNAL: usize>(Cell<i32>);
impl<const SIGNAL: usize> Handler for ExpectNSignalThenUnsubscribe<SIGNAL> {
    fn at_sim_start(&mut self, _stage: ProcessingCtx) {
        current().subscription::<Self>(SIGNAL, AllNodes);
    }

    fn at_sim_end(&mut self, _: ProcessingCtx) -> Result<(), Error> {
        assert_eq!(self.0.get(), 0, "expected {} more messages", self.0.get());
        Ok(())
    }
}

impl<const SIGNAL: usize> SignalCallback for ExpectNSignalThenUnsubscribe<SIGNAL> {
    fn on_signal(&self, _: ProcessingCtx, signal: des::node::signal::Signal) {
        if signal.code == SIGNAL {
            self.0.set(self.0.get() - 1);
            if self.0.get() == 0 {
                println!("Unsubscribe now");
                current().discard_subscription::<Self>(SIGNAL);
            }
        }
    }
}
