use std::{
    any::{Any, type_name},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

use serde_norway::Value;

use crate::{
    node::{
        Me,
        members::{
            Member, Members, Prop, PropError, PropType, convert,
            trace::{
                Connection, Listeners, NoValueForm, Source, SourceInfo, SourceKind, TracedProp,
                ValueSink,
            },
            yaml,
        },
    },
    object,
};

trait Extra: Send + Sync {
    fn hello(&self) -> &'static str;
}

fn value_as<T: PropType>(v: &Value) -> Result<T, PropError> {
    match convert::<T>(Box::new(v.clone())) {
        Ok(b) => Ok(*b),
        Err(orig) => Err(PropError::Type {
            expected: type_name::<T>(),
            got: yaml::to_string(&(&*orig).as_value()),
        }),
    }
}

/// Fields only; help, default, and neither; a construct-only field; an extra trait view.
struct Eth {
    me: Me<Self>,
    mtu: TracedProp<u16>,
    name: Prop<String>,
    up: Prop<bool>,
    ports: Prop<u8>,
}
component!(Eth { me } as "net::Eth": Extra; members {
    "Mtu"   => mtu: "payload size" = 1500u16,
    "Name"  => name: "device name",
    "Up"    => up,
    "Ports" => ports: "fixed at start" = 4u8,
});

impl Extra for Eth {
    fn hello(&self) -> &'static str {
        "eth"
    }
}

impl Eth {
    fn new() -> Self {
        Eth {
            me: Me::new(),
            mtu: Prop::new(1500).traced(),
            name: Prop::new("eth".to_string()),
            up: Prop::new(false),
            ports: Prop::construct_only(4),
        }
    }
}

/// Every accessor shape.
struct Acc {
    me: Me<Self>,
    level: Mutex<i64>,
    set_calls: AtomicUsize,
    check_calls: AtomicUsize,
    note: TracedProp<String>,
}
component!(Acc { me } as "Acc"; members {
    "Ro"      => { get: Acc::ro }: "computed",
    "Level"   => { get: Acc::level_v, set: Acc::set_level }: "settable",
    "Checked" => { get: Acc::level_v, set: Acc::set_level, check: Acc::check_level }: "with dry run",
    "Noted"   => { get: Acc::note_v, set: Acc::set_note, source: note }: "fires a source",
    "Fixed"   => { get: Acc::ro } = 7i64,
});

impl Acc {
    fn new() -> Self {
        Acc {
            me: Me::new(),
            level: Mutex::new(1),
            set_calls: AtomicUsize::new(0),
            check_calls: AtomicUsize::new(0),
            note: Prop::new("n0".into()).traced(),
        }
    }
    fn ro(&self) -> Value {
        yaml::int(42)
    }
    fn level_v(&self) -> Value {
        yaml::int(*self.level.lock().unwrap())
    }
    fn check_level(&self, v: &Value) -> Result<(), PropError> {
        self.check_calls.fetch_add(1, SeqCst);
        let n: i64 = value_as(v)?;
        if n > 100 {
            Err(PropError::Invalid("at most 100".into()))
        } else {
            Ok(())
        }
    }
    fn set_level(&self, v: &Value) -> Result<(), PropError> {
        self.set_calls.fetch_add(1, SeqCst);
        let n: i64 = value_as(v)?;
        if n > 100 {
            return Err(PropError::Invalid("at most 100".into()));
        }
        *self.level.lock().unwrap() = n;
        Ok(())
    }
    fn note_v(&self) -> Value {
        yaml::string(self.note.get())
    }
    fn set_note(&self, v: &Value) -> Result<(), PropError> {
        let s: String = value_as(v)?;
        self.note.set(s)
    }
}

