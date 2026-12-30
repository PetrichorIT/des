use std::{
    any::Any,
    fmt,
    ops::Deref,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use serde_norway::Value;

/// A generic sink for YAML value: `(old, new)` for a value source, `(None, payload)` for an event.
pub type ValueSink = Arc<dyn Fn(Option<&Value>, &Value) + Send + Sync>;

/// Build a [`ValueSink`] (the bound is what lets the closure's lifetimes be inferred).
pub(super) fn value_sink<F: Fn(Option<&Value>, &Value) + Send + Sync + 'static>(f: F) -> ValueSink {
    Arc::new(f)
}

/// A typed sink for a *value* source of type `T`, boxed for [`Traceable::connect_typed`].
#[allow(clippy::type_complexity)]
pub(super) fn prop_sink<T: 'static, F: Fn(&T, &T) + Send + Sync + 'static>(
    f: F,
) -> Box<dyn Any + Send> {
    let f: Arc<dyn Fn(&T, &T) + Send + Sync> = Arc::new(f);
    Box::new(f)
}

/// A typed sink for an *event* source of payload `A`, boxed for [`Traceable::connect_typed`].
#[allow(clippy::type_complexity)]
pub(super) fn event_sink<A: 'static, F: Fn(&A) + Send + Sync + 'static>(
    f: F,
) -> Box<dyn Any + Send> {
    let f: Arc<dyn Fn(&A) + Send + Sync> = Arc::new(f);
    Box::new(f)
}

// ====================================================================
// event sources
// ====================================================================

pub(super) enum TracingSink<A> {
    Typed(Arc<dyn Fn(&A) + Send + Sync>),
    Value(Arc<dyn Fn(&Value) + Send + Sync>),
}

impl<A> Clone for TracingSink<A> {
    fn clone(&self) -> Self {
        match self {
            TracingSink::Typed(f) => TracingSink::Typed(f.clone()),
            TracingSink::Value(f) => TracingSink::Value(f.clone()),
        }
    }
}

impl<A> fmt::Debug for TracingSink<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Typed(_) => f.debug_tuple("EventSink").field(&"Typed").finish(),
            Self::Value(_) => f.debug_tuple("EventSink").field(&"Value").finish(),
        }
    }
}

/// A list of sinks. Cheap to test for emptiness, so an unobserved source costs
/// one atomic load.
#[derive(Debug)]
pub(crate) struct Listeners<S> {
    next: AtomicU64,
    count: AtomicUsize,
    list: Mutex<Vec<(u64, S)>>,
}

impl<S> Default for Listeners<S> {
    fn default() -> Self {
        Listeners {
            next: AtomicU64::new(1),
            count: AtomicUsize::new(0),
            list: Mutex::new(Vec::new()),
        }
    }
}

impl<S> Listeners<S> {
    fn lock(&self) -> MutexGuard<'_, Vec<(u64, S)>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }

    pub(crate) fn len(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    /// A copy of the current sinks, so they can be called without any lock held.
    pub(crate) fn snapshot(&self) -> Vec<S>
    where
        S: Clone,
    {
        self.lock().iter().map(|(_, s)| s.clone()).collect()
    }

    pub(crate) fn clear(&self) {
        let mut l = self.lock();
        l.clear();
        self.count.store(0, Ordering::Release);
    }

    fn add(&self, s: S) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut l = self.lock();
        l.push((id, s));
        self.count.store(l.len(), Ordering::Release);
        id
    }
}

/// Implemented by a listener list so a [`Connection`] can remove its entry
/// without keeping the list (or the object owning it) alive.
trait Detach: Send + Sync {
    /// Detaches the sink for this UID.
    fn detach(&self, id: u64);
    /// Indicates whether the sink of this UID is still served.
    fn contains(&self, id: u64) -> bool;
}

impl<S: Clone + Send + 'static> Detach for Listeners<S> {
    fn detach(&self, id: u64) {
        let mut l = self.lock();
        l.retain(|(i, _)| *i != id);
        self.count.store(l.len(), Ordering::Release);
    }

    fn contains(&self, id: u64) -> bool {
        self.lock().iter().any(|(i, _)| *i == id)
    }
}

/// A live connection of a sink to a source.
///
/// Dropping it disconnects the sink. Call [`forget`](Connection::forget) to keep the
/// sink for the source's lifetime.
#[must_use = "dropping a Connection disconnects the sink; call .forget() to keep it connected"]
pub struct Connection {
    src: Option<Weak<dyn Detach>>,
    id: u64,
}

impl Connection {
    /// Attaches a sink to a source, returning the handle for the connetion.
    pub(crate) fn attach_to<S: Clone + Send + 'static>(
        listeners: &Arc<Listeners<S>>,
        sink: S,
    ) -> Self {
        let id = listeners.add(sink);
        let weak = Arc::downgrade(listeners);
        let w: Weak<dyn Detach> = weak;
        Connection { src: Some(w), id }
    }

    /// Disconnect now (the same as dropping).
    pub fn detach(self) {}

    /// Keep the sink connected for as long as the source lives.
    pub fn forget(mut self) {
        self.src = None;
    }

    /// Whether the sink is still connected to a live source.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.src
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|s| s.contains(self.id))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(s) = self.src.take().and_then(|w| w.upgrade()) {
            s.detach(self.id);
        }
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Connection({}, connected: {})",
            self.id,
            self.is_connected()
        )
    }
}

/// Several connections handled as one; dropping it disconnects all of them.
#[must_use = "dropping Connections disconnects every sink; call .forget() to keep them"]
#[derive(Default, Debug)]
pub struct Connections(pub Vec<Connection>);

impl Connections {
    /// Keep all sinks connected for as long as their sources lives.
    pub fn forget(self) {
        for c in self.0 {
            c.forget();
        }
    }
}

impl Deref for Connections {
    type Target = [Connection];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
