use std::fmt;

use crate::node::members::{PropError, SelectError};

/// A error related to the config APi.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ConfigError {
    PropError {
        key: String,
        error: PropError,
    },
    UnknownProp {
        prop: String,
        known: Vec<&'static str>,
    },
    /// The member exists but is not settable (an event source).
    NotAProperty {
        prop: String,
    },
    NoMatch {
        type_name: String,
    },
    /// Overrides that no constructed object matched (see `Defaults::finish`).
    UnusedOverrides {
        overrides: Vec<(String, String)>,
    },
    /// The declared default (`= expr`) differs from what the constructor built.
    DefaultMismatch {
        prop: String,
        declared: String,
        actual: String,
    },
    /// The name matches the declared names of different Rust types.
    Ambiguous {
        type_name: String,
        candidates: Vec<&'static str>,
    },
    BadDocument(String),
}

impl ConfigError {
    pub(super) fn from_prop_error(prop: &str, error: PropError) -> ConfigError {
        ConfigError::PropError {
            key: prop.to_string(),
            error,
        }
    }

    pub(super) fn from_select(ty: &str, e: SelectError) -> ConfigError {
        match e {
            SelectError::NoMatch => ConfigError::NoMatch {
                type_name: ty.into(),
            },
            SelectError::Ambiguous(candidates) => ConfigError::Ambiguous {
                type_name: ty.into(),
                candidates,
            },
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::UnknownProp { prop, known } => {
                write!(f, "unknown property {prop:?} (known: {})", known.join(", "))
            }
            ConfigError::NotAProperty { prop } => write!(f, "{prop:?} is not a property"),
            ConfigError::PropError { key, error } => write!(f, "property {key}: {error}"),
            ConfigError::NoMatch { type_name } => {
                write!(f, "no configurable object of type {type_name:?}")
            }
            ConfigError::UnusedOverrides { overrides } => write!(
                f,
                "overrides that matched no object: {}",
                overrides
                    .iter()
                    .map(|(t, p)| format!("{t}.{p}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            ConfigError::DefaultMismatch {
                prop,
                declared,
                actual,
            } => write!(
                f,
                "property {prop:?}: declared default is {declared} but the constructor built {actual}"
            ),
            ConfigError::Ambiguous {
                type_name,
                candidates,
            } => write!(
                f,
                "type name {type_name:?} is ambiguous (matches: {})",
                candidates.join(", ")
            ),
            ConfigError::BadDocument(why) => write!(f, "bad config document: {why}"),
        }
    }
}

impl std::error::Error for ConfigError {}
