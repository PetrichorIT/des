use std::borrow::Cow;

use crate::{Error, message::Message, node::ProcessingCtx};

pub trait Handler: 'static {
    fn id(&self) -> HandlerId;
    fn receive(&mut self, ctx: ProcessingCtx, msg: Message) -> Result<(), Error>;
    fn on_processing_start(&mut self) {}
    fn on_processing_end(&mut self) {}
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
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

impl From<&'static str> for HandlerId {
    fn from(value: &'static str) -> Self {
        HandlerId {
            str: Cow::Borrowed(value),
        }
    }
}
