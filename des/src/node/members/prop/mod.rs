//! node5 value layer: `PropType`, `Prop<T>`, and the observer plumbing.
//!
//! Shared substrate of the two extensions `node5_config` (the `Configurable`
//! view) and `node5_trace` (the `Traceable` view), which do not depend on each
//! other. Nothing here knows about nodes or views.
//!
//! All serde calls live in the `yaml` module at the bottom. The default backend
//! is the real `serde` + `serde_norway`; `--cfg feature="shim"` swaps in a small
//! stand-in for offline testing.
#![allow(unexpected_cfgs)]

use std::any::{Any, type_name};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_norway::Value;

use crate::node::members::trace::Traced;
use crate::node::members::{Member, ValueField};

#[cfg(test)]
mod tests;

/// A composite of `Any`, `Serialize` and `Deserialize`, implementable on its own.
///
/// Every `Serialize + DeserializeOwned + Any + Send` type gets it automatically.
/// A type that is not serde-capable implements it by hand, but only if the type
/// is local to the implementing crate.
pub trait PropType: Any + Send {
    /// Reliably transforms the property's value into a `Value`. If no
    /// serialization is possible, a placeholder value is returned.
    fn as_value(&self) -> Value;

    /// Transform a typed prop into another typed prop. On failure the original
    /// box is handed back untouched.
    ///
    /// # Errors
    ///
    /// If the transfomation is not possible, return the provide argument as is.
    fn transform(value: Box<dyn PropType>) -> Result<Box<Self>, Box<dyn PropType>>
    where
        Self: Sized,
    {
        Err(value)
    }
}

impl<T: DeserializeOwned + Serialize + Any + Send> PropType for T {
    fn as_value(&self) -> Value {
        yaml::to_value(self)
            .unwrap_or_else(|e| yaml::string(format!("<unserializable {}: {e}>", type_name::<T>())))
    }

    fn transform(value: Box<dyn PropType>) -> Result<Box<Self>, Box<dyn PropType>> {
        // `&*value`, not `&value`: the box itself is also an `Any`.
        if !(&*value as &dyn Any).is::<Value>() {
            return Err(value);
        }
        let any: Box<dyn Any> = value; // trait upcasting, stable since Rust 1.86
        let yaml = any.downcast::<Value>().expect("type was just checked");
        match yaml::from_value::<T>((*yaml).clone()) {
            Ok(typed) => Ok(Box::new(typed)),
            Err(_) => Err(yaml),
        }
    }
}

pub(super) fn convert<T: PropType>(value: Box<dyn PropType>) -> Result<Box<T>, Box<dyn PropType>> {
    if (&*value as &dyn Any).is::<T>() {
        let any: Box<dyn Any> = value;
        return Ok(any.downcast::<T>().expect("type was just checked"));
    }
    T::transform(value)
}

// ====================================================================
// shared helpers
// ====================================================================

/// The last `::` segment of a type path.
#[must_use]
pub fn short_type_name(full: &str) -> &str {
    full.rsplit("::").next().unwrap_or(full)
}

/// Matches a full type path, or its last `::` segment. Types with generic
/// arguments only match by full path.
#[must_use]
pub fn matches_type(full: &str, pattern: &str) -> bool {
    full == pattern || short_type_name(full) == pattern
}

// ====================================================================
// Prop<T>
// ====================================================================

type Validator<T> = Box<dyn Fn(&T) -> Result<(), String> + Send + Sync>;

/// A property or statistic with its own interior mutability, an optional
/// validator, and observers.
///
/// A `Mutex` rather than an `RwLock`: `PropType` only promises `Send`.
/// `T: Clone` is needed to hand observers the old and the new value after the
/// lock is released; it is only paid for while someone observes.
pub struct Prop<T: PropType> {
    value: Arc<Mutex<T>>,
    construct_only: bool,
    frozen: AtomicBool,
    validator: Option<Validator<T>>,
}

impl<T: PropType> Prop<T> {
    /// Kind comes from `default.is_statistic()`.
    pub fn new(default: T) -> Self {
        Self::build(default, false)
    }

    /// A property that can be set until [`freeze`](Prop::freeze) is called.
    pub fn construct_only(default: T) -> Self {
        Self::build(default, true)
    }

    /// Force the property kind, whatever the type says.
    pub fn property(default: T) -> Self {
        Self::build(default, false)
    }

    /// Reject values for which `f` returns `Err`, on every route that sets the
    /// value (typed, `Value`, text). The initial value is not checked.
    #[must_use]
    pub fn validated(
        mut self,
        f: impl Fn(&T) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.validator = Some(Box::new(f));
        self
    }

    fn build(default: T, construct_only: bool) -> Self {
        Prop {
            value: Arc::new(Mutex::new(default)),
            construct_only,
            frozen: AtomicBool::new(false),
            validator: None,
        }
    }
    // A panic while holding the lock must not make the value unreadable forever.
    fn lock(&self) -> MutexGuard<'_, T> {
        self.value.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn frozen_now(&self) -> bool {
        self.construct_only && self.frozen.load(Ordering::Acquire)
    }

    fn validate(&self, v: &T) -> Result<(), PropError> {
        match &self.validator {
            Some(f) => f(v).map_err(PropError::Invalid),
            None => Ok(()),
        }
    }

    /// Indicates whether a prop is construct only.
    pub fn is_construct_only(&self) -> bool {
        self.construct_only
    }

    /// Indicates whether a prop is frozen.
    pub fn is_frozen(&self) -> bool {
        self.frozen_now()
    }

    /// Lock construct-only properties. Acts as a barrier: a `set` that passed the
    /// check earlier has finished when this returns.
    pub fn freeze(&self) {
        let _g = self.lock();
        self.frozen.store(true, Ordering::Release);
    }

