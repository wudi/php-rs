//! Lazy objects (ReflectionClass::newLazyGhost/newLazyProxy). Not yet
//! supported: objects are never lazy.

use crate::object::ZObj;
use crate::vm::Vm;

pub fn is_lazy_uninit(o: &ZObj) -> bool {
    o.flags() & crate::object::oflags::LAZY_UNINIT != 0
}

pub fn init_lazy(_vm: &mut Vm, o: &ZObj) -> Option<()> {
    o.clear_flag(crate::object::oflags::LAZY_UNINIT);
    Some(())
}

pub fn var_dump_prefix(o: &ZObj) -> &'static str {
    if !is_lazy_uninit(o) {
        ""
    } else if o.flags() & crate::object::oflags::LAZY_PROXY != 0 {
        "lazy proxy "
    } else {
        "lazy ghost "
    }
}
