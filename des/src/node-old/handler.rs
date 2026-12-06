use std::{borrow::Cow, fmt::Debug};

use crate::{
    Error,
    message::{Message, MessageBody},
    node::{ProcessingCtx, Ptr, try_current},
};

/// A handler that can receive messages from internal and external sources
pub trait Handler: Send + 'static {
    /// This function is called for each message dispatched to the handler.
    /// This includes:
    /// - internal messages dispatched by other handlers of the same node (via `dispatch`)
    /// - external message from other nodes
    /// - self-message
    ///
    /// # Errors
    ///
    /// May return an error at any time.
    fn receive(&self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error> {
        let _ = (ctx, msg);
        Ok(())
    }

    // Lifecycle events

    /// A function that is called on node startup
    fn at_sim_start(&mut self, ctx: ProcessingCtx) {
        let _ = ctx;
    }
    /// A function that is called on node shutdown
    ///
    /// # Errors
    ///
    /// May return an error that is reported as a simulation failure
    fn at_sim_end(&mut self, ctx: ProcessingCtx) -> Result<(), Error> {
        let _ = ctx;
        Ok(())
    }

    /// Retrieves
    fn as_ptr(&self) -> Ptr<Self>
    where
        Self: Sized,
    {
        try_current()
            .and_then(|c| c.get_ptr_for(self))
            // SAFETY:
            // TODO: this is not safe it might segfault. However if not node-ptr can be found, it might be ok
            .or_else(|| unsafe { Ptr::infer(self) })
            .expect(PANIC_CANNOT_GET_SELF_PTR)
    }
}

const PANIC_CANNOT_GET_SELF_PTR: &str =
    "cannot retrive Ptr<Self>, handler is not on the active node";

/// A handler ID to register a handler in the fabric of a node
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
    /// An empty handler ID
    pub const NULL: HandlerId = HandlerId {
        str: Cow::Borrowed(""),
    };

    /// Adds a `&str` to the ID.
    pub fn push_str(&mut self, s: &str) {
        self.str.to_mut().push_str(s);
    }
}

impl Debug for HandlerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.str.as_ref().fmt(f)
    }
}

impl PartialEq<str> for HandlerId {
    fn eq(&self, other: &str) -> bool {
        self.str.as_ref().eq(other)
    }
}

impl From<&str> for HandlerId {
    fn from(value: &str) -> Self {
        HandlerId {
            str: Cow::Owned(value.to_string()),
        }
    }
}

impl MessageBody for HandlerId {
    fn byte_len(&self) -> usize {
        0
    }
}
