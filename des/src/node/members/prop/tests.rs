use serde::{Deserialize, Deserializer, Serializer};

use super::*;

fn int(n: i64) -> Value {
    yaml::to_value(&n).unwrap()
}

fn text(s: &str) -> Value {
    yaml::string(s)
}

fn value_of(b: &Box<dyn PropType>) -> Value {
    (&**b).as_value()
}

fn is_value(b: &Box<dyn PropType>, expected: &Value) -> bool {
    (&**b as &dyn Any).downcast_ref::<Value>() == Some(expected)
}

fn boxed<T: PropType>(v: T) -> Box<dyn PropType> {
    Box::new(v)
}

fn assert_send_sync<T: Send + Sync>() {}

/// Not serde-capable: a hand-written `PropType` with its own `transform`.
#[derive(Clone, Debug, PartialEq)]
struct Latency {
    micros: u64,
}
impl PropType for Latency {
    fn as_value(&self) -> Value {
        yaml::string(format!("{}us", self.micros))
    }
    fn transform(v: Box<dyn PropType>) -> Result<Box<Self>, Box<dyn PropType>> {
        from_value_with(v, |val| {
            if let Some(n) = val.as_u64() {
                return Some(Latency { micros: n });
            }
            val.as_str()?
                .strip_suffix("us")?
                .parse()
                .ok()
                .map(|micros| Latency { micros })
        })
    }
}

/// Not serde-capable, and does not override `transform`: keeps the default (always `Err`).
#[derive(Clone, Debug, PartialEq)]
struct Opaque(u8);
impl PropType for Opaque {
    fn as_value(&self) -> Value {
        yaml::to_value(&self.0).unwrap()
    }
}

/// Serde-capable, but refuses to serialize: exercises the placeholder in `as_value`.
#[derive(Clone, Debug, PartialEq)]
struct Unserializable;
impl Serialize for Unserializable {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("refusing to serialize"))
    }
}
impl<'de> Deserialize<'de> for Unserializable {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Err(serde::de::Error::custom("refusing to deserialize"))
    }
}

//
// # `trait PropType`
//

#[test]
fn prop_is_send_and_sync() {
    assert_send_sync::<Prop<u16>>();
    assert_send_sync::<Prop<Vec<String>>>();
    assert_send_sync::<Prop<Latency>>();
}

#[test]
fn new_holds_the_default() {
    let p = Prop::new(1500u16);
    assert_eq!(p.get(), 1500);
    assert!(!p.is_construct_only());
    assert!(!p.is_frozen());
}

#[test]
fn property_is_an_ordinary_prop() {
    let p = Prop::property(5u16);
    assert!(!p.is_construct_only());
    p.freeze();
    assert!(!p.is_frozen());
    p.set(6).unwrap();
    assert_eq!(p.get(), 6);
}

#[test]
fn set_replaces_the_value() {
    let p = Prop::new(1u16);
    p.set(2).unwrap();
    p.set(3).unwrap();
    assert_eq!(p.get(), 3);
}

#[test]
fn get_clones_and_with_borrows() {
    let p = Prop::new(vec![1u16, 2, 3]);
    let mut copy = p.get();
    copy.push(4);
    assert_eq!(
        p.get(),
        vec![1, 2, 3],
        "mutating the clone does not touch the prop"
    );
    assert_eq!(p.with(|v| v.len()), 3);
    assert_eq!(p.with(|v| v.iter().sum::<u16>()), 6);
}

#[test]
fn as_value_export_current_state() {
    let p = Prop::new(vec![1u16, 2]);
    assert_eq!(p.value(), yaml::parse("[1, 2]").unwrap());
    p.set(vec![9]).unwrap();
    assert_eq!(p.value(), yaml::parse("[9]").unwrap());
    assert_eq!(
        Prop::new(Latency { micros: 5 }).value(),
        text("5us"),
        "uses the type's own as_value"
    );
}

