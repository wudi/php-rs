//! Dynamic C calls on the 64-bit Unix ABIs used by the release binaries.
//! Calls and callbacks share each architecture's register allocation rules.

use super::{Callback, Type, callback_trampoline, ffi_vm, kind};
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::{self, NonNull},
    rc::Rc,
    sync::atomic::{AtomicU32, Ordering},
};

#[cfg(target_arch = "aarch64")]
#[path = "aarch64.rs"]
mod arch;
#[cfg(target_arch = "x86_64")]
#[path = "x86_64.rs"]
mod arch;

pub(super) fn default_abi() -> i64 {
    arch::DEFAULT_ABI
}

// The assembly entry points use the same offsets in both directions.
// GPRs occupy slots 0..8, low FP lanes occupy slots 8..16.
#[repr(C, align(16))]
#[derive(Default)]
struct Registers {
    slots: [u64; 16],
    indirect: *mut u8,
    fp_count: usize,
}

const _: () = {
    assert!(size_of::<Registers>() == 144);
    assert!(std::mem::offset_of!(Registers, indirect) == 128);
    assert!(std::mem::offset_of!(Registers, fp_count) == 136);
};

#[derive(Clone, Copy)]
struct Layout {
    size: usize,
    align: usize,
    signed: bool,
    class: arch::Class,
}

impl Layout {
    fn scalar(kind: u8) -> Option<Self> {
        let size = match kind {
            0 => 0,
            4 | 5 | 13 | 14 => 1,
            6 | 7 => 2,
            1 | 8 | 9 => 4,
            2 | 10 | 11 | 15 => 8,
            _ => return None,
        };
        Some(Self {
            size,
            align: size.max(1),
            signed: matches!(kind, 5 | 7 | 9 | 14),
            class: arch::scalar(kind),
        })
    }

    fn of(ty: &Type) -> Option<Self> {
        if let Some(k) = kind(ty) {
            return Self::scalar(k);
        }
        let record = ty.record()?;
        let mut class = arch::record();
        Self::fields(ty, 0, &mut class)?;
        Some(Self {
            size: record.size,
            align: record.alignment.clamp(1, 16),
            signed: false,
            class,
        })
    }

    // PHP flattens nested records and uses the first member of a union.
    // Classify each leaf at its absolute position. A nested record starting
    // at offset four can straddle two SysV eightbytes with different classes.
    fn fields(ty: &Type, base: usize, class: &mut arch::Class) -> Option<()> {
        let record = ty.record()?;
        for field in &record.fields {
            let child = ty.child(&field.ty);
            let offset = base.checked_add(field.offset)?;
            if let Some(k) = kind(&child) {
                arch::field(class, offset, Self::scalar(k)?);
            } else {
                Self::fields(&child, offset, class)?;
            }
            if record.union {
                break;
            }
        }
        Some(())
    }
}

#[derive(Clone, Copy)]
enum Place {
    // Most types use one or two eightbytes. ARM homogeneous aggregates
    // can use up to four consecutive 32- or 64-bit FP lanes.
    Registers([usize; 4], usize),
    Stack(usize),
}

impl Place {
    #[cfg(target_arch = "aarch64")]
    fn consecutive(first: usize, width: usize) -> Self {
        Self::Registers([first, first + 1, first + 2, first + 3], width)
    }

    // The caller supplies the exact byte span of this argument or return
    // value. Copy only the declared bytes, including for partial final lanes.
    unsafe fn transfer<const TO_ABI: bool>(
        self,
        frame: &mut Registers,
        stack: *mut u8,
        data: *mut u8,
        ty: Layout,
    ) {
        let copy = |slot: *mut u8, data: *mut u8, len| unsafe {
            if TO_ABI {
                ptr::copy_nonoverlapping(data, slot, len);
            } else {
                ptr::copy_nonoverlapping(slot, data, len);
            }
        };
        match self {
            Self::Stack(offset) => copy(unsafe { stack.add(offset) }, data, ty.size),
            Self::Registers(slots, width) => {
                if TO_ABI && ty.size < 4 && ty.size != 0 {
                    // Darwin and SysV x86 require callers to extend narrow ints.
                    let sign = ty.signed && unsafe { *data.add(ty.size - 1) } & 0x80 != 0;
                    frame.slots[slots[0]] = if sign { u32::MAX as u64 } else { 0 };
                }
                for (pos, index) in (0..ty.size).step_by(width).zip(slots) {
                    let slot = ptr::from_mut(&mut frame.slots[index]).cast();
                    copy(slot, unsafe { data.add(pos) }, width.min(ty.size - pos));
                }
            }
        }
    }
}

