//! # Memory structure
//!
//! Ownership lies with the `Aggregate`:
//!
//! An aggregate contains in the members fields the owning pointers to the data,
//! using `Arc` to indicate the shared nature of the data ownership. This `Arc`
//! is of ref count 1. The `Link` can be uses as a self-reference from the `Ptr`
//! view.
//!
//! A values is stored as an `Obj<T>` to include the back-link in the objects
//! own signature. It can be referred to by `Ptr<Obj<T>>` for concrete types
//! and `Ptr<dyn D>` for interfaces. The objects is uniquly identified by an
//! owner ID (unique in the global scope to ensure compatibility between aggregates).
//!
//! Additionally the aggregate stores `views`. A `View` is a `dyn Ptr` to an
//! existing object, identified by the owner ID. The table mapps target views
//! to possible source canidates.
//!
//! ## Merging
//!
//! An aggregate can be obsolte and point to a new aggregate. This is nessecary
//! to preserve existing back-links. All relevant operations should be performed through
//! newest aggregate `root()` using the `read()` helper.
//!
//! # Implemenating traits
//!
//! | What | Implement on | Required? |
//! |---|---|---|
//! | [`Object`] | `T` | Yes |
//! | `Send + Sync + 'static` | `T` | Yes |
//! | Your interface trait | [`Obj<T>`] | Once per interface and type |
//! | [`Query`] | `dyn Interface` | Once per interface, with `View = Self` |
//! | [`Query`] | `T` or [`Obj<T>`] | Never by hand: every `T: Object` has it |
//! | Helpers without aggregate access | `T` (inherent `impl`) | Optional |
//! | Helpers needing `this()` | Extension trait on [`Obj<T>`] | Optional |

use std::any::{Any, TypeId, type_name};
use std::cell::LazyCell;
use std::collections::HashMap;
use std::fmt::{self, Debug};
use std::marker::PhantomData;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use des_sync_utils::RwLock;
use tokio::runtime::{Builder, RngSeed, Runtime};
use tokio::task::{JoinHandle, LocalSet};

use crate::message::Message;
use crate::module::{Props, UnwindBehaviour};
use crate::runtime::Globals;
use crate::time::Driver;
use crate::{Error, ObjectPath, random};

mod api;
mod lifecycle;
mod proc;

#[macro_use]
mod macros;

#[cfg(test)]
mod tests;

pub use self::api::*;

type AnyBox = Box<dyn Any + Send + Sync>;

/// A pointer to the node, not just some aggreagted object.
pub type NodePtr = Arc<Node>;

// NonNull is !Send/!Sync; this is sound because T is both.
struct Raw<T: ?Sized>(NonNull<T>);
unsafe impl<T: ?Sized + Send + Sync> Send for Raw<T> {}
unsafe impl<T: ?Sized + Send + Sync> Sync for Raw<T> {}

static NEXT_ID: AtomicU64 = AtomicU64::new(0);
/// Serializes merges, so only one thread ever holds two table locks.
static MERGE: Mutex<()> = Mutex::new(());

/// The unique identifier for a node
#[derive(Clone, Copy)]
pub struct ObjUID {
    uid: u64,
    type_name: &'static str,
}

impl ObjUID {
    fn new<C>(uid: u64) -> Self {
        Self {
            uid,
            type_name: type_name::<C>(),
        }
    }
    /// The numeric id, unique within the process.
    pub fn uid(&self) -> u64 {
        self.uid
    }
    /// Name of the object's concrete type (not of the view it was reached
    /// through). For diagnostics only: the text is not guaranteed stable.
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }
}

impl fmt::Debug for ObjUID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjUID({}: {})", self.uid, self.type_name())
    }
}
impl PartialEq for ObjUID {
    fn eq(&self, o: &Self) -> bool {
        self.uid == o.uid
    }
}
impl Eq for ObjUID {}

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
/// object's id and node are assigned by [`Node::add`], and until then every
/// query reports [`MeError::Uninitialized`]. It holds only a weak link, so it
/// creates no reference cycle.
pub struct Me<T> {
    link: Arc<BackLink>,
    _phantom: PhantomData<fn() -> T>,
}

