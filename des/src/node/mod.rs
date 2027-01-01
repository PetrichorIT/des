//! Nodes in the simulation world
//!
//! A node is a collection of objects (trait `Object`) associated to
//! a shared namespace and tokio runtime in the simulation context.
//! Attached objects should be used for primary event per-processing
//! as well as any external communication needs of the node. Tokio task
//! can be used as an additional node-private processing layer.
//!
//! > "Objects are kernel-modules, Tokio-Task are user-level processes"
//!
//! Objects are owned by the node and can be accessed via the `Ptr` smart
//! pointer. This pointer allows access to the concrete types, as well as
//! dyn trait based views. Other objects of the same node can be accessed using
//! [`Ptr::get_unique`] / [`Ptr::get_all`]. Events are to be scheduled on a
//! per-object basis with [`Ptr::schedule_activation_at`].
//!
//! This module additionally provides:
//!
//! - [`members`] an API to access member fields of associated objects.
//! - [`Me`] as self-initializing self-pointer so that `&self` methods on `T: Object`
//!   can gain access to `Ptr<T>` and all associated APIs.
//! - [`ObjUID`] an identifier for associated objects
//! - [`current`] / [`try_current`] an API to retrieve the currently active node.

#[cfg(feature = "mpi")]
use std::sync::atomic::AtomicU32;
use std::{
    any::{Any, TypeId, type_name},
    collections::HashMap,
    fmt::{self, Debug},
    marker::PhantomData,
    sync::{Arc, Mutex, OnceLock, Weak, atomic::AtomicU8},
};

use des_sync_utils::RwLock;

use crate::{ObjectPath, node::exec::Exec, world::World};

mod api;
mod exec;
mod lifecycle;
mod ptr;

pub mod members;

#[macro_use]
mod macros;

#[cfg(test)]
mod tests;

pub use self::api::*;
pub use self::exec::*;
pub use self::ptr::*;

type AnyBox = Box<dyn Any + Send + Sync>;

/// A pointer to the node, not just some aggreagted object.
pub type NodePtr = Arc<Node>;
/// A node ID
pub type NodeId = u32;

/// Serializes merges, so only one thread ever holds two table locks.
static MERGE: Mutex<()> = Mutex::new(());

/// The unique identifier for a node
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ObjUID {
    pub(crate) node: NodeId, // The birth node.
    pub(crate) seq: u32,     // per-node identiy
}

impl fmt::Debug for ObjUID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjUID({}.{})", self.node, self.seq)
    }
}

/// A backlink to enable an `Obj<T>` to find its containing `Ptr<Obj<T>>`.
/// Uses the UID and a backlink to the node aggregate to get the ref.
#[derive(Debug, Default)]
struct BackLink {
    uid: OnceLock<ObjUID>,            // unique across aggregates, never changes
    node_backlink: Mutex<Weak<Node>>, // rewritten on merge
}

impl BackLink {
    fn empty() -> BackLink {
        BackLink {
            uid: OnceLock::new(),
            node_backlink: Mutex::new(Weak::new()),
        }
    }
}

/// Put a `Me<Self>` field in your struct, create it with `Me::new()`, and name
/// the field in `object!(Type { field })`. It starts **uninitialized**: the
/// object's id and node are assigned by [`Node::add`]. It holds only a weak link, so it
/// creates no reference cycle.
pub struct Me<T> {
    link: Arc<BackLink>,
    _phantom: PhantomData<fn() -> T>,
}

impl<T> Me<T> {
    /// Creates a new uninitailized `&self` pointer.
    #[must_use]
    pub fn new() -> Self {
        Me {
            link: Arc::new(BackLink::empty()),
            _phantom: PhantomData,
        }
    }

    /// False until the object has been added to a node.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.link.uid.get().is_some()
    }

    /// The object's id, or None while uninitialized. It survives the node.
    #[must_use]
    pub fn uid(&self) -> Option<ObjUID> {
        self.link.uid.get().copied()
    }

    /// The node this object currently belongs to.
    ///
    /// # Panics
    ///
    /// This function panics if the self-ptr is uninitialized
    #[track_caller]
    #[must_use]
    pub fn node(&self) -> Arc<Node> {
        // Upgrade under the lock: a merge cannot free the old home before it
        // has taken this lock to rewrite it.
        let home = self.link.node_backlink.lock().unwrap().upgrade();
        match home {
            Some(inner) => inner,
            None if self.is_initialized() => panic!("node is gone, called during drop"),
            None => panic!("Me<Self> is uninitialized"),
        }
    }
}

