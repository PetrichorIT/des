use std::{
    fmt::Debug,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{runtime::NetEvent, time::SimTime};

mod queue;

pub use self::queue::*;

/// The key used for event dispatching (may change with MPI)
pub type EventKey = SimTime;

/// A scheduler for a discrete event simulation
pub trait Scheduler: Send + Sync {
    /// Schedules an event with a given key.
    fn schedule(&self, key: EventKey, event: NetEvent);
    /// Retrieves the timestamp an externale event shoud use, based on the current state of the simulation clock
    fn wall_time_now(&self, sim_clock: SimTime) -> SimTime;
    /// Retrieves the next event that shall be executed. The event execution begins
    /// immediatly after this function returns.
    fn next_event(&self) -> Option<(EventKey, NetEvent)>;
}

/// A normal scheduler that dispatches
#[derive(Debug)]
pub struct StandardScheduler<Q> {
    queue: Mutex<Q>,
}

impl<Q: PrioityQueue> StandardScheduler<Q> {
    /// New
    pub fn new(queue: Q) -> Self {
        Self {
            queue: Mutex::new(queue),
        }
    }
}

impl<Q: PrioityQueue + Send> Scheduler for StandardScheduler<Q> {
    fn schedule(&self, key: EventKey, event: NetEvent) {
        self.queue.lock().unwrap().push(key, event);
    }

    fn wall_time_now(&self, sim_clock: SimTime) -> SimTime {
        sim_clock
    }

    fn next_event(&self) -> Option<(EventKey, NetEvent)> {
        self.queue.lock().unwrap().pop()
    }
}

/// A realtime scheduler
#[derive(Debug)]
pub struct RealTimeScheduler<Q> {
    queue: Mutex<Q>,

    notify: Condvar,
    wall_start: Instant,
    head_time_ns: AtomicU64,
    spin_threshold: Duration,
}

const DEFAULT_SPIN_THRESHOLD: Duration = Duration::from_micros(200);

impl<Q: PrioityQueue> RealTimeScheduler<Q> {
    /// Creates a new realtime scheduler.
    pub fn new(queue: Q) -> Self {
        let initial_head = queue.peek_time().map_or(u64::MAX, |t| t.0);
        Self {
            queue: Mutex::new(queue),
            notify: Condvar::new(),
            wall_start: Instant::now(),
            head_time_ns: AtomicU64::new(initial_head),
            spin_threshold: DEFAULT_SPIN_THRESHOLD,
        }
    }
}

impl<Q: PrioityQueue + Send> Scheduler for RealTimeScheduler<Q> {
    fn schedule(&self, key: EventKey, event: NetEvent) {
        let mut queue = self.queue.lock().unwrap();
        let phead = queue.peek_time().unwrap_or(SimTime::MAX);

        queue.push(key, event);
        if key < phead {
            self.head_time_ns.store(key.0, Ordering::Release);
            self.notify.notify_one();
        }
    }

    fn wall_time_now(&self, sim_clock: SimTime) -> SimTime {
        #[allow(clippy::cast_possible_truncation)]
        let wall_elapsed_ns = self
            .wall_start
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        SimTime(wall_elapsed_ns.max(sim_clock.0.saturating_add(1)))
    }

    fn next_event(&self) -> Option<(EventKey, NetEvent)> {
        let mut queue = self.queue.lock().unwrap();

        loop {
            let Some(next_time) = queue.peek_time() else {
                // Queue is currently empty; park until an external thread schedules an event.
                self.head_time_ns.store(u64::MAX, Ordering::Release);
                queue = self.notify.wait(queue).unwrap();
                continue;
            };

            self.head_time_ns.store(next_time.0, Ordering::Release);

            let target_wall = self.wall_start + next_time.as_duration();
            let now = Instant::now();

            // (A) Event is due
            if now >= target_wall {
                let ev = queue.pop();
                let new_head = queue.peek_time().unwrap_or(SimTime::MAX);
                self.head_time_ns.store(new_head.0, Ordering::Release);
                return ev;
            }

            // (B) Event is not due, spin/yield until it is, or a new external schedule happens
            let remaining = target_wall - now;

            // (B.1) Yield
            if remaining > self.spin_threshold {
                #[allow(clippy::unchecked_time_subtraction)] // is actually checked
                let sleep_duration = remaining - self.spin_threshold;
                let (guard, _) = self.notify.wait_timeout(queue, sleep_duration).unwrap();
                queue = guard;
                continue;
            }

            // (B.2) Spin
            drop(queue);
            while Instant::now() < target_wall {
                if self.head_time_ns.load(Ordering::Acquire) < next_time.0 {
                    break;
                }
                std::hint::spin_loop();
            }

            queue = self.queue.lock().unwrap();
        }
    }
}