/// Fields and accessors interleaved: the index bookkeeping in `visit`.
struct Mixed {
    me: Me<Self>,
    a: Prop<u8>,
    c: Prop<u8>,
    e: Prop<u8>,
}
component!(Mixed { me } as "Mixed"; members {
    "A" => a,
    "B" => { get: Mixed::b },
    "C" => c,
    "D" => { get: Mixed::b, set: Mixed::set_b },
    "E" => e,
});
impl Mixed {
    fn new() -> Self {
        Mixed {
            me: Me::new(),
            a: Prop::new(1),
            c: Prop::new(3),
            e: Prop::new(5),
        }
    }
    fn b(&self) -> Value {
        yaml::int(2)
    }
    fn set_b(&self, _: &Value) -> Result<(), PropError> {
        Ok(())
    }
}

/// A hand-written event-only member: a source with no field. (A `Trace<A>` would be one,
/// but that lives in the trace crate, which is out of scope here.)
#[derive(Default)]
struct Pulse {
    l: Arc<Listeners<ValueSink>>,
}

impl Source for Pulse {
    fn source_info(&self) -> SourceInfo {
        SourceInfo {
            kind: SourceKind::Event,
            type_name: "u8",
            value_form: true,
        }
    }
    fn attach_value_sink(&self, sink: ValueSink) -> Result<Connection, NoValueForm> {
        Ok(Connection::attach_to(&self.l, sink))
    }
    fn attach_typed_sink(
        &self,
        sink: Box<dyn Any + Send>,
    ) -> Result<Connection, Box<dyn Any + Send>> {
        Err(sink) // no typed payload: every typed sink is refused, returned intact
    }
    fn sink_count(&self) -> usize {
        self.l.len()
    }
    fn clear_sinks(&self) {
        self.l.clear()
    }
}
impl Member for Pulse {
    fn source(&self) -> Option<&dyn Source> {
        Some(self)
    }
}

/// A member that is neither settable nor observable.
struct Inert;
impl Member for Inert {}

struct Radio {
    me: Me<Self>,
    pulse: Pulse,
    inert: Inert,
}
component!(Radio { me } as "Radio"; members {
    "Pulse" => pulse: "event only",
    "Inert" => inert,
});
impl Radio {
    fn new() -> Self {
        Radio {
            me: Me::new(),
            pulse: Pulse::default(),
            inert: Inert,
        }
    }
}

/// Two different Rust types that declare the same name.
struct TwinA {
    me: Me<Self>,
    v: Prop<u8>,
}
struct TwinB {
    me: Me<Self>,
    v: Prop<u8>,
}
component!(TwinA { me } as "Twin"; members { "V" => v });
component!(TwinB { me } as "Twin"; members { "V" => v });
/// Same last segment as `net::Eth`, different declared path.
struct WifiEth {
    me: Me<Self>,
    v: Prop<u8>,
}
component!(WifiEth { me } as "wifi::Eth"; members { "V" => v });

/// `members!` with a hand-written `object!`, and one without a trailing comma.
struct Manual {
    me: Me<Self>,
    v: Prop<u8>,
}
object!(Manual { me }: Members);
members!(Manual as "Manual" { "V" => v: "v" });

/// An object that is not a `Members` at all.
struct Bare;
object!(Bare);

fn assert_send_sync<T: Send + Sync + ?Sized>() {}

mod meta {
    use crate::node::members::{TypeMeta, yaml::int};

    use super::*;

    #[test]
    fn name_and_member_names_need_no_instance() {
        assert_eq!(Eth::META.name, "net::Eth");
        assert_eq!(Eth::META.member_names(), ["Mtu", "Name", "Up", "Ports"]);
        assert_eq!(
            Acc::META.member_names(),
            ["Ro", "Level", "Checked", "Noted", "Fixed"]
        );
    }

    #[test]
    fn decl_order() {
        assert_eq!(Mixed::META.member_names(), ["A", "B", "C", "D", "E"]);
    }