impl<T> Me<T> {
    pub fn new() -> Self {
        Me {
            link: Arc::new(BackLink::empty()),
            _phantom: PhantomData,
        }
    }

    /// False until the object has been added to a node.
    pub fn is_initialized(&self) -> bool {
        self.link.uid.get().is_some()
    }

    /// The object's id, or None while uninitialized. It survives the node.
    pub fn uid(&self) -> Option<ObjUID> {
        self.link.uid.get().copied()
    }

    /// The node this object currently belongs to.
    ///
    /// # Panics
    ///
    /// This function panics if the self-ptr is uninitalized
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
    pub fn this(&self) -> Ptr<T> {
        self.try_this().expect("no this")
    }

    /// A pointer to this very object. Do not store the result in the object:
    /// that is a reference cycle.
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
            Some(uid) => write!(f, "Me({:?})", uid),
            None => f.write_str("Me(uninitialized)"),
        }
    }
}

/// A shared aggregated object pointer
pub struct Ptr<T: ?Sized> {
    agg: Arc<Node>,
    owner: ObjUID,
    obj: Arc<T>,
}

impl<T: ?Sized> Ptr<T> {
    pub fn node(&self) -> Arc<Node> {
        self.agg.root()
    }

    /// A equality not based on the deref `T` but the identity
    /// of the object itself
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.owner.uid == other.owner.uid
    }

    pub(super) fn uid(&self) -> ObjUID {
        self.owner
    }

    /// View the same object as U.
    pub fn cast<Q: ?Sized + Send + Sync + 'static>(&self) -> Option<Ptr<Q>> {
        self.agg.find(self.owner)
    }

    /// Gets all objects with views matching the query.
    pub fn get_all<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Vec<Ptr<Q>> {
        self.agg.get_all::<Q>()
    }

    /// Gets the first object with a view matching the query.
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.agg.get_first_by::<Q>(closure)
    }

    /// Some only if exactly one object is viewable as U.
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.agg.get_unique::<Q>()
    }
}

impl<T: ?Sized> Clone for Ptr<T> {
    fn clone(&self) -> Self {
        Ptr {
            agg: self.agg.clone(),
            owner: self.owner,
            obj: self.obj.clone(),
        }
    }
}

impl<T: ?Sized> Deref for Ptr<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.obj.as_ref()
    }
}

impl<T: Debug> Debug for Ptr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}

// #--------- Attributes --------#

type ConfigError = String;

pub trait AttributeValue: Send + Sync + 'static {
    /// Allows string-based configs (like CLI flags or config files) to parse into `Self`.
    fn from_str_config(s: &str) -> Result<Self, ConfigError>
    where
        Self: Sized;

    /// Optional: format back to string for inspection/logging.
    fn to_string_config(&self) -> String;
}

impl AttributeValue for String {
    fn from_str_config(s: &str) -> Result<Self, ConfigError>
    where
        Self: Sized,
    {
        Ok(s.to_string())
    }

    fn to_string_config(&self) -> String {
        self.clone()
    }
}

struct ErasedAttribute {
    typ: TypeId,
    default_value: Box<dyn Fn() -> AnyBox + Send + Sync>,
    from_str: Box<dyn Fn(&str) -> Result<AnyBox, ConfigError> + Send + Sync>,
    get: Box<dyn Fn(&dyn Any) -> AnyBox + Send + Sync>,
    set: Box<dyn Fn(&dyn Any, AnyBox) -> Result<(), ConfigError> + Send + Sync>,
}

// #-------- Registration -------#

/// A helper struct for registering `dyn Trait` interfaces
/// for a concrete type. Used only in `Object::views`.
pub struct Registrar<C> {
    obj: Arc<C>,
    views: HashMap<TypeId, AnyBox>,
    attributes: HashMap<&'static str, ErasedAttribute>,
}

