use std::cell::Cell;

use des::{
    Sim,
    message::Message,
    node::{Object, current, schedule_at},
};

use serial_test::serial;

#[test]
#[serial]
fn dispatch_custom_fn_in_related_handler() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach(CalledHandler(Cell::new(false)))
        .attach(CallingHandler)
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct CalledHandler(Cell<bool>);
unsafe impl Sync for CalledHandler {}
impl Object for CalledHandler {
    fn at_sim_end(&self) -> Result<(), des::Error> {
        assert!(self.0.get(), "failed to set CalledHandler");
        Ok(())
    }
}

impl CalledHandler {
    fn do_set_bool(&self) {
        self.0.set(true);
    }
}

struct CallingHandler;
impl Object for CallingHandler {
    fn at_sim_start(&self) {
        schedule_at(Message::default(), 1.0.into());
    }

    fn receive_from(&self, _: Message) {
        current().dispatch::<CalledHandler>(|c| c.do_set_bool());
    }
}

#[test]
#[serial]
fn multi_dispatch() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach(CalledHandler(Cell::new(false)))
        .attach(CalledHandler(Cell::new(false)))
        .attach(MultiCallingHandler)
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct MultiCallingHandler;

impl Object for MultiCallingHandler {
    fn at_sim_start(&self) {
        current()
            .get_all::<CalledHandler>()
            .iter()
            .for_each(|c| c.dispatch(|c| c.do_set_bool()));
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
        .attach(CalledHandler(Cell::new(false)))
        .attach(CallingHandlerDirect)
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct CallingHandlerDirect;
impl Object for CallingHandlerDirect {
    fn at_sim_start(&self) {
        current()
            .get_unique::<CalledHandler>()
            .unwrap()
            .execute(|h| h.do_set_bool())
    }
}

#[test]
#[serial]
fn multi_dispatch_direct() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach(CalledHandler(Cell::new(false)))
        .attach(CalledHandler(Cell::new(false)))
        .attach(MultiCallingHandlerDirect)
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct MultiCallingHandlerDirect;
impl Object for MultiCallingHandlerDirect {
    fn at_sim_start(&self) {
        current()
            .get_all::<CalledHandler>()
            .iter()
            .for_each(|h| h.execute(|h| h.do_set_bool()));
    }
}

#[test]
#[serial]
fn stacked_in_stacked() {
    let mut sim = Sim::new(());

    let _ = sim
        .xnode("a")
        .attach(CalledHandler(Cell::new(false)))
        .attach(Stacked("first", Some("second")))
        .attach(Stacked("second", Some("third")))
        .attach(Stacked("third", None))
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct Stacked(&'static str, Option<&'static str>);
impl Object for Stacked {
    fn at_sim_start(&self) {
        if self.0 == "first" {
            schedule_at(Message::default(), 1.0.into());
        }
    }

    fn receive_from(&self, msg: Message) {
        if let Some(next) = self.1.as_ref() {
            current()
                .get_first_by::<Stacked>(|v| v.0 == *next)
                .unwrap()
                .execute(|h| h.receive_from(msg))
        } else {
            current()
                .get_unique::<CalledHandler>()
                .unwrap()
                .execute(|h| h.do_set_bool());
        }
    }
}

//
// # Self Ptr
//
//
// #[test]
// #[serial]
// fn self_ptr_if_self_active() {
//     let mut sim = Sim::new(());
//
//     let _ = sim.xnode_simple("a", FindSelfPtrViaShared(123));
//     let _ = sim.max_itr(100).build().run().assert_no_err();
// }
//
// struct FindSelfPtrViaShared(usize);
//
// impl Object for FindSelfPtrViaShared {
//     fn at_sim_start(&mut self, ctx: des::prelude::ProcessingCtx) {
//         ctx.dispatch_message("", Message::default());
//     }
//
//     fn receive(&self, _: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
//         let ptr = self.as_ptr();
//         assert_eq!(ptr.0, self.0);
//         Ok(())
//     }
// }
//
// #[test]
// #[serial]
// fn self_ptr_if_node_active() {
//     let mut sim = Sim::new(());
//
//     let _ = sim
//         .xnode("a")
//         .attach("other", FindSelfPtrOtherActive(456).into())
//         .attach("init", FindSelfPtrOtherActiveInitiator.into())
//         .finish();
//     let _ = sim.max_itr(100).build().run().assert_no_err();
// }
//
// struct FindSelfPtrOtherActiveInitiator;
// impl Handler for FindSelfPtrOtherActiveInitiator {
//     fn at_sim_start(&mut self, ctx: des::prelude::ProcessingCtx) {
//         ctx.dispatch_message("init", Message::default());
//     }
//
//     fn receive(&self, ctx: des::prelude::ProcessingCtx, _: Message) -> Result<(), des::Error> {
//         ctx.get_object::<FindSelfPtrOtherActive>().unwrap().find();
//         Ok(())
//     }
// }
//
// struct FindSelfPtrOtherActive(usize);
//
// impl Handler for FindSelfPtrOtherActive {}
// impl FindSelfPtrOtherActive {
//     fn find(&self) {
//         let ptr = self.as_ptr();
//         assert_eq!(ptr.0, self.0);
//     }
// }
