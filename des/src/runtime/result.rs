use crate::{Failure, Sim, runtime::Signature, time::SimTime};

/// The result of a simulation run.
#[derive(Debug)]
#[must_use]
pub struct RuntimeResult {
    /// The application instance.
    pub app: Sim,
    /// The final timestamp within the simulation run.
    pub time: SimTime,
    /// Errors which may occur during simulation.
    pub error: Option<Failure>,
    /// A runtime signature
    pub signature: Option<Signature>,
}

impl RuntimeResult {
    pub(super) fn new(runtime: Sim, error: Option<Failure>) -> Self {
        Self {
            time: runtime.sim_time(),
            app: runtime,
            error,
            signature: None,
        }
    }

    /// Asserts that no errors occurred during simulation.
    ///
    /// # Panics
    ///
    /// Panics if any errors occurred during simulation.
    #[track_caller]
    pub fn assert_no_err(self) -> Self {
        if let Some(error) = self.error {
            panic!("unwraped with errors: {error:?}");
        }
        self
    }
}

impl RuntimeResult {
    /// Returns an Err variant if some error occurred during simulation.
    ///
    /// # Errors
    ///
    /// Returns an error if any errors occurred during simulation.
    pub fn into_result(mut self) -> Result<RuntimeResult, Failure> {
        match self.error.take() {
            None => Ok(self),
            Some(error) => Err(error),
        }
    }
}