    #[test]
    fn has_is_exact() {
        assert!(Eth::META.has("Mtu"));
        assert!(!Eth::META.has("mtu"), "case sensitive");
        assert!(!Eth::META.has("Mt"), "no prefix match");
        assert!(!Eth::META.has(""));
        assert!(!Eth::META.has("net::Eth"), "type name is not a member");
    }

    #[test]
    fn help_text_from_macro() {
        let h: Vec<_> = Eth::META.members.iter().map(|m| m.help).collect();
        assert_eq!(h, ["payload size", "device name", "", "fixed at start"]);
    }

    #[test]
    fn local_decl_defaults() {
        let def = |t: &TypeMeta, n: &str| t.members.iter().find(|m| m.name == n).unwrap().default;
        assert_eq!((def(&Eth::META, "Mtu").unwrap())(), int(1500));
        assert_eq!((def(&Eth::META, "Ports").unwrap())(), int(4));
        assert!(def(&Eth::META, "Name").is_none(), "no `= expr`, no default");
        assert!(def(&Eth::META, "Up").is_none());
        // pure: every call builds an equal value
        let f = def(&Eth::META, "Mtu").unwrap();
        assert_eq!(f(), f());
    }

    #[test]
    fn no_check_against_defaults() {
        // Mtu declares 1500; a constructor that builds something else is not noticed here
        // (the config layer's `check_defaults` does that). The table only records it.
        let e = Eth::new();
        e.mtu.set(9000).unwrap();
        assert_eq!((Eth::META.members[0].default.unwrap())(), int(1500));
    }

    #[test]
    fn accessor_based_defaults() {
        let m = Acc::META
            .members
            .iter()
            .find(|m| m.name == "Fixed")
            .unwrap();
        assert_eq!((m.default.unwrap())(), int(7));
        assert_eq!(m.help, "");
    }

    #[test]
    fn matches_full_name_or_last_segment() {
        let m = &Eth::META;
        assert!(m.matches("net::Eth"));
        assert!(m.matches("Eth"));
        assert!(!m.matches("net"));
        assert!(!m.matches("eth"), "case sensitive");
        assert!(!m.matches("wifi::Eth"));
        assert!(!m.matches("::Eth"));
        assert!(!m.matches(""));
        // a name without a path matches itself only
        assert!(Acc::META.matches("Acc") && !Acc::META.matches("Ac"));
    }

    #[test]
    fn meta_is_usable_in_const_context() {
        const N: usize = Eth::META.members.len();
        assert_eq!(N, 4);
        const NAME: &str = Acc::META.name;
        assert_eq!(NAME, "Acc");
    }
}

mod table {
    use std::any::TypeId;

    use crate::{
        node::{Node, members::ValueField},
        world::World,
    };

    use super::*;

    #[test]
    fn len_and_index_of() {
        let e = Eth::new();
        let m: &dyn Members = &e;
        assert_eq!(m.type_info().members.len(), 4);
        assert_eq!(m.type_info().index_of("Mtu"), Some(0));
        assert_eq!(m.type_info().index_of("Ports"), Some(3));
        assert_eq!(m.type_info().index_of("mtu"), None);
        assert_eq!(m.type_info().index_of(""), None);
    }

    #[test]
    fn type_info_points_to_const_meta() {
        let e = Eth::new();
        let m: &dyn Members = &e;
        assert_eq!(m.type_info().name, "net::Eth");
        assert_eq!(m.type_info().member_names(), Eth::META.member_names());
    }

    #[test]
    fn type_id_can_tell_same_name_types_apart() {
        let (a, b) = (
            TwinA {
                me: Me::new(),
                v: Prop::new(0),
            },
            TwinB {
                me: Me::new(),
                v: Prop::new(0),
            },
        );
        let (ma, mb): (&dyn Members, &dyn Members) = (&a, &b);
        assert_eq!(ma.type_info().name, mb.type_info().name);
        assert_ne!(ma.type_info().type_id, mb.type_info().type_id);
        assert_eq!(ma.type_info().type_id, TypeId::of::<TwinA>());
        assert_eq!(Eth::new().type_info().type_id, TypeId::of::<Eth>());
    }

