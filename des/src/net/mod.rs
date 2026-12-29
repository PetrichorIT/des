//! Message passing API

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::{any::Any, sync::atomic::AtomicU64};

use crate::ObjectPath;
use crate::node::{Node, ObjUID, Object, Ptr};
use crate::world::World;
use crate::{node::WeakPtr, time::SimTime};

pub mod medium;
pub mod message;
pub mod topology;

#[cfg(test)]
mod tests;

use self::medium::Medium;
use self::message::{Endpoint, Message};

/// A network layer receiver.
pub trait Receiver: Send + Sync {
    /// Receive a message from a network connection
    fn receive(&self, msg: Message);
}

/// An error that occurs when a peer is connected to a channel
/// using [`Channel::attach`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachError {
    /// A channels is closed.
    Closed,
    /// The provided handler is not a receiver.
    NotAReceiver,
    /// The operations was denied by the `Medium::on_attach` hook.
    Rejected(&'static str),
}

/// An error that occurs when a message is send through the
/// net API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// A connection was closed.
    Closed,
    /// Either the sender or the intended receiver was disconnected.
    Detached,
    /// The destionation is unreachable,
    Unreachable,
    /// The destination is not available.
    UnknownDestination,
    /// Rejected by the `Medium::on_send` hook.
    Rejected,
}

/// Identifies one send within its channel. All receiver copies of a send carry the same id,
/// so a medium can remember it and decide about those messages later (`on_arrive`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct SendId(u64);

/// A channel indifier, simulation unique.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ChannelId(ObjUID);

/// Why a copy did not reach its receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// `Medium::on_send` vetoed the send (no copies exist; reported once, with `at: None`).
    Vetoed,
    /// `Medium::delay` returned `None`: this receiver cannot hear the sender.
    NoRoute,
    /// `Medium::on_arrive` returned `false`.
    Filtered,
    /// The receiver detached while the copy was in flight (reported at the scheduled arrival time).
    ReceiverLeft,
    /// The receiver's device was already gone at send time.
    ReceiverGone,
    /// The event queue was cleared before the copy arrived.
    SimEnded,
}

/// The common channel mechanics.
#[derive(Debug)]
pub struct ChannelCore {
    ends: Mutex<Ends>,
    next_send: AtomicU64,
    closed: AtomicBool,
}

#[derive(Debug)]
struct Ends {
    list: Arc<Vec<End>>,
    next: u64,
}

#[derive(Debug, Clone)]
struct End {
    ep: Endpoint,
    rx: WeakPtr<dyn Receiver>,
}

object!(ChannelCore; {
    /// The channel ends with its node: no more attaches or sends, and every sink is disconnected.
    fn at_sim_end(&self) { self.closed.store(true, Ordering::SeqCst); }
});

impl ChannelCore {
    fn new() -> Self {
        ChannelCore {
            ends: Mutex::new(Ends {
                list: Arc::new(Vec::new()),
                next: 0,
            }),
            next_send: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        }
    }

    /// Whether the channel was closed.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// The channel endpoints.
    #[must_use]
    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.snapshot()
            .iter()
            .filter(|e| e.rx.upgrade().is_some())
            .map(|v| v.ep)
            .collect()
    }

    fn snapshot(&self) -> Arc<Vec<End>> {
        self.ends.lock().unwrap().list.clone()
    }

    fn is_attached(&self, ep: &Endpoint) -> bool {
        find(&self.ends.lock().unwrap().list, ep).is_some()
    }
}

/// `Channel<Tdm>` gives its creator typed access to the medium; `Channel` (= `Channel<dyn Medium>`)
/// is the erased form everything else uses. `Arc<Channel<M>>` coerces to `Arc<Channel>`.
/// `medium` must stay the last field: that is what allows the unsizing.
pub struct Channel<M: ?Sized = dyn Medium> {
    core: Ptr<ChannelCore>,
    medium: Ptr<M>,
}

/// A weak ref to a channel
#[derive(Debug)]
pub struct WeakChannel<M: ?Sized = dyn Medium> {
    core: WeakPtr<ChannelCore>,
    medium: WeakPtr<M>,
}

