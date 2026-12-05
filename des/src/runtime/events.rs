use crate::{
    Failure, Sim,
    channel::{ChannelRef, SendContext, SendError},
    gate::Connection,
    message::{Body, Message},
    module::{
        ModuleContext, ModuleRef, SIGNAL_MODULE_PANICED, SIGNAL_SIM_START_DONE, Signal, State, emit,
    },
    node::{self, Activation, NodePtr, ProcessingCtx, PtrHandler},
    nodee::{self, Node, ObjUID},
    runtime::{
        EventExecutionContext,
        event::{EventSink, SimLifecycle},
    },
    schedule_event,
    time::SimTime,
};
use std::{
    any::Any,
    fmt::Debug,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    task::Waker,
};

#[cfg(feature = "async")]
use crate::processing::TokioRuntime;

///
/// The event set for a [`Sim`].
#[derive(Debug)]
pub enum NetEvents {
    /// A message exiting a connection, implemented by a channel
    MessageExitingConnection(MessageExitingConnection),
    /// A message arrival at the end of a gate chain.
    HandleMessageEvent(HandleMessageEvent),
    /// A notification for channels.
    ChannelUnbusyNotif(ChannelUnbusyNotif),
    /// A delayed `at_sim_start` event for a spawned module.
    AtSimStartEvent(AtSimStartEvent),
    /// A signal that appeared on a module, to be handled by other nodes.
    SignalEvent(SignalEvent),
    /// A notification that a module should now be restarted
    ModuleShutdownEvent(ModuleShutdownEvent),
    /// A notification that a module should now be restarted
    ModuleRestartEvent(ModuleRestartEvent),
    /// New handler activation API
    HandlerMessageReceiveEvent(HandlerMessageReceiveEvent),
    /// New handler activation API
    HandlerActivationEvent(HandlerActivationEvent),
    /// New handler activation API
    HandlerActivationEventNew(HandlerActivationEventNew),
    /// New node activation API
    NodeLifecycleEvent(NodeLifecycleEvent),
    #[cfg(feature = "async")]
    /// A async wakeup
    AsyncWakeupEvent(AsyncWakeupEvent),
}

impl NetEvents {
    /// Handles the execution of a network event.
    ///
    /// # Errors
    ///
    /// Errors that may occur during the handling of the network event.
    pub fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        match self {
            Self::HandlerMessageReceiveEvent(event) => event.handle(rt),
            Self::HandlerActivationEvent(event) => event.handle(rt),
            Self::HandlerActivationEventNew(event) => event.handle(rt),
            Self::NodeLifecycleEvent(event) => event.handle(rt),
            //
            Self::MessageExitingConnection(event) => event.handle(rt),
            Self::HandleMessageEvent(event) => event.handle(rt),
            Self::ChannelUnbusyNotif(event) => event.handle(rt),
            Self::AtSimStartEvent(event) => event.handle(rt),
            Self::SignalEvent(event) => event.handle(rt),
            Self::ModuleShutdownEvent(event) => event.handle(rt),
            Self::ModuleRestartEvent(event) => event.handle(rt),
            #[cfg(feature = "async")]
            Self::AsyncWakeupEvent(event) => event.handle(rt),
        }
    }
}

/// A node activation driven by a message received by an associated
/// handler.
///
/// This is functionally a specific implementation of `HandlerActivationEvent`, that
/// is only modelled as a separated event for clarity and debuggability.
#[derive(Debug)]
pub struct HandlerMessageReceiveEvent {
    /// The receiving handler
    pub handler: PtrHandler,
    /// The message
    pub msg: Message,
}

impl HandlerMessageReceiveEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        node::activate();
        self.handler.receive_message(self.msg)?;
        node::deactivate().finish_non_exclusive(rt)
    }
}

/// A generic handler activation event. This can be used as a framework building block.
///
/// The provided activation is executed in the normal event execution context for
/// the handler `handler`. If additional Payload is required, store in the closure
/// with a `move`.
pub struct HandlerActivationEvent {
    /// The handler that will be used to create the inital activation, where the closure is
    /// evaluated. Note that this event will not call any `Handler` specific APIs but leaf the
    /// activation to the closure
    pub activation: Activation,
    /// The activation that performs the event actions. The closure is provided
    /// with a CTX to judge the execution enviroment.
    pub activation_fn: Box<dyn FnOnce(ProcessingCtx) + Send>,
}

