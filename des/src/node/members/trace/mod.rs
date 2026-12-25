//! node7 trace extension: `Traceable`, an extension trait over `Members`, plus
//! the event source `Trace<A>`.
//!
//! Nothing is declared here: a member is observable if it has a `source()`
//! (every `Prop<T>`, every `Trace<A>`). Knows nothing about config.
//!
//! * a **value** source is a `Prop<T>`: sinks get `(old, new)` on assignment;
//! * an **event** source is a `Trace<A>`: sinks get `&A` when the model fires it.
//!
//! Sinks are typed (`Fn(&T, &T)` / `Fn(&A)`, no conversion cost) or generic
//! (`Value`s, computed lazily, once, and only if such a sink is connected).
//! The payload of a `Trace<A>` needs only `A: 'static`; a `Value` form is optional
//! (`Trace::with_value()`), and without it generic sinks are refused.

use std::any::{Any, type_name};
use std::fmt;
use std::sync::Arc;

use serde_norway::Value;

use crate::node::members::{
    FieldInfo, Member, Members, MembersExt, NoValueForm, Prop, PropError, PropType, SelectError,
    Source, SourceInfo, SourceKind, ValueField, yaml,
};
use crate::node::{Node, ObjUID, Ptr};

mod sink;
pub use self::sink::*;

#[cfg(test)]
mod tests;

/// An event trace source, the equivalent of ns-3's `TracedCallback`. The payload
/// is a single `A`; use a tuple or a struct for several values. `A` needs no serde
/// and no `PropType`.
#[derive(Debug)]
pub struct Trace<A: 'static> {
    sinks: Arc<Listeners<EventSink<A>>>,
    to_value: Option<fn(&A) -> Value>,
}

impl<A: 'static> Default for Trace<A> {
    fn default() -> Self {
        Trace::new()
    }
}

impl<A: 'static> Trace<A> {
    /// Typed sinks only.
    #[must_use]
    pub fn new() -> Self {
        Trace {
            sinks: Arc::new(Listeners::default()),
            to_value: None,
        }
    }

    /// Typed sinks with custom convertres.
    pub fn with_converter(to_value: fn(&A) -> Value) -> Self {
        Trace {
            sinks: Arc::new(Listeners::default()),
            to_value: Some(to_value),
        }
    }

    /// Deliver `a` to every sink, in connection order, in the calling thread.
    /// No lock is held while sinks run, so a sink may connect, disconnect or fire again.
    #[allow(clippy::missing_panics_doc)]
    pub fn fire(&self, a: &A) {
        if self.sinks.is_empty() {
            return;
        }
        let mut val: Option<Value> = None;
        for s in self.sinks.snapshot() {
            match s {
                EventSink::Typed(f) => f(a),
                EventSink::Value(f) => {
                    let conv = self
                        .to_value
                        .expect("value sinks are only connected when a converter exists");
                    f(val.get_or_insert_with(|| conv(a)));
                }
            }
        }
    }

    /// Connect a typed sink to this trace source
    pub fn connect(&self, f: impl Fn(&A) + Send + Sync + 'static) -> Connection {
        Connection::attach_to(&self.sinks, EventSink::Typed(Arc::new(f)))
    }

    /// A generic sink; refused if this source has no `Value` form.
    ///
    /// # Errors
    ///
    /// This function returns an error if no `to_value` converted was provided.
    pub fn connect_value(
        &self,
        f: impl Fn(&Value) + Send + Sync + 'static,
    ) -> Result<Connection, NoValueForm> {
        if self.to_value.is_none() {
            return Err(NoValueForm);
        }
        Ok(Connection::attach_to(
            &self.sinks,
            EventSink::Value(Arc::new(f)),
        ))
    }

    /// The number of connected sinks
    #[must_use]
    pub fn sink_count(&self) -> usize {
        self.sinks.len()
    }

    /// Detaches all sinks.
    pub fn clear_sinks(&self) {
        self.sinks.clear();
    }
}

impl<A: PropType> Trace<A> {
    /// A source whose payload can also be handed to generic sinks as a `Value`.
    pub fn with_value() -> Self {
        Trace {
            sinks: Arc::new(Listeners::default()),
            to_value: Some(<A as PropType>::as_value),
        }
    }
}

