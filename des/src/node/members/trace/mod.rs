//! Tracing member properties.
//!
//! This module contains the tracing API, an extension to the `Members` API.
//! All member fields that provide a [`Member::source`](super::Member) can
//! be used as a source of tracing events. Sources can be connected to
//! sinks to collect tracing information at runtime.
//!
//! ## Tracing sinks
//!
//! Tracing sinks can capture tracing events if type `T` in two ways:
//! - By receiving a value of type `T`, requiring the sink to know the type.
//! - As YAML values if the source allows for "untyped" sinks.
//!
//! ## Sources
//!
//! This module provides two pre-defined sources: `Trace<T>` and `TracedProp<T>` which
//! both support typed and untyped sinks.
//!
//! - [`Trace<T>`] is a simple tracing event source for events of type `T`.
//! - [`TracedProp<T>`] is a source for events of type `(T, T)` providing a tupel `(old, new)`
//!   for downstream consumers.
//!
//! Sinks can be attached in four layers:
//! - using the source directly ([`Trace::trace_typed`], [`Trace::trace_untyped`],
//!   [`TracedProp::trace_typed`], [`TracedProp::trace_untyped`] or the [`Source`] trait)
//! - using the object-scope members API under the extension trait [`Traceable`]
//! - using the node-scope tracing API ([`Node::trace_prop_typed`], [`Node::trace_event_typed`], [`Node::trace_untyped`])
//! - using the world-scope tracing API
//!
//! # Examples
//!
//! ```
//! # use des::{Sim, component, node::members::*, node::members::trace::*};
//! # use std::net::Ipv4Addr;
//! # type Packet = ();
//! struct NetIface {
//!     addr: TracedProp<Ipv4Addr>,
//!     capture: Trace<Packet>
//! }
//! component!(NetIface as "NetIface"; members {
//!     "addr" => addr,
//!     "pcap" => capture,
//! });
//! # impl NetIface {
//! # fn new() -> Self { Self { addr: Prop::new(Ipv4Addr::UNSPECIFIED).traced(), capture: Trace::new() }}
//! # }
//!
//! # let mut sim = Sim::new();
//! let node = sim.simple_node("alice", NetIface::new()).node();
//! node.trace_prop_typed("NetIface", "addr", |ctx, old_addr, new_addr: &Ipv4Addr| {
//!     println!("addr change from {old_addr:?} to {new_addr:?}");
//!     /* ... */
//! });
//!
//! node.trace_event_typed("NetIface", "pcap", |ctx, pkt: &Packet| {
//!     /* Add to PCAP file */
//! });
//!
//! ```

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use serde_norway::Value;

use crate::node::members::trace::sink::TracingSink;
use crate::node::members::{Members, MembersExt, PropType, SelectError};
use crate::node::{Node, ObjUID, Ptr};

mod sink;
mod source;

pub use self::sink::*;
pub use self::source::*;

#[cfg(test)]
mod tests;

/// An extension trait that adds the object-scope tracing API
///
/// This trait is implemented for all objects that implement [`Members`].
pub trait Traceable: Members {
    /// Connects a untyped sink that consumes YAML values.
    ///
    /// # Errors
    ///
    /// May fail if the provide sink is refused by the source. Likely to happen
    /// if the source refuses to encode the tracing events as YAML values.
    fn trace_untyped(&self, name: &str, sink: ValueSink) -> Result<Connection, TraceError> {
        with_source(self, name, |s| s.attach_value_sink(sink))?.map_err(|NoValueForm| {
            TraceError::NoValueForm {
                source: name.into(),
            }
        })
    }

    /// Connects a typed sink. Expects either of these two types:
    /// - `Box<Arc<dyn Fn(&T, &T) + Send + Sync>>` for `TracedProp<T>`
    /// - `Box<Arc<dyn Fn(&T) + Send + Sync>>` for `Trace<T>`
    ///
    /// Note that this API uses type-erased boxes to maintain dyn-compatibility.
    ///
    /// # Errors
    ///
    /// May fail if the provided sink is of the wrong type
    fn trace_typed(&self, name: &str, sink: Box<dyn Any + Send>) -> Result<Connection, TraceError> {
        with_source(self, name, |s| {
            s.attach_typed_sink(sink)
                .map_err(|_| s.source_info().type_name)
        })?
        .map_err(|t| TraceError::SinkType {
            source: name.into(),
            expected: format!("Fn(&{t})"),
        })
    }

    /// Remove every sink from every source of this object.
    fn disconnect_all_tracers(&self) {
        for i in 0..self.type_info().members.len() {
            self.with_member(i, |m| {
                if let Some(s) = m.source() {
                    s.clear_sinks();
                }
            });
        }
    }
}

fn with_source<M: Members + ?Sized, R>(
    this: &M,
    name: &str,
    f: impl FnOnce(&dyn Source) -> R,
) -> Result<R, TraceError> {
    let unknown = |mem: &M| TraceError::UnknownSource {
        source: name.into(),
        known: mem.observable_names(),
    };
    let Some(i) = this.type_info().members.iter().position(|m| m.name == name) else {
        return Err(unknown(this));
    };
    this.with_member(i, |m| match m.source() {
        Some(s) => Ok(f(s)),
        None => Err(unknown(this)),
    })
}

