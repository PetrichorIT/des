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

use std::{
    any::{TypeId, type_name},
    collections::VecDeque,
    fmt::Debug,
    ops::Deref,
    ptr::null_mut,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{Error, message::Message};

mod api;
mod gate;
mod mem;
mod timer;

pub use api::*;
pub use gate::*;
pub use mem::*;

#[cfg(test)]
mod tests;

// # New architecture

// #[derive(Clone)]
// pub struct ProcessingCtx {
//     src: HandlerId,
//     me: HandlerId,
//     pub originator: PtrHandler,
//     active: PtrHandler,
// }
//
// impl ProcessingCtx {
//     pub fn src(&self) -> HandlerId {
//         self.src.clone()
//     }
//
//     //     pub fn call(&self, id: HandlerId, msg: Message) -> Result<(), Error> {
//     //         let Some(this) = self.find(&id) else {
//     //             panic!("wrong id")
//     //         };
//     //
//     //         let ctx = ProcessingCtx {
//     //             src: self.me.clone(),
//     //             me: id,
//     //             ptr: self.ptr.clone(),
//     //         }; // TODO: bind together
//     //         this.leaf().receive(ctx, msg)
//     //     }
//
//     pub fn send_to(&self, id: HandlerId, msg: Message) {
//         self.originator
//             .shared()
//             .proc
//             .pending
//             .push_back((self.me.clone(), id, msg));
//     }
//
//     pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
//         self.originator.shared().get_object::<U>()
//     }
// }
//
// unsafe impl<T> Send for Ptr<T> {}
// unsafe impl<T> Sync for Ptr<T> {}
//
// unsafe impl Send for PtrHandler {}
// unsafe impl Sync for PtrHandler {}