impl<A: 'static> Source for Trace<A> {
    fn source_info(&self) -> SourceInfo {
        SourceInfo {
            kind: SourceKind::Event,
            type_name: type_name::<A>(),
            value_form: self.to_value.is_some(),
        }
    }
    fn attach_value_sink(&self, sink: ValueSink) -> Result<Connection, NoValueForm> {
        self.connect_value(move |v| sink(None, v)) // an event has no old value
    }

    fn attach_typed_sink(&self, s: Box<dyn Any + Send>) -> Result<Connection, Box<dyn Any + Send>> {
        s.downcast::<Arc<dyn Fn(&A) + Send + Sync>>()
            .map(|f| self.connect(move |a| f(a)))
    }

    fn sink_count(&self) -> usize {
        self.sinks.len()
    }

    fn clear_sinks(&self) {
        self.sinks.clear();
    }
}

impl<A: 'static> Member for Trace<A> {
    fn source(&self) -> Option<&dyn Source> {
        Some(self)
    }
}

/// A [`Prop`] plus a [`Trace`] of `(old, new)` pairs. `T: Clone` is needed here and only
/// here, to hand observers the old and the new value after the lock is released; it is
/// paid only while someone observes. Both parts are private: every write goes through
/// this type, so none can skip the trace.
pub struct Traced<T: PropType + Clone> {
    prop: Prop<T>,
    trace: Trace<(T, T)>,
}

fn pair_value<T: PropType>(c: &(T, T)) -> Value {
    yaml::seq(vec![c.0.as_value(), c.1.as_value()])
}

impl<T: PropType + Clone> Traced<T> {
    /// Creates a new prop that is traced.
    #[must_use]
    pub fn new(prop: Prop<T>) -> Self {
        Traced {
            prop,
            trace: Trace::with_converter(pair_value::<T>),
        }
    }

    /// Retrieves the contained value by cloning it.
    pub fn get(&self) -> T {
        self.prop.get()
    }

    /// See [`Prop::with`].
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.prop.with(f)
    }

    /// See [`Prop::value`].
    pub fn value(&self) -> Value {
        self.prop.value()
    }

    /// See [`Prop::is_construct_only`].
    pub fn is_construct_only(&self) -> bool {
        self.prop.is_construct_only()
    }

    /// See [`Prop::is_frozen`].
    pub fn is_frozen(&self) -> bool {
        self.prop.is_frozen()
    }

    /// See [`Prop::freeze`].
    pub fn freeze(&self) {
        self.prop.freeze();
    }

    /// See [`Prop::check`].
    ///
    /// # Errors
    ///
    /// See [`Prop::check`].
    pub fn check(&self, v: &Value) -> Result<(), PropError> {
        self.prop.check(v)
    }

    /// Sets the value of the `Prop`. See [`Prop::set`] for more information.
    ///
    /// Observers see `(old, new)` after the lock is released, on every successful set.
    /// # Errors
    ///
    /// See [`Prop::set`].
    pub fn set(&self, v: T) -> Result<(), PropError> {
        let new = (self.trace.sink_count() > 0).then(|| v.clone()); // one clone, only when observed
        let old = self.prop.replace(v)?; // old taken in the same critical section
        if let Some(new) = new {
            self.trace.fire(&(old, new));
        }
        Ok(())
    }

    /// Updates the value in-place. See [`Prop::update`] for more information,
    ///
    /// Observers see old and new (two clones, only when observed). Honours freezing.
    /// # Errors
    ///
    /// See [`Prop::update`].
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> Result<R, PropError> {
        if self.trace.sink_count() == 0 {
            return self.prop.update(f);
        }
        let (r, old, new) = self.prop.update(|v| {
            let o = v.clone();
            let r = f(v);
            (r, o, v.clone())
        })?;
        self.trace.fire(&(old, new));
        Ok(r)
    }

    /// See [`Prop::assign`]. Includes the tracing functionality of [`Traced::set`].
    ///
    /// # Errors
    ///
    /// See [`Prop::assign`].
    pub fn assign(&self, v: Box<dyn PropType>) -> Result<(), PropError> {
        let t = self.prop.convert_checked(v)?;
        self.set(t)
    }

    /// Adds a tracing sink to this `Source`. The sink will be called on each value
    /// assigment, even if `PartialEq::eq` is the same. The sink will be called
    /// with the old and new value as arguments.
    ///
    /// Values will be provided as clones of type `T`.
    pub fn observe(&self, f: impl Fn(&T, &T) + Send + Sync + 'static) -> Connection {
        self.trace.connect(move |c| f(&c.0, &c.1))
    }

    /// Adds a tracing sink to this `Source`. The sink will be called on each value
    /// assigment, even if `PartialEq::eq` is the same. The sink will be called
    /// with the old and new value as arguments.
    ///
    /// Values will be provided as YAML encoded value
    #[allow(clippy::missing_panics_doc)]
    pub fn observe_value(&self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Connection {
        self.trace
            .connect_value(move |v| match yaml::as_pair(v) {
                Some((o, n)) => f(o, n),
                None => debug_assert!(false, "a Traced converter always yields a pair"),
            })
            .expect("a Traced trace is built with a converter, illegal state")
    }
}

