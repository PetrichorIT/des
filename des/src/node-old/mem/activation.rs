use tokio::task::yield_now;

use crate::{
    Error,
    node::{
        Handler, HandlerId, NodePtr, ProcessingCtx, Ptr, PtrDyn, PtrHandler, current,
        mem::shared::{HandlerRef, Harness, Shared},
        schedule_event,
    },
    runtime::{HandlerActivationEvent, NetEvents},
    time::SimTime,
};

/// The most basic abstraction of handler activations for
/// the event based simulation.
#[derive(Debug, Clone)]
pub struct Activation {
    pub(crate) ptr: PtrHandler,
    pub(crate) metadata: ActivationMetadata,
}

/// Metadata attached to each activation
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct ActivationMetadata {
    /// The initiating handler
    pub initiator: HandlerId,
    /// The name under which the handler was called, if a dispatch was used
    pub signature: HandlerId,
    /// The activation type
    pub typ: ActivationType,
}

/// The activation type
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivationType {
    /// Dispatched froom another handler
    #[default]
    Dispatch,
    /// Direct inlined-called from another handler
    DirectCall,
    /// Some lifecycle event
    Lifecycle,
    /// Remote
    Remote,
}

impl Activation {
    pub(super) fn for_receive(ptr: PtrHandler) -> Self {
        Activation {
            metadata: ActivationMetadata {
                initiator: HandlerId::NULL,
                signature: ptr
                    .container_header()
                    .registration()
                    .cloned()
                    .unwrap_or_default(),
                typ: ActivationType::DirectCall,
            },
            ptr,
        }
    }

    pub(super) fn for_stacked(
        existing: Option<&Activation>,
        signature: HandlerId,
        ptr: PtrHandler,
    ) -> Self {
        Activation {
            ptr,
            metadata: ActivationMetadata {
                initiator: existing.map_or_default(|act| act.metadata.signature.clone()),
                signature,
                typ: ActivationType::DirectCall,
            },
        }
    }

    pub(super) fn for_ref(tref: &HandlerRef) -> Self {
        Activation {
            ptr: PtrHandler::from_tree(tref),
            metadata: ActivationMetadata {
                initiator: tref.id.clone(),
                signature: tref.id.clone(),
                typ: ActivationType::Lifecycle,
            },
        }
    }
}

impl<T: Handler + Send> Ptr<T> {
    /// See [`Ptr::<T>::schedule_activation`].
    pub fn schedule_activation(
        &self,
        metadata: ActivationMetadata,
        activation: impl FnOnce(Ptr<T>, ProcessingCtx) + Send + 'static,
    ) {
        self.schedule_activation_at(metadata, activation, SimTime::now());
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    pub fn schedule_activation_at(
        &self,
        metadata: ActivationMetadata,
        activation: impl FnOnce(Ptr<T>, ProcessingCtx) + Send + 'static,
        time: SimTime,
    ) {
        let clone = self.clone();
        let event = HandlerActivationEvent {
            activation: Activation {
                ptr: self.as_handler(),
                metadata,
            },
            activation_fn: Box::new(move |ctx| activation(clone, ctx)),
        };
        schedule_event(NetEvents::HandlerActivationEvent(event), time);
    }

    /// Direct call to the resposible handler
    pub fn execute<R>(
        &self,
        activation: impl FnOnce(Ptr<T>, ProcessingCtx) -> R + Send + 'static,
    ) -> R {
        assert_eq!(current(), self.node());

        let ptr = self.clone();
        self.container()
            .shared_mut()
            .handle_direct_activation(self.as_handler(), move |ctx| activation(ptr, ctx))
            .unwrap()
    }
}

impl<T: Handler + Send + ?Sized> PtrDyn<T> {
    /// See [`PtrDyn::<T>::schedule_activation`].
    pub fn schedule_activation(
        &self,
        metadata: ActivationMetadata,
        upcast_helper: impl FnOnce(&T) -> &dyn Handler,
        activation: impl FnOnce(PtrDyn<T>, ProcessingCtx) + Send + 'static,
    ) {
        self.schedule_activation_at(metadata, upcast_helper, activation, SimTime::now());
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    ///
    /// See [`Ptr<T>`] for more information.
    ///
    /// Note that the parameter `upcast_helper` should always be an identy function
    /// `|v| v` that is just used to coerce to `dyn Handler`, which is always possible
    /// as `T: Handler`. This could be automated onn nightly with `trait Unsize`,
    /// but not on stable yet.
    pub fn schedule_activation_at(
        &self,
        metadata: ActivationMetadata,
        upcast_helper: impl FnOnce(&T) -> &dyn Handler,
        activation: impl FnOnce(PtrDyn<T>, ProcessingCtx) + Send + 'static,
        time: SimTime,
    ) {
        let clone = self.clone();
        let event = HandlerActivationEvent {
            activation: Activation {
                metadata,
                ptr: self.downcast::<dyn Handler>(upcast_helper),
            },
            activation_fn: Box::new(move |ctx| activation(clone, ctx)),
        };
        schedule_event(NetEvents::HandlerActivationEvent(event), time);
    }

    /// Direct call to the resposible handler
    pub fn execute<R>(
        &self,
        upcast_helper: impl FnOnce(&T) -> &dyn Handler,
        activation: impl FnOnce(PtrDyn<T>, ProcessingCtx) -> R + Send + 'static,
    ) -> R {
        assert_eq!(current(), self.node());

        let ptr = self.clone();
        self.container_header()
            .shared_mut()
            .handle_direct_activation(self.downcast(upcast_helper), move |ctx| {
                activation(ptr, ctx)
            })
            .unwrap()
    }
}

impl Activation {
    pub(crate) fn process(
        self,
        f: Box<dyn FnOnce(ProcessingCtx) + Send + 'static>,
    ) -> Result<(), Error> {
        self.ptr
            .container_header()
            .shared_mut()
            .handle_activation(self.clone(), f)
        // TODO: remove clone
    }
}

impl Shared {
    #[allow(clippy::unnecessary_wraps)]
    fn handle_activation(
        &mut self,
        act: Activation,
        f: impl FnOnce(ProcessingCtx),
    ) -> Result<(), Error> {
        let guard = NodePtr::set_currently_active(NodePtr::from_raw(self));
        self.driver_wakup_handles();

        let ctx = ProcessingCtx::from_activation(&act);
        self.set_activation(act);
        let (tasks, rt) = self.get_tokio();

        tasks.block_on(rt, async {
            let mut result = ();
            Harness::new(self).exec(|| result = f(ctx)).catch();

            yield_now().await;
        });

        self.finish(guard);
        Ok(())
    }

    fn handle_direct_activation<R>(
        &mut self,
        ptr: PtrHandler,
        f: impl FnOnce(ProcessingCtx) -> R + Send + 'static,
    ) -> Result<R, Error> {
        let act = Activation::for_stacked(
            self.activation(),
            ptr.container_header()
                .registration()
                .map_or_default(|p| p.clone()),
            ptr,
        );

        let ctx = ProcessingCtx::from_activation(&act);
        let prev = self.set_stacked_activation(act);
        let mut result = None;

        // No Tokio as is already activated
        Harness::new(self).exec(|| result = Some(f(ctx))).catch();

        self.set_activation(prev);

        Ok(result.unwrap())
    }
}
