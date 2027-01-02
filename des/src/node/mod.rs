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
    any::{Any, TypeId},
    collections::HashMap,
    fmt::{self, Debug},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, atomic::AtomicU8},
};

use des_sync_utils::RwLock;
use rand::{RngCore, SeedableRng, rngs::StdRng};

use crate::{
    ObjectPath,
    node::exec::Exec,
    world::{RngBox, World},
};

mod api;
mod bundle;
mod exec;
mod lifecycle;
mod link;
mod ptr;

pub mod members;

#[macro_use]
mod macros;

#[cfg(test)]
mod tests;

pub use self::api::*;
pub use self::bundle::*;
pub use self::exec::*;
pub use self::link::*;
pub use self::ptr::*;

type AnyBox = Box<dyn Any + Send + Sync>;

/// A pointer to the node, not just some aggreagted object.
pub type NodePtr = Arc<Node>;
/// A node ID
pub type NodeId = u32;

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
    fn me(&self) -> Option<&Me<Self>>
    where
        Self: Sized,
    {
        None
    }
}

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
#[derive(Debug)]
pub struct Node {
    id: NodeId,

    #[cfg(feature = "mpi")]
    lp_id: AtomicU32,
    #[cfg(feature = "mpi")]
    next_event_seq: AtomicU32,

    rng: RngBox,
    table: RwLock<Table>,
    world: Weak<World>,
    exec: Exec,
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
            rng: RngBox(Mutex::new(Box::new(StdRng::seed_from_u64(
                world.world_rng().next_u64(),
            )))),
            world: Arc::downgrade(world),
            exec: Exec::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn test(path: ObjectPath) -> Arc<Self> {
        Arc::new(Self {
            id: 0,
            #[cfg(feature = "mpi")]
            lp_id: AtomicU32::new(0),
            #[cfg(feature = "mpi")]
            next_event_seq: AtomicU32::new(0),
            table: RwLock::new(Table {
                path,
                ..Default::default()
            }),
            rng: RngBox(Mutex::new(Box::new(StdRng::seed_from_u64(0)))),
            world: Weak::new(),
            exec: Exec::default(),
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

    /// The node local RNG stream.
    pub fn rng(&self) -> MutexGuard<'_, Box<dyn RngCore + Send>> {
        self.rng.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A handle to the global scope of this simulation.
    #[allow(clippy::missing_panics_doc)]
    #[track_caller]
    pub fn world(&self) -> Arc<World> {
        self.world.upgrade().expect("world dropped")
    }
}

impl Node {
    /// Run f on the live table. `forward` is only set under the write lock,
    /// so checking it while holding a lock is race-free.
    fn read<R>(self: &Arc<Self>, f: impl FnOnce(&Arc<Self>, &Table) -> R) -> R {
        f(self, &self.table.read())
    }

    /// Position among the objects of the same concrete type, in add order (the winner's first after a merge).
    fn instance_of(self: &Arc<Self>, owner: ObjUID) -> Option<usize> {
        self.read(|_, t| {
            let me = t.members.iter().find(|m| m.link.uid() == Some(owner))?;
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
            let me = t.members.iter().find(|m| m.link.uid() == Some(owner))?;
            Some(me.ty_name)
        })
    }

    /// Checks whether two nodes are the same
    pub fn same(self: &Arc<Self>, other: &Arc<Self>) -> bool {
        Arc::ptr_eq(self, other)
    }

    /// Gets all objects with views matching the query.
    pub fn get_all<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Vec<Ptr<Q>> {
        self.read(|agg, t| {
            let views = t.views.get(&TypeId::of::<Q>()).into_iter().flatten();
            views.filter_map(|v| v.ptr(agg)).collect()
        })
    }

    /// The i-th object of concrete type C. `views[TypeId::of::<C>()]` holds exactly the C objects, because
    /// `add` registers every object under its own type; so the index agrees with `instance_of`.
    pub fn get_nth<C: Object>(self: &Arc<Self>, i: usize) -> Option<Ptr<C>> {
        self.read(|node, t| t.views.get(&TypeId::of::<C>())?.get(i)?.ptr(node))
    }

    /// Gets the first object with a view matching the query.
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.read(move |agg, t| {
            let views = t.views.get(&TypeId::of::<Q>()).into_iter().flatten();
            views.filter_map(|v| v.ptr(agg)).find(closure)
        })
    }

    /// Some only if exactly one object is viewable as U.
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.read(|agg, t| match t.views.get(&TypeId::of::<Q>())?.as_slice() {
            [only] => only.ptr(agg),
            _ => None,
        })
    }

    fn find<U: ?Sized + Send + Sync + 'static>(self: &Arc<Self>, owner: ObjUID) -> Option<Ptr<U>> {
        self.read(|agg, t| {
            let v = t
                .views
                .get(&TypeId::of::<U>())?
                .iter()
                .find(|v| v.uid() == Some(owner))?;
            v.ptr(agg)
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
