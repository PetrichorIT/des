use std::cell::Cell;

use des::{
    Sim,
    message::Message,
    node::{Handler, schedule_at},
};

use serial_test::serial;

#[test]
#[serial]
fn dispatch_custom_fn_in_related_handler() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("callee", CalledHandler(Cell::new(false)).into())
        .attach("caller", CallingHandler.into())
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct CalledHandler(Cell<bool>);
impl Handler for CalledHandler {
    fn at_sim_end(&mut self, _: des::prelude::ProcessingCtx) -> Result<(), des::Error> {
        assert!(self.0.get(), "failed");
        Ok(())
    }
}

impl CalledHandler {
    fn do_set_bool(&self) {
        self.0.set(true);
    }
}

struct CallingHandler;
impl Handler for CallingHandler {
    fn at_sim_start(&mut self, _: des::prelude::ProcessingCtx) {
        schedule_at(Message::default(), 1.0.into());
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        ctx.dispatch::<CalledHandler>("callee", |c, _| c.do_set_bool());
        Ok(())
    }
}

#[test]
#[serial]
fn multi_dispatch() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("callee-a", CalledHandler(Cell::new(false)).into())
        .attach("callee-b", CalledHandler(Cell::new(false)).into())
        .attach("caller", MultiCallingHandler.into())
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct MultiCallingHandler;
impl Handler for MultiCallingHandler {
    fn at_sim_start(&mut self, _: des::prelude::ProcessingCtx) {
        schedule_at(Message::default(), 1.0.into());
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        ctx.dispatch::<CalledHandler>("callee-a", |c, _| c.do_set_bool());
        ctx.dispatch::<CalledHandler>("callee-b", |c, _| c.do_set_bool());
        Ok(())
    }
}

//
// # Direct calls
//

#[test]
#[serial]
fn dispatch_direct() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("callee", CalledHandler(Cell::new(false)).into())
        .attach("caller", CallingHandlerDirect.into())
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct CallingHandlerDirect;
impl Handler for CallingHandlerDirect {
    fn at_sim_start(&mut self, _: des::prelude::ProcessingCtx) {
        schedule_at(Message::default(), 1.0.into());
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        ctx.get_object::<CalledHandler>()
            .unwrap()
            .execute(|h, _| h.do_set_bool());
        Ok(())
    }
}

#[test]
#[serial]
fn multi_dispatch_direct() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("callee-a", CalledHandler(Cell::new(false)).into())
        .attach("callee-b", CalledHandler(Cell::new(false)).into())
        .attach("caller", MultiCallingHandlerDirect.into())
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct MultiCallingHandlerDirect;
impl Handler for MultiCallingHandlerDirect {
    fn at_sim_start(&mut self, _: des::prelude::ProcessingCtx) {
        schedule_at(Message::default(), 1.0.into());
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        ctx.get_objects::<CalledHandler>()
            .iter()
            .for_each(|h| h.execute(|h, _| h.do_set_bool()));
        Ok(())
    }
}

#[test]
#[serial]
fn stacked_in_stacked() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("callee", CalledHandler(Cell::new(false)).into())
        .attach("init", Stacked(Some("first")).into())
        .attach("first", Stacked(Some("second")).into())
        .attach("second", Stacked(None).into())
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct Stacked(Option<&'static str>);
impl Handler for Stacked {
    fn at_sim_start(&mut self, _: des::prelude::ProcessingCtx) {
        if self.0 == Some("first") {
            schedule_at(Message::default(), 1.0.into());
        }
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, msg: Message) -> Result<(), des::Error> {
        if let Some(next) = self.0.as_ref() {
            ctx.get_handler(*next)
                .unwrap()
                .execute(|v| v, |h, ctx| h.receive(ctx, msg))
        } else {
            ctx.get_object::<CalledHandler>()
                .unwrap()
                .execute(|h, _| h.do_set_bool());
            Ok(())
        }
    }
}

//
// # Self Ptr
//

#[test]
#[serial]
fn self_ptr_if_self_active() {
    let mut sim = Sim::new(());

    let _ = sim.xnode_simple("a", FindSelfPtrViaShared(123));
    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct FindSelfPtrViaShared(usize);

impl Handler for FindSelfPtrViaShared {
    fn at_sim_start(&mut self, ctx: des::prelude::ProcessingCtx) {
        ctx.dispatch_message("", Message::default());
    }

    fn receive(&self, _: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        let ptr = self.as_ptr();
        assert_eq!(ptr.0, self.0);
        Ok(())
    }
}

#[test]
#[serial]
fn self_ptr_if_node_active() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach("other", FindSelfPtrOtherActive(456).into())
        .attach("init", FindSelfPtrOtherActiveInitiator.into())
        .finish();
    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct FindSelfPtrOtherActiveInitiator;
impl Handler for FindSelfPtrOtherActiveInitiator {
    fn at_sim_start(&mut self, ctx: des::prelude::ProcessingCtx) {
        ctx.dispatch_message("init", Message::default());
    }

    fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
        ctx.get_object::<FindSelfPtrOtherActive>().unwrap().find();
        Ok(())
    }
}

struct FindSelfPtrOtherActive(usize);

impl Handler for FindSelfPtrOtherActive {}
impl FindSelfPtrOtherActive {
    fn find(&self) {
        let ptr = self.as_ptr();
        assert_eq!(ptr.0, self.0);
    }
}
