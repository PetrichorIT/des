//! Config API
//!
//! # API architecture
//!
//! set(node-select, type-select, prop-name, value) : free-fn
//! node.set(type-select, prop-name, value)         : `Arc<Node>`
//! member.set(prop-name, value)                    : `Configurable`
//!
//!
//! F: set, get, check, freeze

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use serde_norway::Mapping;
use serde_norway::Value;

use crate::node::members::{MemberMeta, MembersExt, PropError, yaml};
use crate::node::{Node, Ptr};
use crate::node::{
    Object,
    members::{Members, ValueField},
};

mod error;
pub use self::error::ConfigError;

#[cfg(test)]
mod tests;

// #####################################################################

//
// # Node level API
//

impl Node {
    /// Add an object to a node with the overrides applied: checks the declared defaults,
    /// applies `defaults`, and only then adds. On error the object is not added.
    ///
    /// # Errors
    ///
    /// TODO: find out what to do with this API
    pub fn add_configured<C: Object + Members>(
        self: &Arc<Node>,
        obj: C,
        defaults: &Defaults,
    ) -> Result<Ptr<C>, ConfigError> {
        check_defaults(&obj)?;
        defaults.apply_to(&obj)?;
        Ok(self.add(obj))
    }

    fn configurables(self: &Arc<Self>) -> impl Iterator<Item = Ptr<dyn Members>> {
        self.get_all::<dyn Members>()
            .into_iter()
            .filter(|p| p.is_configurable())
    }

    fn configurable_targets(
        self: &Arc<Node>,
        ty: &str,
    ) -> Result<Vec<Ptr<dyn Members>>, ConfigError> {
        self.select(ty, |m| m.is_configurable())
            .map_err(|e| ConfigError::from_select(ty, e))
    }

    // There is no config_get, since it must return a vec based on the type selector

    /// Set a property on every configurable object of a type. Every target is
    /// checked before any is set (best effort under concurrency: a freeze between the
    /// two steps can leave a partial result). Returns how many objects were set.
    ///
    /// # Errors
    ///
    /// Returns an error if the type selectors or the property setting fails.
    pub fn config_set(
        self: &Arc<Node>,
        ty_selector: &str,
        prop: &str,
        value: &Value,
    ) -> Result<usize, ConfigError> {
        let ts = self.configurable_targets(ty_selector)?;
        for t in &ts {
            t.check(prop, value)?;
        }
        for t in &ts {
            t.set(prop, value)?;
        }
        Ok(ts.len())
    }

    /// Apply a document shaped `{ TypeName: { PropName: value } }`. The whole
    /// document is validated before anything is set. Returns the number of
    /// (object, property) assignments.
    ///
    /// # Errors
    ///
    /// Returns an error if the `doc` is not of the expected shape, or
    /// the per-prop assigments fail.
    pub fn config_apply(self: &Arc<Node>, doc: &Value) -> Result<usize, ConfigError> {
        let bad = |why: &str| ConfigError::BadDocument(why.into());
        let types = yaml::map_entries(doc)
            .ok_or_else(|| bad("expected a mapping of type name to properties"))?;
        let mut plan: Vec<(Ptr<dyn Members>, String, &Value)> = Vec::new();
        for (ty, props) in types {
            let props = yaml::map_entries(props).ok_or_else(|| {
                ConfigError::BadDocument(format!(
                    "{ty}: expected a mapping of property name to value"
                ))
            })?;
            for (name, value) in props {
                for t in self.configurable_targets(&ty)? {
                    t.check(&name, value)?;
                    plan.push((t, name.clone(), value));
                }
            }
        }
        for (t, name, value) in &plan {
            t.set(name, value)?;
        }
        Ok(plan.len())
    }

    /// Freeze every construct-only property of every configurable object.
    pub fn freeze(self: &Arc<Node>) {
        for p in self.configurables() {
            p.freeze();
        }
    }

