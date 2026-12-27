//! Custom module blocks that simplify the `Module` API.

use tokio::sync::mpsc;

use crate::{
    Error, ErrorKind,
    net::{self, Receiver},
    node::{self, Me},
    object,
    world::World,
};
use std::{
    error::Error as StdError,
    fmt, io,
    pin::Pin,
    sync::{Mutex, OnceLock},
};

/// The policy that descibes how a module should proceeed, if a
/// handler function returns an error.
#[derive(Debug, Clone, Copy)]
pub enum FailabilityPolicy {
    /// This option causes the module to panic with the error.
    ///
    /// Only use this option if errors indicate that something went so wrong,
    /// the entire simulation should fail.
    Panic,
    /// This option causes the module to just continue as is. The error will be logged.
    ///
    /// Only use this option if you can ensure that the error has not caused an invalid
    /// state, should the node be statefull.
    Continue,
    /// This option triggers a node restart as a result of an error.
    ///
    /// If set on a node without restart semantics this is equivalent to `Continue`
    Restart,
}

/// An async handler
pub struct AsyncObjectHandler {
    me: Me<Self>,
    tx: OnceLock<mpsc::Sender<net::message::Message>>,
    fut: Mutex<Option<Box<InternalSpawnFn>>>,
    require_recv: bool,
    require_join: bool,
}

impl fmt::Debug for AsyncObjectHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncObjectHandler").finish_non_exhaustive()
    }
}

type BoxedFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

type InternalSpawnFn =
    dyn FnOnce(mpsc::Receiver<net::message::Message>) -> BoxedFuture + Send + Sync;

impl AsyncObjectHandler {
    /// Sets the handler to require a join
    #[must_use]
    pub fn require_join(mut self) -> Self {
        self.require_join = true;
        self
    }

    /// Configures the handler so, that all incoming packets must be
    /// read from the `rx` queue. If that does not happen, the module will panic.
    #[must_use]
    pub fn require_recv(mut self) -> Self {
        self.require_recv = true;
        self
    }

    /// Creates a new async handler
    pub fn new<F, Fut>(f: F) -> Self
    where
        F: FnOnce(mpsc::Receiver<net::message::Message>) -> Fut,
        F: Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            me: Me::new(),
            fut: Mutex::new(Some(Box::new(move |rx| Box::pin(f(rx))))),
            tx: OnceLock::new(),
            require_join: false,
            require_recv: false,
        }
    }

    /// A failable API
    pub fn failable<F, Fut, E>(f: F) -> Self
    where
        F: FnOnce(mpsc::Receiver<net::message::Message>) -> Fut,
        F: Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: StdError + Send + Sync + 'static,
    {
        Self {
            me: Me::new(),
            fut: Mutex::new(Some(Box::new(move |rx| {
                Box::pin(async move {
                    let result = f(rx).await;
                    if let Err(err) = result {
                        World::current().fail_with_error(Error::new_current(
                            ErrorKind::ModuleFailed(Box::new(err)),
                        ));
                    }
                })
            }))),
            tx: OnceLock::new(),
            require_join: false,
            require_recv: false,
        }
    }

    /// Shortcut for IO errors
    pub fn io<F, Fut, E>(f: F) -> Self
    where
        F: FnOnce(mpsc::Receiver<net::message::Message>) -> Fut,
        F: Send + Sync + 'static,
        Fut: Future<Output = Result<(), io::Error>> + Send + 'static,
    {
        Self::failable(f)
    }
}

object!(AsyncObjectHandler { me }: Receiver; {
    fn at_sim_start(&self) {
        let (tx, rx) = mpsc::channel(8);
        self.tx.set(tx).expect("was set before");

        let handle = tokio::spawn((self
            .fut
            .lock()
            .expect("failed to get lock")
            .take()
            .expect("value stolen"))(rx));
        if self.require_join {
            node::current().join(handle);
        }
    }
});

impl Receiver for AsyncObjectHandler {
    fn receive(&self, msg: net::message::Message) {
        if let Err(e) = self.tx.get().expect("no init").try_send(msg) {
            assert!(
                !self.require_recv,
                "failed to receive an incoming packet: {e}"
            );
        }
    }
}
