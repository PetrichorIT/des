use crate::{
    Error, ErrorKind, Failure,
    net::{self, Receiver},
    node::{self, Node, Ptr},
    runtime::{
        bench::Profiler, event::FutureEventSet, limit::RuntimeLimit, result::RuntimeResult,
        rng::set_rng,
    },
    time::SimTime,
    world::World,
};
#[cfg(feature = "cqueue")]
use std::time::Duration;
use std::{
    any::Any,
    fmt::Debug,
    mem,
    ops::Deref,
    panic::{PanicHookInfo, set_hook, take_hook},
    path::PathBuf,
    sync::Arc,
};

mod bench;
mod builder;
mod event;
mod events;
mod exec;
mod limit;
mod result;
mod rng;

pub mod handlers;

pub(crate) use exec::*;

pub use self::builder::*;
pub use self::event::{EventSink, SimLifecycle};
pub use self::events::*;
pub use self::rng::{random, rng, sample};

pub(crate) const FT_CQUEUE: bool = cfg!(feature = "cqueue");
pub(crate) const FT_ASYNC: bool = cfg!(feature = "async");

pub(crate) const SYM_CHECKMARK: char = '\u{2713}';
pub(crate) const SYM_CROSSMARK: char = '\u{02df}';

/// A networking simulation.
///
/// This type acts as both a builder for simulations, as well as the application object
/// used in the [`Sim`].
///
/// A networking simulation can internally contain an application `A`,
/// that implements [`SimLifecycle`]. This type can be used attach
/// custom global behaviour at the simulation launch and shutdown. The
/// lifetime events will be applied after the simulation has started itself
/// and before the simulation itself will shut down.
///
/// However networking simulations allways use events of type `NetEvents`,
/// internally. These events do not interact with the inner application `A`.
///
/// # Examples
///
/// TODO
pub struct Sim<A = ()> {
    /// A inner field of a network simulation that can be used to attach
    /// custom lifetime handlers to a simulation
    pub inner: A,

    /// The profiler for the simulation.
    pub profiler: Profiler<NetEvents>,

    pub(crate) error: Vec<Error>,

    world: Arc<World>,

    future_event_set: FutureEventSet<NetEvents>,
    param: RunParameters,
}

struct RunParameters {
    state: State,
    limit: RuntimeLimit,
    event_id: usize,
    itr: usize,
    quiet: bool,
    _guard: SimGuard,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Ready,
    Running,
}

impl<A: SimLifecycle> Sim<A> {
    ///
    /// Returns the number of events that were dispatched on this [`Sim`] instance.
    ///
    #[inline]
    pub fn num_events_scheduled(&self) -> usize {
        self.param.event_id
    }

    ///
    /// Returns the number of events that were recieved & handled on this [`Sim`] instance.
    ///
    pub fn num_events_dispatched(&self) -> usize {
        self.param.itr
    }

    ///
    /// Returns the number of events that are remaining to be dispatched on this [`Sim`] instance.
    ///
    pub fn num_events_remaining(&self) -> usize {
        self.future_event_set.len()
    }

    ///
    /// Returns the current simulation time.
    ///
    #[allow(clippy::unused_self)]
    pub fn sim_time(&self) -> SimTime {
        SimTime::now()
    }

    /// Indicates whether the simulation was already started.
    pub fn was_started(&self) -> bool {
        matches!(self.param.state, State::Running)
    }

