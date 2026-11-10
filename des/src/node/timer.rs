use std::{
    cell::{Cell, RefCell},
    collections::BinaryHeap,
    ptr,
};

use super::{Handler, HandlerId, ProcessingCtx, Ptr};
use crate::{
    Error,
    message::Message,
    node::{HandlerPtr, schedule_node_activation_with_handler},
    time::SimTime,
};

// pub trait TimerCallback {
//     type Token;
//     fn on_timeout(&self, token: Self::Token);
// }

pub struct Timers {
    calling_handler: HandlerPtr,
    timers_impl: Ptr<TimersImpl>,
}

#[derive(Debug, Default)]
pub struct TimersImpl {
    pending: RefCell<BinaryHeap<TimerEntry>>,
    scheduled: RefCell<Vec<ScheduledWakeup>>, // reverse order
}

#[derive(Debug)]
struct TimerEntry {
    handler: HandlerPtr,
    deadline: SimTime,
    msg: Message,
}

#[derive(Debug)]
struct ScheduledWakeup {
    time: SimTime,
}

impl ProcessingCtx {
    pub fn timers(&self) -> Timers {
        Timers {
            calling_handler: self.active(),
            timers_impl: self.get_object().unwrap_or_else(|| {
                let timers = Ptr::new_handler(TimersImpl::default());
                self.attach(&timers);
                timers
            }),
        }
    }
}

impl Timers {
    pub fn schedule(&self, msg: Message, deadline: SimTime) {
        self.schedule_for(msg, deadline, self.calling_handler.clone());
    }

    pub fn schedule_for(&self, msg: Message, deadline: SimTime, handler: HandlerPtr) {
        self.timers_impl
            .schedule(handler, deadline, msg, &self.timers_impl);
    }
}

impl TimersImpl {
    fn schedule(&self, handler: HandlerPtr, deadline: SimTime, msg: Message, me: &Ptr<TimersImpl>) {
        if self
            .scheduled
            .borrow()
            .iter()
            .rev()
            .all(|s| s.time > deadline)
        {
            let wakeup = ScheduledWakeup { time: deadline };
            tracing::info!(target: "core/timer", "scheduled wakeup for {deadline:?}");
            schedule_node_activation_with_handler(Message::default(), deadline, me.untyped());
            self.scheduled.borrow_mut().push(wakeup);
        }
        self.pending.borrow_mut().push(TimerEntry {
            handler,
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
    fn id(&self) -> HandlerId {
        "core/timers".into()
    }

    fn receive(&self, ctx: ProcessingCtx, _msg: Message) -> Result<(), Error> {
        self.on_wakeup(SimTime::now(), |entry| {
            ctx.with_harness(entry.handler.id(), |ctx, handler| {
                handler.on_timeout(ctx, entry.msg)
            })
        });
        Ok(())
    }
}
