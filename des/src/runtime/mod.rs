use crate::{
    Error, ErrorKind, Failure,
    net::{self, Receiver},
    node::{self, Node, Ptr},
    runtime::{bench::Profiler, limit::RuntimeLimit, result::RuntimeResult},
    time::SimTime,
    world::{World, WorldEnterGuard},
};
#[cfg(feature = "cqueue")]
use std::time::Duration;
use std::{
    any::Any,
    fmt::Debug,
    mem,
    ops::Deref,
    panic::{PanicHookInfo, set_hook, take_hook},
    sync::{Arc, atomic::Ordering},
};

mod bench;
mod builder;
mod events;
mod limit;
mod options;
mod result;
mod signature;

pub mod handlers;

pub use self::builder::*;
pub use self::events::*;
pub use self::options::*;
pub use self::signature::*;

pub(crate) const FT_CQUEUE: bool = cfg!(feature = "cqueue");

pub(crate) const SYM_CHECKMARK: char = '\u{2713}';
pub(crate) const SYM_CROSSMARK: char = '\u{02df}';

/// A networking simulation.
///
/// This type acts as both a builder for simulations, as well as the application object
/// used in the [`Sim`].
///
/// However networking simulations allways use events of type `NetEvents`,
/// internally. These events do not interact with the inner application `A`.
///
/// # Examples
///
/// TODO
pub struct Sim {
    /// The profiler for the simulation.
    pub profiler: Profiler<NetEvent>,
    recorder: Option<SignatureRecorder>,
    world: WorldEnterGuard,
    param: RunParameters,
    options: RunOptions,
}

struct RunParameters {
    state: State,
    event_id: usize,
    itr: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Ready,
    Running,
}

impl Sim {
    /// Returns the number of events that were dispatched on this [`Sim`] instance.
    #[must_use]
    #[inline]
    pub fn num_events_scheduled(&self) -> usize {
        self.param.event_id
    }

    /// Returns the number of events that were recieved & handled on this [`Sim`] instance.
    #[must_use]
    pub fn num_events_dispatched(&self) -> usize {
        self.param.itr
    }

    /// Returns the current simulation time.
    #[allow(clippy::unused_self)]
    #[must_use]
    pub fn sim_time(&self) -> SimTime {
        SimTime::now()
    }

    /// Indicates whether the simulation was already started.
    #[must_use]
    pub fn was_started(&self) -> bool {
        matches!(self.param.state, State::Running)
    }

    /// Indicates whether the simulation has reached its limit.
    #[must_use]
    pub fn has_reached_limit(&self) -> bool {
        self.options
            .limit
            .applies(self.param.itr + 1, self.sim_time())
    }

    /// Runs the application until it terminates or a breaking condition
    /// is reached.
    ///
    /// ### Examples
    ///
    /// ```
    /// use des::prelude::*;
    /// let sim = Sim::new();
    /// /* ... */
    ///
    /// let result = sim.build().run().assert_no_err();
    /// # return;
    /// assert_eq!(result.time, SimTime::from(3.0));
    /// assert_eq!(result.app.profiler.event_count, 3);
    ///
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the application has determined that a simulation critical
    /// failure has occurred.
    ///
    /// # Panics
    ///
    /// This function panics if the simulation has not been started.
    pub fn run(mut self) -> RuntimeResult {
        assert_eq!(
            self.param.state,
            State::Ready,
            "Sim::run can only be used for simulations in the ready state"
        );
        // (0) Start sim-start
        if let Err(e) = self.start() {
            return RuntimeResult::new(self, Some(e));
        }

        // (1) Event main loop
        if let Err(e) = self.dispatch_all() {
            return RuntimeResult::new(self, Some(e));
        }

        // (2) Finish sim-end
        self.finish()
    }

    /// Starts the simulation manually. If `Sim::run` is not used, use the combination
    /// of start, tick and finish to complete a full execution cycle.
    ///
    /// `start` must be called before any calls to the main loop.
    ///
    /// # Errors
    ///
    /// Returns an error if any errors occurred during simulation startup.
    pub fn start(&mut self) -> Result<(), Failure> {
        macro_rules! symbol {
            ($i:ident) => {
                if $i { SYM_CHECKMARK } else { SYM_CROSSMARK }
            };
        }

        // (0) Publish sim-start message
        if !self.options.quiet {
            println!("\u{23A1}");
            println!("\u{23A2} Simulation starting");
            println!("\u{23A2}  cqueue [{}]", symbol!(FT_CQUEUE));
            // TODO: add scheduler information.
            println!("\u{23A2}  Event limit := {}", self.options.limit);
            println!("\u{23A3}");
        }

        // (1) Start profiler
        self.profiler.start();
        self.world.sched.start();

        // (2) sim-starting on application object
        self.at_sim_start()?;

        self.param.state = State::Running;
        Ok(())
    }

