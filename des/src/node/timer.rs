use std::{cell::Cell, collections::BinaryHeap, ptr};

use super::{Container, Handler, HandlerId, ProcessingCtx, Ptr, PtrHandler};
use crate::{Error, message::Message, time::SimTime};

#[derive(Debug)]
pub struct Timers {
    pending: BinaryHeap<TimerEntry>,
    scheduled: Vec<ScheduledWakeup>, // reverse order
    self_ptr: Cell<*const Container<Timers>>,
}

#[derive(Debug)]
struct TimerEntry {
    handler: PtrHandler,
    deadline: SimTime,
    msg: Message,
}

#[derive(Debug)]
struct ScheduledWakeup {
    time: SimTime,
}

impl ProcessingCtx {
    pub fn timers(&self) -> Ptr<Timers> {
        self.originator.shared().get_object().unwrap_or_else(|| {
            let timers = Ptr::new_attachment(Timers {
                pending: BinaryHeap::new(),
                scheduled: Vec::new(),
                self_ptr: Cell::new(ptr::null_mut()),
            });
            timers.self_ptr.set(timers.inner);
            timers
        })
    }
}

impl Timers {
    pub fn schedule(&mut self, handler: PtrHandler, deadline: SimTime, msg: Message) {
        if self.scheduled.iter().rev().all(|s| s.time > deadline) {
            let wakeup = ScheduledWakeup { time: deadline };
            // TODO: schedule event
            self.scheduled.push(wakeup);
        }
        self.pending.push(TimerEntry {
            handler,
            deadline,
            msg,
        });
    }

    fn on_wakeup(&mut self, now: SimTime, mut f: impl FnMut(TimerEntry)) {
        while let Some(l) = self.scheduled.last()
            && l.time <= now
        {
            self.scheduled.pop();
        }

        while let Some(pending) = self.pending.peek()
            && pending.deadline <= now
        {
            f(self.pending.pop().expect("illegal state"));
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

impl Handler for Timers {
    fn id(&self) -> HandlerId {
        "core/timers".into()
    }

    fn receive(&mut self, ctx: ProcessingCtx, _msg: Message) -> Result<(), Error> {
        self.on_wakeup(SimTime::now(), |entry| {
            ctx.send_to(entry.handler.id(), entry.msg)
        });
        Ok(())
    }
}
