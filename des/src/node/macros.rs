/// A quick macro for implementing the trait `Object`.
///
/// # Syntax
///
/// ```
/// object!(TypeName { name_of_self_ptr_field }: TraitA + TraitB)
/// ```
///
/// The self-ptr field will be populated with a valid ptr when the object is added
/// to a node. The specified traits will be registered for casting within the object
/// API.
#[macro_export]
macro_rules! object {
    ($ty:ty $({ $me:ident })? $(: $($tr:path),+ $(,)?)?) => {
        impl $crate::node::Object for $ty {
            $( fn me(&self) -> Option<&$crate::Me<Self>> { Some(&self.$me) } )?
            #[allow(unused_variables)]
            fn views(r: &mut $crate::node::Registrar<Self>) {
                $($( r.view::<dyn $tr>(|a| a); )+)?
            }
        }
    };
}