#[test]
fn debug_shows_value_and_flags() {
    let p = Prop::construct_only(5u16);
    let s = format!("{p:?}");
    assert!(s.contains("Prop") && s.contains('5'), "{s}");
    assert!(
        s.contains("frozen: false") && s.contains("construct_only: true"),
        "{s}"
    );
    p.freeze();
    assert!(format!("{p:?}").contains("frozen: true"));
}

#[test]
fn prop_setting() -> Result<(), PropError> {
    let prop = Prop::new("Hello".to_string());
    assert_eq!(prop.get(), "Hello");

    prop.set("Next".to_string())?;
    assert_eq!(prop.get(), "Next");

    Ok(())
}

mod prop_trait {
    use super::*;

    #[test]
    fn as_value_matches_what_serde_produces() {
        assert_eq!(7u16.as_value(), yaml::parse("7").unwrap());
        assert_eq!((-3i64).as_value(), yaml::parse("-3").unwrap());
        assert_eq!(true.as_value(), yaml::parse("true").unwrap());
        assert_eq!("hi".to_string().as_value(), Value::String("hi".to_string()));
        assert_eq!(vec![1u16, 2].as_value(), yaml::parse("[1, 2]").unwrap());
        assert_eq!(None::<u8>.as_value(), Value::Null);
        assert_eq!(Some(4u8).as_value(), yaml::parse("4").unwrap());
        assert_eq!(1.5f64.as_value(), yaml::parse("1.5").unwrap());
    }

    #[test]
    fn a_value_is_itself_a_prop_type() {
        let v = yaml::parse("{a: [1, 2], b: x}").unwrap();
        assert_eq!(v.as_value(), v);
    }

    #[test]
    fn as_value_returns_a_placeholder_when_serialization_fails() {
        let Value::String(s) = Unserializable.as_value() else {
            panic!("expected a placeholder string")
        };
        assert!(s.starts_with("<unserializable "), "{s}");
        assert!(s.contains("Unserializable"), "the type name is named: {s}");
        assert!(
            s.contains("refusing to serialize"),
            "the cause is kept: {s}"
        );
    }

    #[test]
    fn transform_only_accepts_a_value_box() {
        // a box holding the right *type* is not a Value: `transform` declines, `convert` handles it
        let back = u16::transform(Box::new(3u16)).err().expect("not a Value");
        assert_eq!((&*back as &dyn Any).downcast_ref::<u16>(), Some(&3));
        let back = u16::transform(Box::new("x".to_string()))
            .err()
            .expect("not a Value");
        assert_eq!(
            (&*back as &dyn Any)
                .downcast_ref::<String>()
                .map(String::as_str),
            Some("x")
        );
    }

    #[test]
    fn the_default_transform_always_declines() {
        let back = Opaque::transform(Box::new(Value::Number(3.into())))
            .err()
            .expect("default transform declines");
        assert!(is_value(&back, &Value::Number(3.into())));
        let back = Opaque::transform(Box::new(Opaque(4)))
            .err()
            .expect("even for its own type");
        assert_eq!(
            (&*back as &dyn Any).downcast_ref::<Opaque>(),
            Some(&Opaque(4))
        );
    }
}

//
// # `convert` / `from_value_with`
//

mod convert {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn the_same_type_passes_through_without_transform() {
        assert_eq!(*convert::<u16>(boxed(3u16)).ok().unwrap(), 3);
        // even where `transform` would decline everything
        assert_eq!(
            *convert::<Opaque>(boxed(Opaque(9))).ok().unwrap(),
            Opaque(9)
        );
        assert_eq!(
            *convert::<Value>(boxed(Value::String("v".into())))
                .ok()
                .unwrap(),
            Value::String("v".into())
        );
    }

    #[test]
    fn a_value_goes_through_transform() {
        assert_eq!(
            *convert::<u16>(boxed(Value::Number(8.into()))).ok().unwrap(),
            8
        );
        assert_eq!(
            *convert::<Latency>(boxed(Value::String("40us".into())))
                .ok()
                .unwrap(),
            Latency { micros: 40 }
        );
    }