impl HandlerActivationEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        node::activate();
        self.activation.process(self.activation_fn).unwrap();
        node::deactivate().finish_non_exclusive(rt)
    }
}

impl Debug for HandlerActivationEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerActivationEvent")
            .field("activation", &self.activation)
            .finish_non_exhaustive()
    }
}

/// A generic handler activation event. This can be used as a framework building block.
///
/// The provided activation is executed in the normal event execution context for
/// the handler `handler`. If additional Payload is required, store in the closure
/// with a `move`.
pub struct HandlerActivationEventNew {
    /// The handler that will be used to create the inital activation, where the closure is
    /// evaluated. Note that this event will not call any `Handler` specific APIs but leaf the
    /// activation to the closure
    pub handler: ObjUID,
    /// The shared aggregate
    pub node: Arc<Node>,
    /// The activation that performs the event actions. The closure is provided
    /// with a CTX to judge the execution enviroment.
    pub activation_fn: Box<dyn FnOnce() + Send>,
}

impl HandlerActivationEventNew {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        nodee::activate();
        self.node
            .handle_activation(self.handler, self.activation_fn);
        nodee::deactivate().finish_non_exclusive(rt)
    }
}

impl Debug for HandlerActivationEventNew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerActivationEventNew")
            .field("activation", &self.handler)
            .finish_non_exhaustive()
    }
}

/// A node activation driven by a sim-wide lifecycle event
#[derive(Debug)]
pub struct NodeLifecycleEvent {
    /// The node.
    pub node: NodePtr,
    /// A specification of the kind of lifecycle event.
    pub kind: NodeLifcycleEventKind,
}

/// The different kinds of node lifecycle evnent
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeLifcycleEventKind {
    /// When a node is started, usually at sim-start
    Startup,
    /// When a node is shutdown, usually at sim-end
    Shutdown,
    /// Time Driver Wakeup
    TimeDriverWakeup,
}

impl NodeLifecycleEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        node::activate();
        match self.kind {
            NodeLifcycleEventKind::Startup => self.node.at_sim_start(),
            NodeLifcycleEventKind::Shutdown => self.node.at_sim_end().unwrap(),
            NodeLifcycleEventKind::TimeDriverWakeup => self.node.wakeup().unwrap(),
        }
        node::deactivate().finish_non_exclusive(rt)
    }
}

/// A message exiting a connection, implemented by a channel.
#[derive(Debug)]
pub struct MessageExitingConnection {
    /// The connection that was now traversed.
    pub con: Connection,
    /// The message.
    pub msg: Message,
}

impl MessageExitingConnection {
    // This function executes an event with a sink not a runtime as an parameter.
    // That allows for the executing of events not handles by the runtime itself
    // aka. the calling with an abitrary event sink.
    pub(crate) fn handle_with_sink(
        self,
        sink: &mut impl EventSink<NetEvents>,
    ) -> Result<(), SendError> {
        let mut msg = self.msg;
        msg.header.last_gate = Some(self.con.endpoint.clone());

        // The connection that was exited.
        // Current packet position: `cur.endpoint`
        let mut cur = self.con;
        while let Some(next) = cur.next_hop() {
            let cur_endpoint = cur.endpoint.clone();

            // Since a next gate exists log the current gate as
            // transit complete. (do this before drop check to allow for better debugging at drop)
            msg.header.last_gate = Some(next.endpoint.clone());

            // Drop message is owner is not active, but notfiy since this is an irregularity.
            if !cur.endpoint.owner().is_active() {
                #[cfg(feature = "log-internal")]
                tracing::warn!(
                    "Gate '{}' dropped message [{}] since owner module {} is inactive",
                    cur.endpoint.name(),
                    msg,
                    cur.endpoint.owner().path()
                );

                return Err(SendError {
                    msg,
                    reason: "Endpoint module is inactive".into(),
                });
            }

            // Log the current transition to the internal log stream.
            #[cfg(feature = "log-internal")]
            tracing::info!(
                "Gate '{}' forwarding message [{}] to next gate delayed: {}",
                cur.endpoint.name(),
                msg,
                cur.channel().is_some()
            );

            if let Some(ch) = next.channel() {
                let ctx = SendContext {
                    sink,
                    handle: ch.clone(),
                };
                return ch.channel.try_write().expect("failed lock").send(
                    cur_endpoint,
                    msg,
                    next,
                    ctx,
                );
            }

            // No channel means next hop is on the same time slot,
            // so continue.
            cur = next;
        }

        // The loop has ended. This means we are at the end of a gate chain
        // cur has not been checked for anything

        #[cfg(feature = "log-internal")]
        tracing::info!(
            "Gate '{}' forwarding message [{}] to module #{}",
            cur.endpoint.name(),
            msg,
            cur.endpoint.owner().path()
        );

        let module = cur.endpoint.owner();
        sink.add(
            NetEvents::HandleMessageEvent(HandleMessageEvent {
                module,
                message: msg,
            }),
            SimTime::now(),
        );

        Ok(())
    }
}

