//! WASI Preview 1 has no process signals.

use crate::vm::Vm;

pub(crate) const fn asynchronous_interrupts_enabled() -> bool {
    false
}

pub(crate) const fn interrupt_requested() -> bool {
    false
}

pub(crate) const fn interrupt_pending() -> bool {
    false
}

pub(crate) fn dispatch_interrupt(_: &mut Vm) {}

pub(crate) fn tick(_: &mut Vm) {}
