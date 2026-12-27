// //! Small end-to-end test of the node-level tokio features: lazy runtime, spawn, ambient
// //! spawn in dispatch, cross-node deferral, wake from a sync handler, teardown.
// use des::{
//     node::{Me, Node},
//     object,
// };
// use std::sync::{Arc, Mutex};
// use tokio::sync::mpsc;
//
// type Log = Arc<Mutex<Vec<String>>>;
// fn say(l: &Log, s: impl Into<String>) {
//     l.lock().unwrap().push(s.into())
// }
//
// struct Echo {
//     me: Me<Self>,
//     log: Log,
//     rx: Mutex<Option<mpsc::UnboundedReceiver<u32>>>,
// }
// object!(Echo { me }; {
//     fn at_sim_start(&self) {
//         let mut rx = self.rx.lock().unwrap().take().unwrap();
//         let log = self.log.clone();
//         // ambient spawn inside the hook lands on this node's runtime
//         tokio::spawn(async move {
//             while let Some(v) = rx.recv().await { say(&log, format!("echo {v}")); }
//             say(&log, "echo closed");
//         });
//     }
// });
//
// #[test]
// fn node_level_tokio_smoke() {
//     let log: Log = Arc::default();
//     let (tx, rx) = mpsc::unbounded_channel();
//     let a = Node::new("a".into());
//     let b = Node::new("b".into());
//     a.add(Echo {
//         me: Me::new(),
//         log: log.clone(),
//         rx: Mutex::new(Some(rx)),
//     });
//
//     // 1. nothing runs before the node is started; start runs the hook's task
//     a.sim_start();
//     b.sim_start();
//
//     // 2. a sync handler on `a` sends; the woken task runs when the dispatch ends
//     a.execute(|| {
//         tx.send(1).unwrap();
//         say(&log, "handler");
//     });
//
//     // 3. a task on `b` calls into `a` (cross-node): a's drain is deferred until b's task ends
//     let (a2, tx2, l2) = (a.clone(), tx.clone(), log.clone());
//     b.spawn(async move {
//         a2.execute(|| tx2.send(2).unwrap());
//         say(&l2, "b done");
//     })
//     .unwrap();
//     b.drain();
//
//     // 4. teardown: dropping the sender wakes the receiver; sim_end's final drain lets the
//     //    task finish before the runtime is torn down
//     drop(tx);
//     a.sim_end();
//     b.sim_end();
//     assert!(matches!(a.spawn(async {}), Err(RuntimeClosed)));
//
//     assert_eq!(
//         *log.lock().unwrap(),
//         ["handler", "echo 1", "b done", "echo 2", "echo closed"]
//     );
// }