impl<C: Send + Sync + 'static> Registrar<C> {
    /// Provides a view of type `U` for the concrete type `C`. This can
    /// and should be used to make `dyn Trait` views available for future
    /// use.
    ///
    /// To enables the view, provide a casting function. This should mostly
    /// be the identity function `|v| v` that creates the `dyn Trait` pointer
    /// through coercion rules.
    pub fn view<U>(&mut self, cast: fn(&C) -> &U)
    where
        U: ?Sized + Send + Sync + 'static,
    {
        let raw = Raw(NonNull::from(cast(&self.obj)));
        let previous = self.views.insert(TypeId::of::<U>(), Box::new(raw));
        assert!(previous.is_none(), "view registered twice");
    }

    /// Registers and attribute
    pub fn attr<V, FDefault, FGet, FSet>(
        &mut self,
        name: &'static str,
        default: FDefault,
        get: FGet,
        set: FSet,
    ) where
        V: AttributeValue,
        FDefault: Fn() -> V + Send + Sync + 'static,
        FGet: Fn(&C) -> V + Send + Sync + 'static,
        FSet: Fn(&C, V) -> Result<(), ConfigError> + Send + Sync + 'static,
    {
        let erased = ErasedAttribute {
            typ: TypeId::of::<V>(),
            default_value: Box::new(move || Box::new(default())),
            from_str: Box::new(|s| Ok(Box::new(V::from_str_config(s)?))),
            get: Box::new(move |obj| {
                let c = obj.downcast_ref::<C>().expect("object type mismatch");
                Box::new(get(c))
            }),
            set: Box::new(move |obj, val| {
                let c = obj.downcast_ref::<C>().expect("object type mismatch");
                let v = val
                    .downcast::<V>()
                    .map_err(|_| format!("type missmatch expected {}", type_name::<V>()))?;
                set(c, *v)
            }),
        };

        assert!(
            self.attributes.insert(name, erased).is_none(),
            "cannot register same attribute twice"
        );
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

    #[doc(hidden)]
    fn me(&self) -> Option<&Me<Self>>
    where
        Self: Sized,
    {
        None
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
    ///
    /// # Errors
    ///
    /// May return an error if the module deems the simulation has failed.
    fn at_sim_end(&self) -> Result<(), Error> {
        Ok(())
    }

    ///
    fn receive_from(&self, msg: Message) {
        let _ = msg;
    }
}

// #------ Node -------#

#[derive(Debug)]
struct View {
    owner: ObjUID,
    arc: AnyBox,
} // raw is a Raw<view>

struct Member {
    // Arc, not Box: raw pointers into it must survive moves of this handle.
    _object: Arc<dyn Send + Sync>,
    link: Arc<BackLink>,
}

impl Debug for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Member").finish()
    }
}

#[derive(Debug, Default)]
struct Table {
    // Aggregation Management
    members: Vec<Member>,
    views: HashMap<TypeId, Vec<View>>,
    // Other Variables
    globals: Weak<Globals>,
    path: ObjectPath,
    unwind_behaviour: UnwindBehaviour,
    props: Props,
    // Proc
    proc: Proc,
}

#[derive(Debug)]
struct Proc {
    activation: Option<ObjUID>,
    tasks: HashMap<u64, Arc<LocalSet>>,

    rt: LazyCell<Arc<Runtime>>,
    driver: Option<Driver>,
    joining: Vec<JoinHandle<()>>,
}

/// The Node
#[derive(Debug, Default)]
pub struct Node {
    table: RwLock<Table>,
    /// Set once, when merged away. Points one way only, so no cycle. Once set,
    /// table will not contain any more data. However not modelled as an enum for
    /// lookup speed
    forward: OnceLock<Arc<Node>>,
}

impl Node {
    /// Creates a new node
    pub fn create() -> Arc<Self> {
        Arc::new(Self {
            table: RwLock::new(Table {
                ..Default::default()
            }),
            forward: Default::default(),
        })
    }
}

const PANIC_TOKIO_RUNTIME_FAILED: &str = "failed to build tokio runtime at startup";