    /// Executes the next n events in the runtime queue.
    ///
    /// # Errors
    ///
    /// Returns an error if any errors occurred during event execution.
    ///
    /// # Panics
    ///
    /// This function panics if the simulation has not been started.
    pub fn dispatch_n_events(&mut self, n: usize) -> Result<(), Failure> {
        assert_eq!(
            self.param.state,
            State::Running,
            "dispatching is only allowed for running simulations"
        );

        let mut limit = RuntimeLimit::EventCount(self.num_events_dispatched() + n);
        mem::swap(&mut self.options.limit, &mut limit);
        self.dispatch_all()?;
        self.options.limit = limit;

        Ok(())
    }

    /// Executes runtime events until the runtime reaches the designated time
    ///
    /// # Errors
    ///
    /// Returns an error if any errors occurred during event
    ///
    /// # Panics
    ///
    /// This function panics if the simulation has not been started.
    pub fn dispatch_events_until(&mut self, t: SimTime) -> Result<(), Failure> {
        assert_eq!(
            self.param.state,
            State::Running,
            "dispatching is only allowed for running simulations"
        );

        let mut limit = RuntimeLimit::SimTime(t);
        mem::swap(&mut self.options.limit, &mut limit);
        self.dispatch_all()?;
        self.options.limit = limit;

        Ok(())
    }

    /// Executes runtime events until the runtime reaches the designated time
    ///
    /// # Errors
    ///
    /// Returns an error if any errors occurred during event
    ///
    /// # Panics
    ///
    /// This function panics if the simulation has not been started.
    pub fn dispatch_all(&mut self) -> Result<(), Failure> {
        assert_eq!(
            self.param.state,
            State::Running,
            "dispatching is only allowed for running simulations"
        );
        while !(self.dispatch_event()?) {}
        Ok(())
    }

    /// Decontructs the runtime and returns the application and the final `sim_time`.
    ///
    /// This funtions should only be used when running the simulation with manual calls
    /// to `dispatch_*`.
    ///
    /// # Errors
    ///
    /// Returns an error if the application has determined that a simulation critical
    /// failure has occurred.
    ///
    /// # Panics
    ///
    /// This function panics if the runtime is has not yet been started.
    #[allow(unused_mut)]
    pub fn finish(mut self) -> RuntimeResult {
        assert_eq!(
            self.param.state,
            State::Running,
            "only a running simulation can be finished"
        );

        // Call the fin-handler on the allocated application
        let error = self.at_sim_end().err();

        let mut result = RuntimeResult {
            time: self.sim_time(),
            app: self,
            error,
            signature: None,
        };
        result.app.profiler.finish(result.app.param.itr);

        let mut nodes = result.app.world.nodes();
        nodes.sort_by_key(|n| n.id());
        result.signature = result
            .app
            .recorder
            .take()
            .map(|r| r.finish(nodes.iter().map(|n| (n.id(), n.rng().next_u64()))));

        let mut fes = &result.app.world.sched;
        while let Some(event_frame) = fes.next_event(SimTime::MAX) {
            result
                .app
                .profiler
                .remaining
                .push((event_frame.1, event_frame.0)); // TODO: fix
        }

        if result.app.profiler.remaining.is_empty() && result.app.param.itr == 0 {
            if !result.app.options.quiet {
                println!("\u{23A1}");
                println!("\u{23A2} Empty simulation");
                println!("\u{23A2}  Ended at event #0 after 0s");
                println!("\u{23A3}");
            }

            return result;
        }

        if result.app.profiler.remaining.is_empty() {
            if !result.app.options.quiet {
                println!("\u{23A1}");
                println!("\u{23A2} Simulation ended");
                println!(
                    "\u{23A2}  Ended at event #{} after {}",
                    result.app.param.itr, result.time
                );
                println!("\u{23A3}");
            }

            result
        } else {
            if !result.app.options.quiet {
                println!("\u{23A1}");
                println!("\u{23A2} Simulation stopped");
                println!(
                    "\u{23A2}  Ended at event #{} with {} active events after {}",
                    result.app.param.itr,
                    result.app.profiler.remaining.is_empty(),
                    result.time
                );
                println!("\u{23A3}");
            }

            result
        }
    }

    /// Processes the next event in the future event list by calling its handler.
    /// Returns `true` if the simulation should stop.
    ///
    /// This function requires the caller to guarantee that at least one
    /// event exists in the future event set.
    #[allow(clippy::should_implement_trait)]
    fn dispatch_event(&mut self) -> Result<bool, Failure> {
        let Some((time, event)) = self
            .world
            .sched
            .next_event(self.options.limit.sim_time_bound())
        else {
            return Ok(true);
        };

        if self.options.limit.applies(self.param.itr + 1, time) {
            self.world.schedule_event(event, time);
            return Ok(true);
        }

        self.param.itr += 1;

        if let Some(recorder) = self.recorder.as_mut() {
            let (node, object, kind) = match &event {
                NetEvent::HandlerActivationEvent(e) => (e.node.id(), Some(e.handler.uid().seq), 0),
                NetEvent::NodeEvent(e) => (e.node.id(), None, 1), // plus the NodeEventKind
            };

            recorder.event(time, node, object, kind);
            self.world.sig.store(0, Ordering::Relaxed);
        }

        // Let this be the only position where SimTime is changed
        self.world.advance_time(time);
        event.handle(self)?;

        if let Some(recorder) = self.recorder.as_mut() {
            let mixin = self.world.sig.load(Ordering::Relaxed);
            recorder.event_done(mixin);
        }

        Ok(false)
    }

