// Lints
#![deny(unused_must_use)]
#![warn(clippy::pedantic)]
#![warn(
    missing_docs,
    missing_debug_implementations,
    unreachable_pub,
    clippy::dbg_macro
)]
#![allow(
    clippy::needless_doctest_main,
    clippy::module_name_repetitions,
    clippy::arc_with_non_send_sync
)]

//!
//! A discrete event simulator.
//!
//! DES is a discrete event simulation tool that makes building simulations for
//! networks easy. DES provides the tools to build a event simulation from the
//! groud up, with a implemented module system or with a asynchronous context in
//! mind.
//!
//! TODO: new doc
#[macro_use]
#[doc(hidden)]
pub mod macros;
pub mod prelude;
pub mod time;

pub mod tracing;

cfg_macros! {
    pub use des_macros::*;
}

mod error;
mod path;

/// The simulation runtime.
pub mod runtime;
pub mod signal;

#[macro_use]
pub mod node;
pub mod net;
pub mod world;

pub use self::error::*;
pub use self::path::*;
pub use self::runtime::{Sim, SimBuilder, random, rng, sample};