impl MessageExitingConnection {
    #[allow(clippy::unnecessary_wraps)]
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        let result = self.handle_with_sink(rt);
        if let Err(err) = result {
            tracing::error!("message {} failed to be send: {}", err.msg, err.reason);
        }
        Ok(())
    }
}

/// A message entering a module, by existing a gate-chain or being self-scheduled.
#[derive(Debug)]
pub struct HandleMessageEvent {
    /// The module that the message is arriving at..
    pub module: ModuleRef,
    /// The message being handled.
    pub message: Message,
}

impl HandleMessageEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        let message = self.message;
        let module = &self.module;

        #[cfg(feature = "log-internal")]
        tracing::info!("Handling message {:?}", message);

        let ctx = EventExecutionContext::default();

        module.activate_with(Some(ctx.clone()));
        module.handle_message(message);
        module.deactivate();

        ctx.finish(rt)
    }
}

/// A delayed `at_sim_start` event for a spawned module.
#[derive(Debug)]
pub struct AtSimStartEvent {
    /// The module that is being spawned.
    pub modules: Vec<ModuleRef>,
}

impl AtSimStartEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        let max_stage = self
            .modules
            .iter()
            .fold(1, |acc, module| acc.max(module.num_sim_start_stages()));

        for stage in 0..max_stage {
            // Direct indexing since rt must be borrowed mutably in handle_buffers.
            for module in &self.modules {
                // Use cloned handles to appease the brwchk
                if stage < module.num_sim_start_stages() {
                    let ctx = EventExecutionContext::default();

                    module.activate_with(Some(ctx.clone()));
                    #[cfg(feature = "log-internal")]
                    tracing::info!("Calling at_sim_start({}).", stage);
                    module.at_sim_start(stage);
                    module.deactivate();

                    ctx.finish(rt)?;
                }
            }
        }

        Ok(())
    }
}

/// A signal event that is emitted when a signal is received.
#[derive(Debug)]
pub struct SignalEvent {
    /// The signal.
    pub signal: Signal,
    /// The set of all subscribers to the signal (keeping them as a set reduces event count).
    pub subscribers: Vec<ModuleRef>,
}

impl SignalEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        for subscriber in &self.subscribers {
            let ctx = EventExecutionContext::default();

            subscriber.activate_with(Some(ctx.clone()));
            subscriber.handle_signal(self.signal.clone());
            subscriber.deactivate();

            ctx.finish(rt)?;
        }

        Ok(())
    }
}

/// A notification that a module should now be shutdown.
#[derive(Debug)]
pub struct ModuleShutdownEvent {
    /// The module that is being shutdown.
    pub module: ModuleRef,
    /// The time at which the module should be restarted, if any.
    pub restart_at: Option<SimTime>,
}

impl ModuleShutdownEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        #[cfg(feature = "log-internal")]
        tracing::info!("ModuleShutdownEvent");

        let module = &self.module;
        let ctx = EventExecutionContext::default();

        module.activate_with(Some(ctx.clone()));
        module.module_shutdown(self.restart_at);
        module.deactivate();

        ctx.finish(rt)
    }
}

/// A notification to restart a module.
#[derive(Debug)]
pub struct ModuleRestartEvent {
    /// The module that is being restarted.
    pub module: ModuleRef,
}

impl ModuleRestartEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        #[cfg(feature = "log-internal")]
        tracing::info!("ModuleRestartEvent");

        let module = &self.module;
        let ctx = EventExecutionContext::default();

        module.activate_with(Some(ctx.clone()));
        module.module_restart();
        module.deactivate();

        ctx.finish(rt)
    }
}