#[derive(Default)]
struct Cursor {
    gp: usize,
    fp: usize,
    stack: usize,
}

impl Cursor {
    fn spill(&mut self, size: usize, align: usize) -> Place {
        let offset = self.stack.next_multiple_of(align);
        self.stack = offset + size;
        Place::Stack(offset)
    }
}

pub(super) struct Plan {
    result: Layout,
    args: Vec<Layout>,
}

impl Plan {
    pub(super) fn new(ty: &Type) -> Option<Self> {
        Some(Self {
            result: Layout::of(ty)?,
            args: Vec::new(),
        })
    }

    pub(super) fn push(&mut self, ty: &Type) -> bool {
        let Some(layout) = Layout::of(ty) else {
            return false;
        };
        self.args.push(layout);
        true
    }

    pub(super) fn push_scalar(&mut self, kind: u8) -> bool {
        let Some(layout) = Layout::scalar(kind) else {
            return false;
        };
        self.args.push(layout);
        true
    }

    fn valid(&self) -> bool {
        (self.result.size != 0 || self.result.class == arch::scalar(0))
            && self.args.iter().all(|arg| arg.size != 0)
    }

    /// The argument pointers must point to live storage of the sizes
    /// in the plan, and the C declaration must describe the actual function.
    pub(super) unsafe fn call(
        &mut self,
        function: NonNull<c_void>,
        fixed: Option<usize>,
        args: &mut [*mut c_void],
        result: *mut c_void,
    ) -> bool {
        if !self.valid() || args.len() != self.args.len() {
            return false;
        }
        let mut frame = Registers::default();
        let mut cursor = Cursor::default();
        let returned = arch::result(self.result, &mut cursor, &mut frame, result.cast());
        let mut stack = Vec::<u8>::new();
        let mut copies = Vec::new();
        for (i, (&ty, &src)) in self.args.iter().zip(args.iter()).enumerate() {
            let (place, indirect) = arch::argument(ty, &mut cursor, fixed.is_some_and(|n| i >= n));
            stack.resize(cursor.stack, 0);
            if indirect {
                // The reference on Darwin passes the original CData address.
                // Linux passes a private, suitably aligned copy to the callee.
                let mut pointer = if cfg!(target_os = "linux") {
                    let mut copy = vec![0u128; ty.size.div_ceil(size_of::<u128>())];
                    let dst = copy.as_mut_ptr().cast();
                    unsafe { ptr::copy_nonoverlapping(src.cast::<u8>(), dst, ty.size) };
                    copies.push(copy);
                    dst.cast()
                } else {
                    src
                };
                unsafe {
                    place.transfer::<true>(
                        &mut frame,
                        stack.as_mut_ptr(),
                        ptr::from_mut(&mut pointer).cast(),
                        Layout::scalar(15).unwrap(),
                    )
                };
            } else {
                unsafe { place.transfer::<true>(&mut frame, stack.as_mut_ptr(), src.cast(), ty) };
            }
        }
        frame.fp_count = cursor.fp;
        stack.resize(cursor.stack.next_multiple_of(16), 0);
        // Both entry points preserve the C callee-saved set. They copy the
        // stack area in 16-byte units before loading argument registers.
        unsafe { arch::call(function.as_ptr(), &mut frame, stack.as_ptr(), stack.len()) };
        if let Some(place) = returned {
            unsafe {
                place.transfer::<false>(&mut frame, ptr::null_mut(), result.cast(), self.result)
            };
        }
        true
    }
}

// A thunk carries its index in the callback vector and an identity shared
// only with its owner. Two live VMs can use the same index on one thread.
// Reuse code after request shutdown without retaining a VM or a PHP callable.
struct Thunk {
    id: usize,
    code: NonNull<c_void>,
}

thread_local! {
    static ENTRIES: RefCell<Vec<Vec<Rc<Thunk>>>> = const { RefCell::new(Vec::new()) };
}

pub(super) struct Closure(Rc<Thunk>);

impl Closure {
    pub(super) unsafe fn new(data: *mut Callback, index: usize) -> Result<Self, &'static str> {
        if !unsafe { &(*data).plan }.valid() {
            return Err("Cannot prepare callback CIF");
        }
        Self::acquire(index).ok_or("Cannot allocate callback")
    }

    fn acquire(index: usize) -> Option<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let index = u32::try_from(index).ok()?;
        ENTRIES.with(|entries| {
            let mut entries = entries.borrow_mut();
            if entries.len() == index as usize {
                entries.push(Vec::new());
            }
            let pool = entries.get_mut(index as usize)?;
            if let Some(entry) = pool.iter().find(|item| Rc::strong_count(item) == 1) {
                return Some(Self(entry.clone()));
            }
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let id = ((serial as usize) << 32) | index as usize;
            let entry = Rc::new(Thunk {
                id,
                code: arch::thunk(id)?,
            });
            pool.push(entry.clone());
            Some(Self(entry))
        })
    }

    pub(super) fn code(&self) -> NonNull<c_void> {
        self.0.code
    }
}