    #[test]
    fn failures_return_the_original_box() {
        let back = convert::<u16>(boxed("x".to_string())).err().unwrap();
        assert_eq!(
            (&*back as &dyn Any)
                .downcast_ref::<String>()
                .map(String::as_str),
            Some("x")
        );
        let back = convert::<u16>(boxed(text("x"))).err().unwrap();
        assert!(is_value(&back, &text("x")));
        let back = convert::<Opaque>(boxed(int(1))).err().unwrap();
        assert!(is_value(&back, &int(1)));
        // a different non-Value type is not coerced
        let back = convert::<u16>(boxed(3u32)).err().unwrap();
        assert_eq!(value_of(&back), int(3));
    }

    #[test]
    fn from_value_with_builds_from_a_value() {
        let t = from_value_with(boxed(int(5)), |v| v.as_i64().map(|n| Opaque(n as u8)))
            .ok()
            .unwrap();
        assert_eq!(*t, Opaque(5));
    }

    #[test]
    fn from_value_with_gives_the_box_back_when_the_closure_declines() {
        let back = from_value_with::<Opaque>(boxed(int(5)), |_| None)
            .err()
            .unwrap();
        assert!(is_value(&back, &int(5)));
    }

    #[test]
    fn from_value_with_does_not_call_the_closure_for_a_non_value_box() {
        let called = Cell::new(false);
        let back = from_value_with::<Opaque>(boxed(5u8), |_| {
            called.set(true);
            Some(Opaque(0))
        })
        .err()
        .unwrap();
        assert!(!called.get());
        assert_eq!((&*back as &dyn Any).downcast_ref::<u8>(), Some(&5));
    }
}

mod freezing {
    use super::*;

    #[test]
    fn a_construct_only_prop_is_settable_until_frozen() {
        let p = Prop::construct_only(10u16);
        assert!(p.is_construct_only() && !p.is_frozen());
        p.set(11).unwrap();
        p.freeze();
        assert!(p.is_frozen());
        assert_eq!(p.set(12), Err(PropError::Frozen));
        assert_eq!(p.get(), 11, "a refused set leaves the value alone");
    }

    #[test]
    fn freezing_an_ordinary_prop_changes_nothing() {
        let p = Prop::new(1u16);
        p.freeze();
        assert!(!p.is_frozen());
        p.set(2).unwrap();
        assert_eq!(p.get(), 2);
    }

    #[test]
    fn freeze_is_idempotent() {
        let p = Prop::construct_only(1u16);
        p.freeze();
        p.freeze();
        assert!(p.is_frozen());
    }

    #[test]
    fn frozen_blocks_assign_and_check_before_converting() {
        let p = Prop::construct_only(1u16);
        p.freeze();
        // the frozen check comes first, so even an unconvertible value reports `Frozen`
        assert_eq!(p.assign(boxed(text("x"))), Err(PropError::Frozen));
        assert_eq!(p.assign(boxed(int(2))), Err(PropError::Frozen));
        assert_eq!(p.check(&text("x")), Err(PropError::Frozen));
        assert_eq!(p.check(&int(2)), Err(PropError::Frozen));
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn frozen_error_precedes_validation_error() {
        let p = Prop::construct_only(5u16).validated(|v| {
            if *v <= 10 {
                Ok(())
            } else {
                Err("too big".into())
            }
        });
        p.freeze();
        assert_eq!(p.set(100), Err(PropError::Frozen));
        assert_eq!(p.set(7), Err(PropError::Frozen));
    }
}

mod validation {
    use super::*;

    fn positive() -> Prop<i64> {
        Prop::new(1i64).validated(is_positive)
    }

    pub(super) fn is_positive(v: &i64) -> Result<(), String> {
        if *v > 0 {
            Ok(())
        } else {
            Err(format!("{v} is not positive"))
        }
    }

    #[test]
    fn the_initial_value_is_not_validated() {
        let p = Prop::new(-5i64).validated(is_positive);
        assert_eq!(p.get(), -5);
    }

    #[test]
    fn typed_set_is_validated() {
        let p = positive();
        assert_eq!(
            p.set(-2),
            Err(PropError::Invalid("-2 is not positive".into()))
        );
        assert_eq!(p.get(), 1, "a rejected value is not stored");
        p.set(9).unwrap();
        assert_eq!(p.get(), 9);
    }

