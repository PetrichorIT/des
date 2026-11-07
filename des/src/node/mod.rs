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
    backtrace::Backtrace,
    collections::VecDeque,
    fmt::Debug,
    ops::Deref,
    ptr::{self, null_mut},
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{Error, message::Message};

mod api;
mod debug;
mod handler;
mod headless;
mod timer;
mod tree;

pub use api::*;
pub use debug::*;
pub use handler::*;
pub use headless::*;
use nu_ansi_term::TargetGround::Background;
use tree::*;

#[cfg(test)]
mod tests;

// # New architecture

pub struct Ptr<T: ?Sized> {
    inner: *const Container<T>,
}

#[repr(C)]
pub struct Container<T: ?Sized> {
    shared: *mut Shared,
    value: T,
}

pub struct Shared {
    cnt: AtomicUsize,
    objects: Vec<ObjectRef>,
    tree: AggregationTree<AggregationRef>,
    proc: ProcessingSourceCtx,
}

struct ObjectRef {
    id: TypeId,
    type_name: &'static str,
    ptr: *mut (),
    vf_drop_container: unsafe fn(*mut ()),
}

struct AggregationRef {
    id: TypeId,
    type_name: &'static str,
    dyn_ptr: *mut dyn Handler,
}

#[derive(Debug, Default)]
struct ProcessingSourceCtx {
    default_sink: HandlerId,
    pending: VecDeque<(HandlerId, HandlerId, Message)>,
}

impl<T: ?Sized> Ptr<T> {
    fn inner(&self) -> &Container<T> {
        unsafe { &*self.inner }
    }
}

impl<T: 'static> Ptr<T> {
    pub fn new(value: T) -> Self {
        let mut inner = Box::new(Container {
            shared: null_mut(),
            value,
        });
        let mut shared = Shared {
            cnt: AtomicUsize::new(1),
            objects: Vec::new(),
            tree: AggregationTree::default(),
            proc: ProcessingSourceCtx::default(),
        };

        shared.insert_object(&mut inner);

        let shared = Box::into_raw(Box::new(shared));
        inner.shared = shared;
        Ptr {
            inner: Box::into_raw(inner),
        }
    }

    pub fn ptr_eq<U: ?Sized>(this: &Self, other: &Ptr<U>) -> bool {
        this.inner().shared == other.inner().shared
    }

    pub fn aggregate<U: 'static>(&self, other: &Ptr<U>) {
        aggregate(self.inner().shared(), other.inner().shared());
    }

    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.inner().shared().get_object()
    }
}

pub fn aggregate(a: &mut Shared, b: &mut Shared) {
    dbg!(a as *mut Shared);
    dbg!(b as *mut Shared);

    assert_ne!(
        a as *mut Shared, b as *mut Shared,
        "cannot aggreagte nodes of the same island"
    );

    a.cnt
        .fetch_add(b.cnt.load(Ordering::SeqCst), Ordering::SeqCst);

    // (2) Update container ptrs
    let a_ptr = a as *mut Shared;
    a.objects.extend(b.objects.drain(..).map(|oref| {
        unsafe {
            let container = &mut *(&mut *oref.ptr.cast::<Container<()>>()); // repr C ensures ptr is a the right location
            container.shared = a_ptr;
            dbg!(container.shared);
        }
        oref
    }));

    a.tree.extend(b.tree.own().into_iter());
    a.assert_aggregation();

    // (3) Clean up old shared
    unsafe {
        drop(Box::from_raw(b));
    }
}

impl<T: Handler> Ptr<T> {
    pub fn new_attachment(att: T) -> Self {
        let this = Ptr::new(att);
        this.register_as_handler();
        this
    }

    pub fn register_as_handler(&self) {
        self.inner()
            .shared()
            .register_handler::<T>(&self.inner().value);
    }
}

impl<T> Container<T> {
    fn shared(&self) -> &mut Shared {
        unsafe { &mut *self.shared }
    }
}

impl<T: Handler + Default> Default for Ptr<T> {
    fn default() -> Self {
        Ptr::new(T::default())
    }
}

impl Shared {
    fn inc(&self) {
        self.cnt.fetch_add(1, Ordering::SeqCst);
        // eprintln!("inc({prev} -> {}) @{:?}", prev + 1, ptr::from_ref(self));
    }

    fn dec(&self) -> usize {
        let prev = self.cnt.fetch_sub(1, Ordering::SeqCst);
        // eprintln!("dec({prev} -> {}) @{:?}", prev - 1, ptr::from_ref(self));
        // eprintln!("{}", {
        //     let cap = Backtrace::capture();
        //     cap.to_string()
        //         .split("at ./tests/xnode.rs:10:10")
        //         .next()
        //         .unwrap()
        //         .to_string()
        // });
        prev
    }

