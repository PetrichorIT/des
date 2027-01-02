use std::{
    fmt::Debug,
    sync::{
        Arc, Condvar, LazyLock, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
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
    fn next_event(&self, bound: SimTime) -> Option<(EventKey, NetEvent)>;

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

    fn next_event(&self, _bound: SimTime) -> Option<(EventKey, NetEvent)> {
        self.queue.lock().unwrap().pop()
    }
}

/// A realtime scheduler
#[derive(Debug)]
pub struct RealTimeScheduler<Q> {
    shared: Arc<Shared<Q>>,
    spin_threshold: Duration,
}

struct Shared<Q> {
    state: Mutex<State<Q>>,
    notify: Condvar,
    wall_start: LazyLock<Instant>,
    /// Mirror of the queue head, read without the lock while spinning.
    /// Only written while `state` is locked.
    head_time_ns: AtomicU64,
}

#[derive(Debug)]
struct State<Q> {
    queue: Q,
    /// Number of living injectors
    injectors: usize,
    /// Time of the last event handed out by `next_event`
    last_popped: SimTime,
    /// Limit of the current run, `SimTime::MAX` until the first `next_event`
    max_time: SimTime,
    started: bool,
    closed: bool,
}

trait Inject: Debug + Send + Sync {
    fn inject(&self, builder: &mut dyn FnMut(SimTime) -> NetEvent) -> Result<SimTime, InjectError>;
    fn attach(&self);
    fn detach(&self);
}

#[derive(Debug, Clone, Copy)]
enum InjectError {
    Closed,
}

/// A handle to inject externally produced events
#[derive(Debug)]
pub struct RealtimeInjector {
    world: Arc<World>,
    shared: Arc<dyn Inject>,
}

impl RealtimeInjector {
    /// The world this connector is connected to.
    #[must_use]
    pub fn world(&self) -> &Arc<World> {
        &self.world
    }

    /// Schedules an externally sourced event.
    #[allow(clippy::must_use_candidate)]
    pub fn schedule_external(&self, event: NetEvent) -> Option<SimTime> {
        self.schedule_external_with(|_| event)
    }

    /// Schedules an externally sourced event with a timestamp.
    #[allow(clippy::must_use_candidate, clippy::missing_panics_doc)]
    pub fn schedule_external_with(
        &self,
        builder: impl FnOnce(SimTime) -> NetEvent,
    ) -> Option<SimTime> {
        let mut builder = Some(builder);
        self.shared
            .inject(&mut |time| (builder.take().expect("called once"))(time))
            .ok()
    }
}

impl Clone for RealtimeInjector {
    fn clone(&self) -> Self {
        self.shared.attach();
        Self {
            world: self.world.clone(),
            shared: self.shared.clone(),
        }
    }
}

impl Drop for RealtimeInjector {
    fn drop(&mut self) {
        self.shared.detach();
    }
}

const DEFAULT_SPIN_THRESHOLD: Duration = Duration::from_micros(200);

impl<Q: PrioityQueue> Shared<Q> {
    fn push(&self, state: &mut State<Q>, key: EventKey, event: NetEvent) {
        let phead = state.queue.peek_time().unwrap_or(SimTime::MAX);
        state.queue.push(key, event);
        if key < phead {
            self.head_time_ns.store(key.0, Ordering::Release);
            self.notify.notify_one();
        }
    }

    fn start(&self, state: &mut State<Q>) {
        LazyLock::force(&self.wall_start);
        state.started = true;
    }
}

impl<Q> Debug for Shared<Q> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

impl<Q: PrioityQueue + Send> Inject for Shared<Q> {
    fn inject(&self, builder: &mut dyn FnMut(SimTime) -> NetEvent) -> Result<SimTime, InjectError> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(InjectError::Closed);
        }

        // Wall time counts from the start of the run.
        let elapsed_ns = if state.started {
            #[allow(clippy::cast_possible_truncation)]
            let ns = self
                .wall_start
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64;
            ns
        } else {
            0
        };
        // Never before an event that has already been handed out.
        let time = SimTime(elapsed_ns).max(state.last_popped);
        if time > state.max_time {
            return Err(InjectError::Closed);
        }

        // Bypasses `World::schedule_event`: stamping and insertion must happen
        // under one lock. With `mpi`, the `EventKey` has to be computed here.
        let event = builder(time);
        self.push(&mut state, time, event);
        Ok(time)
    }

    fn attach(&self) {
        self.state.lock().unwrap().injectors += 1;
    }

    fn detach(&self) {
        // Runs in `Drop`, so a poisoned lock must not panic again.
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.injectors -= 1;
        self.notify.notify_one();
    }
}

