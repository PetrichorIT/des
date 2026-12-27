use std::error::Error as StdError;

use crate::{
    Error,
    net::{Receiver, message::Message},
    node::Ptr,
    runtime::{HandlerActivationEvent, NetEvents},
    time::SimTime,
};

use super::World;

/// Reports an error that will fail the current simulation. This will
/// NOT terminate the simulation, but rather report the error at the end
/// of the simulation.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](crate::Sim) exists.
#[track_caller]
pub fn report<E: Into<Box<dyn StdError + Send + Sync>>>(e: E) {
    World::current().report(e);
}

/// Fail the current simulation with the given error. This will terminate
/// the simulation after the current event has finished executing.
///
/// > *This function should only be called within the simulation*
///
/// # Panics
///
/// This function panics if the no runtime is currently active.
/// Note that a runtime is active if a instance of [`Sim`](crate::Sim) exists.
#[track_caller]
pub fn fail<E: Into<Box<dyn StdError + Send + Sync>>>(e: E) {
    World::current().fail(e);
}

impl World {
    /// Schedules a event level handler activation using a specific closure
    ///
    /// # Panics
    ///
    /// This function panics if the provided handler is not of type `T`.
    pub fn schedule_activation<T: ?Sized + Send + Sync + 'static>(
        &self,
        handler: Ptr<T>,
        time: SimTime,
        act: impl FnOnce(Ptr<T>) + Send + 'static,
    ) {
        self.exec.schedule_event(
            NetEvents::HandlerActivationEvent(HandlerActivationEvent {
                handler: handler.cast_object().downgrade(),
                node: handler.node(),
                activation_fn: Box::new(move || act(handler)),
            }),
            time,
        );
    }

    /// TODO: Doc
    #[track_caller]
    pub fn schedule_message(&self, msg: Message, time: SimTime, handler: Ptr<dyn Receiver>) {
        self.exec.schedule_event(
            NetEvents::HandlerActivationEvent(HandlerActivationEvent {
                handler: handler.cast_object().downgrade(),
                node: handler.node(),
                activation_fn: Box::new(move || handler.receive(msg)),
            }),
            time,
        );
    }

    /// Low-level event scheduling
    #[track_caller]
    pub fn schedule_event(&self, events: NetEvents, time: SimTime) {
        self.exec.schedule_event(events, time);
    }

    /// Reports an error that will fail the current simulation. This will
    /// NOT terminate the simulation, but rather report the error at the end
    /// of the simulation.
    ///
    /// > *This function should only be called within the simulation*
    ///
    /// # Panics
    ///
    /// This function panics if the no runtime is currently active.
    /// Note that a runtime is active if a instance of [`Sim`](crate::Sim) exists.
    #[track_caller]
    pub fn report<E: Into<Box<dyn StdError + Send + Sync>>>(&self, e: E) {
        self.exec.report_error(Error::other(e));
    }

    /// Fail the current simulation with the given error. This will terminate
    /// the simulation after the current event has finished executing.
    ///
    /// > *This function should only be called within the simulation*
    ///
    /// # Panics
    ///
    /// This function panics if the no runtime is currently active.
    /// Note that a runtime is active if a instance of [`Sim`](crate::Sim) exists.
    #[track_caller]
    pub fn fail<E: Into<Box<dyn StdError + Send + Sync>>>(&self, e: E) {
        self.exec.report_failure(Error::other(e));
    }

    #[track_caller]
    pub(crate) fn fail_with_error(&self, error: Error) {
        self.exec.report_failure(error);
    }
}
