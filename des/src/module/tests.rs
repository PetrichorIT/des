use serial_test::serial;

use super::*;

#[test]
#[serial]
#[should_panic = "cannot retrieve current module context, no module currently in scope"]
fn current_panic_outside_module_ctx() {
    let _ = current();
}