    #[test]
    fn dyn_members_is_macro_registered() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        let e = node.add(Eth::new());
        assert!(e.cast::<dyn Members>().is_some());
        let all = node.get_all::<dyn Members>();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].type_info().name, "net::Eth");
        assert_eq!(all[0].uid(), e.uid());
        assert_eq!(all[0].type_info().members.len(), 4);
    }

    #[test]
    fn an_object_without_the_view_is_not_found_as_members() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        let b = node.add(Bare);
        node.add(Eth::new());
        assert!(b.cast::<dyn Members>().is_none());
        assert_eq!(node.get_all::<dyn Members>().len(), 1);
    }

    #[test]
    fn macro_registered_extra_traits() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(Eth::new());
        assert_eq!(node.get_unique::<dyn Extra>().unwrap().hello(), "eth");
        assert_eq!(node.get_all::<dyn Members>().len(), 1);
    }

    #[test]
    fn members_is_send_and_sync() {
        assert_send_sync::<dyn Members>();
        assert_send_sync::<Eth>();
        assert_send_sync::<dyn Member>();
        assert_send_sync::<dyn ValueField>();
        assert_send_sync::<dyn Source>();
    }
}

mod visit {
    use serial_test::serial;

    use crate::node::members::{
        MembersExt, ValueField,
        yaml::{int, string},
    };

    use super::*;

    #[test]
    fn visit_call_callback_once() {
        for m in [
            &Eth::new() as &dyn Members,
            &Acc::new(),
            &Mixed::new(),
            &Radio::new(),
        ] {
            for i in m.type_info().indices() {
                let mut n = 0;
                m.visit(i, &mut |_| n += 1);
                assert_eq!(n, 1, "index {i} of {}", m.type_info().name);
            }
        }
    }

    #[test]
    #[serial]
    #[should_panic(expected = "member index 4 out of range")]
    fn visit_out_of_range_panics_with_the_index() {
        Eth::new().visit(4, &mut |_| {});
    }

    #[test]
    #[serial]
    #[should_panic(expected = "member index 99 out of range")]
    fn with_member_out_of_range_panics() {
        Acc::new().with_member(99, |_| ());
    }

    #[test]
    fn with_member_accepts_fnonce() {
        let e = Eth::new();
        let owned = String::from("moved in");
        // `owned` is moved into the closure and out through the return value: FnOnce
        let back = e.with_member(0, move |_| owned);
        assert_eq!(back, "moved in");
        assert_eq!(e.with_member(0, |m| m.field().is_some()), true);
    }

    #[test]
    fn closure_argument_points_to_real_field() {
        let e = Eth::new();
        let want = &e.mtu as *const TracedProp<u16> as *const ();
        let got = e.with_member(0, |m| {
            m.field().unwrap() as *const dyn ValueField as *const ()
        });
        assert_eq!(got, want);
        // and writing through the member shows in the typed handle
        e.with_member(0, |m| {
            m.field()
                .unwrap()
                .field_assign_value(Box::new(int(9000)))
                .unwrap()
        });
        assert_eq!(e.mtu.get(), 9000);
        // the source side of a field member is the same object too
        let src = e.with_member(0, |m| m.source().unwrap() as *const dyn Source as *const ());
        assert_eq!(src, want);
    }

    #[test]
    fn interleaved_fields_and_accessors() {
        let m = Mixed::new();
        let read = |i| m.with_member(i, |mem| mem.field().unwrap().field_get_value());
        assert_eq!(
            (0..5).map(read).collect::<Vec<_>>(),
            [int(1), int(2), int(3), int(2), int(5)]
        );
        // the accessor entries are not Props: their field type says so
        let types: Vec<_> = (0..5)
            .map(|i| m.with_member(i, |mem| mem.field().unwrap().field_info().type_name))
            .collect();
        assert_eq!(types, ["u8", "<accessor>", "u8", "<accessor>", "u8"]);
    }

