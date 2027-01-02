use std::sync::{Arc, OnceLock};

use crate::{
    node::{Bundle, Me, Node, Object, Ptr, Registrar, WeakPtr},
    world::World,
};
use serial_test::serial;

trait Routing: Send + Sync {
    fn hops(&self) -> u8;
}

struct Mac {
    me: Me<Mac>,
    routing: OnceLock<Ptr<dyn Routing>>,
}

impl Mac {
    fn new() -> Self {
        Mac {
            me: Me::new(),
            routing: OnceLock::new(),
        }
    }
}

impl Object for Mac {
    fn me(&self) -> Option<&Me<Self>> {
        Some(&self.me)
    }
}

struct Router {
    mac: WeakPtr<Mac>,
}

impl Routing for Router {
    fn hops(&self) -> u8 {
        3
    }
}

impl Object for Router {
    fn views(registrar: &mut Registrar<Self>) {
        registrar.view::<dyn Routing>(|router| router);
    }
}

/// A MAC and a router that point at each other.
fn wired() -> (Bundle, Ptr<Mac>, Ptr<Router>) {
    let mut bundle = Bundle::new();
    let mac = bundle.add(Mac::new());
    let router = bundle.add(Router {
        mac: mac.downgrade(),
    });
    let routing = router.cast::<dyn Routing>().expect("cast before attach");
    assert!(mac.routing.set(routing).is_ok());
    (bundle, mac, router)
}

#[test]
#[serial]
fn objects_reach_each_other_before_attach() {
    let (_bundle, mac, router) = wired();

    assert_eq!(mac.routing.get().expect("wired").hops(), 3);
    assert!(router.mac.upgrade().expect("alive").ptr_eq(&mac));
    assert!(!mac.ptr_eq(&router));
    assert!(!mac.me.is_initialized());
}

#[test]
#[serial]
fn attach_binds_all_pointers_to_the_node() {
    let world = World::headless();
    let node = Node::unnamed(&world);
    let (bundle, mac, router) = wired();

    node.attach_bundle(bundle);

    assert_eq!(node.member_count(), 2);
    assert!(Arc::ptr_eq(&mac.node(), &node));
    assert!(Arc::ptr_eq(&router.node(), &node));
    assert!(Arc::ptr_eq(
        &mac.routing.get().expect("wired").node(),
        &node
    ));
    assert!(Arc::ptr_eq(&mac.me.node(), &node));
    assert!(mac.me.uid() == Some(router.mac.uid()));
    let routing = node.get_unique::<dyn Routing>().expect("one router");
    assert!(routing.ptr_eq(&router));
}

#[test]
#[serial]
fn bundle_objects_follow_existing_ones_in_add_order() {
    let world = World::headless();
    let node = Node::unnamed(&world);
    let first = node.add(Mac::new());

    let mut bundle = Bundle::new();
    let second = bundle.add(Mac::new());
    let third = bundle.add(Mac::new());
    node.attach_bundle(bundle);

    assert_eq!(
        (first.instance(), second.instance(), third.instance()),
        (0, 1, 2)
    );
}

#[test]
#[serial]
#[should_panic(expected = "not attached")]
fn node_panics_before_attach() {
    let (_bundle, mac, _router) = wired();
    let _ = mac.node();
}

#[test]
#[serial]
fn dropping_an_unattached_bundle_frees_the_objects() {
    let (bundle, mac, router) = wired();
    let probe = mac.downgrade();

    drop((bundle, mac, router));

    assert!(probe.upgrade().is_none());
}
