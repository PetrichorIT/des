use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use des_sync_utils::SwapLock;
use tokio::{
    runtime::Runtime,
    task::{LocalSet, yield_now},
};

use crate::{
    node::{ObjUID, Ptr, schedule_activation, schedule_event},
    runtime::{NetEvents, NodeEvent, NodeEventKind},
    time::{Driver, SimTime, TimerSlot},
};

use super::Node;

static ACTIVE_NODE: SwapLock<Option<Arc<Node>>> = SwapLock::new(None);

#[must_use]
pub(super) struct NodeActiveGuard;

impl NodeActiveGuard {
    pub(super) fn activate(node: &Arc<Node>) -> Self {
        ACTIVE_NODE.swap(&mut Some(node.clone()));
        NodeActiveGuard
    }
}

impl Drop for NodeActiveGuard {
    fn drop(&mut self) {
        ACTIVE_NODE.swap(&mut None);
    }
}

const PANIC_NO_CURRENT_NODE: &str =
    "cannot retrieve current node context, no node currently in scope";

impl Node {
    /// See [`current`](super::api::current).
    #[track_caller]
    pub fn current() -> Arc<Node> {
        ACTIVE_NODE.read().clone().expect(PANIC_NO_CURRENT_NODE)
    }

    /// See [`try_current`](super::api::try_current).
    #[track_caller]
    pub fn try_current() -> Option<Arc<Node>> {
        ACTIVE_NODE.read().clone()
    }
}

impl<T: ?Sized + Send + Sync + 'static> Ptr<T> {
    /// See [`Ptr::<T>::schedule_activation`].
    pub fn schedule_activation(&self, activation: impl FnOnce(Ptr<T>) + Send + 'static) {
        self.schedule_activation_at(activation, SimTime::now());
    }

    /// Schedules an activation of this handler, with the provided closure
    /// being executed in an event enviroment.
    pub fn schedule_activation_at(
        &self,
        activation: impl FnOnce(Ptr<T>) + Send + 'static,
        time: SimTime,
    ) {
        schedule_activation(self.clone(), time, activation);
    }

    /// Direct call to the resposible handler
    pub fn execute<R>(&self, activation: impl FnOnce(Ptr<T>) -> R + Send + 'static) -> R {
        assert!(Node::current().same(&self.node()));

        let ptr = self.clone();
        self.agg
            .handle_direct_activation(self.owner, move || activation(ptr))
    }
}

// # Main API

impl Node {
    pub(crate) fn handle_activation(self: &Arc<Self>, owner: ObjUID, f: impl FnOnce()) {
        println!("######");

        let guard = NodeActiveGuard::activate(self);
        self.driver_wakup_handles();

        // let ctx = ProcessingCtx::from_activation(&act);
        self.set_activation(owner);
        let (tasks, rt) = self.get_tokio(owner);

        tasks.block_on(&rt, async {
            let mut result = ();
            Harness::new(self).exec(|| result = f()).catch();

            yield_now().await;
        });

        self.finish(guard);
    }

    fn handle_direct_activation<R>(
        &self,
        owner: ObjUID,
        f: impl FnOnce() -> R + Send + 'static,
    ) -> R {
        let prev = self.set_stacked_activation(owner);

        // No Tokio as is already activated
        let mut result = None;

        Harness::new(self).exec(|| result = Some(f())).catch();

        self.set_activation_opt(prev);

        result.unwrap()
    }
}

// # Helpers

impl Node {
    pub(super) fn set_activation(&self, id: ObjUID) {
        println!("{} ## joining {:?}", SimTime::now(), id);
        self.table.write().proc.activation = Some(id);
    }

    pub(super) fn set_activation_opt(&self, id: Option<ObjUID>) {
        println!("{} ## joining-opt {:?}", SimTime::now(), id);
        self.table.write().proc.activation = id;
    }

    fn set_stacked_activation(&self, id: ObjUID) -> Option<ObjUID> {
        println!(
            "{} ## suspending {:?}",
            SimTime::now(),
            self.table.write().proc.activation
        );
        println!("{} ## sub-joining {:?}", SimTime::now(), id);
        self.table.write().proc.activation.replace(id)
    }

    pub(super) fn finish(self: &Arc<Self>, guard: NodeActiveGuard) {
        println!(
            "{} ## leaving {:?}",
            SimTime::now(),
            self.table.write().proc.activation
        );
        self.table.write().proc.activation = None;
        self.driver_schedule_wakeups();
        drop(guard);
    }

    pub(super) fn get_tokio(&self, id: ObjUID) -> (Arc<LocalSet>, Arc<Runtime>) {
        let mut t = self.table.write();
        (
            t.proc.tasks.entry(id.uid).or_default().clone(),
            t.proc.rt.clone(),
        )
    }

    pub(super) fn driver_wakup_handles(&self) {
        let driver = self.table.write().proc.driver.take();
        if let Some(mut driver) = driver {
            let bumpable = driver.bump();
            if driver.next_wakeup <= SimTime::now() {
                driver.next_wakeup = SimTime::MAX;
            }
            bumpable.into_iter().for_each(TimerSlot::wake_all);
            driver.set();
        }
    }

    fn driver_schedule_wakeups(self: &Arc<Self>) {
        let Some(mut driver) = Driver::unset() else {
            // Somebody stole our driver
            #[cfg(feature = "log-internal")]
            tracing::error!("IO time driver missing after event execution");

            self.table.write().proc.driver = Some(Driver::new());
            return;
        };

        if let Some(next_wakeup) = driver.next()
            && next_wakeup < driver.next_wakeup
        {
            #[cfg(feature = "log-internal")]
            tracing::trace!(
                "scheduling new wakeup at {} (prev {})",
                next_wakeup,
                driver.next_wakeup
            );

            driver.next_wakeup = next_wakeup;

            schedule_event(
                NetEvents::NodeEvent(NodeEvent {
                    node: self.clone(),
                    kind: NodeEventKind::Wakeup,
                }),
                next_wakeup,
            );
        }

        self.table.write().proc.driver = Some(driver);
    }
}

#[must_use]
pub(super) struct Harness<'a> {
    #[allow(unused)]
    ctx: &'a Node,
    unwind: Option<Box<dyn Any + Send + 'static>>,
}

impl<'a> Harness<'a> {
    pub(super) fn new(ctx: &'a Node) -> Self {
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
            // let behaviour = self.ctx.unwind_behaviour;
            // self.ctx.state.set(State::Shutdown);
            // emit(SIGNAL_MODULE_PANICED, Body::empty());

            // if behaviour.on_panic_recover {
            //     //
            // }
        }
    }
}