    /// `Type#id.Prop = value`, in object then declaration order.
    pub fn config_dump(self: &Arc<Node>) -> Value {
        let mut out = Mapping::new();
        for p in self.configurables() {
            let id = id_of(&p);
            let mut mapping = Mapping::new();
            each_settable(&p, |meta, f| {
                mapping.insert(Value::String(meta.name.to_string()), f.field_get_value());
            });
            out.insert(Value::String(id), Value::Mapping(mapping));
        }
        Value::Mapping(out)
    }

    /// Like `dump`, with type, mode and help text.
    pub fn config_describe(self: &Arc<Node>) -> Vec<String> {
        let mut out = Vec::new();
        for p in self.configurables() {
            let id = id_of(&p);
            each_settable(&p, |meta, f| {
                let mode = match (f.field_info().construct_only, f.field_info().read_only) {
                    _ if f.field_info().read_only => "read-only",
                    (false, _) => "settable",
                    (true, false) => "construct-only",
                    (true, true) => "frozen",
                };
                out.push(format!(
                    "{id}.{}: {} = {} [{mode}] {}",
                    meta.name,
                    f.field_info().type_name,
                    yaml::to_string(&f.field_get_value()),
                    meta.help
                ));
            });
        }
        out
    }
}

//
// # Object level API
//

/// Get and set the properties of any object that has a member table.
///
/// This is an extension to the `Members` trait that enables config like
/// access to the exposed fields. This only works for members that have
/// a `dyn ValueField`.
///
/// Properties are identified on an exact-match basis by their `name`
/// using `str::eq`.
pub trait Configurable: Members {
    /// Retrieves the value of a member as a YAML value.
    ///
    /// # Errors
    ///
    /// Returns an error if the property is not known.
    fn get(&self, name: &str) -> Result<Value, ConfigError> {
        with_field(self, name, |f| f.field_get_value())
    }

    /// Set the value of a member using a YAML value.
    ///
    /// # Errors
    ///
    /// Returns an error if the field cannot be assigned.
    fn set(&self, name: &str, value: &Value) -> Result<(), ConfigError> {
        let boxed = Box::new(value.clone());
        with_field(self, name, |f| f.field_assign_value(boxed))?
            .map_err(|e| ConfigError::from_prop_error(name, e))
    }

    /// Would `set` succeed? Exact for `Prop` members; for an accessor, as good as its `check` hook.
    ///
    /// # Errors
    ///
    /// Returns an error if the field cannot be assigned.
    fn check(&self, name: &str, value: &Value) -> Result<(), ConfigError> {
        with_field(self, name, |f| f.field_check_value(value))?
            .map_err(|e| ConfigError::from_prop_error(name, e))
    }