impl<T: PropType + Clone + fmt::Debug> fmt::Debug for Traced<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Traced")
            .field("prop", &self.prop)
            .field("observers", &self.trace.sink_count())
            .finish()
    }
}

impl<T: PropType + Clone> ValueField for Traced<T> {
    fn field_info(&self) -> FieldInfo {
        self.prop.field_info()
    }
    fn field_get_value(&self) -> Value {
        self.value()
    }
    fn field_assign_value(&self, v: Box<dyn PropType>) -> Result<(), PropError> {
        self.assign(v)
    } // through `set`: traced
    fn field_check_value(&self, v: &Value) -> Result<(), PropError> {
        self.check(v)
    }
    fn field_freeze(&self) {
        self.freeze();
    }
}

impl<T: PropType + Clone> Source for Traced<T> {
    fn source_info(&self) -> SourceInfo {
        SourceInfo {
            kind: SourceKind::Value,
            type_name: type_name::<T>(),
            value_form: true,
        }
    }
    fn attach_value_sink(&self, sink: ValueSink) -> Result<Connection, NoValueForm> {
        Ok(self.observe_value(move |o, n| sink(Some(o), n)))
    }
    fn attach_typed_sink(&self, s: Box<dyn Any + Send>) -> Result<Connection, Box<dyn Any + Send>> {
        s.downcast::<Arc<dyn Fn(&T, &T) + Send + Sync>>()
            .map(|f| self.observe(move |o, n| f(o, n)))
    }
    fn sink_count(&self) -> usize {
        self.trace.sink_count()
    }
    fn clear_sinks(&self) {
        self.trace.clear_sinks();
    }
}

impl<T: PropType + Clone> Member for Traced<T> {
    fn field(&self) -> Option<&dyn ValueField> {
        Some(self)
    }
    fn source(&self) -> Option<&dyn Source> {
        Some(self)
    }
}

/// Connect sinks to the observable members of any object that has a member table.
pub trait Traceable: Members {
    /// Run `f` on the source `name`. A field member is the field itself; an accessor
    /// member exists only for the duration of the call (so is its declared `source`).
    ///
    /// # Errors
    ///
    /// TODO: clean up tracing API
    fn with_source<R>(
        &self,
        name: &str,
        f: impl FnOnce(&dyn Source) -> R,
    ) -> Result<R, TraceError> {
        let unknown = |m: &Self| TraceError::UnknownSource {
            source: name.into(),
            known: m.observable_names(),
        };
        let Some(i) = self.type_info().members.iter().position(|m| m.name == name) else {
            return Err(unknown(self));
        };
        self.with_member(i, |m| match m.source() {
            Some(s) => Ok(f(s)),
            None => Err(unknown(self)),
        })
    }

    /// A generic sink. For a value source it gets `(Some(old), new)`, for an event `(None, payload)`.
    ///
    /// # Errors
    ///
    /// May fail if the provide sink is refused by the source.
    fn connect_value(&self, name: &str, sink: ValueSink) -> Result<Connection, TraceError> {
        self.with_source(name, |s| s.attach_value_sink(sink))?
            .map_err(|NoValueForm| TraceError::NoValueForm {
                source: name.into(),
            })
    }

    /// Connect a typed sink built with [`prop_sink`] or [`event_sink`].
    ///
    /// # Errors
    ///
    /// May fail if the provided sink is of the wrong type
    fn connect_typed(
        &self,
        name: &str,
        sink: Box<dyn Any + Send>,
    ) -> Result<Connection, TraceError> {
        self.with_source(name, |s| {
            s.attach_typed_sink(sink)
                .map_err(|_| s.source_info().type_name)
        })?
        .map_err(|t| TraceError::SinkType {
            source: name.into(),
            expected: format!("Fn(&{t})"),
        })
    }