    #[test]
    fn assign_and_check_are_validated_too() {
        let p = positive();
        assert_eq!(
            p.check(&int(-1)),
            Err(PropError::Invalid("-1 is not positive".into()))
        );
        assert_eq!(
            p.assign(boxed(int(-1))),
            Err(PropError::Invalid("-1 is not positive".into()))
        );
        assert_eq!(
            p.assign(boxed(-1i64)),
            Err(PropError::Invalid("-1 is not positive".into()))
        );
        assert_eq!(p.check(&int(3)), Ok(()));
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn type_error_precedes_validation_error() {
        let p = positive();
        assert!(matches!(p.check(&text("x")), Err(PropError::Type { .. })));
    }

    #[test]
    fn validator_overrride() {
        let p = Prop::new(0i64)
            .validated(|_| Err("first".into()))
            .validated(|_| Ok(()));
        p.set(1).unwrap();
        let p = Prop::new(0i64)
            .validated(|_| Ok(()))
            .validated(|_| Err("second".into()));
        assert_eq!(p.set(1), Err(PropError::Invalid("second".into())));
    }

    #[test]
    fn update_bypasses_the_validator() {
        let p = positive();
        p.update(|v| *v = -100).unwrap();
        assert_eq!(p.get(), -100);
    }
}

mod update {
    use super::*;

    #[test]
    fn update_mutates_in_place_and_returns_the_closure_result() {
        let p = Prop::new(vec![1u16]);
        let len = p
            .update(|v| {
                v.push(2);
                v.len()
            })
            .unwrap();
        assert_eq!(len, 2);
        assert_eq!(p.get(), vec![1, 2]);
    }

    #[test]
    fn update_ignores_freezing() {
        let p = Prop::construct_only(0u64);
        p.freeze();

        assert_eq!(p.update(|n| *n += 5), Err(PropError::Frozen));
        assert_eq!(p.get(), 0);
        assert_eq!(p.set(1), Err(PropError::Frozen));
    }
}

mod value_route {
    use super::*;

