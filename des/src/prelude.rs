//!
//! Convenience re-export of common members.
//!

//
// # Generic core exports
//

pub use crate::time::Duration;
pub use crate::time::SimTime;

//
// # feature = "net"
//

pub use crate::net::message::Header;
pub use crate::net::message::Message;
pub use crate::net::message::MessageBody;
pub use crate::net::message::MessageId;
pub use crate::net::message::MessageKind;

pub use crate::runtime::Sim;
pub use crate::runtime::random;

pub use crate::node::Object;
pub use crate::node::{Node, Ptr};
pub use crate::node::{current, try_current};

pub use crate::ObjectPath;

pub use std::net::IpAddr;
pub use std::net::Ipv4Addr;
pub use std::net::Ipv6Addr;
pub use std::net::SocketAddr;
pub use std::net::SocketAddrV4;
pub use std::net::SocketAddrV6;

pub use des_macros::*;
