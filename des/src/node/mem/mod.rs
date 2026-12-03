//! Node memory model
//!
//! A node is a collection of objects with some shared state between them.
//! The node itself is the owner of all datapoints. The default datapoints
//! stored in the shared state are:
//!
//! - path
//! - properties
//! - execution configuration (unwinding)
//! - tokio
//!
//! All additional state is attched in `Container<T>`. There may be multiple
//! containers per type. Containers are owned by the `Shared` (thus `*mut Container<()>`).
//! However containers consist of a header and a typed body. Repr C enables a shared format
//! for all headers thus the untyped Ptr `*const Container<()>`.
//!
//! # Dropping
//!
//! All objects are reference counted, both internally and globally (in the `Shared`).
//! An object may be removed from a node if not `Ptr<T>` or `PtrDyn<D>` to the object exists.
//! If the node itself is dropped, all remaining objects are dropped. The reference counter
//! in the `Shared` also includes `NodePtr`.
//!
//! # `PtrDyn`
//!
//! `PtrDyn` is equivalent to `Ptr`, with the distinction, that the underlying container can have
//! another type T that the pointer S, as long as &T can be coreced to &S. This can be used to refer
//! to containers using dyn dispatch.
//!
//! # Handlers
//!
//! Any attached state that implements the `Handler` trait might be untyped to
//! produce a `HandlerPtr`. These pointers still point to the `Container` without type
//! information (thus use both reference counters). Handlers might be registered in the
//! `Shared` to internal dispatching.
//!
//! # Mutability
//!
//! All APIs are shared references, as the shared state demands.
//!
//! TODO: a `receive` call direct from an event level might use &mut self, but
//! then we must ensure no further access to the data in deeper parts of the programm
//! (as well as less deep, before `Sim::run`). Is there any point to it?
//! - If implemented, this will even affect nodes that do NOT require &mut self.
//!
//! TODO: dyn Corecing: Timers are implemented as a well known handler that dispatches to a pre-defined
//! API in the `Handler` trait. This is unclean (half-intergrated half not). Mabe i might be possible to
//! cast Ptr<T> as Ptr<dyn TimerCompat> to offload the API. Maybe also for generic traits, then
//! that would require Ptr<T> where T: Trait -> Ptr<dyn Trait>

mod activation;
mod container;
mod node;
mod ptr;
mod shared;
mod tree;
mod weak;

#[cfg(test)]
mod tests;

pub use self::activation::{Activation, ActivationMetadata, ActivationType};
pub use self::node::NodePtr;
pub use self::ptr::{Ptr, PtrDyn, PtrHandler};
pub use self::shared::ProcessingCtx;
