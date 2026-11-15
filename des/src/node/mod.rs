//!
//! Concept: Aggregation as presented by ns-3 with extra stuff
//!
//! A node is a collection a functional modules that interact with eachother.
//! The common frame is minimal.
//!
//! ** Ownership **
//!
//! There are three main data-strutures
//! - Ptr<T>
//! - Container<T>
//! - Shared
//!
//! The container owns the data (attachment). There may only be one attachment per attachement ID. The containers
//! are owned by Shared. This represents the lifecycle of the entire node. If shared is dropped, the back-refs in
//! the tree are used to drop the containers. Shared is dropped when all Ptr<T> to associated objects are dropped.
//! Thus no further access to any of the container values is possible. No use after free.
//!
//! ** Event execution **
//!
//! The execution cycle can start at any Ptr<T>. To communicate with asscoiated attachments, either use get_object/call
//! for direct access (ensure borrow rules, thus &T only) OR schedule are call (MSG). This queuing behaviour is manged
//! via the ProcSourceCtx in Shared. The initiaing Ptr<T> handles the queue work.
//!
//! Use PtrHeadless for an entry-less start (requires a default-start point)
//!
//! ** Common information **
//!
//! Can be stored in Shared (by ensure sync is right)
//!

// TODO:
// WeakPtr - optimistic unlocking, since all local ctx will be dead either way
// Activation Cycle - or could application logic be call(receive) to solve this issue
// Applications - just another attachment?

mod api;
mod handler;
mod mem;

pub mod timer;

pub use self::api::*;
pub use self::handler::*;
pub use self::mem::*;

#[cfg(test)]
mod tests;