impl Default for Proc {
    fn default() -> Self {
        Self {
            activation: None,
            tasks: HashMap::default(),
            rt: LazyCell::new(|| {
                #[allow(unused_mut)]
                let mut builder = Builder::new_current_thread();
                #[cfg(feature = "unstable-tokio-enable-time")]
                builder.enable_time();

                Arc::new(
                    builder
                        .rng_seed(RngSeed::from_bytes(&random::<u64>().to_le_bytes()))
                        .build()
                        .expect(PANIC_TOKIO_RUNTIME_FAILED),
                )
            }),
            driver: Some(Driver::new()),
            joining: Vec::new(),
        }
    }
}

// TODO: remove or argue
unsafe impl Send for Proc {}
unsafe impl Sync for Proc {}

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

    /// Adds a new object to the node
    pub fn add<C: Object>(self: &Arc<Self>, value: C) -> Ptr<C> {
        // (1) All possible processing runs here before the locks are taken

        // (1.1) Create the Obj<T>
        let link = match value.me() {
            Some(me) => me.link.clone(),
            None => Arc::new(BackLink::empty()),
        };

        let uid = ObjUID::new::<C>(NEXT_ID.fetch_add(1, Ordering::Relaxed));
        link.uid
            .set(uid)
            .expect("Me was already initialized: it can belong to one object only");
        let obj = Arc::new(value);

        // (1.2) Register views locally
        let mut r = Registrar {
            obj: obj.clone(),
            views: HashMap::default(),
            attributes: HashMap::default(),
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

            // (2.2) Create backlink to newest aggregate (close fn calls)
            *link.node_backlink.lock().unwrap() = Arc::downgrade(&cur);

            // (2.3) Add views and members to table
            for (id, raw) in r.views {
                t.views.entry(id).or_default().push(View {
                    owner: uid,
                    arc: raw,
                });
            }
            t.members.push(Member {
                _object: r.obj,
                link,
            });

            // (2.4) Create Ptr
            return Ptr {
                agg: cur.clone(),
                owner: uid,
                obj,
            };
        }
    }

    /// Absorb `other`. Existing Ptrs to either side stay valid.
    pub fn merge(self: &Arc<Self>, other: &Arc<Self>) {
        // (1) Ensure no concurrent merge
        let _serial = MERGE.lock().unwrap();
        let (win, lose) = (self.root(), other.root());

        if Arc::ptr_eq(&win, &lose) {
            return;
        }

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

    /// Gets the first object with a view matching the query.
    pub fn get_first_by<Q: ?Sized + Send + Sync + 'static>(
        self: &Arc<Self>,
        closure: impl FnMut(&Ptr<Q>) -> bool,
    ) -> Option<Ptr<Q>> {
        self.read(move |agg, t| {
            let views = t.views.get(&TypeId::of::<Q>()).into_iter().flatten();
            views.filter_map(|v| agg.ptr(v)).filter(closure).next()
        })
    }

    /// Some only if exactly one object is viewable as U.
    pub fn get_unique<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.read(|agg, t| match t.views.get(&TypeId::of::<Q>())?.as_slice() {
            [only] => agg.ptr(only),
            _ => None,
        })
    }

    /// Some only if exactly one object is viewable as U.
    pub fn get_active<Q: ?Sized + Send + Sync + 'static>(self: &Arc<Self>) -> Option<Ptr<Q>> {
        self.read(|agg, t| {
            let view =
                t.views.get(&TypeId::of::<Q>())?.iter().find(|v| {
                    Some(v.owner.uid) == agg.table.read().proc.activation.map(|v| v.uid)
                })?;
            agg.ptr(view)
        })
    }

    fn find<U: ?Sized + Send + Sync + 'static>(self: &Arc<Self>, owner: ObjUID) -> Option<Ptr<U>> {
        self.read(|agg, t| {
            let v = t
                .views
                .get(&TypeId::of::<U>())?
                .iter()
                .find(|v| v.owner.uid == owner.uid)?;
            agg.ptr(v)
        })
    }
}