    #[test]
    fn accessor_based_read() {
        let (a, b) = (Acc::new(), Acc::new());
        *b.level.lock().unwrap() = 55;
        let get = |o: &Acc| o.with_member(1, |m| m.field().unwrap().field_get_value());
        assert_eq!(get(&a), int(1));
        assert_eq!(get(&b), int(55));
    }

    #[test]
    fn visits_may_nest() {
        let e = Eth::new();
        let r = e.with_member(0, |outer| {
            e.with_member(1, |inner| {
                (
                    outer.field().unwrap().field_get_value(),
                    inner.field().unwrap().field_get_value(),
                )
            })
        });
        assert_eq!(r, (int(1500), string("eth")));
    }

    #[test]
    fn visiting_does_not_run_setters_or_checks() {
        let a = Acc::new();
        for i in a.type_info().indices() {
            a.with_member(i, |m| {
                let _ = m.field().map(|f| f.field_info());
                let _ = m.source().map(|s| s.sink_count());
            });
        }
        assert_eq!(
            (a.set_calls.load(SeqCst), a.check_calls.load(SeqCst)),
            (0, 0)
        );
    }
}

mod capabilities {
    use crate::{
        node::{
            Node,
            members::{MembersExt, yaml::int},
        },
        world::World,
    };

    use super::*;

    fn nth<R>(m: &dyn Members, name: &str, f: impl FnOnce(&dyn Member) -> R) -> R {
        let i = m
            .type_info()
            .index_of(name)
            .unwrap_or_else(|| panic!("no member {name}"));
        m.with_member(i, f)
    }

    #[test]
    fn a_prop_is_settable_but_not_observable() {
        let e = Eth::new();
        for n in ["Name", "Up", "Ports"] {
            assert!(
                nth(&e, n, |m| m.field().is_some() && m.source().is_none()),
                "{n}"
            );
        }

        assert!(nth(&e, "Mtu", |m| m.field().is_some() && m.source().is_some()),);
    }

    #[test]
    fn a_hand_written_member_answers_for_itself() {
        let r = Radio::new();
        assert!(nth(&r, "Pulse", |m| m.field().is_none() && m.source().is_some()));
        assert!(nth(&r, "Inert", |m| m.field().is_none() && m.source().is_none()));
    }

    #[test]
    fn name_lists_follow_declaration_order() {
        let a = Acc::new();
        assert_eq!(
            a.settable_names(),
            ["Ro", "Level", "Checked", "Noted", "Fixed"],
            "read-only accessors count as settable-kind members"
        );
        assert_eq!(a.observable_names(), ["Noted"]);
        let e = Eth::new();
        assert_eq!(e.settable_names(), ["Mtu", "Name", "Up", "Ports"]);
        assert_eq!(e.observable_names(), ["Mtu"]);
        let m = Mixed::new();
        assert_eq!(m.settable_names(), ["A", "B", "C", "D", "E"]);
        assert!(m.observable_names().is_empty());
        let r = Radio::new();
        assert!(r.settable_names().is_empty());
        assert_eq!(r.observable_names(), ["Pulse"]);
    }

    #[test]
    fn is_configurable_and_is_traceable() {
        assert!(Eth::new().is_configurable() && Eth::new().is_traceable());
        assert!(
            Acc::new().is_configurable() && Acc::new().is_traceable(),
            "one accessor has a source"
        );
        assert!(
            !Radio::new().is_configurable(),
            "an event-only object has nothing to set"
        );
        assert!(Radio::new().is_traceable());
    }