impl<T: Send + Sync + 'static> Me<T> {
    /// A pointer to this very object. Do not store the result in the object:
    /// that is a reference cycle.
    ///
    /// # Panics
    ///
    /// This function panics if the self pointer is not initialized or
    /// the node state is corrupted.
    #[must_use]
    pub fn this(&self) -> Ptr<T> {
        let uid = self.uid().expect("no this: uid");
        self.node().find(uid).expect("no this: not found")
    }

    /// A pointer to this very object. Do not store the result in the object:
    /// that is a reference cycle.
    #[must_use]
    pub fn try_this(&self) -> Option<Ptr<T>> {
        let uid = self.uid()?;
        self.node().find(uid)
    }
}

impl<T> Default for Me<T> {
    fn default() -> Self {
        Me::new()
    }
}

impl<T> fmt::Debug for Me<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.uid() {
            Some(uid) => write!(f, "Me({uid:?})"),
            None => f.write_str("Me(uninitialized)"),
        }
    }
}

// #-------- Registration -------#

/// A helper struct for registering `dyn Trait` interfaces
/// for a concrete type. Used only in `Object::views`.
#[derive(Debug)]
pub struct Registrar<C> {
    obj: Arc<C>,
    views: HashMap<TypeId, AnyBox>,
}

impl<C: Send + Sync + 'static> Registrar<C> {
    /// Provides a view of type `U` for the concrete type `C`. This can
    /// and should be used to make `dyn Trait` views available for future
    /// use.
    ///
    /// To enables the view, provide a casting function. This should mostly
    /// be the identity function `|v| v` that creates the `dyn Trait` pointer
    /// through coercion rules.
    ///
    /// # Panics
    ///
    /// This function panics if a view `U` was already registered.
    pub fn view<U>(&mut self, cast: fn(Arc<C>) -> Arc<U>)
    where
        U: ?Sized + Send + Sync + 'static,
    {
        let previous = self
            .views
            .insert(TypeId::of::<U>(), Box::new(cast(self.obj.clone())));
        assert!(previous.is_none(), "view registered twice");
    }
}

/// The base trait for all object aggreagtion in `des`.
pub trait Object: Send + Sync + 'static {
    /// Register possible views of this object.
    ///
    /// Besides managing the object through a concrete reference such as `Ptr<Self>`,
    /// it might also be useful to provide additional views to the objects, such
    /// as `Ptr<dyn SomeTrait> where Self: SomeTrait`. To enables this, as auto-coersion
    /// is not supported for non-buildin types, register the views in this function.
    ///
    /// Note that each view must implement the `Query` trait, to be useable in combination
    /// with the retrival APIs
    fn views(registrar: &mut Registrar<Self>)
    where
        Self: Sized,
    {
        let _ = registrar;
    }

    /// A function that is run at the start of each simulation,
    /// for each module. The order in which modules are called is not guranteed
    /// but the stage numbers are. That means that all stage-0 calls for all modules
    /// happen before the first (if any) stage-1 calls. Generaly speaking, all stage-i
    /// calls finish before the first stage-i+1 call.
    ///
    /// # Example
    ///
    /// ```
    /// use des::prelude::*;
    /// # type Config = ();
    /// # type Record = u8;
    /// # fn fetch_config(s: &str, id: ObjectPath) -> Config {}
    ///
    /// struct SomeModule {
    ///     config: Config,
    ///     records: Vec<Record>,
    /// };
    ///
    /// impl Object for SomeModule {
    ///     /* ... */
    ///
    ///     fn at_sim_start(&self) {
    ///         // Do something
    ///     }
    /// }
    /// ```
    fn at_sim_start(&self) {}

    /// A callback function that is invoked should the simulation finish.
    /// All events emitted by this function will NOT be processed.
    fn at_sim_end(&self) {}

    #[doc(hidden)]
    #[must_use]
    fn type_name() -> &'static str
    where
        Self: Sized,
    {
        type_name::<Self>()
    }

    #[doc(hidden)]
    fn me(&self) -> Option<&Me<Self>>
    where
        Self: Sized,
    {
        None
    }
}