    /// Set from text: YAML first, the raw string as a fallback.
    ///
    /// # Errors
    ///
    /// To be DEP TODO
    fn set_text(&self, name: &str, text: &str) -> Result<(), ConfigError> {
        let mut last = None;
        for c in text_candidates(text) {
            match self.check(name, &c) {
                Ok(()) => return self.set(name, &c),
                Err(
                    e @ ConfigError::PropError {
                        error: PropError::Type { .. },
                        ..
                    },
                ) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.expect("the raw string is always tried"))
    }

    /// Freezes all members.
    fn freeze(&self) {
        for i in self.type_info().indices() {
            self.with_member(i, |mem| {
                if let Some(f) = mem.field() {
                    f.field_freeze();
                }
            });
        }
    }
}

fn with_field<R, T: Members + ?Sized>(
    m: &T,
    name: &str,
    f: impl FnOnce(&dyn ValueField) -> R,
) -> Result<R, ConfigError> {
    let Some(i) = m.type_info().index_of(name) else {
        return Err(ConfigError::UnknownProp {
            prop: name.into(),
            known: m.settable_names(),
        });
    };
    m.with_member(i, |m| match m.field() {
        Some(field) => Ok(f(field)),
        None => Err(ConfigError::NotAProperty { prop: name.into() }),
    })
}

impl<T: Members + ?Sized> Configurable for T {}

/// YAML-typed candidates for a text: the parsed value first, then the raw
/// string. The raw string matters: "123" parses as a number, which cannot become
/// a `String` property.
fn text_candidates(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    if let Ok(v) = yaml::parse(text) {
        out.push(v);
    }
    let raw = yaml::string(text);
    if out.last() != Some(&raw) {
        out.push(raw);
    }
    out
}

/// Overrides of initial values, by type and member: the equivalent of ns-3's
/// `Config::SetDefault`, but an explicit value, not a global. A type is named by its
/// declared name or the last `::` segment of it.
///
/// Overrides are applied *after* construction, through the object's own table, so they
/// go through the same validation as any other `set` (validators, read-only statistics,
/// accessor setters with their side effects). A constructor therefore cannot see them
/// while it runs; anything that must react to a configured value should be an accessor
/// whose setter does the work.
#[derive(Debug, Default)]
pub struct Defaults {
    /// A list of rules (Object, Prop, Value)
    overrides: Vec<(String, String, Override)>,
    used: Mutex<Vec<bool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Override {
    Value(Value),
    Text(String),
}

impl Defaults {
    fn put(mut self, ty: &str, prop: &str, o: Override) -> Self {
        let used = self.used.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = self
            .overrides
            .iter_mut()
            .position(|(t, p, _)| t == ty && p == prop)
        {
            self.overrides[i].2 = o;
            used[i] = false;
        } else {
            self.overrides.push((ty.into(), prop.into(), o));
            used.push(false);
        }

        self
    }

    /// Sets a value in the defaults.
    #[must_use]
    pub fn set_value(self, type_name: &str, prop: &str, value: Value) -> Self {
        self.put(type_name, prop, Override::Value(value))
    }

    /// DEP
    #[deprecated]
    #[must_use]
    pub fn set_text(self, type_name: &str, prop: &str, text: &str) -> Self {
        self.put(type_name, prop, Override::Text(text.into()))
    }

    /// The overrides that no object has matched so far, as `(type, member)`, in the order given.
    fn unused(&self) -> Vec<(String, String)> {
        let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        self.overrides
            .iter()
            .zip(used.iter())
            .filter(|(_, u)| !**u)
            .map(|((t, p, _), _)| (t.clone(), p.clone()))
            .collect()
    }

    /// Call after setup: an override that matched no object is an error. This is how a
    /// misspelled type name is found, since there is no list of types to check against.
    /// It cannot tell a typo from a type that this simulation simply does not contain.
    ///
    /// # Errors
    ///
    /// Fails if there are unused overrides, as this is likely to be a config error.
    pub fn finish(&self) -> Result<(), ConfigError> {
        let overrides = self.unused();
        if overrides.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::UnusedOverrides { overrides })
        }
    }

    /// Apply every override that names this object's type. Returns how many were applied.
    /// A member name that the type does not have is an error, not a silent no-op.
    ///
    /// # Errors
    ///
    /// Returns an error if the property configuration fails.
    pub fn apply_to<M: Members + ?Sized>(&self, obj: &M) -> Result<usize, ConfigError> {
        let meta = obj.type_info();
        let mut applied = 0;
        for (i, (ty, prop, o)) in self.overrides.iter().enumerate() {
            if !meta.matches(ty) {
                continue;
            }

            self.used.lock().unwrap_or_else(PoisonError::into_inner)[i] = true; // matched, whether or not it then succeeds
            match o {
                Override::Value(v) => obj.set(prop, v)?,
                Override::Text(t) => obj.set_text(prop, t)?,
            }
            applied += 1;
        }
        Ok(applied)
    }
}

