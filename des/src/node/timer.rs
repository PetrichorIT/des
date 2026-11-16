//! Shared timers
use std::{borrow::Cow, cell::RefCell, collections::BinaryHeap};

use super::{Handler, ProcessingCtx, Ptr};
use crate::{
    Error,
    message::Message,
    node::{HandlerId, PtrDyn, schedule_node_activation_with_handler},
    time::SimTime,
};

/// A subtrait of `Handler` that adds a API for Timers.
///
/// Timers on a node should be managed by the `TimersImpl` handler.
/// All handlers that want to utilize these timers may implement this trait
/// and schedule timers using the `ProcessingCtx::timers::<Self>` API.
pub trait TimerCallback: Handler {
    /// A callback function that is called for every expired timer.
    fn on_timeout(&self, ctx: ProcessingCtx, token: Message);
}

/// A handle to the shared Timers
#[derive(Debug)]
pub struct Timers {
    handler: PtrDyn<dyn TimerCallback>,
    handler_id: HandlerId,
    shared: Ptr<TimersImpl>,
}

/// The common mount ID of the timers.
pub const TIMERS_ID: HandlerId = HandlerId {
    str: Cow::Borrowed("core/timer"),
};

/// The common timers handler
#[derive(Debug, Default)]
pub struct TimersImpl {
    pending: RefCell<BinaryHeap<TimerEntry>>,
    scheduled: RefCell<Vec<ScheduledWakeup>>, // reverse order
}

#[derive(Debug)]
struct TimerEntry {
    handler: PtrDyn<dyn TimerCallback>,
    handler_id: HandlerId,
    deadline: SimTime,
    msg: Message,
}

#[derive(Debug)]
struct ScheduledWakeup {
    time: SimTime,
}

impl ProcessingCtx {
    /// Retrieves a handle to the timers functionality.
    ///
    /// Must be provided with a callback type `T` that should equal the
    /// type of the currently active node.
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::prelude::*;
    /// # use des::node::timer::TimerCallback;
    /// struct MyHandler;
    ///
    /// impl Handler for MyHandler {
    ///     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), des::Error>{
    ///         // ...
    ///         ctx.timers::<Self>().schedule(msg, SimTime::now() + 1.0);
    /// # Ok(())
    ///     }
    /// }
    ///
    /// impl TimerCallback for MyHandler {
    ///     fn on_timeout(&self, ctx: ProcessingCtx, token: Message) {
    ///         // ...
    ///     }
    /// }
    /// ```
    ///
    /// # Panics
    ///
    /// This function panics if the current handler is not of type `T`
    #[must_use]
    pub fn timers<T: TimerCallback>(&self) -> Timers {
        Timers {
            handler: self.active().recast::<T, dyn TimerCallback>(|v| v).unwrap(),
            handler_id: self.node().active_ctx().unwrap().call_signature(),
            shared: self.get_object().unwrap_or_else(|| {
                let timers = Ptr::new(TimersImpl::default());
                self.attach(&timers);
                timers.register_as_handler("core/timers".into());
                timers
            }),
        }
    }

    /// See [`timers`]
    ///
    /// # Panics
    ///
    /// This function pancis if the handler is not registered
    #[must_use]
    pub fn timers_for<T: TimerCallback>(&self, handler: &Ptr<T>) -> Timers {
        Timers {
            handler: handler.cast::<dyn TimerCallback>(|v| v),
            handler_id: handler.registration().unwrap(),
            shared: self.get_object().unwrap_or_else(|| {
                let timers = Ptr::new(TimersImpl::default());
                self.attach(&timers);
                timers.register_as_handler("core/timers".into());
                timers
            }),
        }
    }
}

impl Timers {
    /// Schedules a wakeup with the message as the contained identifer.
    pub fn schedule(&self, msg: Message, deadline: SimTime) {
        self.schedule_for(msg, deadline, self.handler.clone(), self.handler_id.clone());
    }

    /// Schedules a wakeup for a specifc handler, with the message as the contained identifer.
    pub fn schedule_for(
        &self,
        msg: Message,
        deadline: SimTime,
        handler: PtrDyn<dyn TimerCallback>,
        handler_id: HandlerId,
    ) {
        self.shared
            .schedule(handler, handler_id, deadline, msg, &self.shared);
    }
}

impl TimersImpl {
    fn schedule(
        &self,
        handler: PtrDyn<dyn TimerCallback>,
        handler_id: HandlerId,
        deadline: SimTime,
        msg: Message,
        me: &Ptr<TimersImpl>,
    ) {
        if self
            .scheduled
            .borrow()
            .iter()
            .rev()
            .all(|s| s.time > deadline)
        {
            let wakeup = ScheduledWakeup { time: deadline };
            tracing::info!(target: "core/timer", "scheduled wakeup for {deadline:?}");
            schedule_node_activation_with_handler(Message::default(), deadline, me.as_handler());
            self.scheduled.borrow_mut().push(wakeup);
        }
        self.pending.borrow_mut().push(TimerEntry {
            handler,
            handler_id,
            deadline,
            msg,
        });
    }

    fn on_wakeup(&self, now: SimTime, mut f: impl FnMut(TimerEntry)) {
        tracing::info!(target: "core/timer", "wakeup at {now:?}");
        let mut scheduled = self.scheduled.borrow_mut();
        while let Some(l) = scheduled.last()
            && l.time <= now
        {
            scheduled.pop();
        }
        drop(scheduled);

        while let Some(p) = {
            let mut pending = self.pending.borrow_mut();
            let p = pending.pop();
            drop(pending); // Drop the guard
            p
        } {
            if p.deadline > now {
                self.pending.borrow_mut().push(p);
                break;
            }

            f(p);
        }
    }
}

impl PartialEq for TimerEntry {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline
    }
}

impl Eq for TimerEntry {}

impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TimerEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.deadline.cmp(&self.deadline) // Make it reverse since BinaryHeap is a MAX heap
    }
}

impl Handler for TimersImpl {
    fn receive(&self, ctx: ProcessingCtx, _msg: Message) -> Result<(), Error> {
        self.on_wakeup(SimTime::now(), |entry| {
            ctx.with_harness_raw(
                entry.handler_id.clone(),
                entry.handler.downcast::<dyn Handler>(|v| v),
                |ctx, _| entry.handler.on_timeout(ctx, entry.msg),
            );
        });
        Ok(())
    }
}