#[derive(Debug)]
struct View {
    owner: ObjUID,
    arc: AnyBox,
} // raw is a Raw<view>

struct Member {
    // Arc, not Box: raw pointers into it must survive moves of this handle.
    object: Arc<dyn Object>,
    link: Arc<BackLink>,
    state: AtomicU8,

    ty: TypeId,
    ty_name: &'static str,
}

impl Debug for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Member").finish()
    }
}

#[derive(Debug, Default)]
struct Table {
    next_obj_seq: u32,

    // Aggregation Management
    members: Vec<Arc<Member>>,
    views: HashMap<TypeId, Vec<View>>,
    // Other Variables
    path: ObjectPath,
    unwind_behaviour: UnwindBehaviour,
}

/// The Node
#[derive(Debug, Default)]
pub struct Node {
    id: NodeId,

    #[cfg(feature = "mpi")]
    lp_id: AtomicU32,
    #[cfg(feature = "mpi")]
    next_event_seq: AtomicU32,

    table: RwLock<Table>,
    world: Weak<World>,
    exec: Exec,
    /// Set once, when merged away. Points one way only, so no cycle. Once set,
    /// table will not contain any more data. However not modelled as an enum for
    /// lookup speed
    forward: OnceLock<Arc<Node>>,
}

const STATE_CREATED: u8 = 0;
const STATE_STARTED: u8 = 1;
const STATE_ENDED: u8 = 2;

impl Node {
    /// Creates a new node
    #[must_use]
    #[track_caller]
    pub fn unnamed(world: &Arc<World>) -> Arc<Self> {
        Self::new_in(ObjectPath::default(), world)
    }

    /// new
    #[must_use]
    #[track_caller]
    pub fn new(path: ObjectPath) -> Arc<Self> {
        Self::new_in(path, &World::current())
    }

    /// Creates a new node in the provided world
    #[must_use]
    pub fn new_in(path: ObjectPath, world: &Arc<World>) -> Arc<Self> {
        Arc::new(Self {
            id: world.next_node_id(),
            #[cfg(feature = "mpi")]
            lp_id: AtomicU32::new(0),
            #[cfg(feature = "mpi")]
            next_event_seq: AtomicU32::new(0),
            table: RwLock::new(Table {
                path,
                ..Default::default()
            }),
            world: Arc::downgrade(world),
            exec: Exec::default(),
            forward: OnceLock::default(),
        })
    }

