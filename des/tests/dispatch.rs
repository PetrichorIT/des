use std::cell::Cell;

use des::{
    Sim,
    node::{Object, current},
};

use serial_test::serial;

#[test]
#[serial]
fn dispatch_custom_fn_in_related_handler() {
    let mut sim = Sim::new();

    let _ = sim
        .node("a")
        .attach(CalledHandler(Cell::new(false)))
        .attach(CallingHandler)
        .finish();

    let _ = sim.max_itr(100).build().run().assert_no_err();
}

struct CalledHandler(Cell<bool>);
unsafe impl Sync for CalledHandler {}
impl Object for CalledHandler {
    fn at_sim_end(&self) {
        assert!(self.0.get(), "failed to set CalledHandler");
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
        current().dispatch::<CalledHandler>(|c| c.do_set_bool());
    }
}

#[test]
#[serial]
fn multi_dispatch() {
    let mut sim = Sim::new();

    let _ = sim
        .node("a")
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
    let mut sim = Sim::new();

    let _ = sim
        .node("a")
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
            .do_set_bool()
    }
}

#[test]
#[serial]
fn multi_dispatch_direct() {
    let mut sim = Sim::new();

    let _ = sim
        .node("a")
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
            .for_each(|h| h.do_set_bool());
    }
}

#[test]
#[serial]
fn stacked_in_stacked() {
    let mut sim = Sim::new();

    let _ = sim
        .node("a")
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
            self.do_something();
        }
    }
}

impl Stacked {
    fn do_something(&self) {
        if let Some(next) = self.1.as_ref() {
            current()
                .get_first_by::<Stacked>(|v| v.0 == *next)
                .unwrap()
                .do_something()
        } else {
            current()
                .get_unique::<CalledHandler>()
                .unwrap()
                .do_set_bool();
        }
    }
}
