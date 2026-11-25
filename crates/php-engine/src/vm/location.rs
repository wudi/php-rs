//! Write locations resolve their owners at each access. Legacy pointers remain
//! explicit during migration; frame access never depends on a Vec's address.

use crate::args::ArgumentsIdentity;
use crate::zval::{ZRef, Zval};

use super::Vm;

#[derive(Clone)]
pub(crate) enum Slot {
    Frame {
        identity: ArgumentsIdentity,
        hint: usize,
        index: usize,
    },
    /// Temporary migration debt for array/property/reference owners.
    Legacy(*mut Zval),
}

impl From<*mut Zval> for Slot {
    fn from(value: *mut Zval) -> Self {
        Self::Legacy(value)
    }
}

impl From<&mut Zval> for Slot {
    fn from(value: &mut Zval) -> Self {
        Self::Legacy(value)
    }
}

impl From<&Slot> for Slot {
    fn from(value: &Slot) -> Self {
        value.clone()
    }
}

impl Slot {
    pub(crate) fn frame(vm: &mut Vm, frame: usize, index: usize) -> Self {
        Self::Frame {
            identity: vm.frames[frame].args.identity_token(),
            hint: frame,
            index,
        }
    }

    fn frame_index(&self, vm: &Vm) -> Option<usize> {
        let Self::Frame { identity, hint, .. } = self else {
            return None;
        };
        if vm
            .frames
            .get(*hint)
            .is_some_and(|frame| identity.matches(&frame.args))
        {
            return Some(*hint);
        }
        vm.frames
            .iter()
            .position(|frame| identity.matches(&frame.args))
    }

    /// # Safety
    /// A legacy owner's pin must keep its slot alive and at the same address.
    /// The VM borrow prevents callers keeping this read across PHP reentry.
    pub(crate) unsafe fn get<'a>(&'a self, vm: &'a Vm) -> &'a Zval {
        match self {
            Self::Frame { index, .. } => self
                .frame_index(vm)
                .and_then(|frame| vm.frames[frame].slots.get(*index))
                .unwrap_or(&Zval::Undef),
            Self::Legacy(pointer) => unsafe { &**pointer },
        }
    }

    /// # Safety
    /// Legacy slots require the same owner/provenance guarantee as get(). The
    /// frame must still be active. End this borrow before callbacks/diagnostics.
    pub(crate) unsafe fn get_mut<'a>(&'a self, vm: &'a mut Vm) -> &'a mut Zval {
        match self {
            Self::Frame { index, .. } => {
                let frame = self.frame_index(vm).expect("active writable frame");
                &mut vm.frames[frame].slots[*index]
            }
            Self::Legacy(pointer) => unsafe { &mut **pointer },
        }
    }

    /// # Safety
    /// Legacy slots require a live, pinned owner. The displaced value is
    /// returned after the VM borrow ends so its cleanup can reenter safely.
    pub(crate) unsafe fn replace(&self, vm: &mut Vm, value: Zval) -> Zval {
        unsafe { std::mem::replace(self.get_mut(vm), value) }
    }

    pub(crate) fn points_to_reference(&self, reference: &ZRef) -> bool {
        matches!(self, Self::Legacy(pointer) if *pointer == reference.0.val.as_ptr())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Frame;

    #[test]
    fn frame_location_survives_stack_and_slot_buffer_movement() {
        let mut vm = Vm::new();
        let func = vm.dummy_func();
        let mut frame = Frame::new(func.clone(), None);
        frame.slots.push(Zval::Long(1));
        vm.frames.push(frame);
        let slot = Slot::frame(&mut vm, 0, 0);
        // Model callback stack growth and dynamic CV allocation.
        vm.frames.reserve(vm.frames.capacity() + 1);
        vm.frames[0].slots.reserve(1024);
        vm.frames[0].slots.resize(1024, Zval::Undef);
        vm.frames.push(Frame::new(func.clone(), None));
        assert!(matches!(unsafe { slot.get(&vm) }, Zval::Long(1)));
        assert!(matches!(
            unsafe { slot.replace(&mut vm, Zval::Long(2)) },
            Zval::Long(1)
        ));
        // Owner resolution is independent of the original frame index too.
        vm.frames.swap(0, 1);
        assert!(matches!(unsafe { slot.get(&vm) }, Zval::Long(2)));
        vm.frames.pop();
        assert!(slot.frame_index(&vm).is_none());
        vm.frames.push(Frame::new(func, None));
        let _replacement = Slot::frame(&mut vm, 1, 0);
        assert!(slot.frame_index(&vm).is_none());
    }

    #[test]
    fn frame_snapshots_do_not_match_execution_locations() {
        let mut vm = Vm::new();
        let mut frame = Frame::new(vm.dummy_func(), None);
        frame.slots.push(Zval::Null);
        vm.frames.push(frame);
        let slot = Slot::frame(&mut vm, 0, 0);
        let snapshot = vm.frames[0].clone();
        vm.frames[0] = snapshot;
        assert!(slot.frame_index(&vm).is_none());
    }
}