    /// Remove every sink from every source of this object.
    fn disconnect_all(&self) {
        for i in 0..self.type_info().members.len() {
            self.with_member(i, |m| {
                if let Some(s) = m.source() {
                    s.clear_sinks();
                }
            });
        }
    }
}

impl<T: Members + ?Sized> Traceable for T {}

// ====================================================================
// helpers
// ====================================================================

/// A generic sink: `(old, new)` for a value source, `(None, payload)` for an event.
pub type ValueSink = Arc<dyn Fn(Option<&Value>, &Value) + Send + Sync>;

/// Build a [`ValueSink`] (the bound is what lets the closure's lifetimes be inferred).
pub fn value_sink<F: Fn(Option<&Value>, &Value) + Send + Sync + 'static>(f: F) -> ValueSink {
    Arc::new(f)
}

/// A typed sink for a *value* source of type `T`, boxed for [`Traceable::connect_typed`].
#[allow(clippy::type_complexity)]
pub fn prop_sink<T: 'static, F: Fn(&T, &T) + Send + Sync + 'static>(f: F) -> Box<dyn Any + Send> {
    let f: Arc<dyn Fn(&T, &T) + Send + Sync> = Arc::new(f);
    Box::new(f)
}

/// A typed sink for an *event* source of payload `A`, boxed for [`Traceable::connect_typed`].
#[allow(clippy::type_complexity)]
pub fn event_sink<A: 'static, F: Fn(&A) + Send + Sync + 'static>(f: F) -> Box<dyn Any + Send> {
    let f: Arc<dyn Fn(&A) + Send + Sync> = Arc::new(f);
    Box::new(f)
}

// ====================================================================
// event sources
// ====================================================================

enum EventSink<A> {
    Typed(Arc<dyn Fn(&A) + Send + Sync>),
    Value(Arc<dyn Fn(&Value) + Send + Sync>),
}

impl<A> Clone for EventSink<A> {
    fn clone(&self) -> Self {
        match self {
            EventSink::Typed(f) => EventSink::Typed(f.clone()),
            EventSink::Value(f) => EventSink::Value(f.clone()),
        }
    }
}

impl<A> fmt::Debug for EventSink<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Typed(_) => f.debug_tuple("EventSink").field(&"Typed").finish(),
            Self::Value(_) => f.debug_tuple("EventSink").field(&"Value").finish(),
        }
    }
}

// ====================================================================
// errors and context
// ====================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum TraceError {
    UnknownSource {
        source: String,
        known: Vec<&'static str>,
    },
    /// The sink's type does not fit the source (`expected` is the signature the source takes).
    SinkType {
        source: String,
        expected: String,
    },
    /// A generic sink was connected to a source whose payload has no `Value` form.
    NoValueForm {
        source: String,
    },
    NoMatch {
        type_name: String,
    },
    Ambiguous {
        type_name: String,
        candidates: Vec<&'static str>,
    },
}
impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TraceError::UnknownSource { source, known } => write!(
                f,
                "unknown trace source {source:?} (known: {})",
                known.join(", ")
            ),
            TraceError::SinkType { source, expected } => {
                write!(f, "trace source {source:?} takes a sink of type {expected}")
            }
            TraceError::NoValueForm { source } => write!(
                f,
                "trace source {source:?} has no Value form; connect a typed sink instead"
            ),
            TraceError::NoMatch { type_name } => {
                write!(f, "no traceable object of type {type_name:?}")
            }
            TraceError::Ambiguous {
                type_name,
                candidates,
            } => write!(
                f,
                "type name {type_name:?} is ambiguous (matches: {})",
                candidates.join(", ")
            ),
        }
    }
}
impl std::error::Error for TraceError {}

/// Who fired: the replacement for ns-3's context string. The type name is the
/// declared one, so it is stable across compiler versions.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// The object that dispatched this tracing event.
    pub uid: ObjUID,
    /// The fields type name.
    pub type_name: &'static str,
    /// The fields source kind.
    pub source: &'static str,
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}.{}", self.type_name, self.uid.id(), self.source)
    }
}

// ====================================================================
// walking a node
// ====================================================================

/// Every object of the node that has at least one observable member.
pub fn traceables(node: &Arc<Node>) -> Vec<Ptr<dyn Members>> {
    node.get_all::<dyn Members>()
        .into_iter()
        .filter(|p| p.is_traceable())
        .collect()
}

