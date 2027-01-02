use std::{
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::Duration,
};

use des::{SimBuilder, runtime::SimOptions, world::RealTimeScheduler};
use des_cqueue::CQueue;

#[test]
fn scheduler_waits_for_all_injectors_to_finish() {
    let sim = SimBuilder::new(SimOptions::default().scheduler(RealTimeScheduler::new(
        CQueue::new(1024, Duration::from_secs_f64(0.0025)),
    )));

    let dropped = Arc::new(AtomicBool::new(false));
    let d = dropped.clone();

    let inj = sim.sched_injector().unwrap();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(1));
        d.store(true, std::sync::atomic::Ordering::Release);
        drop(inj);
    });

    let _ = sim.build().run().assert_no_err();
    assert!(
        dropped.load(std::sync::atomic::Ordering::Acquire),
        "simulaation finished before injector was dropped"
    )
}
