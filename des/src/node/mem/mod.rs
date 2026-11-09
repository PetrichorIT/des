use std::{borrow::Cow, fmt::Debug};

use crate::{Error, message::Message};

mod container;
mod node;
mod ptr;
mod shared;
mod tree;

#[cfg(test)]
mod tests;

pub use node::NodePtr;
pub use ptr::{HandlerPtr, Ptr};
pub use shared::ProcessingCtx;

pub trait Handler: 'static {
    fn id(&self) -> HandlerId;
    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error>;

    // Lifecycle events
    fn at_sim_start(&self, ctx: ProcessingCtx) {}
}

#[derive(Default, Clone, PartialEq, Eq, Hash)]
pub struct HandlerId {
    pub(crate) str: Cow<'static, str>,
}

impl AsRef<str> for HandlerId {
    fn as_ref(&self) -> &str {
        self.str.as_ref()
    }
}

impl HandlerId {
    pub const NULL: HandlerId = HandlerId {
        str: Cow::Borrowed(""),
    };
    pub const L2: HandlerId = HandlerId {
        str: Cow::Borrowed("L2"),
    };
    pub const L3: HandlerId = HandlerId {
        str: Cow::Borrowed("L3"),
    };
    pub const L4: HandlerId = HandlerId {
        str: Cow::Borrowed("L4"),
    };
}

impl Debug for HandlerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.str.as_ref().fmt(f)
    }
}

impl From<&'static str> for HandlerId {
    fn from(value: &'static str) -> Self {
        HandlerId {
            str: Cow::Borrowed(value),
        }
    }
}