/// An async wakeup to indicate to tokio that some progress can now be made.
#[cfg(feature = "async")]
#[derive(Debug)]
pub struct AsyncWakeupEvent {
    /// The module
    pub module: ModuleRef,
}

#[cfg(feature = "async")]
impl AsyncWakeupEvent {
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        #[cfg(feature = "log-internal")]
        tracing::info!("async wakeup {:?}", self.module.path());

        let module = &self.module;
        let ctx = EventExecutionContext::default();

        module.activate_with(Some(ctx.clone()));
        module.async_wakeup();
        module.deactivate();

        ctx.finish(rt)
    }
}

/// A notification for a channel, that some timer has expired. Usually used
/// to indicate that the busy phase (aka the sending phase) has completed.
#[derive(Debug)]
pub struct ChannelUnbusyNotif {
    /// The affected channel
    pub channel: ChannelRef,
    /// Additional information about the wakeup event
    pub info: Box<dyn Any + Send>,
}

impl ChannelUnbusyNotif {
    #[allow(clippy::unnecessary_wraps)]
    fn handle<A: SimLifecycle>(self, rt: &mut Sim<A>) -> Result<(), Failure> {
        let handle = self.channel.clone();
        self.channel
            .channel
            .try_write()
            .expect("failed to get lock")
            .unbusy_notify(self.info, SendContext { sink: rt, handle });

        Ok(())
    }
}

impl ModuleRef {
    pub(crate) fn activate_with(
        &self,
        exec: Option<EventExecutionContext>,
    ) -> Option<Arc<ModuleContext>> {
        self.ctx.set_execution_context(exec);
        let prev = ModuleContext::place(Arc::clone(&self.ctx));
        #[cfg(debug_assertions)]
        if let Some(prev) = &prev {
            eprintln!("pushed-off ctx from {}", prev.path());
        }
        prev
    }

    pub(crate) fn deactivate(&self) {
        let _ = ModuleContext::take();
        self.ctx.set_execution_context(None);
    }

    /// Resetting a module state as port of a reboot or shutdown sequence
    ///
    /// This function must do the following things:
    /// - reset the modules internal state (this may be `self = Self::new()`), but maybe some
    ///   persistent state should be preserved.
    /// - reset the proc-chain
    pub(crate) fn reset(&self) {
        let mut brw = self.processing.write();

        // FIXME: the reset of the proc-chain would be easiers if we could
        // rebuild the chain from scratch. However we would need the base_stack for
        // that to work, we dont have it here, since its attached to the Builder instance of `Sim`
        //
        // TODO: capture Sim<A> -> easy
        // TODO: store the used base stack somehow or recreate it?
        // TODO: then call stack() on the reset module itself
        #[cfg(feature = "async")]
        brw.downcast_module_mut::<TokioRuntime>()
            .map(TokioRuntime::reset);

        // Reset does not capture any proc-elements -> correct ?
        Harness::new(&self.ctx)
            .exec(move || brw.handler.reset())
            .pass();
    }

    #[cfg(feature = "async")]
    pub(crate) fn async_wakeup(&self) {
        if matches!(self.ctx.state.get(), State::Running) {
            self.processing
                .write()
                .process_with(None, |_, _| Harness::new(&self.ctx).exec(|| {}).catch());
        } else {
            #[cfg(feature = "log-internal")]
            tracing::debug!("Ignoring message since module is inactive");
        }
    }

    pub(crate) fn handle_signal(&self, signal: Signal) {
        // Custom signal handlers
        if signal.code == SIGNAL_SIM_START_DONE {
            self.state_change_wakers
                .write()
                .drain(..)
                .for_each(Waker::wake);
        }

        self.processing
            .write()
            .process_with(None, move |handler, _| {
                Harness::new(&self.ctx)
                    .exec(|| handler.handle_signal(signal))
                    .catch();
            });
    }

    pub(crate) fn module_shutdown(&self, restart_at: Option<SimTime>) {
        if matches!(self.ctx.state.get(), State::Shutdown) {
            return;
        }

        // Mark the modules state
        #[cfg(feature = "log-internal")]
        tracing::debug!("Shutting down module and restaring at {:?}", restart_at);
        self.ctx.state.set(State::Shutdown);

        // drop the rt, to prevent all async activity from happening.
        #[cfg(feature = "async")]
        self.processing
            .write()
            .downcast_module_mut::<TokioRuntime>()
            .map(TokioRuntime::shutdown);

        // Reset the internal state
        // Note that the module is not active, so it must be manually reactivated
        self.reset();

        // Reschedule wakeup
        if let Some(restart_at) = restart_at {
            schedule_event(
                NetEvents::ModuleRestartEvent(ModuleRestartEvent {
                    module: self.clone(),
                }),
                restart_at,
            );
        }
    }