impl<M: Medium + Object> Channel<M> {
    /// Creates a new channel with a typed medium.
    #[must_use]
    pub(crate) fn named(path: ObjectPath, medium: M, world: &Arc<World>) -> Channel<M> {
        let node = Node::new_in(path, world);
        let medium = node.add(medium);
        let core = node.add(ChannelCore::new());
        world.add(node);
        Channel { core, medium }
    }

    #[cfg(test)]
    pub(crate) fn new(medium: M, world: &Arc<World>) -> Channel<M> {
        let id = world.next_node_id();
        let node = Node::new_in(format!("test-chan-{id}").into(), world);
        let medium = node.add(medium);
        let core = node.add(ChannelCore::new());

        world.add(node);
        Channel { core, medium }
    }
}

impl<M: Medium + ?Sized> Channel<M> {
    pub(crate) fn from_core(core: Ptr<ChannelCore>) -> Option<Self> {
        let medium = core.node().get_unique::<M>()?;
        Some(Channel { core, medium })
    }

    /// Attaches a device that registered `dyn Receiver` as a view.
    ///
    /// # Errors
    ///
    /// See [`AttachError`].
    pub fn attach<T: ?Sized + Send + Sync + 'static>(
        &self,
        dev: &Ptr<T>,
    ) -> Result<Tx<M>, AttachError> {
        if self.core.is_closed() {
            return Err(AttachError::Closed);
        }
        // everything that touches the node happens outside the channel lock
        let rx = dev
            .cast::<dyn Receiver>()
            .ok_or(AttachError::NotAReceiver)?;

        let ep = {
            let mut ends = self
                .core
                .ends
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut v: Vec<End> = ends
                .list
                .iter()
                .filter(|e| e.rx.upgrade().is_some())
                .cloned()
                .collect(); // prune the dead
            let ep = Endpoint {
                chan: self.id(),
                owner: dev.uid(),
                id: ends.next,
            }; // under the lock: keeps `v` sorted
            let existing: Vec<Endpoint> = v.iter().map(|e| e.ep).collect();
            self.medium.on_attach(&existing, &ep)?;
            ends.next += 1; // consumed only on success: no gaps
            v.push(End {
                ep,
                rx: rx.downgrade(),
            });
            ends.list = Arc::new(v);
            ep
        };

        let tx = Tx {
            chan: self.clone(),
            me: ep,
            rx: rx.downgrade(),
        };
        dev.node().record_port(&tx.erased());

        Ok(tx)
    }

    /// Removes the endpoint. The device is untouched and may attach again (as a new endpoint).
    /// Messages already sent *by* it still arrive; messages in flight *to* it are dropped on arrival.
    #[must_use]
    pub fn detach(&self, ep: &Endpoint) -> bool {
        let removed = {
            let mut g = self
                .core
                .ends
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(i) = g
                .list
                .binary_search_by_key(&ep.id, |e| e.ep.id)
                .ok()
                .filter(|&i| g.list[i].ep == *ep)
            else {
                return false;
            };
            let mut v: Vec<End> = (*g.list).clone();
            let end = v.remove(i);
            g.list = Arc::new(v);
            end
        };
        self.medium.on_detach(ep);
        if let Some(rx) = removed.rx.upgrade() {
            rx.node().forget_port(ep);
        }
        true
    }

    /// Both endpoints attached and the medium says `from` reaches `to`.
    #[must_use]
    pub fn is_connected(&self, from: &Endpoint, to: &Endpoint) -> bool {
        from != to
            && self.core.is_attached(from)
            && self.core.is_attached(to)
            && self.medium.is_connected(from, to)
    }

    /// Endpoints `of` can reach right now (a subset of `peers(of)`), attach order.
    #[must_use]
    pub fn reachable(&self, of: &Endpoint) -> Vec<Endpoint> {
        self.peers(of)
            .into_iter()
            .filter(|p| self.medium.is_connected(of, p))
            .collect()
    }

    /// Provides a type-erased channel handle.
    #[must_use]
    #[allow(clippy::missing_panics_doc)]
    pub fn erased(&self) -> Channel {
        Channel {
            core: self.core.clone(),
            medium: self
                .medium
                .cast::<dyn Medium>()
                .expect("a medium registers `dyn Medium`"),
        }
    }

    /// Provides a weak channel handle, akin to `std::sync::Weak`
    #[must_use]
    pub fn downgrade(&self) -> WeakChannel<M> {
        WeakChannel {
            core: self.core.downgrade(),
            medium: self.medium.downgrade(),
        }
    }
}

