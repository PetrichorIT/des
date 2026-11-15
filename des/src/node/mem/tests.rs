use crate::node::{Handler, Ptr};

struct MyHandler;
impl Handler for MyHandler {
    fn receive(
        &self,
        _: super::ProcessingCtx,
        _: crate::prelude::Message,
    ) -> Result<(), crate::Error> {
        Ok(())
    }
}

#[test]
fn lazy_handler_registration_at_untyping() {
    // crate::tracing::init();

    let ptr = Ptr::new(MyHandler);
    tracing::info!("preg");
    ptr.register_as_handler("app".into());
    tracing::info!("reg");
    let untyped = ptr.as_handler();
    drop(untyped)
}