// TODO: do we need that
/// Check that every declared default (`= expr`) equals what the constructor built.
/// This catches the two copies of a default drifting apart.
///
/// Use this function to ensure the `Defaults` are applied to a untouched object
/// not an already preconfigured one.
///
/// # Errors
///
/// Fails if the defaults mismatch.
///
pub fn check_defaults<M: Members + ?Sized>(obj: &M) -> Result<(), ConfigError> {
    for i in 0..obj.type_info().members.len() {
        let meta = &obj.type_info().members[i];
        let Some(declared) = meta.default.map(|d| d()) else {
            continue;
        };
        let Some(actual) = obj.with_member(i, |m| m.field().map(ValueField::field_get_value))
        else {
            continue;
        };
        if actual != declared {
            return Err(ConfigError::DefaultMismatch {
                prop: meta.name.into(),
                declared: yaml::to_string(&declared),
                actual: yaml::to_string(&actual),
            });
        }
    }
    Ok(())
}

// ====================================================================
// walking a node
// ====================================================================

fn id_of(p: &Ptr<dyn Members>) -> String {
    format!("{}#{}", p.type_info().name, p.uid().id())
}

/// Call `f` for each settable member of `p`, in declaration order.
fn each_settable(p: &Ptr<dyn Members>, mut f: impl FnMut(&MemberMeta, &dyn ValueField)) {
    for i in p.type_info().indices() {
        let meta = &p.type_info().members[i];
        p.with_member(i, |m| {
            if let Some(field) = m.field() {
                f(meta, field);
            }
        });
    }
}

/// Like `set_on_type`, from text (YAML first, raw string as a fallback).
///
/// # Errors
///
/// See config error
#[deprecated]
#[allow(clippy::missing_panics_doc)]
pub fn set_text_on_type(
    node: &Arc<Node>,
    ty: &str,
    prop: &str,
    text: &str,
) -> Result<usize, ConfigError> {
    let ts = node.configurable_targets(ty)?;
    let mut last = None;
    for c in text_candidates(text) {
        match ts.iter().try_for_each(|t| t.check(prop, &c)) {
            Ok(()) => {
                for t in &ts {
                    t.set(prop, &c)?;
                }
                return Ok(ts.len());
            }
            Err(
                e @ ConfigError::PropError {
                    error: PropError::Type { .. },
                    ..
                },
            ) => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.expect("the raw string is always tried"))
}

// /// Apply a document shaped `{ TypeName: { PropName: value } }`. The whole
// /// document is validated before anything is set. Returns the number of
// /// (object, property) assignments.
// ///
// /// # Errors
// ///
// /// See
// pub fn apply(node: &Arc<Node>, doc: &Value) -> Result<usize, ConfigError> {
//     let bad = |why: &str| ConfigError::BadDocument(why.into());
//     let types = yaml::map_entries(doc)
//         .ok_or_else(|| bad("expected a mapping of type name to properties"))?;
//     let mut plan: Vec<(Ptr<dyn Members>, String, &Value)> = Vec::new();
//     for (ty, props) in types {
//         let props = yaml::map_entries(props).ok_or_else(|| {
//             ConfigError::BadDocument(format!(
//                 "{ty}: expected a mapping of property name to value"
//             ))
//         })?;
//         for (name, value) in props {
//             for t in node.configurable_targets(&ty)? {
//                 t.check(&name, value)?;
//                 plan.push((t, name.clone(), value));
//             }
//         }
//     }
//     for (t, name, value) in &plan {
//         t.set(name, value)?;
//     }
//     Ok(plan.len())
// }

// /// `{ "Type#id": { PropName: value } }` for the selected kinds. This is what
// /// "statistics should be serializable so they can be saved" is for.
// pub fn snapshot(node: &Arc<Node>) -> Value {
//     let mut objects = Vec::new();
//     for p in configurables(node) {
//         let mut entries: Vec<(String, Value)> = Vec::new();
//         each_settable(&p, |meta, f| {
//             let wanted = matches!(
//                 (which, f.field_kind()),
//                 (Select::All, _)
//                     | (Select::Properties, Kind::Property)
//                     | (Select::Statistics, Kind::Statistic)
//             );
//             if wanted {
//                 entries.push((meta.name.to_string(), f.get_value()));
//             }
//         });
//         if !entries.is_empty() {
//             objects.push((id_of(&p), yaml::map(entries)));
//         }
//     }
//     yaml::map(objects)
// }