    #[test]
    fn check_converts_a_clone_and_leaves_the_prop_alone() {
        let p = Prop::new(1u16);
        assert_eq!(p.check(&int(9)), Ok(()));
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn check_reports_the_expected_type_and_what_it_got() {
        let p = Prop::new(1u16);
        assert_eq!(
            p.check(&text("fast")),
            Err(PropError::Type {
                expected: "u16",
                got: "fast".into()
            })
        );
        assert_eq!(
            p.check(&int(70_000)),
            Err(PropError::Type {
                expected: "u16",
                got: "70000".into()
            })
        );
        let Err(PropError::Type { expected, .. }) = Prop::new("s".to_string()).check(&int(1))
        else {
            panic!()
        };
        assert_eq!(expected, type_name::<String>());
    }

    #[test]
    fn assign_accepts_a_value() {
        let p = Prop::new(1u16);
        p.assign(boxed(int(42))).unwrap();
        assert_eq!(p.get(), 42);
    }

    #[test]
    fn assign_accepts_the_same_type() {
        let p = Prop::new(1u16);
        p.assign(boxed(43u16)).unwrap();
        assert_eq!(p.get(), 43);
        let q = Prop::new(Opaque(1));
        q.assign(boxed(Opaque(2))).unwrap();
        assert_eq!(q.get(), Opaque(2));
    }

    #[test]
    fn assign_uses_a_hand_written_transform() {
        let p = Prop::new(Latency { micros: 5 });
        p.assign(boxed(text("40us"))).unwrap();
        assert_eq!(p.get(), Latency { micros: 40 });
        assert_eq!(
            p.assign(boxed(text("40ms"))),
            Err(PropError::Type {
                expected: type_name::<Latency>(),
                got: "40ms".into()
            })
        );
        assert_eq!(p.get(), Latency { micros: 40 });
    }

    #[test]
    fn assign_rejects_other_types_and_reports_them() {
        let p = Prop::new(1u16);
        assert_eq!(
            p.assign(boxed("hello".to_string())),
            Err(PropError::Type {
                expected: "u16",
                got: "hello".into()
            })
        );
        assert_eq!(
            p.assign(boxed(Opaque(3))),
            Err(PropError::Type {
                expected: "u16",
                got: "3".into()
            })
        );
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn assign_works_on_any_prop_there_is_no_read_only_kind() {
        // the statistic kind was removed from this file; `PropError::ReadOnly` is never produced by it
        let p = Prop::new(Opaque(0));
        p.assign(boxed(Opaque(1))).unwrap();
        assert_eq!(p.get(), Opaque(1));
    }

    #[test]
    fn a_compound_value_round_trips() {
        let p = Prop::new(vec![1u16, 2]);
        p.assign(boxed(yaml::parse("[3, 4, 5]").unwrap())).unwrap();
        assert_eq!(p.get(), vec![3, 4, 5]);
        assert_eq!(p.value(), yaml::parse("[3, 4, 5]").unwrap());
        assert!(matches!(
            p.check(&yaml::parse("[3, x]").unwrap()),
            Err(PropError::Type { .. })
        ));
    }

    #[test]
    fn a_prop_of_values_takes_anything() {
        let p = Prop::new(Value::Null);
        p.assign(boxed(yaml::parse("{a: 1}").unwrap())).unwrap();
        assert_eq!(p.get(), yaml::parse("{a: 1}").unwrap());
    }
}

mod errors {
    use super::*;

    #[test]
    fn display_strings() {
        assert_eq!(
            PropError::ReadOnly.to_string(),
            "is a statistic and cannot be set"
        );
        assert_eq!(
            PropError::Frozen.to_string(),
            "is construct-only and the simulation has started"
        );
        assert_eq!(
            PropError::Type {
                expected: "u16",
                got: "x".into()
            }
            .to_string(),
            "cannot convert x to u16"
        );
        assert_eq!(
            PropError::Invalid("too big".into()).to_string(),
            "invalid value: too big"
        );
    }

    #[test]
    fn is_an_error_clone_and_eq() {
        let e: &dyn std::error::Error = &PropError::Frozen;
        assert!(e.source().is_none());
        let a = PropError::Type {
            expected: "u16",
            got: "x".into(),
        };
        assert_eq!(a.clone(), a);
        assert_ne!(a, PropError::Frozen);
        assert_eq!(format!("{:?}", PropError::Frozen), "Frozen");
    }
}

mod observers {
    use super::*;
    use std::sync::{Arc, Mutex, atomic::AtomicUsize};

    type Log = Arc<Mutex<Vec<String>>>;

    fn log() -> Log {
        Arc::new(Mutex::new(Vec::new()))
    }
    fn lines(l: &Log) -> Vec<String> {
        l.lock().unwrap().clone()
    }

    fn logging(p: &Prop<i64>, l: &Log) -> Connection {
        let l = l.clone();
        p.observe(move |o, n| l.lock().unwrap().push(format!("{o}->{n}")))
    }

    #[test]
    fn set_notifies_with_old_and_new() {
        let (p, l) = (Prop::new(1), log());
        let _c = logging(&p, &l);
        p.set(2).unwrap();
        p.set(2).unwrap(); // fires on every assignment, not only on a change
        p.set(5).unwrap();
        assert_eq!(lines(&l), ["1->2", "2->2", "2->5"]);
    }

    #[test]
    fn set_fail_does_not_notify() {
        let l = log();
        let p = Prop::construct_only(5).validated(validation::is_positive);
        let _c = logging(&p, &l);
        assert!(p.set(-50).is_err()); // invalid
        p.set(6).unwrap();
        p.freeze();
        assert!(p.set(7).is_err()); // frozen
        assert_eq!(lines(&l), ["5->6"]);
    }

    #[test]
    fn check_never_notifies_and_assign_does() {
        let (p, l) = (Prop::new(1), log());
        let _c = logging(&p, &l);
        p.check(&int(9)).unwrap();
        assert!(lines(&l).is_empty());
        p.assign(boxed(int(9))).unwrap();
        assert_eq!(lines(&l), ["1->9"]);
    }

    #[test]
    fn update_notifies_with_old_and_new() {
        let (p, l) = (Prop::new(1), log());
        let _c = logging(&p, &l);
        p.update(|v| *v += 10).unwrap();
        assert_eq!(lines(&l), ["1->11"]);
    }

    #[test]
    fn dropped_sink_detaches_automatically() {
        let (p, l) = (Prop::new(1), log());
        let c = logging(&p, &l);
        assert_eq!(p.observer_count(), 1);
        p.set(2).unwrap();
        drop(c);
        assert_eq!(p.observer_count(), 0);
        p.set(3).unwrap();
        assert_eq!(lines(&l), ["1->2"]);
    }

    #[test]
    fn observe_value_receives_transformed_values() {
        let (p, l) = (Prop::new(Latency { micros: 5 }), log());
        let _c = {
            let l = l.clone();
            p.observe_value(move |o, n| {
                l.lock()
                    .unwrap()
                    .push(format!("{}>{}", yaml::to_string(o), yaml::to_string(n)))
            })
        };
        p.set(Latency { micros: 9 }).unwrap();
        assert_eq!(lines(&l), ["5us>9us"]);
    }

    #[test]
    fn observe_value_transform_is_lazy_and_cached() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);

        #[derive(Clone)]
        struct Counted(u8);
        impl PropType for Counted {
            fn as_value(&self) -> Value {
                CALLS.fetch_add(1, Ordering::SeqCst);
                yaml::to_value(&self.0).unwrap()
            }
        }

        // 1. No observers
        let p = Prop::new(Counted(0));
        p.set(Counted(1)).unwrap();
        assert_eq!(CALLS.load(Ordering::SeqCst), 0, "nobody observes");

        // 2. Only real value observers
        let _t = p.observe(|_, _| {});
        p.set(Counted(2)).unwrap();
        assert_eq!(
            CALLS.load(Ordering::SeqCst),
            0,
            "a typed observer needs no conversion"
        );

        // 3. Value observers
        let _v1 = p.observe_value(|_, _| {});
        let _v2 = p.observe_value(|_, _| {});
        p.set(Counted(3)).unwrap();
        assert_eq!(
            CALLS.load(Ordering::SeqCst),
            2,
            "old and new, once, shared by both value observers"
        );
    }