// Called by the assembly entry after it saves the incoming registers. The
// stack pointer addresses the first overflow argument in the C caller.
// As with all native pointers, callers must respect the request lifetime.
unsafe extern "C" fn dispatch(id: usize, frame: &mut Registers, stack: *mut u8) {
    let index = id as u32 as usize;
    let callback = ffi_vm().and_then(|vm| unsafe { &mut *vm }.ext.ffi_mut().callbacks.get(index));
    let Some(callback) =
        callback.filter(|cb| cb.entry.as_ref().is_some_and(|entry| entry.0.id == id))
    else {
        // There is no signature with which to interpret the incoming pointers.
        frame.slots.fill(0);
        return;
    };
    let callback = callback.as_ref();
    let data = ptr::from_ref(callback).cast_mut().cast();
    let plan = &callback.plan;
    let mut cursor = Cursor::default();
    let ty = plan.result;
    let returned = arch::result(ty, &mut cursor, frame, ptr::null_mut());
    let mut args = Vec::with_capacity(plan.args.len());
    let mut storage = Vec::with_capacity(plan.args.len());
    for &arg in &plan.args {
        let (place, indirect) = arch::argument(arg, &mut cursor, false);
        let source = if indirect {
            let mut pointer: *mut c_void = ptr::null_mut();
            unsafe {
                place.transfer::<false>(
                    frame,
                    stack,
                    ptr::from_mut(&mut pointer).cast(),
                    Layout::scalar(15).unwrap(),
                )
            };
            pointer
        } else {
            let mut bytes = vec![0u8; arg.size];
            unsafe { place.transfer::<false>(frame, stack, bytes.as_mut_ptr(), arg) };
            let pointer = bytes.as_mut_ptr().cast();
            storage.push(bytes);
            pointer
        };
        args.push(source);
    }
    let mut bytes = [0u8; 32];
    let result = if returned.is_some() {
        bytes.as_mut_ptr()
    } else {
        frame.indirect
    };
    // No borrow of the VM or callback vector crosses the PHP invocation.
    unsafe { callback_trampoline(data, result.cast(), args.as_mut_ptr()) };
    if let Some(place) = returned {
        unsafe { place.transfer::<true>(frame, ptr::null_mut(), result, ty) };
    }
}

#[cfg(test)]
mod tests {
    use super::super::declarations;
    use super::*;

    #[test]
    fn callback_slots_are_exclusive_while_live_and_reusable_after_drop() {
        let first = Closure::acquire(0).unwrap();
        let second = Closure::acquire(0).unwrap();
        let code = first.code();
        assert_ne!(code, second.code());
        drop(first);
        assert_eq!(Closure::acquire(0).unwrap().code(), code);
    }

    #[test]
    fn nested_mixed_record_round_trip() {
        #[repr(C)]
        struct Tagged {
            value: f32,
            tag: i32,
        }
        #[repr(C)]
        struct Nested {
            first: f32,
            second: Tagged,
        }
        extern "C" fn change(mut arg: Nested, delta: i8) -> Nested {
            arg.first *= 2.0;
            arg.second.value -= 0.25;
            arg.second.tag += i32::from(delta);
            arg
        }
        let ty = declarations::parse_type(
            "struct { float first; struct { float value; int tag; } second; }",
            Default::default(),
        )
        .unwrap();
        let mut plan = Plan::new(&ty).unwrap();
        assert!(plan.push(&ty));
        assert!(plan.push_scalar(5));
        let mut input = Nested {
            first: 2.5,
            second: Tagged {
                value: 4.0,
                tag: 10,
            },
        };
        let mut delta = -23i8;
        let mut args = [
            ptr::from_mut(&mut input).cast(),
            ptr::from_mut(&mut delta).cast(),
        ];
        let mut result = std::mem::MaybeUninit::<Nested>::uninit();
        let function = NonNull::new(change as *mut c_void).unwrap();
        // SAFETY: the declaration above describes the repr(C) arguments and result.
        let result = unsafe {
            assert!(plan.call(function, None, &mut args, result.as_mut_ptr().cast()));
            result.assume_init()
        };
        assert_eq!(result.first, 5.0);
        assert_eq!(result.second.value, 3.75);
        assert_eq!(result.second.tag, -13);
    }
}
