#![allow(dead_code)]

use super::MessageBody;
use crate::gate::GateRef;
use crate::node::PtrObj;
use crate::p2p::PointToPointDevice;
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
    pub id: MessageId,     // Custom
    pub kind: MessageKind, // Ethertype
    pub creation_time: SimTime,
    pub send_time: SimTime,
    pub last_gate: Option<GateRef>,                      // Path info
    pub last_device: Option<PtrObj<PointToPointDevice>>, // Path info

    pub src: [u8; 6],
    pub dst: [u8; 6],
}

impl Clone for Header {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            kind: self.kind,
            creation_time: SimTime::now(),
            send_time: self.send_time,
            last_gate: self.last_gate.clone(),
            last_device: self.last_device.clone(),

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
            creation_time: SimTime::now(),
            send_time: SimTime::MIN,
            last_gate: None,
            last_device: None,

            src: [0; 6],
            dst: [0; 6],
        }
    }
}

impl PartialEq for Header {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.kind == other.kind
            && self.creation_time == other.creation_time
            && self.send_time == other.send_time
            && self.last_gate == other.last_gate
            && self
                .last_device
                .as_ref()
                .map_or(other.last_device.is_none(), |slf| {
                    other
                        .last_device
                        .as_ref()
                        .map_or(false, |oth| slf.ptr_eq(&oth))
                })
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