fn targets(node: &Arc<Node>, ty: &str) -> Result<Vec<Ptr<dyn Members>>, TraceError> {
    node.select(ty, |m| m.is_traceable()).map_err(|e| match e {
        SelectError::NoMatch => TraceError::NoMatch {
            type_name: ty.into(),
        },
        SelectError::Ambiguous(candidates) => TraceError::Ambiguous {
            type_name: ty.into(),
            candidates,
        },
    })
}

fn context_of(t: &Ptr<dyn Members>, name: &str) -> Result<Context, TraceError> {
    let i = t
        .type_info()
        .members
        .iter()
        .position(|m| m.name == name)
        .ok_or_else(|| TraceError::UnknownSource {
            source: name.into(),
            known: t.observable_names(),
        })?;
    Ok(Context {
        uid: t.uid(),
        type_name: t.type_info().name,
        source: t.type_info().members[i].name,
    })
}

/// Connect a generic sink to a source on every traceable object of a type. The sink
/// learns who fired through its [`Context`]. All or nothing: if any object refuses,
/// the connections already made are dropped, which disconnects them.
///
/// # Errors
///
/// This function may fail. Review `TraceError` for more information.
pub fn connect_on_type(
    node: &Arc<Node>,
    ty: &str,
    source: &str,
    sink: impl Fn(&Context, Option<&Value>, &Value) + Send + Sync + 'static,
) -> Result<Connections, TraceError> {
    let sink = Arc::new(sink);
    let mut out = Connections::default();
    for t in targets(node, ty)? {
        let ctx = context_of(&t, source)?;
        let s = sink.clone();
        out.0
            .push(t.connect_value(source, value_sink(move |o, n| s(&ctx, o, n)))?);
    }
    Ok(out)
}

/// Like `connect_on_type`, with a typed sink on value sources of type `T`.
///
/// # Errors
///
/// This function may fail. Review `TraceError` for more information.
pub fn connect_prop_on_type<T: PropType + Clone>(
    node: &Arc<Node>,
    ty: &str,
    source: &str,
    sink: impl Fn(&Context, &T, &T) + Send + Sync + 'static,
) -> Result<Connections, TraceError> {
    let sink = Arc::new(sink);
    let mut out = Connections::default();
    for t in targets(node, ty)? {
        let ctx = context_of(&t, source)?;
        let s = sink.clone();
        out.0
            .push(t.connect_typed(source, prop_sink(move |o: &T, n: &T| s(&ctx, o, n)))?);
    }
    Ok(out)
}

/// Like `connect_on_type`, with a typed sink on event sources of payload `A`.
///
/// # Errors
///
/// This function may fail. Review `TraceError` for more information.
pub fn connect_event_on_type<A: 'static>(
    node: &Arc<Node>,
    ty: &str,
    source: &str,
    sink: impl Fn(&Context, &A) + Send + Sync + 'static,
) -> Result<Connections, TraceError> {
    let sink = Arc::new(sink);
    let mut out = Connections::default();
    for t in targets(node, ty)? {
        let ctx = context_of(&t, source)?;
        let s = sink.clone();
        out.0
            .push(t.connect_typed(source, event_sink(move |a: &A| s(&ctx, a)))?);
    }
    Ok(out)
}

/// Remove every sink from every traceable object of the node. Call at the end of a
/// simulation to break reference cycles through sinks that hold `Ptr`s.
pub fn disconnect_all(node: &Arc<Node>) -> usize {
    let all = traceables(node);
    for t in &all {
        t.disconnect_all();
    }
    all.len()
}

/// `Type#id.Source: <kind> <type> [n sinks] help`, in object then declaration order.
pub fn describe_sources(node: &Arc<Node>) -> Vec<String> {
    let mut out = Vec::new();
    for p in traceables(node) {
        for i in 0..p.type_info().members.len() {
            let meta = &p.type_info().members[i];
            let line = p.with_member(i, |m| {
                let s = m.source()?;
                let typed_only = if s.source_info().value_form {
                    ""
                } else {
                    ", typed only"
                };
                Some(format!(
                    "{}#{}.{}: {} [{} sinks{typed_only}] {}",
                    p.type_info().name,
                    p.uid().id(),
                    meta.name,
                    s.source_info().type_name,
                    s.sink_count(),
                    meta.help
                ))
            });
            out.extend(line);
        }
    }
    out
}

/// Render a value for logs.
pub fn show(v: Option<&Value>) -> String {
    v.map_or_else(|| "-".into(), yaml::to_string)
}
