use std::{fmt::Debug, path::PathBuf};

use crate::{
    node::UnwindBehaviour,
    runtime::{Signature, SignatureKind, limit::RuntimeLimit},
    time::SimTime,
    world::Scheduler,
};

/// Runtime configuration options for the simulation.
#[derive(Default)]
#[must_use]
pub struct SimOptions {
    pub(crate) ro: RunOptions,
    pub(crate) wo: WorldOptions,
}

#[derive(Default)]
pub(crate) struct RunOptions {
    pub(crate) limit: RuntimeLimit,
    pub(crate) quiet: bool,
    pub(crate) capture_sig: SignatureKind,
    pub(crate) expected_sig: Option<Signature>,
}

#[derive(Default)]
pub(crate) struct WorldOptions {
    pub(crate) start_time: SimTime,
    pub(crate) seed: u64, // Default seed is `0`
    pub(crate) scheduler: Option<Box<dyn Scheduler>>,
    pub(crate) default_unwind_behaviour: UnwindBehaviour,
    pub(crate) wkdir: Option<PathBuf>,
}

impl SimOptions {
    /// Captures a signature of the following kind
    pub fn capture(mut self, sig: SignatureKind) -> Self {
        self.ro.capture_sig = sig;
        self
    }

    /// Compares the run agains this existing signature.
    pub fn expect(mut self, sig: Signature) -> Self {
        self.ro.expected_sig = Some(sig);
        self
    }

    /// Suppressed runtime messages from the simulation framework.
    pub fn quiet(mut self) -> Self {
        self.ro.quiet = true;
        self
    }

    /// Changes the maximum iteration number of a runtime.
    pub fn max_itr(mut self, max_itr: usize) -> Self {
        self.ro.limit.add(RuntimeLimit::EventCount(max_itr));
        self
    }

    /// Changes the maximum time of the runtime (default: inf).
    pub fn max_time(mut self, max_time: SimTime) -> Self {
        self.ro.limit.add(RuntimeLimit::SimTime(max_time));
        self
    }

    /// Sets a custom limit to the end of the runtime, overwriting
    /// all `max_itr` and `max_time` options.
    pub fn limit(mut self, limit: RuntimeLimit) -> Self {
        self.ro.limit.add(limit);
        self
    }

    /// Changes the maximum iteration number of a runtime.
    pub fn start_time(mut self, time: SimTime) -> Self {
        self.wo.start_time = time;
        self
    }

    /// Sets the seed for the random number generator.
    pub fn seeded(mut self, seed: u64) -> Self {
        self.wo.seed = seed;
        self
    }

    /// Sets the `default_unwind_behaviour`.
    pub fn default_unwind_behaviour(mut self, default_unwind_behaviour: UnwindBehaviour) -> Self {
        self.wo.default_unwind_behaviour = default_unwind_behaviour;
        self
    }

    /// Sets the `default_unwind_behaviour`.
    pub fn wkdir(mut self, wkdir: PathBuf) -> Self {
        self.wo.wkdir = Some(wkdir);
        self
    }

    /// Sets the scheduler.
    ///
    /// # Panics
    ///
    /// This function panics if a scheduler was already set.
    pub fn scheduler(mut self, sched: impl Scheduler + 'static) -> Self {
        assert!(self.wo.scheduler.is_none(), "cannot set scheduler twice");
        self.wo.scheduler = Some(Box::new(sched));
        self
    }
}

impl Debug for SimOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimOptions")
            .field("limit", &self.ro.limit)
            .field("quiet", &self.ro.quiet)
            .field("start_time", &self.wo.start_time)
            .finish_non_exhaustive()
    }
}
