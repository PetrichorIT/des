//! The `signal` module provides a simple pub/sub like architecture to
//! react to changes in the simulation state.
//!
//! A handler that wants to receive signals must implement
//! the trait `SignalCallback`. This function will be under
//! the same assumptions as `receive` in `Handler`, thus consider
//! it a more specific receiving function for one kind of virtual traffic.
//!
//! # Subscriptions
//!
//! Subscriptions are managed on the producer ndoe. To react to signals from a source,
//! call `subscribe_to` on the corresponding node. Note that you can specify a specific handler
//! to be targeted by the signal callback.
//!
//! # Scope
//!
//! To subscribe to signals independent of scope, use the `subscription` API
//! There are multiple scopes of subscriptions provided.

use std::cell::RefCell;

use fxhash::FxHashMap;

use crate::{
    message::Body,
    node::{ActivationMetadata, Handler, NodePtr, ProcessingCtx, Ptr, PtrDyn, current},
    time::SimTime,
};

/// A globally unique identifier for a set of signals.
pub type SignalCode = usize;

/// A signal that is being propagated in a publish-subscribe pattern‚‚
#[derive(Debug, Clone)]
pub struct Signal {
    /// The source of the signal.
    pub source: NodePtr,
    /// A unqiue identifier for the signal
    pub code: SignalCode,
    /// Data carried along with the signal.
    pub body: Body,
}

/// A callback trait or nodes, interested in receiving signals
pub trait SignalCallback: Handler + Send {
    /// A callback that is called for every signal the handler is subscribed to
    fn on_signal(&self, ctx: ProcessingCtx, signal: Signal) {
        let _ = (ctx, signal);
    }
}

/// The internal handler for scheduling signal
///
/// API is defined under [`Ptr<SignalTx>`]
#[derive(Debug, Default)]
pub struct SignalTx {
    subscriptions: RefCell<FxHashMap<usize, Vec<PtrDyn<dyn SignalCallback>>>>,
}

/// The scope a signal subscription is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalSubscriptionScope {
    /// A subscription issued by a node only receives signals from itself or its decendancs
    DescendandsOnly,
    /// Receives signals from all nodes
    AllNodes,
}

impl Ptr<SignalTx> {
    /// Indicates whether the a signal with code `signal` has any subscribers. If the process of
    /// creating the signal is expensive, this function should be used to determine the nessecity
    /// of the calculation.
    pub fn has_subscribers(&self, signal: SignalCode) -> bool {
        !self
            .subscriptions
            .borrow()
            .get(&signal)
            .is_none_or(Vec::is_empty)
    }

    /// Adds a new subscriber to the signal source of this node. If this node emits an signal
    /// it will be dispatched to the callback provided here.
    ///
    /// If this specifc handler is already registered, this function will not do anything
    pub fn subscribe_to_with(&self, signal: SignalCode, handler: PtrDyn<dyn SignalCallback>) {
        let mut brw = self.subscriptions.borrow_mut();
        let list = brw.entry(signal).or_default();
        if !list.iter().any(|p| PtrDyn::ptr_eq(p, &handler)) {
            list.push(handler);
        }
    }

    /// Removes the subscription by `handler` from this signal source. If there is no subscription
    /// this function will not do anything.
    ///
    /// Note that the `handler` might still receive signals from this node that are already dispatched.
    /// Only once the sim-clock moves, the the signal stream is truly terminated
    pub fn unsubscribe_from_with(&self, signal: SignalCode, handler: &PtrDyn<dyn SignalCallback>) {
        let mut brw = self.subscriptions.borrow_mut();
        let Some(subscriptions) = brw.get_mut(&signal) else {
            return;
        };

        subscriptions.retain(|e| !PtrDyn::ptr_eq(e, handler));
    }

    /// Emits a signal to all interested subscribers. The targets are determined by
    /// the subscriptions created via `subscribe_to_with` or wrapper APIs. If there
    /// are no receivers, this function does nothing.
    ///
    /// The signal will be executed as a seperate event at `t = now`. For more details on
    /// signal execution, see [`SignalCallback`].
    ///
    /// # Examples
    ///
    /// ```
    /// # use des::node::current;
    /// # use des::node::signal::*;
    /// # use des::node::*;
    /// # use des::{Sim, Error};
    /// # use des::message::{Message, Body};
    /// # let mut sim = Sim::new(());
    ///
    /// struct IPv4;
    /// const SIG_ICMP_ERR: SignalCode = 13;
    ///
    /// impl Handler for IPv4 {
    ///     // ...
    ///     fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
    ///         // ...
    ///         # let is_icmp_err = true;
    ///         if is_icmp_err {
    ///             current().signal().emit(SIG_ICMP_ERR, Body::empty());
    ///         }
    ///         // ...
    ///         # Ok(())
    ///     }
    /// }
    /// ```
    pub fn emit(&self, signal: SignalCode, body: Body) {
        self.emit_at(signal, body, SimTime::now());
    }

