/// A quick macro for implementing the trait `Object`.
///
/// # Syntax
///
/// ```
/// # use des::{object, node::Me};
/// # struct TypeName { name_of_self_ptr_field: Me<Self> }
/// # trait TraitA: Send + Sync + 'static {}
/// # trait TraitB: Send + Sync + 'static {}
/// # impl TraitA for TypeName {}
/// # impl TraitB for TypeName {}
/// object!(TypeName { name_of_self_ptr_field }: TraitA, TraitB);
/// ```
///
/// The self-ptr field will be populated with a valid ptr when the object is added
/// to a node. The specified traits will be registered for casting within the object
/// API.
#[macro_export]
macro_rules! object {
    ($ty:ty $({ $me:ident })? $(: $($tr:path),+ $(,)?)? $(; { $($item:item)* })?) => {
        impl $crate::node::Object for $ty {
            $( fn me(&self) -> Option<&$crate::node::Me<Self>> { Some(&self.$me) } )?

            #[allow(unused_variables)]
            fn views(r: &mut $crate::node::Registrar<Self>) {
                $($( r.view::<dyn $tr>(|a| a); )+)?
            }

            $($($item)*)?
        }
    };
}

// macro_rules! object {
//     (
//         $ty:ty
//         $(as $cname:literal)?
//         $({ $me:ident })?
//         $(: $($tr:path),+ $(,)?)?
//         $(=> |$reg:ident| $body:block)?
//     ) => {
//         impl $crate::Object for $ty {
//             $( fn config_name() -> &'static str { $cname } )?
//             $( fn me(&self) -> Option<&$crate::Me<Self>> { Some(&self.$me) } )?
//             #[allow(unused_variables)]
//             fn interfaces(r: &mut $crate::Registrar<Self>) {
//                 $($( r.view::<dyn $tr>(|a| a); )+)?
//                 $(
//                     let $reg = r;
//                     $body
//                 )?
//             }
//         }
//     };
// }