impl<Q: PrioityQueue> RealTimeScheduler<Q> {
    /// Creates a new realtime scheduler.
    pub fn new(queue: Q) -> Self {
        let initial_head = queue.peek_time().map_or(u64::MAX, |t| t.0);
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    queue,
                    injectors: 0,
                    last_popped: SimTime(0),
                    max_time: SimTime::MAX,
                    started: false,
                    closed: false,
                }),
                notify: Condvar::new(),
                wall_start: LazyLock::new(Instant::now),
                head_time_ns: AtomicU64::new(initial_head),
            }),
            spin_threshold: DEFAULT_SPIN_THRESHOLD,
        }
    }
}

impl<Q: PrioityQueue + Send + 'static> Scheduler for RealTimeScheduler<Q> {
    fn schedule(&self, key: EventKey, event: NetEvent) {
        let mut state = self.shared.state.lock().unwrap();
        self.shared.push(&mut state, key, event);
    }

    fn start(&self) {
        let mut state = self.shared.state.lock().unwrap();
        self.shared.start(&mut state);
    }

    fn injector(&self, world: &Arc<World>) -> Option<RealtimeInjector> {
        self.shared.attach();
        Some(RealtimeInjector {
            world: world.clone(),
            shared: self.shared.clone(),
        })
    }

    fn next_event(&self, max_time: SimTime) -> Option<(EventKey, NetEvent)> {
        let shared = &*self.shared;
        let mut state = shared.state.lock().unwrap();
        shared.start(&mut state);
        state.max_time = max_time;

        loop {
            let head = state.queue.peek_time();
            shared
                .head_time_ns
                .store(head.map_or(u64::MAX, |t| t.0), Ordering::Release);

            let runnable = head.filter(|t| *t <= max_time);
            if runnable.is_none() && state.injectors == 0 {
                state.closed = true;
                return None;
            }

            // Wait for the next event, or else for the end of the run, in case
            // an injector still adds an event before that.
            let wake_time = runnable.unwrap_or(max_time);
            let target = wake_time.as_duration();
            let elapsed = shared.wall_start.elapsed();

            // (A) Due
            if elapsed >= target {
                if runnable.is_none() {
                    state.closed = true;
                    return None;
                }
                let (key, event) = state.queue.pop()?;
                state.last_popped = key;
                let new_head = state.queue.peek_time().map_or(u64::MAX, |t| t.0);
                shared.head_time_ns.store(new_head, Ordering::Release);
                return Some((key, event));
            }

            // (B) Not due: sleep or spin until it is, or until something changes
            let remaining = target.saturating_sub(elapsed);

            // (B.1) Yield
            if remaining > self.spin_threshold {
                #[allow(clippy::unchecked_time_subtraction)] // is actually checked
                let sleep_duration = remaining - self.spin_threshold;
                let (guard, _) = shared.notify.wait_timeout(state, sleep_duration).unwrap();
                state = guard;
                continue;
            }

            // (B.2) Spin
            drop(state);
            while shared.wall_start.elapsed() < target {
                if shared.head_time_ns.load(Ordering::Acquire) < wake_time.0 {
                    break;
                }
                std::hint::spin_loop();
            }

            state = shared.state.lock().unwrap();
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

    fn next_event(&self, _bound: SimTime) -> Option<(EventKey, NetEvent)> {
        None
    }
}
