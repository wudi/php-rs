//! Parked frames own their payload and its original PHP allocation request.

#![forbid(unsafe_code)]

use super::Frame;
use crate::heap_allocation::FixedHeader;
use std::ops::{Deref, DerefMut};

// The original Box<Frame> request on the supported 64-bit targets.
const FRAME_REQUEST: usize = size_of::<Frame>();

struct Header {
    // Clone allocates the destination before cloning its children, just as
    // Box::clone does. None is private to that construction/unwind path.
    frame: Option<Frame>,
    _allocation: FixedHeader<FRAME_REQUEST>,
}

#[repr(transparent)]
pub struct OwnedFrame {
    header: Box<Header>,
}

impl OwnedFrame {
    fn header(frame: Option<Frame>) -> Box<Header> {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Box::new(Header {
            frame,
            _allocation: allocation,
        })
    }

    pub(crate) fn new(frame: Frame) -> Self {
        Self {
            header: Self::header(Some(frame)),
        }
    }

    fn clone_with(&self, clone: impl FnOnce(&Frame) -> Frame) -> Self {
        let mut header = Self::header(None);
        // The physical marker has ended before any child clone can allocate.
        header.frame = Some(clone(self));
        Self { header }
    }

    pub(crate) fn take_frame(&mut self) -> Frame {
        // Moving *boxed_frame leaves its allocation alive until that variable's
        // original scope ends. Preserve that lifetime across VM-stack growth
        // and callbacks by retaining this now-empty header and its ticket.
        self.header.frame.take().expect("initialized parked frame")
    }
}

impl Clone for OwnedFrame {
    fn clone(&self) -> Self {
        self.clone_with(Clone::clone)
    }
}

impl Deref for OwnedFrame {
    type Target = Frame;
    fn deref(&self) -> &Frame {
        self.header
            .frame
            .as_ref()
            .expect("initialized parked frame")
    }
}

impl DerefMut for OwnedFrame {
    fn deref_mut(&mut self) -> &mut Frame {
        self.header
            .frame
            .as_mut()
            .expect("initialized parked frame")
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Frame>() == FRAME_REQUEST);
    assert!(size_of::<OwnedFrame>() == size_of::<Box<Frame>>());
    assert!(size_of::<Option<OwnedFrame>>() == size_of::<Option<Box<Frame>>>());
    assert!(align_of::<OwnedFrame>() == align_of::<Box<Frame>>());
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem;
    use crate::zval::{ZRef, Zval};

    fn empty_frame() -> Frame {
        let _metadata = mem::pause();
        let vm = crate::Vm::new();
        Frame::new(vm.dummy_func(), None)
    }

