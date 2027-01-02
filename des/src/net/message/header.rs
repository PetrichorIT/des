#![allow(dead_code)]

use super::MessageBody;
use crate::net::ChannelId;
use crate::node::ObjUID;
use crate::time::SimTime;

use std::fmt::Debug;

///
/// A ID that defines the meaning of the message in the simulation context.
pub type MessageId = u16;

///
/// The type of messages, similar to the TOS field in IP packets.
pub type MessageKind = u16;

///
/// The metadata attachted to a message, independent of its contents.
#[derive(Debug)]
#[allow(missing_docs)]
pub struct Header {
    pub id: MessageId,
    pub kind: MessageKind,
    pub creation_time: SimTime,
    pub send_time: SimTime,
    pub src: Option<Endpoint>,
    pub dst: Option<Endpoint>,
}

/// A endpoint of a network connection.
#[allow(missing_docs)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Endpoint {
    pub owner: ObjUID,
    pub chan: ChannelId,
    pub id: u64,
}

impl Clone for Header {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            kind: self.kind,
            creation_time: SimTime::try_now().unwrap_or(SimTime::ZERO),
            send_time: self.send_time,
            src: self.src,
            dst: self.dst,
        }
    }
}

impl Default for Header {
    fn default() -> Self {
        Self {
            id: 0,
            kind: 0,
            creation_time: SimTime::try_now().unwrap_or(SimTime::ZERO),
            send_time: SimTime::MIN,
            src: None,
            dst: None,
        }
    }
}

impl PartialEq for Header {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.kind == other.kind
            && self.creation_time == other.creation_time
            && self.send_time == other.send_time
            && self.src == other.src
            && self.dst == other.dst
    }
}

impl Eq for Header {}

impl MessageBody for Header {
    fn byte_len(&self) -> usize {
        64 // Lets define this as 64 bytes
    }
}

impl Header {
    /// True for a broadcast, or if `ep` is the destination. Receivers of an overhearing medium
    /// use it to tell their own traffic from what they merely heard.
    #[must_use]
    pub fn addressed_to(&self, ep: &Endpoint) -> bool {
        self.dst.is_none_or(|d| d == *ep)
    }
}
