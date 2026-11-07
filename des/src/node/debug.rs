use std::fmt::Debug;

use super::{Handler, Ptr, PtrHandler, Shared};

pub struct DebugFmtPtr<'a> {
    ptr: &'a Shared,
}

impl<T: Handler> Ptr<T> {
    pub fn fmt(&self) -> DebugFmtPtr<'_> {
        DebugFmtPtr {
            ptr: self.inner().shared(),
        }
    }
}

impl PtrHandler {
    pub fn fmt(&self) -> DebugFmtPtr<'_> {
        DebugFmtPtr { ptr: self.shared() }
    }
}

impl Debug for DebugFmtPtr<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("tree", &self.ptr.tree)
            .field("objects", &self.ptr.objects)
            .finish()
    }
}