    pub(crate) fn module_restart(&self) {
        #[cfg(feature = "log-internal")]
        tracing::debug!("Restarting module");
        // restart the module itself.
        self.ctx.state.set(State::Initialized);

        // Do sim start procedure
        let stages = self.num_sim_start_stages();
        for stage in 0..stages {
            self.at_sim_start(stage);
        }
    }

    pub(crate) fn handle_message(&self, msg: Message) {
        if let State::Running = self.ctx.state.get() {
            self.processing
                .write()
                .process_with(Some(msg), |handler, msg| {
                    Harness::new(&self.ctx)
                        .exec(|| {
                            if let Some(msg) = msg {
                                handler.handle_message(msg);
                            }
                        })
                        .catch();
                });
        } else {
            #[cfg(feature = "log-internal")]
            tracing::debug!("Ignoring message since module is inactive");
        }
    }

    pub(crate) fn at_sim_start(&self, stage: usize) {
        let mut max = 0;
        self.processing.write().process_with(None, |handler, _| {
            Harness::new(&self.ctx)
                .exec(|| {
                    max = handler.num_sim_start_stages();
                    handler.at_sim_start(stage);
                })
                .catch();
        });

        eprintln!("{}: {stage} {max}", self.path);
        if stage + 1 == max {
            self.ctx.state.set(State::Running);
            schedule_event(
                NetEvents::SignalEvent(SignalEvent {
                    signal: Signal {
                        source: self.clone(),
                        code: SIGNAL_SIM_START_DONE,
                        body: Body::empty(),
                    },
                    subscribers: vec![self.clone()],
                }),
                SimTime::now(),
            );
        }
    }

    pub(crate) fn num_sim_start_stages(&self) -> usize {
        // No harness since this method bust be called before startin initalization to check the number of loops
        // Bypass the CTX variables, this should be safe maybe
        self.processing.read().handler.num_sim_start_stages()
    }

    pub(crate) fn at_sim_end(&self) -> Result<(), Failure> {
        #[allow(unused_mut)]
        let mut result = self.processing.write().process_with(None, |handler, _| {
            let mut result = Ok(());

            Harness::new(&self.ctx)
                .exec(|| result = handler.at_sim_end())
                .catch();

            result
        });

        let mut processing = self.processing.write();
        processing.process_with(None, |_, _| {});

        #[cfg(feature = "async")]
        if let Some(tokio) = processing.downcast_stack_mut::<TokioRuntime>()
            && let Err(other) = tokio.at_sim_end()
        {
            match result {
                Ok(()) => return Err(Failure::from(other)),
                Err(e) => {
                    return {
                        let mut f = Failure::from(e);
                        f.extend(other);
                        Err(f)
                    };
                }
            }
        }

        self.export_statistics_report()?;

        result.map_err(Failure::from)
    }
}

#[must_use]
pub(super) struct Harness<'a> {
    ctx: &'a ModuleContext,
    unwind: Option<Box<dyn Any + Send + 'static>>,
}

impl<'a> Harness<'a> {
    pub(super) fn new(ctx: &'a ModuleContext) -> Self {
        Harness { ctx, unwind: None }
    }

    pub(super) fn exec(mut self, f: impl FnOnce()) -> Self {
        self.unwind = catch_unwind(AssertUnwindSafe(f)).err();
        self
    }

    pub(super) fn catch(self) {
        // The panic report procedure was completed within the panic hook.
        // However sync panics will auto-crash the node, so start the
        // unwind / restart process if required.
        if self.unwind.is_some() {
            let behaviour = self.ctx.unwind_behaviour();
            self.ctx.state.set(State::Shutdown);
            emit(SIGNAL_MODULE_PANICED, Body::empty());

            if behaviour.on_panic_recover {
                schedule_event(
                    NetEvents::ModuleRestartEvent(ModuleRestartEvent {
                        module: self.ctx.me(),
                    }),
                    SimTime::now(),
                );
            }
        }
    }

    pub(super) fn pass(self) {
        std::mem::drop(self);
    }
}
