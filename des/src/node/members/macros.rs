/// Declare the members of a type once: `Type::META` (static, no instance needed)
/// and the `Members` impl. Two kinds of entry:
///
/// ```text
/// "Mtu"   => mtu: "help text",                       // a field: Prop<_>, Trace<_>, any `Member`
/// "Label" => { get: Type::label, set: Type::set_label,       // an accessor: methods of the type
///              check: Type::check_label, source: label_trace }: "help",
/// ```
/// An optional `= expr` after the help text declares the default (`"Mtu" => mtu: "help" = 1500u16`);
/// the expression must have a concrete type. For an accessor, `get: fn(&Self) -> Value` is required. `set: fn(&Self, &Value) ->
/// Result<(), PropError>` is optional (absent = read-only, e.g. a computed value),
/// `check` is an optional dry run used by the all-or-nothing walkers, and `source` names
/// a field (a `Trace<_>`) that the setter fires. Duplicate names are a compile error.
/// Prefer [`component!`], which also implements `Object` and registers the view.
#[macro_export]
macro_rules! members {
    (@help) => { "" };
    (@help $h:literal) => { $h };

    (@def) => { None };
    (@def $d:expr) => { Some(|| $crate::node::members::PropType::as_value(&$d)) };

    (@opt_set $ty:ty;) => { None };
    (@opt_set $ty:ty; $p:path) => { Some($p as fn(&$ty, &$crate::node::members::Value) -> ::core::result::Result<(), $crate::node::members::PropError>) };

    (@opt_src $ty:ty;) => { None };
    (@opt_src $ty:ty; $f:ident) => { Some({ fn s(c: &$ty) -> &dyn $crate::node::members::Source { &c.$f } s }) };

    ($ty:ty as $tname:literal {
        $( $name:literal =>
            $($field:ident)?
            $({ get: $get:path $(, set: $set:path)? $(, check: $chk:path)? $(, source: $src:ident)? $(,)? })?
            $(: $help:literal)?
            $(= $def:expr)?
        ),+ $(,)?
    }) => {
        impl $ty {
            #[allow(unreachable_pub, unused)]
            pub const META: $crate::node::members::TypeMeta = $crate::node::members::TypeMeta {
                name: $tname,
                type_id: ::core::any::TypeId::of::<$ty>(),
                members: &[ $( $crate::node::members::MemberMeta {
                    name: $name,
                    help: $crate::members!(@help $($help)?),
                    default: $crate::members!(@def $($def)?),
                } ),+ ],
            };
        }
        const _: () = ::core::assert!($crate::node::members::names_unique(&[$($name),+]), "duplicate member name");
        impl $crate::node::members::Members for $ty {
            fn type_info(&self) -> &'static $crate::node::members::TypeMeta { &<$ty>::META }
            #[allow(unused_assignments)]
            fn visit(&self, i: usize, f: &mut dyn FnMut(&dyn $crate::node::members::Member)) {
                let mut k = 0usize;
                $(
                    $( if i == k { return f(&self.$field); } )?
                    $( if i == k {
                        let b = $crate::node::members::Bound {
                            obj: self,
                            get: $get as fn(&$ty) -> $crate::node::members::Value,
                            set: $crate::members!(@opt_set $ty; $($set)?),
                            check: $crate::members!(@opt_set $ty; $($chk)?),
                            source: $crate::members!(@opt_src $ty; $($src)?),
                        };
                        return f(&b);
                    } )?
                    k += 1;
                )+
                ::core::panic!("member index {} out of range", i)
            }
        }
    };
}

/// `object!` and `members!` in one declaration, so the `Members` view cannot be
/// forgotten. Needs `object!` in scope (`use node7_framework::*`).
///
/// ```text
/// component!(Ethernet { me } as "Ethernet": NetDevice; members {
///     "Mtu" => mtu: "help",
///     "Drop" => drops,
/// });
/// component!(Hub { me } as "Hub"; start: Hub::on_start; { fn at_sim_end(&self) {} }; members { "Ev" => ev });
/// ```
///
/// **Freezing.** The generated `at_sim_start` freezes this object's construct-only
/// properties, then calls `start` (a path to a `fn(&Self)`) if given. So `Node::sim_start`
/// enforces construct-only without a separate call. Objects start in insertion order: a
/// start hook of an earlier object can still set a construct-only property of a later
/// one. Because `at_sim_start` is generated, the `{ items }` clause must not define it;
/// put that code in `start`.
#[macro_export]
macro_rules! component {
    ($ty:ty $({ $me:ident })? as $tname:literal $(: $($tr:path),+ $(,)?)?
        $(; start: $start:path)? $(; end: $end:path)? $(; { $($item:item)* })? ; members { $($members:tt)+ }) => {
            $crate::object!($ty $({ $me })? : $($($tr,)+)? $crate::node::members::Members ; {
                fn at_sim_start(&self) {
                    $crate::node::members::freeze_members(self);
                    $( $start(self); )?
                }

                fn at_sim_end(&self) -> Result<(), $crate::Error> {
                    $( $end(self)?; )?
                    Ok(())
                }
            });
            $crate::members!($ty as $tname { $($members)+ });
    };
}