    /// The internal node ID
    #[must_use]
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// The logical process ID
    #[must_use]
    #[cfg(feature = "mpi")]
    pub fn lp_id(&self) -> u32 {
        self.lp_id.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Seq
    #[must_use]
    #[cfg(feature = "mpi")]
    pub fn next_event_seq(&self) -> u32 {
        self.next_event_seq
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The number of attached objects
    #[must_use]
    pub fn member_count(&self) -> usize {
        self.table.read().members.len()
    }

    /// A handle to the global scope of this simulation.
    #[allow(clippy::missing_panics_doc)]
    #[track_caller]
    pub fn world(&self) -> Arc<World> {
        self.world.upgrade().expect("world dropped")
    }
}

impl Node {
    /// The surviving aggregate at the end of the forwarding chain.
    fn root(self: &Arc<Self>) -> Arc<Self> {
        let mut cur = self.clone();
        while let Some(next) = cur.forward.get() {
            cur = next.clone();
        }
        cur
    }

    /// Run f on the live table. `forward` is only set under the write lock,
    /// so checking it while holding a lock is race-free.
    fn read<R>(self: &Arc<Self>, f: impl FnOnce(&Arc<Self>, &Table) -> R) -> R {
        let mut cur = self.clone();
        loop {
            cur = cur.root();
            let t = cur.table.read();
            if cur.forward.get().is_none() {
                return f(&cur, &t);
            }
        }
    }

    fn link_of(self: &Arc<Self>, owner: ObjUID) -> Option<Arc<BackLink>> {
        self.read(|_, t| {
            t.members
                .iter()
                .find(|m| m.link.uid.get() == Some(&owner))
                .map(|m| m.link.clone())
        })
    }

    /// Position among the objects of the same concrete type, in add order (the winner's first after a merge).
    fn instance_of(self: &Arc<Self>, owner: ObjUID) -> Option<usize> {
        self.read(|_, t| {
            let me = t
                .members
                .iter()
                .find(|m| m.link.uid.get() == Some(&owner))?;
            Some(
                t.members
                    .iter()
                    .take_while(|m| !Arc::ptr_eq(m, me))
                    .filter(|m| m.ty == me.ty)
                    .count(),
            )
        })
    }

    fn type_name_of(self: &Arc<Self>, owner: ObjUID) -> Option<&'static str> {
        self.read(|_, t| {
            let me = t
                .members
                .iter()
                .find(|m| m.link.uid.get() == Some(&owner))?;
            Some(me.ty_name)
        })
    }

    /// Adds a new object to the node
    ///
    /// # Panics
    ///
    /// This function panics if the `Me` pointers
    /// in the provided argument are already initialized.
    pub fn add<C: Object>(self: &Arc<Self>, value: C) -> Ptr<C> {
        // (1) All possible processing runs here before the locks are taken

        // (1.1) Create the Obj<T>
        let link = match value.me() {
            Some(me) => me.link.clone(),
            None => Arc::new(BackLink::empty()),
        };
        assert!(
            link.uid.get().is_none(),
            "Me was already initialized: it can belong to one object only"
        );

        let obj = Arc::new(value);

        // (1.2) Register views locally
        let mut r = Registrar {
            obj: obj.clone(),
            views: HashMap::default(),
        };
        r.view::<C>(|c| c);
        r.view::<dyn Object>(|c| c);
        C::views(&mut r);

        // (2) Register in node
        let mut cur = self.clone();
        loop {
            // (2.1) If node was abandoned, goto next
            cur = cur.root();
            let mut t = cur.table.write();
            if cur.forward.get().is_some() {
                continue; // merged while we waited
            }

            let uid = ObjUID {
                node: cur.id,
                seq: t.next_obj_seq,
            };
            t.next_obj_seq += 1;
            link.uid.set(uid).expect("illegal state");

            // (2.2) Create backlink to newest aggregate (close fn calls)
            *link.node_backlink.lock().unwrap() = Arc::downgrade(&cur);

            // (2.3) Add views and members to table
            for (id, raw) in r.views {
                t.views.entry(id).or_default().push(View {
                    owner: uid,
                    arc: raw,
                });
            }

            // TODO
            let _type_name = C::type_name();

            t.members.push(Arc::new(Member {
                object: r.obj,
                link,
                state: AtomicU8::new(STATE_CREATED),

                ty: TypeId::of::<C>(),
                ty_name: type_name::<C>(),
            }));

            // (2.4) Create Ptr
            return Ptr {
                agg: cur.clone(),
                owner: uid,
                obj,
            };
        }
    }

    /// Absorb `other`. Existing Ptrs to either side stay valid.
    ///
    /// # Panics
    ///
    /// This function panics if there is a naming conflict
    /// or both nodes have already done async work.
    pub fn merge(self: &Arc<Self>, other: &Arc<Self>) {
        // (1) Ensure no concurrent merge
        let _serial = MERGE.lock().unwrap();
        let (win, lose) = (self.root(), other.root());

        if Arc::ptr_eq(&win, &lose) {
            return;
        }

        assert!(
            Arc::ptr_eq(&win.world(), &lose.world()),
            "cannot merge, nodes belong to different worlds"
        );
        assert_ne!(win.id, lose.id, "same node id, nodes from different world");

        // Decide before touching anything. State only changes inside merge,
        // which MERGE serializes, so this cannot go stale.
        {
            let (ws, ls) = (win.table.read(), lose.table.read());
            assert!(
                ws.path.as_str().is_empty() || ls.path.as_str().is_empty(),
                "cannot merge, both runtimes are named"
            );
        }

        assert!(!lose.exec.is_live(), "cannot merge, loser has runtime");

        let mut w = win.table.write();
        let mut l = lose.table.write();

        // (2) Copy members and views into winning aggregate and update pointers
        for m in &l.members {
            *m.link.node_backlink.lock().unwrap() = Arc::downgrade(&win);
        }
        w.members.append(&mut l.members);

        for (id, mut views) in l.views.drain() {
            w.views.entry(id).or_default().append(&mut views);
        }
        assert!(
            lose.forward.set(win.clone()).is_ok(),
            "illegal state: forward was already set"
        );
    }

    /// Checks whether two nodes are the same
    pub fn same(self: &Arc<Self>, other: &Arc<Self>) -> bool {
        Arc::ptr_eq(&self.root(), &other.root())
    }

    // # Retrieval APi

    fn ptr<U: ?Sized + Send + Sync + 'static>(self: &Arc<Self>, v: &View) -> Option<Ptr<U>> {
        let obj = v.arc.downcast_ref::<Arc<U>>()?.clone();
        Some(Ptr {
            agg: self.clone(),
            owner: v.owner,
            obj,
        })
    }