    #[test]
    fn an_object_with_only_read_only_accessors_is_still_configurable_but_not_traceable() {
        struct Gauge {
            me: Me<Self>,
        }
        component!(Gauge { me } as "Gauge"; members { "Reading" => { get: Gauge::read } });
        impl Gauge {
            fn read(&self) -> Value {
                int(1)
            }
        }
        let g = Gauge { me: Me::new() };
        assert!(
            g.is_configurable(),
            "documented: settable_names includes read-only accessors"
        );
        assert!(!g.is_traceable());
        assert_eq!(g.settable_names(), ["Reading"]);
    }

    #[test]
    fn the_helpers_work_through_a_trait_object() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(Acc::new());
        let p = node.get_unique::<dyn Members>().unwrap();
        assert_eq!(p.observable_names(), ["Noted"]);
        assert!(p.is_configurable());
    }
}

mod selecting {
    use std::any::TypeId;

    use crate::{
        node::{
            Node, Ptr,
            members::{MembersExt, SelectError, config::Configurable, yaml::int},
        },
        world::{World, WorldEnterGuard},
    };

    use super::*;

    fn node_with_two_eth() -> (Arc<Node>, Ptr<Eth>, Ptr<Eth>, WorldEnterGuard) {
        let world = World::headless();
        let node = Node::unnamed(&world);
        let a = node.add(Eth::new());
        let _ = node.add(Acc::new());
        let b = node.add(Eth::new());
        (node, a, b, world)
    }

    #[test]
    fn by_full_name_and_by_short_name() {
        let (node, a, b, _g) = node_with_two_eth();
        for pat in ["net::Eth", "Eth"] {
            let got = node.select(pat, |_| true).unwrap();
            assert_eq!(
                got.iter().map(|p| p.uid()).collect::<Vec<_>>(),
                [a.uid(), b.uid()],
                "{pat}: all instances, in insertion order"
            );
        }
    }

    #[test]
    fn no_match_wrong_type() {
        let (node, _, _, _g) = node_with_two_eth();
        for pat in ["Nope", "eth", "net", "", "Acc2"] {
            assert_eq!(
                node.select(pat, |_| true).err(),
                Some(SelectError::NoMatch),
                "{pat:?}"
            );
        }

        assert_eq!(
            Node::unnamed(&node.world()).select("Eth", |_| true).err(),
            Some(SelectError::NoMatch)
        );
    }

    #[test]
    fn filtering() {
        let (node, a, _, _g) = node_with_two_eth();
        let only_first = node
            .select("Eth", |m| {
                m.type_info().type_id == TypeId::of::<Eth>()
                    && !std::ptr::eq(
                        m as *const dyn Members as *const (),
                        &*a as *const Eth as *const (),
                    )
            })
            .unwrap();
        assert_eq!(only_first.len(), 1);
        assert_ne!(only_first[0].uid(), a.uid());
        assert_eq!(
            node.select("Eth", |_| false).err(),
            Some(SelectError::NoMatch),
            "everything filtered out"
        );
        let configurable = node.select("Acc", |m| m.is_configurable()).unwrap();
        assert_eq!(configurable.len(), 1);
    }