    #[test]
    fn observers_run_after_the_lock_is_released() {
        // Reentrant
        let p = Arc::new(Prop::new(1u16));
        let l = log();
        let _c = {
            let (p2, l) = (p.clone(), l.clone());
            // reading the property inside the sink would deadlock if the lock were still held
            p.observe(move |_, n| {
                l.lock()
                    .unwrap()
                    .push(format!("saw {n}, reads {}", p2.get()))
            })
        };
        p.set(7).unwrap();
        p.update(|v| *v = 8).unwrap();
        assert_eq!(lines(&l), ["saw 7, reads 7", "saw 8, reads 8"]);
    }

    #[test]
    fn observers_can_set_in_callback() {
        let p = Arc::new(Prop::new(1u16));
        let l = log();
        let _c = {
            let (p2, l) = (p.clone(), l.clone());
            p.observe(move |_, n| {
                l.lock().unwrap().push(format!("saw {n}"));
                if *n > 100 {
                    p2.set(100).unwrap(); // clamp: the nested notification is delivered depth-first
                }
            })
        };
        p.set(500).unwrap();
        assert_eq!(lines(&l), ["saw 500", "saw 100"]);
        assert_eq!(p.get(), 100);
    }

    #[test]
    fn clear_observers() {
        let (p, l) = (Prop::new(1), log());
        let c1 = logging(&p, &l);
        let c2 = logging(&p, &l);
        assert_eq!(p.observer_count(), 2);

        p.clear_observers();
        assert_eq!(p.observer_count(), 0);
        p.set(2).unwrap();
        assert!(lines(&l).is_empty());
        drop((c1, c2)); // dropping a connection whose sink is already gone is harmless
    }
}
