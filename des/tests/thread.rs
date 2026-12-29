use std::{sync::Arc, thread};

use des::{Sim, world::World};

#[test]
fn world_enter_in_scope() {
    let sim = Sim::new();
    let c0 = World::current();
    assert!(c0.is_public());

    thread::scope(|s| {
        s.spawn(|| {
            assert!(World::try_current_no_fallback().is_none());

            sim.world().enter(|| {
                let c1 = World::current();
                assert!(Arc::ptr_eq(&c0, &c1))
            })
        });
    })
}