    /// Emits a signal with an in-build delay. This can be used to simulated signal delays.
    /// Note that signals are "dispatched" once this function is called, so unsubscriptions
    /// during the dispatch-receive period will not affect already scheduled signals.
    ///
    /// See [`emit`] for more information.
    ///
    /// # Panics
    ///
    /// This function panics if `at` is less than the current simulation time.
    pub fn emit_at(&self, signal: SignalCode, body: Body, at: SimTime) {
        assert!(at >= SimTime::now(), "time travel is forbidden");
        let me = self.node();

        let brw = self.subscriptions.borrow();
        let Some(subscribers) = brw.get(&signal) else {
            return;
        };

        if subscribers.is_empty() {
            return;
        }

        let signal = Signal {
            source: me.clone(),
            code: signal,
            body,
        };

        for subscriber in subscribers {
            let signal = signal.clone();
            let sub = subscriber.clone();

            sub.schedule_activation_at(
                ActivationMetadata::default(),
                |v| v,
                move |ptr, ctx| ptr.on_signal(ctx, signal),
                at,
            );

            // schedule_event(
            //     NetEvents::HandlerActivationEvent(HandlerActivationEvent {
            //         activation: Activation {
            //             handler: sub.downcast::<dyn Handler>(|v| v),
            //             initiator: me
            //                 .active_ctx()
            //                 .map_or_default(|ctx| ctx.call_signature().clone()),
            //             call_signature: sub
            //                 .container_header()
            //                 .registration()
            //                 .cloned()
            //                 .unwrap_or_default(),
            //             typ: ActivationType::Dispatch,
            //         },
            //         activation_fn: Box::new(move |ctx| sub.on_signal(ctx, signal)),
            //     }),
            //     at,
            // );
        }
    }
}

impl ProcessingCtx {
    /// Returns a handler to the signal sender  on
    #[must_use]
    pub fn signal(&self) -> Ptr<SignalTx> {
        self.get_object::<SignalTx>().unwrap_or_else(|| {
            let sig = Ptr::new(SignalTx::default());
            self.attach(&sig);
            sig
        })
    }
}

const PANIC_NO_SUCH_CALLBACK: &str = "no callback handler of type `T` exist on this node";

impl NodePtr {
    /// Declares a general subscription for the signal in a certain scope. The subscription
    /// will be handled by a handler of type `T` attached to the current node.
    ///
    /// This acts as `subscribe_to` calls for all relevant nodes in the scope
    ///
    /// # Panics
    ///
    /// This function panics if there is no callback of type `T`.
    #[allow(clippy::needless_pass_by_value)]
    #[track_caller]
    pub fn subscription<T: SignalCallback>(
        &self,
        signal: SignalCode,
        scope: SignalSubscriptionScope,
    ) {
        let handler = self
            .get_object::<T>()
            .expect(PANIC_NO_SUCH_CALLBACK)
            .cast::<dyn SignalCallback>(|v| v);
        match scope {
            SignalSubscriptionScope::DescendandsOnly => {
                self.subscription_establish_scope_descendands(signal, &handler);
            }
            SignalSubscriptionScope::AllNodes => {
                self.subscription_establish_scope_all(signal, &handler);
            }
        }
    }

    /// Unsubscribes from subscriptions created using `subscription`.
    pub fn discard_subscription<T: SignalCallback>(&self, signal: SignalCode) {
        let Some(handler) = self.get_object::<T>() else {
            return;
        };

        let handler = handler.cast::<dyn SignalCallback>(|v| v);
        let nodes = self.globals().xget_all();
        for node in nodes {
            node.unsubscribe_from_with(signal, &handler);
        }
    }

    fn subscription_establish_scope_descendands(
        &self,
        signal: SignalCode,
        handler: &PtrDyn<dyn SignalCallback>,
    ) {
        self.signal().subscribe_to_with(signal, handler.clone());

        todo!()
    }

    fn subscription_establish_scope_all(
        &self,
        signal: SignalCode,
        handler: &PtrDyn<dyn SignalCallback>,
    ) {
        let nodes = self.globals().xget_all();
        for node in nodes {
            node.subscribe_to_with(signal, handler.clone());
        }
    }

    /// Subscribes to the signal with the handler of type `T`, attached
    /// to the current node.
    ///
    /// # Panics
    ///
    /// This function panics if not callback of type `T` exist.
    #[track_caller]
    pub fn subscribe_to<T: SignalCallback>(&self, signal: SignalCode) {
        self.subscribe_to_with(
            signal,
            current()
                .get_object::<T>()
                .expect(PANIC_NO_SUCH_CALLBACK)
                .cast::<dyn SignalCallback>(|v| v),
        );
    }

    /// See [`Ptr<SignalTx>::subscribe_to_with`]
    pub fn subscribe_to_with(&self, signal: SignalCode, handler: PtrDyn<dyn SignalCallback>) {
        self.signal().subscribe_to_with(signal, handler);
    }

    /// See [`Ptr<SignalTx>::unsubscribe_from_with`]
    pub fn unsubscribe_from_with(&self, signal: SignalCode, handler: &PtrDyn<dyn SignalCallback>) {
        self.signal().unsubscribe_from_with(signal, handler);
    }

    /// Returns a handler to the signal sender  on
    #[must_use]
    pub fn signal(&self) -> Ptr<SignalTx> {
        self.get_object::<SignalTx>().unwrap_or_else(|| {
            let sig = Ptr::new(SignalTx::default());
            self.attach(&sig);
            sig
        })
    }
}

// SAFETY:
// This type is sync, because no internals are exposed through refs, and
// all APIs are only valid from a single-threaded context. Thus it is quasi-sync
// in this simulation
unsafe impl Sync for SignalTx {}
