use std::{
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    task::{Context, Poll, Waker},
};

use crate::{
    Error, ErrorKind, Failure, JoinErrorKind,
    node::{
        Member, Node, STATE_CREATED, STATE_ENDED, STATE_STARTED,
        proc::{Harness, NodeActiveGuard},
    },
    runtime::NodeEventKind,
};

// # Main API

impl Node {
    pub(crate) fn handle_node_scope(self: &Arc<Self>, _kind: NodeEventKind) {
        let guard = NodeActiveGuard::activate(self);

        self.rt_dispatch(&guard, || ());

        self.finish(guard);
    }

    pub(super) fn members(self: &Arc<Self>) -> Vec<Arc<Member>> {
        self.read(|_, t| t.members.clone())
    }

    pub(crate) fn at_sim_start(self: &Arc<Self>) {
        assert!(
            !self.rt_in_drain(),
            "sim_end must not be called from inside a task"
        );

        let guard = NodeActiveGuard::activate(self);

        self.rt_dispatch(&guard, || {
            for leaf in self.members() {
                self.set_activation(*leaf.link.uid.get().unwrap());

                if leaf
                    .state
                    .compare_exchange(
                        STATE_CREATED,
                        STATE_STARTED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    Harness::new(self)
                        .exec(|| leaf.object.at_sim_start())
                        .catch();
                }
            }
        });

        self.finish(guard);
    }

    pub(crate) fn at_sim_end(self: &Arc<Self>) -> Result<(), Failure> {
        assert!(
            !self.rt_in_drain(),
            "sim_end must not be called from inside a task"
        );

        let guard = NodeActiveGuard::activate(self);

        self.rt_dispatch_with(false, &guard, || {
            for leaf in self.members().into_iter().rev() {
                self.set_activation(*leaf.link.uid.get().unwrap());

                if leaf
                    .state
                    .compare_exchange(
                        STATE_STARTED,
                        STATE_ENDED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    Harness::new(self).exec(|| leaf.object.at_sim_end()).catch();
                }
            }
        });

        let res = self.join_all_at_sim_end(&guard);

        self.exec.shutdown();

        self.finish(guard);

        res?;
        Ok(())
    }
}

// # Helpers

impl Node {
    fn join_all_at_sim_end(self: &Arc<Node>, _guard: &NodeActiveGuard) -> Result<(), Vec<Error>> {
        let mut error = self.try_join_all().err().unwrap_or_default();
        let path = self.path();

        for _ in self.exec.joining.lock().unwrap().drain(..) {
            error.push(Error::new(
                path.clone(),
                ErrorKind::JoinError(JoinErrorKind::NotFinished),
            ));
        }

        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    fn try_join_all(self: &Arc<Node>) -> Result<(), Vec<Error>> {
        let mut pending = self.exec.joining.lock().unwrap();
        dbg!(pending.len());
        if pending.is_empty() {
            return Ok(());
        }

        self.drain();

        let mut error = Vec::new();

        let mut ctx = Context::from_waker(Waker::noop());
        let mut remaining = Vec::new();
        for mut handle in pending.drain(..) {
            if !handle.is_finished() {
                remaining.push(handle); // blocked or over the yield budget
                continue;
            }
            // A finished handle resolves on the first poll.
            match Pin::new(&mut handle).poll(&mut ctx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(e)) if e.is_panic() => {} // already reported by the panic hook
                Poll::Ready(Err(e)) => error.push(Error::new_current(ErrorKind::JoinError(
                    JoinErrorKind::Tokio(e),
                ))),
                Poll::Pending => remaining.push(handle), // cannot happen once finished
            }
        }

        *pending = remaining;

        if error.is_empty() { Ok(()) } else { Err(error) }
    }
}