    /// Read without cloning. The closure runs under the lock: do not touch this property inside it.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.lock())
    }

    /// The current value as a `Value`.
    pub fn value(&self) -> Value {
        self.lock().as_value()
    }

    /// Validate, check freezing, store.
    ///
    /// # Errors
    ///
    /// Fails if the prop is frozen or the validator fails.
    pub fn set(&self, v: T) -> Result<(), PropError> {
        self.replace(v).map(drop)
    }

    /// Like `set`, but hands back the previous value, taken in the same critical section.
    ///
    /// # Errors
    ///
    /// Fails if the prop is frozen or the validation fails.
    pub fn replace(&self, v: T) -> Result<T, PropError> {
        if self.frozen_now() {
            return Err(PropError::Frozen);
        }
        self.validate(&v)?;
        let mut g = self.lock();
        Ok(std::mem::replace(&mut *g, v))
    }

    /// Mutate in place, e.g. to count. Honours freezing; the validator is not consulted.
    /// The closure runs under the lock: do not touch this property inside it.
    ///
    /// # Errors
    ///
    /// Fails if the prop is frozen.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> R) -> Result<R, PropError> {
        let mut g = self.lock();
        if self.frozen_now() {
            return Err(PropError::Frozen);
        }
        Ok(f(&mut *g))
    }

    pub(super) fn convert_checked(&self, v: Box<dyn PropType>) -> Result<T, PropError> {
        if self.frozen_now() {
            return Err(PropError::Frozen);
        }
        match convert::<T>(v) {
            Ok(b) => Ok(*b),
            Err(orig) => Err(PropError::Type {
                expected: type_name::<T>(),
                got: yaml::to_string(&(*orig).as_value()),
            }),
        }
    }

    /// Would `assign` succeed? Converts a clone and discards it.
    ///
    /// # Errors
    ///
    /// Fails if an assigment would fail.
    pub fn check(&self, v: &Value) -> Result<(), PropError> {
        let t = self.convert_checked(Box::new(v.clone()))?;
        self.validate(&t)
    }

    /// Set from any boxed `PropType` (usually a `Value`).
    ///
    /// # Errors
    ///
    /// Fails if either the validator or the freezing state does
    /// not allow this operation.
    pub fn assign(&self, v: Box<dyn PropType>) -> Result<(), PropError> {
        let t = self.convert_checked(v)?;
        self.set(t)
    }
}

impl<T: PropType + Clone> Prop<T> {
    /// Retrieves the value by cloning it.
    pub fn get(&self) -> T {
        self.lock().clone()
    }

    /// Make the property's changes observable.
    pub fn traced(self) -> Traced<T> {
        Traced::new(self)
    }
}

impl<T: PropType + Clone> Member for Prop<T> {
    fn field(&self) -> Option<&dyn ValueField> {
        Some(self)
    }
}

impl<T: PropType + fmt::Debug> fmt::Debug for Prop<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prop")
            .field("value", &self.value)
            .field("frozen", &self.frozen)
            .field("construct_only", &self.construct_only)
            .finish_non_exhaustive()
    }
}

// TODO: Make Props cloneable (shared mutext shared validator etc)

// ====================================================================
// backend: the only code that touches serde
// ====================================================================

pub(crate) mod yaml {
    pub(crate) use serde::{Serialize, de::DeserializeOwned};
    use serde_norway::{Error, Value};

    /// The two elements of a two-element sequence (how a `Traced` hands over `(old, new)`).
    pub(crate) fn as_pair(v: &Value) -> Option<(&Value, &Value)> {
        match v {
            Value::Sequence(s) if s.len() == 2 => Some((&s[0], &s[1])),
            _ => None,
        }
    }

    pub(crate) fn to_value<T: Serialize + ?Sized>(v: &T) -> Result<Value, Error> {
        serde_norway::to_value(v)
    }

    pub(crate) fn from_value<T: DeserializeOwned>(v: Value) -> Result<T, Error> {
        serde_norway::from_value(v)
    }

    pub(crate) fn parse(s: &str) -> Result<Value, Error> {
        serde_norway::from_str(s)
    }

    pub(crate) fn to_string(v: &Value) -> String {
        serde_norway::to_string(v)
            .map_or_else(|_| "<unprintable>".into(), |s| s.trim_end().to_string())
    }

    pub(crate) fn string(s: impl Into<String>) -> Value {
        Value::String(s.into())
    }

    #[cfg(test)]
    pub(crate) fn int(i: i64) -> Value {
        Value::Number(i.into())
    }

    pub(crate) fn seq(items: Vec<Value>) -> Value {
        Value::Sequence(items)
    }

    pub(crate) fn map_entries(v: &Value) -> Option<Vec<(String, &Value)>> {
        v.as_mapping()?
            .iter()
            .map(|(k, v)| Some((k.as_str()?.to_string(), v)))
            .collect()
    }
}

/// Why a property refused a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropError {
    /// A statistic: measured by the model, not configured.
    ReadOnly,
    /// Construct-only, and the simulation has started.
    Frozen,
    /// The value could not be converted to the property's type.
    Type {
        /// The expected type
        expected: &'static str,
        /// The provided type
        got: String,
    },
    /// Rejected by the property's validator.
    Invalid(String),
}

impl fmt::Display for PropError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PropError::ReadOnly => f.write_str("is a statistic and cannot be set"),
            PropError::Frozen => f.write_str("is construct-only and the simulation has started"),
            PropError::Type { expected, got } => write!(f, "cannot convert {got} to {expected}"),
            PropError::Invalid(why) => write!(f, "invalid value: {why}"),
        }
    }
}

impl std::error::Error for PropError {}
