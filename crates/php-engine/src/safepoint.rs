//! Per-thread interpreter safepoint requests (`EG(vm_interrupt)`).
//!
//! Producers set a bit when work is queued for the next VM safepoint: a
//! destructor or GC request, or a delayed memory-limit overflow. The dispatch
//! loop polls these after every opcode. On macOS each `thread_local!` access
//! is a `_tlv_get_addr` call, so the VM keeps a clone of this thread's word
//! ([`handle`]) and polls it with a plain load instead of one TLS lookup per
//! condition per opcode. The bits mirror their owners' state exactly; they are
//! a fast view, not a separate source of truth.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::rc::Rc;

/// A destructor is queued, or a GC/safepoint was requested.
pub const DTORS: u8 = 1;
/// The heap model recorded a delayed memory-limit overflow.
pub const OVERFLOW: u8 = 2;

pub type Flags = Rc<Cell<u8>>;

thread_local! {
    static FLAGS: Flags = Rc::new(Cell::new(0));
}

/// This thread's safepoint word. A `Vm` is not `Send`, so the clone it keeps
/// is always the word of the thread it runs on.
pub fn handle() -> Flags {
    FLAGS.with(Rc::clone)
}

#[inline]
pub fn test(bit: u8) -> bool {
    FLAGS.try_with(|f| f.get() & bit != 0).unwrap_or(false)
}

/// Set or clear `bit`. During thread teardown the word may already be gone;
/// no VM can observe it then.
#[inline]
pub fn assign(bit: u8, on: bool) {
    let _ = FLAGS.try_with(|f| {
        let v = f.get();
        f.set(if on { v | bit } else { v & !bit });
    });
}