    ///
    /// Adds and event to the future event heap, that will be handled in 'duration'
    /// time units.
    ///
    pub fn add_event_in(&mut self, event: impl Into<NetEvent>, duration: impl Into<Duration>) {
        self.add_event(event, self.sim_time() + duration.into());
    }

    ///
    /// Adds and event to the furtue event heap that will be handled at the given time.
    /// Note that this time must be in the future i.e. greated that `sim_time`, or this
    /// function will panic.
    ///
    pub fn add_event(&mut self, event: impl Into<NetEvent>, time: SimTime) {
        self.world.schedule_event(event.into(), time);
        self.param.event_id += 1;
    }
}

impl Sim {
    /// Creates a new network simulation.
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> SimBuilder {
        SimBuilder::default()
    }

    /// Creates a new network simulation with a seed
    #[allow(clippy::new_ret_no_self)]
    pub fn seeded(seed: u64) -> SimBuilder {
        SimBuilder::new(SimOptions::default().seeded(seed))
    }

    /// Returns a handle to the simulation globals.
    #[must_use]
    pub fn world(&self) -> Arc<World> {
        self.world.clone()
    }
}

impl Deref for Sim {
    type Target = Arc<World>;
    fn deref(&self) -> &Self::Target {
        &self.world
    }
}

#[allow(clippy::missing_fields_in_debug)]
impl Debug for Sim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sim").field("nodes", &self.nodes()).finish()
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        self.world.clear();
        // statics are clead if enter guard is dropped
    }
}

impl Sim {
    fn at_sim_start(&mut self) -> Result<(), Failure> {
        set_hook(Box::new(panic_hook));

        // (2.2) XNODE

        let xnodes = self.world.nodes();
        for node in xnodes {
            node.at_sim_start();
            node.world().finish()?;
        }

        Ok(())
    }

    fn at_sim_end(&mut self) -> Result<(), Failure> {
        let mut error = Vec::new();
        mem::swap(&mut error, &mut self.world.errors.lock().unwrap());

        // (2.2) XNODE

        let xnodes = self.world.nodes();
        for node in xnodes {
            error.extend(
                node.at_sim_end()
                    .map_err(Failure::into_inner)
                    .err()
                    .unwrap_or(Vec::new()),
            );

            node.world().finish()?;
        }
        error.append(&mut self.world.errors.lock().unwrap());

        let _ = take_hook();
        if error.is_empty() {
            Ok(())
        } else {
            Err(error.into())
        }
    }
}

impl Sim {
    /// TODO: Doc
    pub fn schedule_message_to(
        &mut self,
        msg: impl Into<net::message::Message>,
        handler: Ptr<dyn Receiver>,
        time: SimTime,
    ) {
        let msg = msg.into();
        self.add_event(
            NetEvent::HandlerActivationEvent(HandlerActivationEvent {
                handler: handler.cast_object().downgrade(),
                node: handler.node(),
                activation_fn: Box::new(move || handler.receive(msg)),
            }),
            time,
        );
    }
}

fn panic_hook(info: &PanicHookInfo) {
    if let Some(current) = node::try_current() {
        if let Some(location) = info.location() {
            eprintln!(
                "node '{}' panicked at {}:{}:{} after {}",
                current.path(),
                location.file(),
                location.line(),
                location.column(),
                SimTime::now()
            );
        }

        report_panic(&current, info);
    } else {
        eprintln!("thread 'main' panicked:");
    }

    if let Some(str) = info.payload().downcast_ref::<&str>() {
        eprintln!("{str}");
        return;
    }

    if let Some(str) = info.payload().downcast_ref::<String>() {
        eprintln!("{str}");
        return;
    }

    eprintln!("Box<dyn Any>");
}

fn report_panic(handle: &Node, info: &PanicHookInfo) {
    let behaviour = handle.unwind_behaviour();
    if behaviour.ignore_panics {
        return;
    }

    let payload = into_payload_box(info);
    let error = Error::new_current(ErrorKind::ModulePanic(payload));

    if behaviour.on_panic_abort {
        handle.world().fail_raw(error);
    } else {
        println!("report panic");
        handle.world().report_raw(error);
    }
}

fn into_payload_box(info: &PanicHookInfo) -> Box<dyn Any + Send + 'static> {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        return Box::new((*s).to_string());
    }
    if let Some(s) = info.payload().downcast_ref::<String>() {
        return Box::new(s.clone());
    }
    Box::new("dyn Any")
}