    /// Indicates whether the simulation has reached its limit.
    pub fn has_reached_limit(&self) -> bool {
        self.param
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
    /// let sim = Sim::new(());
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
    pub fn run(mut self) -> RuntimeResult<A> {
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
        if !self.param.quiet {
            println!("\u{23A1}");
            println!("\u{23A2} Simulation starting");
            println!(
                "\u{23A2}  cqueue [{}] async[{}]",
                symbol!(FT_CQUEUE),
                symbol!(FT_ASYNC),
            );
            println!(
                "\u{23A2}  Executor := {}",
                self.future_event_set.descriptor()
            );
            println!("\u{23A2}  Event limit := {}", self.param.limit);
            println!("\u{23A3}");
        }

        // (1) Start profiler
        self.profiler.start();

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
        mem::swap(&mut self.param.limit, &mut limit);
        self.dispatch_all()?;
        self.param.limit = limit;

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
        mem::swap(&mut self.param.limit, &mut limit);
        self.dispatch_all()?;
        self.param.limit = limit;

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
    pub fn finish(mut self) -> RuntimeResult<A> {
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
        };
        result.app.profiler.finish(result.app.param.itr);

        if result.app.future_event_set.is_empty() && result.app.param.itr == 0 {
            if !result.app.param.quiet {
                println!("\u{23A1}");
                println!("\u{23A2} Empty simulation");
                println!("\u{23A2}  Ended at event #0 after 0s");
                println!("\u{23A3}");
            }

            return result;
        }

        if result.app.future_event_set.is_empty() {
            if !result.app.param.quiet {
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
            if !result.app.param.quiet {
                println!("\u{23A1}");
                println!("\u{23A2} Simulation stopped");
                println!(
                    "\u{23A2}  Ended at event #{} with {} active events after {}",
                    result.app.param.itr,
                    result.app.future_event_set.len(),
                    result.time
                );
                println!("\u{23A3}");
            }

            result
                .app
                .profiler
                .remaining
                .reserve(result.app.future_event_set.len());
            while !result.app.future_event_set.is_empty() {
                let event_frame = result.app.future_event_set.fetch_next();
                result.app.profiler.remaining.push(event_frame);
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
        if self.future_event_set.is_empty() {
            return Ok(true);
        }

        let (event, time) = self.future_event_set.fetch_next();

        if self.param.limit.applies(self.param.itr + 1, time) {
            self.future_event_set.add(time, event);
            return Ok(true);
        }

        self.param.itr += 1;

        // Let this be the only position where SimTime is changed
        SimTime::set_now(time);
        event.handle(self)?;

        Ok(false)
    }

    ///
    /// Adds and event to the future event heap, that will be handled in 'duration'
    /// time units.
    ///
    pub fn add_event_in(&mut self, event: impl Into<NetEvents>, duration: impl Into<Duration>) {
        self.add_event(event, self.sim_time() + duration.into());
    }

    ///
    /// Adds and event to the furtue event heap that will be handled at the given time.
    /// Note that this time must be in the future i.e. greated that `sim_time`, or this
    /// function will panic.
    ///
    pub fn add_event(&mut self, event: impl Into<NetEvents>, time: SimTime) {
        self.future_event_set.add(time, event.into());
        self.param.event_id += 1;
    }
}

impl<A> Sim<A> {
    /// Creates a new network simulation, with an inner application `A`.
    ///
    /// This allready binds the simulation globals to this instance.
    #[allow(clippy::new_ret_no_self)]
    pub fn new(inner: A) -> SimBuilder<A> {
        SimBuilder::new(inner)
    }

    /// Sets the output directory for this simulation.
    #[allow(clippy::missing_panics_doc)]
    pub fn set_output_dir(&self, dir: PathBuf) {
        self.world.set_output_dir(dir);
    }

    /// Returns a handle to the simulation globals.
    pub fn world(&self) -> Arc<World> {
        self.world.clone()
    }
}

impl<A> Deref for Sim<A> {
    type Target = World;
    fn deref(&self) -> &Self::Target {
        &self.world
    }
}

#[allow(clippy::missing_fields_in_debug)]
impl<A: Debug> Debug for Sim<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sim")
            .field("inner", &self.inner)
            .field("nodes", &self.nodes())
            .finish()
    }
}

impl<A> Drop for Sim<A> {
    fn drop(&mut self) {
        self.world.clear();
        World::current().clear();
    }
}

impl<A: SimLifecycle> Sim<A> {
    fn at_sim_start(&mut self) -> Result<(), Failure> {
        set_hook(Box::new(panic_hook));

        if !self.world.exec.is_empty() {
            self.world().exec.finish_non_exclusive(self)?;
        }
        assert!(self.world.exec.is_empty());

        // (2.2) XNODE

        let xnodes = self.world.nodes();
        for node in xnodes {
            node.at_sim_start();
            node.world().exec.finish_non_exclusive(self)?;
        }

        A::at_sim_start(self)?;

        Ok(())
    }

    fn at_sim_end(&mut self) -> Result<(), Failure> {
        A::at_sim_end(self)?;

        let mut error = Vec::new();
        mem::swap(&mut error, &mut self.error);

        if !self.error.is_empty() {
            return Err(error.into());
        }

        // (2.2) XNODE

        let xnodes = self.world.nodes();
        for node in xnodes {
            error.extend(
                node.at_sim_end()
                    .map_err(Failure::into_inner)
                    .err()
                    .unwrap_or(Vec::new()),
            );

            node.world().exec.finish_non_exclusive(self)?;
        }
        error.append(&mut self.error);

        let _ = take_hook();
        if error.is_empty() {
            Ok(())
        } else {
            Err(error.into())
        }
    }
}

impl<A: SimLifecycle> Sim<A> {
    /// TODO: Doc
    pub fn schedule_message_to(
        &mut self,
        msg: impl Into<net::message::Message>,
        handler: Ptr<dyn Receiver>,
        time: SimTime,
    ) {
        let msg = msg.into();
        self.add_event(
            NetEvents::HandlerActivationEvent(HandlerActivationEvent {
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
        println!("< ig ori");
        return;
    }

    let payload = into_payload_box(info);
    let error = Error::new_current(ErrorKind::ModulePanic(payload));

    if behaviour.on_panic_abort {
        handle.world().exec.report_failure(error);
    } else {
        handle.world().exec.report_error(error);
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
