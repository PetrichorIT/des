use std::{
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use serde_norway::Value;

use crate::node::members::{Prop, PropType};

/// A sink that can receive updates (notify) from a property.
/// Can either receive values as is, or in their yaml repr.
pub(crate) enum PropSink<T> {
    Typed(Arc<dyn Fn(&T, &T) + Send + Sync>),
    Value(Arc<dyn Fn(&Value, &Value) + Send + Sync>),
}

impl<T> Clone for PropSink<T> {
    fn clone(&self) -> Self {
        match self {
            PropSink::Typed(f) => PropSink::Typed(f.clone()),
            PropSink::Value(f) => PropSink::Value(f.clone()),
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
        self.list.lock().unwrap_or_else(|e| e.into_inner())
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
pub trait Detach: Send + Sync {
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

/// A live connection of a sink to a source. **Dropping it disconnects the sink**;
/// call [`forget`](Connection::forget) to keep the sink for the source's lifetime.
/// It holds only a weak reference, so it neither keeps the source alive nor fails
/// if the source is gone.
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
    pub fn is_connected(&self) -> bool {
        self.src
            .as_ref()
            .and_then(|w| w.upgrade())
            .map_or(false, |s| s.contains(self.id))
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
    ///
    pub fn len(&self) -> usize {
        self.0.len()
    }

    ///
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    ///
    pub fn forget(self) {
        for c in self.0 {
            c.forget();
        }
    }
}

impl<T: PropType + Clone> Prop<T> {
    /// Observe every assignment as `(old, new)`. Fires on every set, not only when the value changed.
    ///
    /// The sink runs in the setting thread after the lock is released: it may read or set
    /// this property again (the nested notification is delivered depth-first). Concurrent
    /// setters may deliver their notifications out of order.
    pub fn observe(&self, f: impl Fn(&T, &T) + Send + Sync + 'static) -> Connection {
        Connection::attach_to(&self.obs, PropSink::Typed(Arc::new(f)))
    }

    /// Like `observe`, with `Value`s. The conversion is done once per assignment,
    /// and only if at least one such sink is connected.
    pub fn observe_value(&self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Connection {
        Connection::attach_to(&self.obs, PropSink::Value(Arc::new(f)))
    }

    /// The number of tracing observers interested in this property.
    pub fn observer_count(&self) -> usize {
        self.obs.len()
    }

    /// Disconnects all existing observers from this property.
    pub fn clear_observers(&self) {
        self.obs.clear();
    }

    pub(crate) fn notify(&self, old: &T, new: &T) {
        let mut vals: Option<(Value, Value)> = None;
        for s in self.obs.snapshot() {
            match s {
                PropSink::Typed(f) => f(old, new),
                PropSink::Value(f) => {
                    let (o, n) = vals.get_or_insert_with(|| (old.as_value(), new.as_value()));
                    f(o, n)
                }
            }
        }
    }
}