impl<M: ?Sized> WeakChannel<M> {
    /// Upgrades a weak handle into a full handle.
    #[must_use]
    pub fn upgrade(&self) -> Option<Channel<M>> {
        Some(Channel {
            core: self.core.upgrade()?,
            medium: self.medium.upgrade()?,
        })
    }
}

impl<M: ?Sized> Clone for Channel<M> {
    fn clone(&self) -> Self {
        Channel {
            core: self.core.clone(),
            medium: self.medium.clone(),
        }
    }
}

impl<M: ?Sized> fmt::Debug for Channel<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(n) => write!(f, "Channel({:?}, {n})", self.id()),
            None => write!(f, "Channel({:?})", self.id()),
        }
    }
}

impl Channel {
    /// The concrete medium behind an erased channel, if it is a `T`.
    #[must_use]
    pub fn medium_as<T: Medium>(&self) -> Option<&T> {
        (&self.medium as &dyn Any).downcast_ref()
    }
}

fn find<'a>(ends: &'a [End], ep: &Endpoint) -> Option<&'a End> {
    ends.binary_search_by_key(&ep.id, |e| e.ep.id)
        .ok()
        .map(|i| &ends[i])
        .filter(|e| e.ep == *ep)
}

impl<M: ?Sized> Channel<M> {
    /// The channel's underlying transmission medium
    #[must_use]
    pub fn medium(&self) -> &M {
        &self.medium
    }

    /// The channel ID
    #[must_use]
    pub fn id(&self) -> ChannelId {
        ChannelId(self.core.uid())
    }

    /// The channel's private node: the medium and the `ChannelCore` live here.
    #[must_use]
    pub fn node(&self) -> Arc<Node> {
        self.core.node()
    }

    /// None while the node is unnamed.
    #[must_use]
    pub fn name(&self) -> Option<ObjectPath> {
        Some(self.node().path()) // TODO
    }

    /// Gives the channel a name in the node namespace (merges its node into a new named node).
    pub fn set_name(&self, name: &str) {
        Node::new(name.into()).merge(&self.node());
    }

    /// Whether the channel is closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.core.is_closed()
    }

    /// Live endpoints in attach order.
    #[must_use]
    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.core
            .snapshot()
            .iter()
            .filter(|e| e.rx.upgrade().is_some())
            .map(|e| e.ep)
            .collect()
    }

    /// The receiver object associated with an endpoint
    #[must_use]
    pub fn receiver(&self, ep: &Endpoint) -> Option<Ptr<dyn Receiver>> {
        find(&self.core.snapshot(), ep)?.rx.upgrade()
    }

    /// The peers of an endpoint on the same transmission domain.
    #[must_use]
    pub fn peers(&self, of: &Endpoint) -> Vec<Endpoint> {
        if !self.core.is_attached(of) {
            return Vec::new();
        }
        self.endpoints().into_iter().filter(|e| e != of).collect()
    }

    fn is_attached(&self, ep: &Endpoint) -> bool {
        self.core.is_attached(ep)
    }
}

/// Send handle of one endpoint. Clone freely; it keeps the channel (not the device) alive.
/// `Tx<Tdm>` can reach the typed medium; `Tx` (= `Tx<dyn Medium>`) is what `ports()` returns
/// and what code that doesn't care about the medium should store.
#[derive(Debug)]
pub struct Tx<M: ?Sized = dyn Medium> {
    chan: Channel<M>,
    me: Endpoint,
    rx: WeakPtr<dyn Receiver>,
}

impl<M: ?Sized> Clone for Tx<M> {
    fn clone(&self) -> Self {
        Tx {
            chan: self.chan.clone(),
            me: self.me,
            rx: self.rx.clone(),
        }
    }
}

impl<M: Medium + ?Sized> Tx<M> {
    /// The endpoint identifier associated with this attachment.
    #[must_use]
    pub fn endpoint(&self) -> Endpoint {
        self.me
    }

