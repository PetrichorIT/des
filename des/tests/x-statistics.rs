use std::fs::File;

use des::{
    Error, Failure, Sim,
    node::{Handler, ProcessingCtx, current},
    prelude::Message,
    runtime::handlers::AsyncHandler,
    statistics::time_series::TimeSeries,
};
use serde_norway::Value;
use serial_test::serial;

struct StatisticsAsField;

impl Handler for StatisticsAsField {
    fn receive(&self, _: ProcessingCtx, msg: des::prelude::Message) -> Result<(), Error> {
        current()
            .prop::<TimeSeries<f64>>("id")
            .unwrap()
            .or_default()
            .update(|s| s.record(msg.id as f64));
        Ok(())
    }
}

#[test]
#[serial]
fn statistics_object_from_non_node_ctx() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    let bob = sim.xnode_simple("bob", StatisticsAsField);
    let handler = bob.as_handler();

    let mut builder = sim.seeded(123).build();
    builder.schedule_message_to(Message::default().with_id(1), handler.clone(), 1.0.into());
    builder.schedule_message_to(Message::default().with_id(2), handler.clone(), 2.0.into());
    builder.schedule_message_to(Message::default().with_id(3), handler.clone(), 3.0.into());
    builder.schedule_message_to(Message::default().with_id(2), handler.clone(), 4.0.into());
    builder.schedule_message_to(Message::default().with_id(1), handler.clone(), 5.0.into());

    let _ = builder.run().assert_no_err();
    let col = handler
        .node()
        .prop::<TimeSeries<f64>>("id")
        .unwrap()
        .get()
        .unwrap();
    assert_eq!(
        col.values,
        [
            (1.0.into(), 1.0),
            (2.0.into(), 2.0),
            (3.0.into(), 3.0),
            (4.0.into(), 2.0),
            (5.0.into(), 1.0)
        ]
    );

    Ok(())
}

#[test]
#[serial]
fn statistics_report_generated() -> Result<(), Failure> {
    let mut sim = Sim::new(());
    sim.xnode_simple(
        "bob",
        AsyncHandler::once(|_| async move {
            current()
                .prop::<TimeSeries<f64>>("series")
                .unwrap()
                .or_default()
                .update(|r| r.record(2.0));

            current()
                .prop::<f64>("scalar")
                .unwrap()
                .make_statistic()
                .set(42.0);
        }),
    );

    sim.set_output_dir("tests/output".into());

    let _ = sim.seeded(123).build().run().assert_no_err();

    let stats =
        serde_norway::from_reader::<_, Value>(File::open("tests/output/bob.statistics.yml")?)
            .unwrap();
    let stats = stats.as_mapping().unwrap();

    assert_eq!(
        stats["series"].as_mapping().unwrap().iter().next(),
        Some((&0.0.into(), &2.0.into()))
    );
    assert_eq!(stats["scalar"].as_f64().unwrap(), 42.0);

    Ok(())
}
