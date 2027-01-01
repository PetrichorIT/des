//! Network medium
use std::{
    any::Any,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::{
    net::{AttachError, SendError, message::MessageBody},
    time::SimTime,
};

use super::message::{Endpoint, Message};

/// A transport medium, not attached to any particular node.
pub trait Medium: Any + Send + Sync {
    /// A callback to decide whether a new peer can attach to the medium.
    ///
    /// # Errors
    ///
    /// May return an `AttachError::Rejected` if the attachment
    /// should not be allowed.
    fn on_attach(&self, existing: &[Endpoint], new: &Endpoint) -> Result<(), AttachError> {
        let _ = (existing, new);
        Ok(())
    }

    /// A callback to decide whether a new peer can attach to the medium.
    fn on_detach(&self, attached: &Endpoint) {
        let _ = attached;
    }

    /// Called once per send operation.
    ///
    /// # Errors
    ///
    /// May return a `SendError::Rejected` if the send operation cannot be supported.
    fn on_send(&self, src: &Endpoint, msg: &Message) -> Result<(), SendError> {
        let _ = (src, msg);
        Ok(())
    }

    /// The delay of a medium for the message
    fn delay(&self, src: &Endpoint, dst: &Endpoint, msg: &mut Message) -> Duration;

    /// Called once per receive. Returns whether the receive is allowed
    fn on_receive(&self, src: &Endpoint, dst: &Endpoint, msg: &mut Message) -> bool {
        let _ = (src, dst, msg);
        true
    }

    /// Indicates whether receivers may overhear messages not addressed to them
    fn overhears(&self) -> bool {
        false
    }

    /// Whether two endpoints connected to this medium are connected. Used for
    /// generating topology information and filtering transmission rules.
    fn is_connected(&self, src: &Endpoint, dst: &Endpoint) -> bool {
        let _ = (src, dst);
        true
    }

    /// Lower bound on `delay(src, dst, ..)` that cannot be affected by other traffic.
    /// Should be symmertic, so `lookahead(a, b) == lookahead(b, a)`.
    ///
    /// Returning `None` ensures that all members are in the same LP.
    /// Returning `Some` declares this channel MPI ready:
    /// - the bound holds for every callback and message size;
    /// - no callback depends on state written by another node;
    /// - nothing is scheduled or spawned on the channel node.
    ///
    /// The caller of this trait is responsible for the bound being correct.
    #[cfg(feature = "mpi")]
    fn lookahead(&self, src: &Endpoint, dst: &Endpoint) -> Option<Duration> {
        let _ = (src, dst);
        None
    }
}

//
// # Instant transmission
//

/// A instant-transmission medium that does not apply any delay to transmissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstantTransmission;
object!(InstantTransmission: Medium);

impl Medium for InstantTransmission {
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        Duration::ZERO
    }
}

//
// # Fixed delay
//

/// A medium that applies a fixed delay to all messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedDelay(pub Duration);
object!(FixedDelay: Medium);

impl Medium for FixedDelay {
    fn delay(&self, _: &Endpoint, _: &Endpoint, _: &mut Message) -> Duration {
        self.0
    }

    #[cfg(feature = "mpi")]
    fn lookahead(&self, _src: &Endpoint, _dst: &Endpoint) -> Option<Duration> {
        Some(self.0)
    }
}

//
// # Datarate limited
//

/// A channel that calculates delay based on datarate and delay
#[derive(Debug)]
pub struct DatarateLimited {
    /// The bitrate.
    pub bitrate: usize,
    /// The fixed propagation delay.
    pub delay: Duration,

    busy_till: Mutex<SimTime>,
}
object!(DatarateLimited: Medium);

impl DatarateLimited {
    fn lock(&self) -> MutexGuard<'_, SimTime> {
        self.busy_till
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Medium for DatarateLimited {
    fn on_send(&self, _: &Endpoint, _: &Message) -> Result<(), SendError> {
        if *self.lock() > SimTime::now() {
            return Err(SendError::Rejected);
        }
        Ok(())
    }

    #[allow(clippy::cast_precision_loss)]
    fn delay(&self, _: &Endpoint, _: &Endpoint, msg: &mut Message) -> Duration {
        let transmission_delay = (msg.byte_len() * 8) as f64 / self.bitrate as f64;
        *self.lock() = SimTime::now() + transmission_delay;
        self.delay + Duration::from_secs_f64(transmission_delay)
    }

    #[cfg(feature = "mpi")]
    fn lookahead(&self, _src: &Endpoint, _dst: &Endpoint) -> Option<Duration> {
        Some(self.delay)
    }
}