    /// The channel this sender is connected to.
    #[must_use]
    pub fn channel(&self) -> &Channel<M> {
        &self.chan
    }

    /// The channel's underlying transmission medium.
    #[must_use]
    pub fn medium(&self) -> &M {
        self.chan.medium()
    }

    /// Whether the sender is still conncted to the transmission domain
    /// or was already detached.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        self.chan.is_attached(&self.me)
    }

    /// The other peers connected to the transmission domain.
    #[must_use]
    pub fn peers(&self) -> Vec<Endpoint> {
        self.chan.peers(&self.me)
    }
}

impl<M: Medium + ?Sized> Tx<M> {
    /// Forget the medium type.
    #[must_use]
    pub fn erased(&self) -> Tx {
        Tx {
            chan: self.chan.erased(),
            me: self.me,
            rx: self.rx.clone(),
        }
    }
}

impl Tx {
    /// The channel's underlying transmission medium as a
    /// typed value, as this `Tx` is untyped.
    #[must_use]
    pub fn medium_as<T: Medium>(&self) -> Option<&T> {
        self.chan.medium_as()
    }
}

impl<M: ?Sized + Medium> Tx<M> {
    /// Peers this endpoint can reach right now. Empty once detached.
    #[must_use]
    pub fn reachable(&self) -> Vec<Endpoint> {
        self.chan.reachable(&self.me)
    }

    /// Broadcast to every other endpoint. Returns the id of this send.
    ///
    /// # Errors
    ///
    /// See [`SendError`].
    pub fn send(&self, payload: Message) -> Result<SendId, SendError> {
        self.deliver(None, payload)
    }

    /// To one endpoint; a medium that `overhears` also offers it to the others.
    ///
    /// # Errors
    ///
    /// See [`SendError`].
    pub fn send_to(&self, dst: Endpoint, payload: Message) -> Result<SendId, SendError> {
        self.deliver(Some(dst), payload)
    }

    /// Detaches this endpoint.
    pub fn detach(&self) {
        let _ = self.chan.detach(&self.me);
    }

    fn deliver(&self, dst: Option<Endpoint>, mut msg: Message) -> Result<SendId, SendError> {
        let core = &self.chan.core;
        if core.is_closed() {
            return Err(SendError::Closed);
        }
        let ends = core.snapshot(); // one Arc clone, no lock while we work
        if find(&ends, &self.me).is_none() {
            return Err(SendError::Detached);
        }
        if let Some(d) = dst {
            if !self.chan.medium.is_connected(&self.me, &d) {
                return Err(SendError::Unreachable);
            }
            if d == self.me || find(&ends, &d).is_none_or(|e| e.rx.upgrade().is_none()) {
                return Err(SendError::UnknownDestination);
            }
        }

        let id = SendId(core.next_send.fetch_add(1, Ordering::Relaxed));

        msg.header.src = Some(self.me);
        msg.header.dst = dst;
        msg.header.send_time = SimTime::now();

        self.chan.medium.on_send(&self.me, &msg)?;

        let mut visit = |e: &End| {
            if e.ep == self.me {
                return;
            }

            let ep = e.ep;
            if !self.chan.medium.is_connected(&self.me, &ep) {
                return;
            }

            let chan = self.chan.clone();
            let mut msg = msg.clone();
            let src = self.me;

            let Some(rx) = e.rx.upgrade() else {
                return;
            }; // pruned by the next attach
            let delay = self.chan.medium.delay(&self.me, &ep, &mut msg);

            rx.schedule_activation_at(
                move |rx| {
                    if !chan.is_attached(&ep) {
                        return;
                    }

                    if !chan.medium.on_receive(&src, &ep, &mut msg) {
                        tracing::error!("medium");
                        return;
                    }

                    tracing::trace!(target: "Rx", ?msg, dst=?ep, "received message");
                    rx.receive(msg);
                },
                SimTime::now() + delay,
            );
        };

        match dst {
            Some(d) if !self.chan.medium.overhears() => {
                if let Some(e) = find(&ends, &d) {
                    visit(e);
                }
            } // O(log N)
            _ => ends.iter().for_each(&mut visit),
        }

        Ok(id)
    }
}