    fn assert_aggregation(&mut self) {
        let as_ptr = &raw mut *self;
        for oref in self.objects.iter() {
            unsafe {
                let container = &mut *oref.ptr.cast::<Container<()>>();
                assert_eq!(as_ptr, container.shared);
            }
        }
    }

    pub fn set_default(&mut self, id: HandlerId) {
        self.proc.default_sink = id
    }

    fn insert_object<T: 'static>(&mut self, inner: &mut Box<Container<T>>) {
        let oref = ObjectRef {
            id: TypeId::of::<T>(),
            type_name: type_name::<T>(),
            ptr: Box::as_mut_ptr(inner).cast(),
            vf_drop_container: drop_container_wrap::<T>,
        };
        self.objects.push(oref);
    }

    fn register_handler<T: Handler + 'static>(&mut self, dyn_ref: &dyn Handler) {
        let dyn_ptr: *const dyn Handler = dyn_ref;
        self.tree.insert(
            dyn_ref.id(),
            AggregationRef {
                id: TypeId::of::<T>(),
                type_name: type_name::<T>(),
                dyn_ptr: dyn_ptr.cast_mut(),
            },
        );
    }

    pub(super) fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        let id = TypeId::of::<U>();
        let leaf = self.objects.iter().find(|oref| oref.id == id)?;
        let inner: *mut Container<U> = leaf.ptr.cast();
        unsafe {
            (&*(&*inner).shared).inc();
        }

        Some(Ptr { inner })
    }
}

impl AggregationRef {
    pub fn leaf(&self) -> &mut dyn Handler {
        unsafe { &mut *self.dyn_ptr }
    }
}

impl<T: ?Sized> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        let inner = self.inner();
        unsafe {
            let shared = &*inner.shared;
            shared.inc();
        }
        Ptr { inner: self.inner }
    }
}

impl<T: ?Sized> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.inner().value
    }
}

impl<T: ?Sized> Drop for Ptr<T> {
    fn drop(&mut self) {
        unsafe {
            let shared = &mut *self.inner().shared;
            drop_ptr(shared);
        }
    }
}

pub fn drop_ptr(shared: &mut Shared) {
    // (1) Will call Shared::drop
    // (2) Will iterate through ref_list and drop Container<T>
    //  (2.1) In-Place drop with no action for ptr and drop impl of T
    // (3) Will in-place Shared
    //  (3.1) Will clean Vec
    // (4) Will Drop PTR itself
    unsafe {
        let prev = shared.dec();
        if prev == 1 {
            println!("## dropping shared");
            drop(Box::from_raw(&raw mut *shared));
        }
    }
}

#[allow(unused)]
unsafe fn drop_container_wrap<T>(this: *mut ()) {
    unsafe {
        drop(Box::from_raw(&mut *this.cast::<Container<T>>()));
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        for oref in self.objects.drain(..) {
            unsafe { (oref.vf_drop_container)(oref.ptr) }
        }
    }
}

impl Debug for ObjectRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.type_name.fmt(f)
    }
}

impl Debug for AggregationRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.type_name.fmt(f)
    }
}

// # Event execution

impl Shared {
    fn next(&mut self) -> Option<(HandlerId, HandlerId, Message)> {
        self.proc.pending.pop_front()
    }
}

#[derive(Clone)]
pub struct ProcessingCtx {
    src: HandlerId,
    me: HandlerId,
    pub originator: PtrHandler,
    active: PtrHandler,
}

impl ProcessingCtx {
    pub fn src(&self) -> HandlerId {
        self.src.clone()
    }

    //     pub fn call(&self, id: HandlerId, msg: Message) -> Result<(), Error> {
    //         let Some(this) = self.find(&id) else {
    //             panic!("wrong id")
    //         };
    //
    //         let ctx = ProcessingCtx {
    //             src: self.me.clone(),
    //             me: id,
    //             ptr: self.ptr.clone(),
    //         }; // TODO: bind together
    //         this.leaf().receive(ctx, msg)
    //     }

    pub fn send_to(&self, id: HandlerId, msg: Message) {
        self.originator
            .shared()
            .proc
            .pending
            .push_back((self.me.clone(), id, msg));
    }

    pub fn get_object<U: 'static>(&self) -> Option<Ptr<U>> {
        self.originator.shared().get_object::<U>()
    }
}

unsafe impl<T> Send for Ptr<T> {}
unsafe impl<T> Sync for Ptr<T> {}

unsafe impl Send for PtrHandler {}
unsafe impl Sync for PtrHandler {}