    /// Gets all objects with views matching the query.
    pub fn get_all<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Vec<Ptr<Q>> {
        self.read(|agg, t| {
            let views = t.views.get(&TypeId::of::<Q>()).into_iter().flatten();
            views.filter_map(|v| agg.ptr(v)).collect()
        })
    }

    /// The i-th object of concrete type C. `views[TypeId::of::<C>()]` holds exactly the C objects, because
    /// `add` registers every object under its own type; so the index agrees with `instance_of`.
    pub fn get_nth<C: Object>(self: &Arc<Self>, i: usize) -> Option<Ptr<C>> {
        self.read(|node, t| node.ptr(t.views.get(&TypeId::of::<C>())?.get(i)?))
    }

    /// Gets the first object with a view matching the query.
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.read(move |agg, t| {
            let views = t.views.get(&TypeId::of::<Q>()).into_iter().flatten();
            views.filter_map(|v| agg.ptr(v)).find(closure)
        })
    }

    /// Some only if exactly one object is viewable as U.
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.read(|agg, t| match t.views.get(&TypeId::of::<Q>())?.as_slice() {
            [only] => agg.ptr(only),
            _ => None,
        })
    }

    fn find<U: ?Sized + Send + Sync + 'static>(self: &Arc<Self>, owner: ObjUID) -> Option<Ptr<U>> {
        self.read(|agg, t| {
            let v = t
                .views
                .get(&TypeId::of::<U>())?
                .iter()
                .find(|v| v.owner == owner)?;
            agg.ptr(v)
        })
    }
}

/// A config that defines a nodes behaviour on startup, shutdown or panic.
///
/// The lifecycle of a node is defined as follows:
/// 1. A node is created (potentially from non-sim context)
/// 2. A node is started (`at_sim_start`)
/// 3. A node runs.
/// 4. The software panics (shutdown/restart is also treated as a panic???)
///  1. Node is either restarted or dropped
///  2. Children are droped if flag is set
///  3. Parent is informed
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct UnwindBehaviour {
    /// Indicates whether the simulation should be aborted if a panic occurs. If set to `false`
    /// the panic will be reported as an error but the simulation will continue.
    pub on_panic_abort: bool,
    /// Indicates whether a node should be restarted if it panicked. Only applicable
    /// if `on_panic_abort` is `false`. If set to `true`, panics will not be reported as errors
    pub on_panic_recover: bool,
    /// Indicates whether async tasks should be excluded from panic handling. If set to `false`
    /// async panics will be treated identically to sync panics.
    pub ignore_panics: bool,
}

impl UnwindBehaviour {
    /// The default behaviour of a subprocess node.
    ///
    /// Failures will not be recorded & restarts not attempted.
    /// Submodules will be dropped in upon panic.
    ///
    /// Handeling the failure is the resposiblity of the managing node
    /// (aka the 'parent' process).
    pub const SUBPROCESS: UnwindBehaviour = UnwindBehaviour {
        on_panic_abort: false,
        on_panic_recover: false,
        ignore_panics: true,
    };
}
