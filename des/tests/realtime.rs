use std::{thread, time::Duration};

use des::{Sim, world::RealTimeScheduler};
use des_cqueue::CQueue;

#[test]
fn time_base_co_simulation_thread() {
    let sim = Sim::new();

    let rt = sim.build_with(RealTimeScheduler::new(CQueue::new(
        1024,
        Duration::from_secs_f64(0.0025),
    )));

    let inj = rt.sched_injector().unwrap();
    thread::spawn(move || {
        println!("sleep staert");
        thread::sleep(Duration::from_secs(1));
        println!("sleep end");
        drop(inj);
    });

    let _ = rt.run().assert_no_err();
}
