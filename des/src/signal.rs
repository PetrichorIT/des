//! Signal API

use std::{cell::RefCell, collections::HashSet, sync::Arc};

use crate::{
    message::Body,
    node::{Node, NodePtr, Object, Query},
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
pub trait SignalCallback: Send + Sync + 'static {
    /// A callback that is called for every signal the handler is subscribed to
    fn on_signal(&self, signal: Signal) {
        let _ = signal;
    }
}

impl Query for dyn SignalCallback {
    type View = Self;
}

/// A managment structure for maintaining singals
#[derive(Debug, Default)]
pub struct SignalSubscriptions {
    signals: RefCell<HashSet<SignalCode>>,
}

unsafe impl Sync for SignalSubscriptions {}
impl Object for SignalSubscriptions {}

impl Node {
    /// Emit
    pub fn emit(self: &Arc<Self>, signal: SignalCode, body: Body) {
        self.emit_at(signal, body, SimTime::now());
    }

    /// Emits a signal
    pub fn emit_at(self: &Arc<Self>, signal: SignalCode, body: Body, time: SimTime) {
        let signal = Signal {
            source: self.clone(),
            code: signal,
            body,
        };

        let mut path = self.path();
        while let Some(parent) = path.parent()
            && let Some(node) = self.globals().xget(&parent)
        {
            if let Some(subs) = node.get_unique::<SignalSubscriptions>()
                && subs.signals.borrow().contains(&signal.code)
            {
                for ptr in node.get_all::<dyn SignalCallback>() {
                    let signal = signal.clone();
                    ptr.schedule_activation_at(move |ptr| ptr.on_signal(signal), time);
                }
            }
            path = parent;
        }
    }

    /// Subscribe to a signal
    /// TODO: make subscriptions filter for handlers
    pub fn subscribe_to(self: &Arc<Self>, signal: SignalCode) {
        let cb = self
            .get_unique::<SignalSubscriptions>()
            .unwrap_or_else(|| self.add(SignalSubscriptions::default()));
        cb.signals.borrow_mut().insert(signal);
    }

    /// Unsubscribe to a signal
    /// TODO: make subscriptions filter for handlers
    pub fn subscribe_from(self: &Arc<Self>, signal: SignalCode) {
        let Some(cb) = self.get_unique::<SignalSubscriptions>() else {
            return;
        };
        cb.signals.borrow_mut().remove(&signal);
    }
}