    #[test]
    fn type_ambiguity() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(TwinA {
            me: Me::new(),
            v: Prop::new(0),
        });
        node.add(TwinB {
            me: Me::new(),
            v: Prop::new(0),
        });
        node.add(TwinA {
            me: Me::new(),
            v: Prop::new(0),
        });
        let mut want = vec![type_name::<TwinA>(), type_name::<TwinB>()];
        want.sort_unstable();
        assert_eq!(
            node.select("Twin", |_| true).err(),
            Some(SelectError::Ambiguous(want)),
            "each type listed once"
        );
    }

    #[test]
    fn filter_resolves_ambiguity() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(TwinA {
            me: Me::new(),
            v: Prop::new(0),
        });
        node.add(TwinB {
            me: Me::new(),
            v: Prop::new(0),
        });
        let got = node
            .select("Twin", |m| m.type_info().type_id == TypeId::of::<TwinB>())
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_info().type_id, TypeId::of::<TwinB>());
    }

    #[test]
    fn short_name_ambiguity() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(Eth::new());
        node.add(WifiEth {
            me: Me::new(),
            v: Prop::new(0),
        });
        assert!(
            matches!(node.select("Eth", |_| true), Err(SelectError::Ambiguous(v)) if v.len() == 2)
        );
        assert_eq!(node.select("net::Eth", |_| true).unwrap().len(), 1);
        assert_eq!(node.select("wifi::Eth", |_| true).unwrap().len(), 1);
    }

    #[test]
    fn bare_objects_are_ignored() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(Bare);
        assert_eq!(
            node.select("Bare", |_| true).err(),
            Some(SelectError::NoMatch)
        );
    }

    #[test]
    fn select_provides_exact_pointer() {
        let (node, a, _, _g) = node_with_two_eth();
        let got = node.select("net::Eth", |_| true).unwrap();
        assert!(got[0].node().same(&node));
        assert_eq!(got[0].type_info().name, "net::Eth");
        a.mtu.set(77).unwrap();
        assert_eq!(
            got[0].with_member(0, |m| m.field().unwrap().field_get_value()),
            int(77),
            "same object, not a snapshot"
        );
    }

    #[test]
    fn select_error_is_comparable_and_debuggable() {
        assert_eq!(SelectError::NoMatch, SelectError::NoMatch.clone());
        assert_ne!(SelectError::NoMatch, SelectError::Ambiguous(vec![]));
        assert!(format!("{:?}", SelectError::Ambiguous(vec!["a"])).contains("Ambiguous"));
    }

    #[test]
    fn basic_index_subselector() {
        let (node, _, b, _g) = node_with_two_eth();
        b.name.set("eth4".into()).unwrap();

        let got = node
            .select("Eth[1]", |v| {
                v.get("Name").unwrap().as_str().unwrap() == "eth4"
            })
            .unwrap();
        assert_eq!(got.len(), 1);
        assert!(Ptr::ptr_eq(&got[0], &b));

        let err = node
            .select("Eth[0]", |v| {
                v.get("Name").unwrap().as_str().unwrap() == "eth4"
            })
            .err();
        assert_eq!(err, Some(SelectError::NoMatch));
    }

    #[test]
    #[ignore = "TBD"]
    fn filter_resolved_type_ambiguity_and_index_subselector() {
        let world = World::headless();
        let node = Node::unnamed(&world);
        node.add(TwinA {
            me: Me::new(),
            v: Prop::new(0),
        });
        node.add(TwinB {
            me: Me::new(),
            v: Prop::new(0),
        });

        let got = node
            .select("Twin[0]", |m| {
                m.type_info().type_id == TypeId::of::<TwinB>()
            })
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].type_info().type_id, TypeId::of::<TwinB>());

        // Currently fails: since index is retrieved from the get_all<dyn Members> list, not the type local list
        // TODO: fix
    }

    #[test]
    fn index_subseletor_retains_indexes_even_with_filter() {
        let (node, a, b, _g) = node_with_two_eth();
        let n0 = node.select("Eth[0]", |_| true).unwrap();
        assert_eq!(n0.len(), 1);
        assert!(Ptr::ptr_eq(&n0[0], &a));

        let n1 = node.select("Eth[1]", |_| true).unwrap();
        assert_eq!(n1.len(), 1);
        assert!(Ptr::ptr_eq(&n1[0], &b));
    }

    #[test]
    fn explicit_all_subselector() {
        let (node, _, _, _g) = node_with_two_eth();
        let explicit = node.select("Eth[*]", |_| true).unwrap();
        let implicit = node.select("Eth", |_| true).unwrap();

        assert_eq!(explicit.len(), 2);
        assert_eq!(implicit.len(), 2);

        assert!(Ptr::ptr_eq(&explicit[0], &implicit[0]));
        assert!(Ptr::ptr_eq(&explicit[1], &implicit[1]))
    }
}