impl<T: Members + ?Sized> Traceable for T {}

impl Node {
    /// Every object of the node that has at least one observable member.
    pub fn traceables(self: &Arc<Node>) -> Vec<Ptr<dyn Members>> {
        self.get_all::<dyn Members>()
            .into_iter()
            .filter(|p| p.is_traceable())
            .collect()
    }

    fn targets(self: &Arc<Node>, ty: &str) -> Result<Vec<Ptr<dyn Members>>, TraceError> {
        self.select(ty, |m| m.is_traceable()).map_err(|e| match e {
            SelectError::NoMatch => TraceError::NoMatch {
                type_name: ty.into(),
            },
            SelectError::Ambiguous(candidates) => TraceError::Ambiguous {
                type_name: ty.into(),
                candidates,
            },
        })
    }

    /// Connect a generic sink to a source on every traceable object of a type. The sink
    /// learns who fired through its [`Context`]. All or nothing: if any object refuses,
    /// the connections already made are dropped, which disconnects them.
    ///
    /// # Errors
    ///
    /// This function may fail. Review `TraceError` for more information.
    pub fn trace_untyped(
        self: &Arc<Node>,
        ty: &str,
        source: &str,
        sink: impl Fn(&Context, Option<&Value>, &Value) + Send + Sync + 'static,
    ) -> Result<Connections, TraceError> {
        let sink = Arc::new(sink);
        let mut out = Connections::default();
        for t in self.targets(ty)? {
            let ctx = t.context_of(source)?;
            let s = sink.clone();
            out.0
                .push(t.trace_untyped(source, value_sink(move |o, n| s(&ctx, o, n)))?);
        }
        Ok(out)
    }

    /// Like `connect_on_type`, with a typed sink on value sources of type `T`.
    ///
    /// # Errors
    ///
    /// This function may fail. Review `TraceError` for more information.
    pub fn trace_prop_typed<T: PropType + Clone>(
        self: &Arc<Node>,
        ty: &str,
        source: &str,
        sink: impl Fn(&Context, &T, &T) + Send + Sync + 'static,
    ) -> Result<Connections, TraceError> {
        let sink = Arc::new(sink);
        let mut out = Connections::default();
        for t in self.targets(ty)? {
            let ctx = t.context_of(source)?;
            let s = sink.clone();
            out.0
                .push(t.trace_typed(source, prop_sink(move |o: &T, n: &T| s(&ctx, o, n)))?);
        }
        Ok(out)
    }

    /// Like `connect_on_type`, with a typed sink on event sources of payload `A`.
    ///
    /// # Errors
    ///
    /// This function may fail. Review `TraceError` for more information.
    pub fn trace_event_typed<A: 'static>(
        self: &Arc<Node>,
        ty: &str,
        source: &str,
        sink: impl Fn(&Context, &A) + Send + Sync + 'static,
    ) -> Result<Connections, TraceError> {
        let sink = Arc::new(sink);
        let mut out = Connections::default();
        for t in self.targets(ty)? {
            let ctx = t.context_of(source)?;
            let s = sink.clone();
            out.0
                .push(t.trace_typed(source, event_sink(move |a: &A| s(&ctx, a)))?);
        }
        Ok(out)
    }

    /// Remove every sink from every traceable object of the node. Call at the end of a
    /// simulation to break reference cycles through sinks that hold `Ptr`s.
    pub fn disconnect_all_tracers(node: &Arc<Node>) -> usize {
        let all = node.traceables();
        for t in &all {
            t.disconnect_all_tracers();
        }
        all.len()
    }

    /// `Type#id.Source: <kind> <type> [n sinks] help`, in object then declaration order.
    pub fn describe_all_tracers(self: &Arc<Node>) -> Vec<String> {
        let mut out = Vec::new();
        for p in self.traceables() {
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
                        "{}#{:?}.{}: {} [{} sinks{typed_only}] {}",
                        p.type_info().name,
                        p.uid(),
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
}

/// The identity of the tracing source.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// The object that dispatched this tracing event.
    pub uid: ObjUID,
    /// The fields type name.
    pub type_name: &'static str,
    /// The fields source kind.
    pub source: &'static str,
}

impl Ptr<dyn Members> {
    fn context_of(self: &Ptr<dyn Members>, name: &str) -> Result<Context, TraceError> {
        let i = self
            .type_info()
            .members
            .iter()
            .position(|m| m.name == name)
            .ok_or_else(|| TraceError::UnknownSource {
                source: name.into(),
                known: self.observable_names(),
            })?;
        Ok(Context {
            uid: self.uid(),
            type_name: self.type_info().name,
            source: self.type_info().members[i].name,
        })
    }
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {:?}.{}", self.type_name, self.uid, self.source)
    }
}

/// An error related to the tracing API.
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

/// The source has no `Value` form: its payload type cannot be converted to a `Value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoValueForm;
