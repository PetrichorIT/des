// use std::any::Any;
//
// use serde_norway::Value;
//
// use crate::node::members::{PropType, yaml};
//
// fn int(n: i64) -> Value {
//     yaml::to_value(&n).unwrap()
// }
//
// fn text(s: &str) -> Value {
//     yaml::string(s)
// }
//
// fn value_of(b: &Box<dyn PropType>) -> Value {
//     (&**b).as_value()
// }
//
// fn is_value(b: &Box<dyn PropType>, expected: &Value) -> bool {
//     (&**b as &dyn Any).downcast_ref::<Value>() == Some(expected)
// }
//
// fn boxed<T: PropType>(v: T) -> Box<dyn PropType> {
//     Box::new(v)
// }
//
// fn assert_send_sync<T: Send + Sync>() {}
//
// mod observers {
//     use crate::node::members::{Connection, Prop};
//
//     use super::*;
//     use std::sync::{Arc, Mutex, atomic::AtomicUsize};
//
//     type Log = Arc<Mutex<Vec<String>>>;
//
//     fn log() -> Log {
//         Arc::new(Mutex::new(Vec::new()))
//     }
//     fn lines(l: &Log) -> Vec<String> {
//         l.lock().unwrap().clone()
//     }
//
//     fn logging(p: &Prop<i64>, l: &Log) -> Connection {
//         let l = l.clone();
//         p.observe(move |o, n| l.lock().unwrap().push(format!("{o}->{n}")))
//     }
//
//     #[test]
//     fn set_notifies_with_old_and_new() {
//         let (p, l) = (Prop::new(1), log());
//         let _c = logging(&p, &l);
//         p.set(2).unwrap();
//         p.set(2).unwrap(); // fires on every assignment, not only on a change
//         p.set(5).unwrap();
//         assert_eq!(lines(&l), ["1->2", "2->2", "2->5"]);
//     }
//
//     #[test]
//     fn set_fail_does_not_notify() {
//         let l = log();
//         let p = Prop::construct_only(5).validated(validation::is_positive);
//         let _c = logging(&p, &l);
//         assert!(p.set(-50).is_err()); // invalid
//         p.set(6).unwrap();
//         p.freeze();
//         assert!(p.set(7).is_err()); // frozen
//         assert_eq!(lines(&l), ["5->6"]);
//     }
//
//     #[test]
//     fn check_never_notifies_and_assign_does() {
//         let (p, l) = (Prop::new(1), log());
//         let _c = logging(&p, &l);
//         p.check(&int(9)).unwrap();
//         assert!(lines(&l).is_empty());
//         p.assign((int(9))).unwrap();
//         assert_eq!(lines(&l), ["1->9"]);
//     }
//
//     #[test]
//     fn update_notifies_with_old_and_new() {
//         let (p, l) = (Prop::new(1), log());
//         let _c = logging(&p, &l);
//         p.update(|v| *v += 10).unwrap();
//         assert_eq!(lines(&l), ["1->11"]);
//     }
//
//     #[test]
//     fn dropped_sink_detaches_automatically() {
//         let (p, l) = (Prop::new(1), log());
//         let c = logging(&p, &l);
//         assert_eq!(p.observer_count(), 1);
//         p.set(2).unwrap();
//         drop(c);
//         assert_eq!(p.observer_count(), 0);
//         p.set(3).unwrap();
//         assert_eq!(lines(&l), ["1->2"]);
//     }
//
//     #[test]
//     fn observe_value_receives_transformed_values() {
//         let (p, l) = (Prop::new(Latency { micros: 5 }), log());
//         let _c = {
//             let l = l.clone();
//             p.observe_value(move |o, n| {
//                 l.lock()
//                     .unwrap()
//                     .push(format!("{}>{}", yaml::to_string(o), yaml::to_string(n)))
//             })
//         };
//         p.set(Latency { micros: 9 }).unwrap();
//         assert_eq!(lines(&l), ["5us>9us"]);
//     }
//
//     #[test]
//     fn observe_value_transform_is_lazy_and_cached() {
//         static CALLS: AtomicUsize = AtomicUsize::new(0);
//
//         #[derive(Clone)]
//         struct Counted(u8);
//         impl PropType for Counted {
//             fn as_value(&self) -> Value {
//                 CALLS.fetch_add(1, Ordering::SeqCst);
//                 yaml::to_value(&self.0).unwrap()
//             }
//         }
//
//         // 1. No observers
//         let p = Prop::new(Counted(0));
//         p.set(Counted(1)).unwrap();
//         assert_eq!(CALLS.load(Ordering::SeqCst), 0, "nobody observes");
//
//         // 2. Only real value observers
//         let _t = p.observe(|_, _| {});
//         p.set(Counted(2)).unwrap();
//         assert_eq!(
//             CALLS.load(Ordering::SeqCst),
//             0,
//             "a typed observer needs no conversion"
//         );
//
//         // 3. Value observers
//         let _v1 = p.observe_value(|_, _| {});
//         let _v2 = p.observe_value(|_, _| {});
//         p.set(Counted(3)).unwrap();
//         assert_eq!(
//             CALLS.load(Ordering::SeqCst),
//             2,
//             "old and new, once, shared by both value observers"
//         );
//     }
//
//     #[test]
//     fn observers_run_after_the_lock_is_released() {
//         // Reentrant
//         let p = Arc::new(Prop::new(1u16));
//         let l = log();
//         let _c = {
//             let (p2, l) = (p.clone(), l.clone());
//             // reading the property inside the sink would deadlock if the lock were still held
//             p.observe(move |_, n| {
//                 l.lock()
//                     .unwrap()
//                     .push(format!("saw {n}, reads {}", p2.get()))
//             })
//         };
//         p.set(7).unwrap();
//         p.update(|v| *v = 8).unwrap();
//         assert_eq!(lines(&l), ["saw 7, reads 7", "saw 8, reads 8"]);
//     }
//
//     #[test]
//     fn observers_can_set_in_callback() {
//         let p = Arc::new(Prop::new(1u16));
//         let l = log();
//         let _c = {
//             let (p2, l) = (p.clone(), l.clone());
//             p.observe(move |_, n| {
//                 l.lock().unwrap().push(format!("saw {n}"));
//                 if *n > 100 {
//                     p2.set(100).unwrap(); // clamp: the nested notification is delivered depth-first
//                 }
//             })
//         };
//         p.set(500).unwrap();
//         assert_eq!(lines(&l), ["saw 500", "saw 100"]);
//         assert_eq!(p.get(), 100);
//     }
//
//     #[test]
//     fn clear_observers() {
//         let (p, l) = (Prop::new(1), log());
//         let c1 = logging(&p, &l);
//         let c2 = logging(&p, &l);
//         assert_eq!(p.observer_count(), 2);
//
//         p.clear_observers();
//         assert_eq!(p.observer_count(), 0);
//         p.set(2).unwrap();
//         assert!(lines(&l).is_empty());
//         drop((c1, c2)); // dropping a connection whose sink is already gone is harmless
//     }
// }
