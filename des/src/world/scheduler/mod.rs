use std::{
    fmt::Debug,
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{runtime::NetEvent, time::SimTime, world::World};

mod queue;

pub use self::queue::*;

/// The key used for event dispatching (may change with MPI)
pub type EventKey = SimTime;

/// A scheduler for a discrete event simulation
pub trait Scheduler: Send + Sync {
    /// The simulation was started.
    fn start(&self) {}

    /// Schedules an event with a given key.
    fn schedule(&self, key: EventKey, event: NetEvent);

    /// Retrieves the next event that shall be executed. The event execution begins
    /// immediatly after this function returns.
    fn next_event(&self) -> Option<(EventKey, NetEvent)>;

    /// Provides an external event injector if allowed.
    fn injector(&self, _world: &Arc<World>) -> Option<RealtimeInjector> {
        None
    }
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

    fn next_event(&self) -> Option<(EventKey, NetEvent)> {
        self.queue.lock().unwrap().pop()
    }
}

/// A realtime scheduler
#[derive(Debug)]
pub struct RealTimeScheduler<Q> {
    queue: Mutex<Q>,
    injectors: Arc<AtomicUsize>,
    notify: Arc<Condvar>,
    wall_start: LazyLock<Instant>,
    head_time_ns: AtomicU64,
    spin_threshold: Duration,
}

/// A handle to inject externally produced events
#[derive(Debug)]
pub struct RealtimeInjector {
    world: Arc<World>,
    wall_start: Instant,
    injectors_ref: Arc<AtomicUsize>,
    condvar: Arc<Condvar>,
}

impl RealtimeInjector {
    /// The world this connector is connected to.
    #[must_use]
    pub fn world(&self) -> &Arc<World> {
        &self.world
    }

    /// Schedules an externally sourced event.
    #[allow(clippy::must_use_candidate)]
    pub fn schedule_external(&self, event: NetEvent) -> SimTime {
        self.schedule_external_with(|_| event)
    }

    /// Schedules an externally sourced event with a timestamp.
    #[allow(clippy::must_use_candidate)]
    pub fn schedule_external_with(&self, builder: impl FnOnce(SimTime) -> NetEvent) -> SimTime {
        #[allow(clippy::cast_possible_truncation)]
        let wall_elapsed_ns = self
            .wall_start
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        // Clamp to >= now + 1ns so straggler external inputs never land in the past.
        let timestamp = SimTime(wall_elapsed_ns.max(self.world.now().0.saturating_add(1)));
        let event = builder(timestamp);
        self.world.schedule_event(event, timestamp);
        timestamp
    }
}

impl Clone for RealtimeInjector {
    fn clone(&self) -> Self {
        self.injectors_ref.fetch_add(1, Ordering::Release);
        Self {
            world: self.world.clone(),
            wall_start: self.wall_start,
            condvar: self.condvar.clone(),
            injectors_ref: self.injectors_ref.clone(),
        }
    }
}

impl Drop for RealtimeInjector {
    fn drop(&mut self) {
        self.injectors_ref.fetch_sub(1, Ordering::Release);
        self.condvar.notify_one();
    }
}

const DEFAULT_SPIN_THRESHOLD: Duration = Duration::from_micros(200);

impl<Q: PrioityQueue> RealTimeScheduler<Q> {
    /// Creates a new realtime scheduler.
    pub fn new(queue: Q) -> Self {
        let initial_head = queue.peek_time().map_or(u64::MAX, |t| t.0);
        Self {
            queue: Mutex::new(queue),
            injectors: Arc::default(),
            notify: Arc::default(),
            wall_start: LazyLock::new(Instant::now),
            head_time_ns: AtomicU64::new(initial_head),
            spin_threshold: DEFAULT_SPIN_THRESHOLD,
        }
    }
}

impl<Q: PrioityQueue + Send> Scheduler for RealTimeScheduler<Q> {
    fn start(&self) {
        assert!(
            LazyLock::get(&self.wall_start).is_none(),
            "initalized to early"
        );
        LazyLock::force(&self.wall_start);
    }

    fn schedule(&self, key: EventKey, event: NetEvent) {
        let mut queue = self.queue.lock().unwrap();
        let phead = queue.peek_time().unwrap_or(SimTime::MAX);

        queue.push(key, event);
        if key < phead {
            self.head_time_ns.store(key.0, Ordering::Release);
            self.notify.notify_one();
        }
    }

    fn injector(&self, world: &Arc<World>) -> Option<RealtimeInjector> {
        self.injectors.fetch_add(1, Ordering::Release);
        Some(RealtimeInjector {
            wall_start: *self.wall_start,
            world: world.clone(),
            injectors_ref: self.injectors.clone(),
            condvar: self.notify.clone(),
        })
    }

    fn next_event(&self) -> Option<(EventKey, NetEvent)> {
        let mut queue = self.queue.lock().unwrap();

        loop {
            let Some(next_time) = queue.peek_time() else {
                if self.injectors.load(Ordering::Acquire) == 0 {
                    return None;
                }

                // Queue is currently empty; park until an external thread schedules an event.
                self.head_time_ns.store(u64::MAX, Ordering::Release);
                queue = self.notify.wait(queue).unwrap();
                continue;
            };

            self.head_time_ns.store(next_time.0, Ordering::Release);

            let target_wall = *self.wall_start + next_time.as_duration();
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

#[cfg(test)]
pub(crate) struct NoSchedAllowScheduler;
#[cfg(test)]
impl Scheduler for NoSchedAllowScheduler {
    fn schedule(&self, key: EventKey, event: NetEvent) {
        panic!("cannot schedule events in headless mode: {key} {event:?}")
    }

    fn next_event(&self) -> Option<(EventKey, NetEvent)> {
        None
    }
}
