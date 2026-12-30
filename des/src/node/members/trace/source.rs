use std::{
    any::{Any, type_name},
    fmt,
    sync::Arc,
};

use serde_norway::Value;

use crate::node::members::{
    FieldInfo, Member, Prop, PropError, PropType, ValueField,
    trace::{Connection, Listeners, NoValueForm, TracingSink, ValueSink},
    yaml,
};

/// A view of a field that enable usage as a tracing source.
pub trait Source: Send + Sync {
    /// Type information regarding the underlying field.
    fn source_info(&self) -> SourceInfo;
    /// Attaches a tracing sink that consumes YAML values.
    ///
    /// # Errors
    ///
    /// If the attach fails, returns an error.
    fn attach_value_sink(&self, sink: ValueSink) -> Result<Connection, NoValueForm>;
    /// Attaches a tracing sink that consume the underlying type `T` directly. The
    /// sink must be provided in an type-erased state `Box::new(my_sink_for_type_t)`
    /// to maintain dyn-compatibility.
    ///
    /// # Errors
    ///
    /// If the attach fails, returns the sink.
    fn attach_typed_sink(
        &self,
        sink: Box<dyn Any + Send>,
    ) -> Result<Connection, Box<dyn Any + Send>>;
    /// The number of connected sinks.
    fn sink_count(&self) -> usize;
    /// Detaches all active tracing sinks.
    fn clear_sinks(&self);
}

/// Type metadata for trace sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceInfo {
    /// The fields type name.
    pub type_name: &'static str,
    /// The kind of trace source.
    pub kind: SourceKind,
    /// TODO: find out
    pub value_form: bool,
}

/// The source of the tracing invocation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// A value change in a traced field. Sinks will be provided with an old and a new
    /// value. Sink signatures should mirror `Fn(&T, &T)`
    Value,
    /// A tracing invocation that is not bound to a specific value. Each update
    /// will only be provided with one argument of type `T`. Useful for non-field
    /// tracing (e.g. PCAP captures)
    Event,
}

/// An event trace source with payload `A`.
///
/// This is the bottom-level primitive to dispatch tracing events. There are no
/// requirements for the payload `A` as untyped sinks are only supported when a
/// `converter` is provided. Typed sinks have no type-level requirements.
#[derive(Debug)]
pub struct Trace<A: 'static> {
    sinks: Arc<Listeners<TracingSink<A>>>,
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

    /// Deliver `payload` to every sink, in connection order, in the calling thread.
    #[allow(clippy::missing_panics_doc)]
    pub fn fire(&self, payload: &A) {
        if self.sinks.is_empty() {
            return;
        }
        let mut val: Option<Value> = None;
        for s in self.sinks.snapshot() {
            match s {
                TracingSink::Typed(f) => f(payload),
                TracingSink::Value(f) => {
                    let conv = self
                        .to_value
                        .expect("value sinks are only connected when a converter exists");
                    f(val.get_or_insert_with(|| conv(payload)));
                }
            }
        }
    }

    /// Connect a typed sink to this trace source
    pub fn trace_typed(&self, f: impl Fn(&A) + Send + Sync + 'static) -> Connection {
        Connection::attach_to(&self.sinks, TracingSink::Typed(Arc::new(f)))
    }

    /// A generic sink; refused if this source has no `Value` form.
    ///
    /// # Errors
    ///
    /// This function returns an error if no `to_value` converted was provided.
    pub fn trace_untyped(
        &self,
        f: impl Fn(&Value) + Send + Sync + 'static,
    ) -> Result<Connection, NoValueForm> {
        if self.to_value.is_none() {
            return Err(NoValueForm);
        }
        Ok(Connection::attach_to(
            &self.sinks,
            TracingSink::Value(Arc::new(f)),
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
        self.trace_untyped(move |v| sink(None, v)) // an event has no old value
    }

    fn attach_typed_sink(&self, s: Box<dyn Any + Send>) -> Result<Connection, Box<dyn Any + Send>> {
        s.downcast::<Arc<dyn Fn(&A) + Send + Sync>>()
            .map(|f| self.trace_typed(move |a| f(a)))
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

/// A [`Prop<T>`] with emits tracing events of payload `(old, new)`.
///
/// The trait bound `T: Clone` is needed here, to enable a lock free tracing operation.
/// This type mirrors the `Prop` API with tracing operations added to the relevant procedures.
pub struct TracedProp<T: PropType + Clone> {
    prop: Prop<T>,
    trace: Trace<(T, T)>,
}

fn pair_value<T: PropType>(c: &(T, T)) -> Value {
    yaml::seq(vec![c.0.as_value(), c.1.as_value()])
}

impl<T: PropType + Clone> TracedProp<T> {
    /// Creates a new prop that is traced.
    #[must_use]
    pub fn new(prop: Prop<T>) -> Self {
        TracedProp {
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

    /// See [`Prop::assign`]. Includes the tracing functionality of [`TracedProp::set`].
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
    pub fn trace_typed(&self, f: impl Fn(&T, &T) + Send + Sync + 'static) -> Connection {
        self.trace.trace_typed(move |c| f(&c.0, &c.1))
    }

    /// Adds a tracing sink to this `Source`. The sink will be called on each value
    /// assigment, even if `PartialEq::eq` is the same. The sink will be called
    /// with the old and new value as arguments.
    ///
    /// Values will be provided as YAML encoded value
    #[allow(clippy::missing_panics_doc)]
    pub fn trace_untyped(&self, f: impl Fn(&Value, &Value) + Send + Sync + 'static) -> Connection {
        self.trace
            .trace_untyped(move |v| match yaml::as_pair(v) {
                Some((o, n)) => f(o, n),
                None => debug_assert!(false, "a Traced converter always yields a pair"),
            })
            .expect("a Traced trace is built with a converter, illegal state")
    }
}

impl<T: PropType + Clone + fmt::Debug> fmt::Debug for TracedProp<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Traced")
            .field("prop", &self.prop)
            .field("observers", &self.trace.sink_count())
            .finish()
    }
}

impl<T: PropType + Clone> ValueField for TracedProp<T> {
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

impl<T: PropType + Clone> Source for TracedProp<T> {
    fn source_info(&self) -> SourceInfo {
        SourceInfo {
            kind: SourceKind::Value,
            type_name: type_name::<T>(),
            value_form: true,
        }
    }
    fn attach_value_sink(&self, sink: ValueSink) -> Result<Connection, NoValueForm> {
        Ok(self.trace_untyped(move |o, n| sink(Some(o), n)))
    }
    fn attach_typed_sink(&self, s: Box<dyn Any + Send>) -> Result<Connection, Box<dyn Any + Send>> {
        s.downcast::<Arc<dyn Fn(&T, &T) + Send + Sync>>()
            .map(|f| self.trace_typed(move |o, n| f(o, n)))
    }
    fn sink_count(&self) -> usize {
        self.trace.sink_count()
    }
    fn clear_sinks(&self) {
        self.trace.clear_sinks();
    }
}

impl<T: PropType + Clone> Member for TracedProp<T> {
    fn field(&self) -> Option<&dyn ValueField> {
        Some(self)
    }
    fn source(&self) -> Option<&dyn Source> {
        Some(self)
    }
}
