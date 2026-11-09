use std::task::ready;

use crate::node::{Handler, Ptr};

struct MyHandler;
impl Handler for MyHandler {
    fn id(&self) -> super::HandlerId {
        "my/handler".into()
    }
    fn receive(
        &self,
        ctx: super::ProcessingCtx,
        msg: crate::prelude::Message,
    ) -> Result<(), crate::Error> {
        Ok(())
    }
}

#[test]
fn lazy_handler_registration_at_untyping() {
    let ptr = Ptr::new(MyHandler);
    let untyped = ptr.untyped();
}