    fn equal() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn parked_frame_and_parent_layouts_match_the_legacy_boxes() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<super::super::Path>(), 64);
            assert_eq!(size_of::<Frame>(), FRAME_REQUEST);
            assert_eq!(size_of::<super::super::Call>(), 88);
            assert_eq!(size_of::<super::super::generator::GeneratorData>(), 144);
            assert_eq!(size_of::<OwnedFrame>(), 8);
            assert_eq!(size_of::<Option<OwnedFrame>>(), 8);
            assert_eq!(size_of::<Option<Frame>>(), FRAME_REQUEST);
            assert_eq!(size_of::<Header>(), FRAME_REQUEST + 8);
            assert_eq!(align_of::<Header>(), 8);
        }
    }

    #[test]
    fn transferred_payload_keeps_its_box_charge_until_the_original_owner_drops() {
        let mut frame = empty_frame();
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let reference = ZRef::new(Zval::Long(7));
        frame.slots.reserve_exact(17);
        frame.slots.push(Zval::Ref(reference.clone()));
        let pointer = frame.slots.as_ptr();
        let before_box = mem::usage_now();
        mem::raw_next();
        let mut parked = OwnedFrame::new(frame);
        assert!(!mem::next_is_raw());
        assert!(mem::usage_now() > before_box);
        parked.ip = 13;
        assert_eq!(parked.slots.as_ptr(), pointer);
        equal();
        let frame = parked.take_frame();
        assert_eq!(frame.ip, 13);
        assert_eq!(frame.slots.as_ptr(), pointer);
        assert_eq!(frame.slots.capacity(), 17);
        assert_eq!(reference.refcount(), 2);
        assert!(mem::usage_now() > before_box);
        equal();
        drop(parked);
        assert_eq!(mem::usage_now(), before_box);
        equal();
        drop(frame);
        assert_eq!(reference.refcount(), 1);
        drop(reference);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn active_iterators_and_silence_keep_their_capacity_across_frame_parking() {
        use crate::array::{ArrayHandle, ZArray};
        use crate::vm::iter::FeIter;

        let mut frame = empty_frame();
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let array = ArrayHandle::new(ZArray::new());

        for slot in 0..17 {
            frame.cold_mut().iters.push((
                slot,
                FeIter::Arr {
                    arr: array.clone(),
                    pos: slot as usize,
                },
            ));
            frame.cold_mut().silence.push((slot, 1));
        }
        assert_eq!(ArrayHandle::strong_count(&array), 18);
        let capacity = frame.cold_mut().iters.capacity();
        let silence_capacity = frame.cold_mut().silence.capacity();
        equal();

        let mut parked = OwnedFrame::new(frame);
        let clone = parked.clone();
        assert_eq!(clone.cold.as_ref().unwrap().iters.capacity(), 17);
        assert_eq!(clone.cold.as_ref().unwrap().silence.capacity(), 17);
        assert_eq!(ArrayHandle::strong_count(&array), 35);
        equal();
        drop(clone);

        let mut frame = parked.take_frame();
        drop(parked);
        let (slot, iterator) = frame.cold_mut().iters.remove(8);
        assert_eq!(slot, 8);
        assert!(matches!(&iterator, FeIter::Arr { pos: 8, .. }));
        assert_eq!(ArrayHandle::strong_count(&array), 18);
        drop(iterator);
        frame.cold_mut().iters.retain(|(slot, _)| *slot == 10);
        assert_eq!(ArrayHandle::strong_count(&array), 2);
        assert_eq!(frame.cold_mut().iters.capacity(), capacity);
        assert_eq!(frame.cold_mut().silence.pop(), Some((16, 1)));
        assert_eq!(frame.cold_mut().silence.capacity(), silence_capacity);
        equal();

        drop(frame);
        assert_eq!(ArrayHandle::strong_count(&array), 1);
        drop(array);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn retired_and_excluded_headers_do_not_debit_the_current_request() {
        let frame = empty_frame();
        mem::reset_request();
        let mut retired = OwnedFrame::new(frame.clone());
        let excluded = {
            let _metadata = mem::pause();
            OwnedFrame::new(frame)
        };
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let fresh = retired.clone();
        assert!(mem::usage_now() > base);
        equal();
        drop(fresh);
        drop(retired.take_frame());
        drop(retired);
        drop(excluded);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[cfg(feature = "heap-accounting-shadow")]
    mod shadow {
        use super::*;
        use crate::zval::ZStr;
        use std::cell::{Cell, RefCell};

        thread_local! {
            static TRACE: RefCell<Vec<(mem::AccountingState, bool)>> = const { RefCell::new(Vec::new()) };
            static PANIC_CLONE: Cell<bool> = const { Cell::new(false) };
        }

        fn snap() {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, mem::next_is_raw());
            let _metadata = mem::pause();
            TRACE.with(|trace| trace.borrow_mut().push(item));
        }

        fn cloned(frame: &Frame) -> Frame {
            // Observe entry AFTER the real destination box allocation, before
            // any child allocation can consume its raw/owned marker.
            snap();
            let copy = frame.clone();
            snap();
            if PANIC_CLONE.with(Cell::get) {
                let _unwind_metadata = mem::pause();
                panic!("parked frame clone");
            }
            copy
        }

        // Same physical payload layout as Frame, with an independent std
        // Box::clone invoking an observable Clone implementation.
        #[repr(transparent)]
        struct CloneProbe(Frame);
        impl Clone for CloneProbe {
            fn clone(&self) -> Self {
                Self(cloned(&self.0))
            }
        }

        fn take_trace() -> Vec<(mem::AccountingState, bool)> {
            let _metadata = mem::pause();
            TRACE.with(|trace| std::mem::take(&mut *trace.borrow_mut()))
        }

        fn payload(frame: &mut Frame) {
            frame.slots.reserve_exact(17);
            frame.slots.push(Zval::Str(ZStr::from_slice(&[b'x'; 129])));
            let mut call = super::super::super::Call::new(frame.func.clone());
            call.args.reserve_exact(3);
            call.args.push(Zval::Long(1));
            frame.calls.push(call);
            frame.cold_mut().silence.push((7, 13));
        }

        #[test]
        fn clone_entry_payload_copy_and_unbox_match_real_std_box() {
            fn trace(owned: bool, raw: bool, panic: bool) -> Vec<(mem::AccountingState, bool)> {
                let mut frame = empty_frame();
                mem::reset_request();
                mem::calibrate();
                payload(&mut frame);
                snap();
                if raw {
                    mem::raw_next();
                }
                PANIC_CLONE.with(|flag| flag.set(panic));
                if owned {
                    let mut frame = OwnedFrame::new(frame);
                    snap();
                    if raw {
                        mem::raw_next();
                    }
                    let copy = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        frame.clone_with(cloned)
                    }));
                    assert_eq!(copy.is_err(), panic);
                    snap();
                    drop(copy);
                    snap();
                    let payload = frame.take_frame();
                    snap();
                    drop(payload);
                } else {
                    let frame = Box::new(CloneProbe(frame));
                    snap();
                    if raw {
                        mem::raw_next();
                    }
                    let copy =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame.clone()));
                    assert_eq!(copy.is_err(), panic);
                    snap();
                    drop(copy);
                    snap();
                    let CloneProbe(frame) = *frame;
                    snap();
                    drop(frame);
                }
                PANIC_CLONE.with(|flag| flag.set(false));
                snap();
                take_trace()
            }
            for raw in [false, true] {
                for panic in [false, true] {
                    assert_eq!(trace(true, raw, panic), trace(false, raw, panic));
                }
            }
        }

        #[test]
        fn recursive_prev_clone_has_independent_payload_and_header_tickets() {
            let mut frame = empty_frame();
            let mut prev = empty_frame();
            mem::reset_request();
            mem::calibrate();
            let base = mem::usage_now();
            payload(&mut prev);
            let pointer = prev.slots.as_ptr();
            frame.cold_mut().prev = Some(OwnedFrame::new(prev));
            let frame = OwnedFrame::new(frame);
            equal();
            let copy = frame.clone();
            assert_ne!(copy.prev().unwrap().slots.as_ptr(), pointer);
            assert_eq!(frame.prev().unwrap().slots.as_ptr(), pointer);
            equal();
            drop(frame);
            equal();
            assert!(mem::usage_now() > base);
            drop(copy);
            assert_eq!(mem::usage_now(), base);
            equal();
        }

        #[test]
        fn payload_cleanup_reentry_and_panic_keep_the_original_box_lifetime() {
            use crate::args::Arguments;
            use crate::object::{Extra, NativeData, ZObj};

            struct Probe {
                func: crate::func::FuncRef,
                args: Arguments,
                panic: bool,
            }
            impl NativeData for Probe {
                fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                    for value in self.args.iter() {
                        visit(&value);
                    }
                }
            }
            impl Drop for Probe {
                fn drop(&mut self) {
                    snap();
                    let mut nested = Frame::new(self.func.clone(), None);
                    nested.slots.reserve_exact(3);
                    nested.slots.push(Zval::Long(1));
                    let nested = OwnedFrame::new(nested);
                    snap();
                    drop(nested);
                    self.args.push(Zval::Str(ZStr::from_slice(&[b'x'; 129])));
                    snap();
                    assert!(!self.panic, "parked frame payload cleanup");
                }
            }
            fn trace(
                owned: bool,
                raw: bool,
                transfer: bool,
                panic: bool,
            ) -> Vec<(mem::AccountingState, bool)> {
                let _request = crate::RequestGuard::begin();
                let mut frame = empty_frame();
                let (payloads, args) = {
                    let _metadata = mem::pause();
                    let mut args = Arguments::new();
                    let class = crate::class::class_by_id(crate::class::reserve_class_id(
                        &ZStr::from("ParkedFrameDropProbe"),
                    ));
                    // Object-store free capacity survives reset_store; compare
                    // both pipelines after the same unrelated first growth.
                    drop(ZObj::new(class.clone(), Vec::new(), Extra::None));
                    let payloads = [panic, false].map(|panic| {
                        Zval::Obj(ZObj::new(
                            class.clone(),
                            Vec::new(),
                            Extra::Native(Box::new(Probe {
                                func: frame.func.clone(),
                                args: args.share(),
                                panic,
                            })),
                        ))
                    });
                    (payloads, args)
                };
                mem::reset_request();
                mem::calibrate();
                frame.slots.reserve_exact(17);
                for value in payloads {
                    frame.slots.push(value);
                }
                if raw {
                    mem::raw_next();
                }
                if owned {
                    let mut frame = OwnedFrame::new(frame);
                    snap();
                    if transfer {
                        let payload = frame.take_frame();
                        snap();
                        let _unwind_metadata = panic.then(mem::pause);
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            drop(payload)
                        }));
                        assert_eq!(result.is_err(), panic);
                        drop(result);
                        snap();
                    } else {
                        let _unwind_metadata = panic.then(mem::pause);
                        let result =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(frame)));
                        assert_eq!(result.is_err(), panic);
                        drop(result);
                    }
                } else {
                    let frame = Box::new(frame);
                    snap();
                    if transfer {
                        let payload = *frame;
                        snap();
                        let _unwind_metadata = panic.then(mem::pause);
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            drop(payload)
                        }));
                        assert_eq!(result.is_err(), panic);
                        drop(result);
                        snap();
                    } else {
                        let _unwind_metadata = panic.then(mem::pause);
                        let result =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(frame)));
                        assert_eq!(result.is_err(), panic);
                        drop(result);
                    }
                }
                snap();
                drop(args);
                snap();
                take_trace()
            }
            for raw in [false, true] {
                for transfer in [false, true] {
                    for panic in [false, true] {
                        assert_eq!(
                            trace(true, raw, transfer, panic),
                            trace(false, raw, transfer, panic)
                        );
                    }
                }
            }
        }
    }
}
