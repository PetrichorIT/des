use std::{error::Error as StdError, iter::once, sync::PoisonError};

use crate::{
    Error, Failure,
    net::{Receiver, message::Message},
    node::Ptr,
    runtime::{HandlerActivationEvent, NetEvent},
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
        self.schedule_event(
            NetEvent::HandlerActivationEvent(HandlerActivationEvent {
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
        self.schedule_event(
            NetEvent::HandlerActivationEvent(HandlerActivationEvent {
                handler: handler.cast_object().downgrade(),
                node: handler.node(),
                activation_fn: Box::new(move || handler.receive(msg)),
            }),
            time,
        );
    }

    /// Low-level event scheduling
    #[track_caller]
    pub fn schedule_event(&self, event: NetEvent, time: SimTime) {
        if let Some(sched) = self.sched.get() {
            sched.schedule(time, event);
        } else {
            self.initial_event_queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((time, event));
        }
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
        self.report_raw(Error::other(e));
    }

    pub(crate) fn report_raw(&self, e: Error) {
        let mut error = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        error.push(e);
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
        self.fail_raw(Error::other(e));
    }

    #[track_caller]
    pub(crate) fn fail_raw(&self, error: Error) {
        let mut failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        match failure.as_mut() {
            None => *failure = Some(Failure::from(error)),
            Some(existing) => existing.extend(once(error)),
        }
    }

    pub(crate) fn finish(&self) -> Result<(), Failure> {
        let failure = self
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match failure {
            None => Ok(()),
            Some(f) => Err(f),
        }
    }
}
