//! Runtime-verified ABI layout constants and C-ABI bridge helpers for the JIT.
//!
//! Instead of hardcoding rustc's enum discriminant numbering for `Zval` or
//! `ArraySlot<Zval>`, `ZvalAbi::get()` probes real instances once at process
//! startup and verifies every tag byte and payload offset.

use std::sync::LazyLock;

use crate::array::{ArrayHandle, Key, ZArray};
use crate::array_storage::ArraySlot;
use crate::class::ClassId;
use crate::kernel::string::PhpStringHeader;
use crate::object::{ZObj, ZObject, oflags};
use crate::opcode::{Op, OpArray, Operand, PropertyWrite};
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

/// Runtime-verified 16-byte layout of `Zval`, `ArraySlot<Zval>`, and `ZObject`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZvalAbi {
    pub(crate) tag_undef: u8,
    pub(crate) tag_null: u8,
    pub(crate) tag_bool: u8,
    pub(crate) tag_long: u8,
    pub(crate) tag_double: u8,
    pub(crate) tag_arr: u8,
    pub(crate) tag_obj: u8,
    pub(crate) tag_ref: u8,
    /// All tags `< str_tag_limit` are `Zval::Str` (`0..=15`).
    pub(crate) str_tag_limit: u8,
    /// Bitmask over `0..32` where bit `t` is 1 iff tag `t` is a non-owning scalar
    /// (`Undef | Null | Bool | Long | Double`).
    pub(crate) scalar_tag_mask: u32,
    pub(crate) raw_undef: [u64; 2],
    pub(crate) raw_null: [u64; 2],
    pub(crate) raw_bool_false: [u64; 2],
    pub(crate) raw_bool_true: [u64; 2],
    pub(crate) raw_long_tag_word: u64,
    pub(crate) raw_double_tag_word: u64,
    /// Byte offset of the boolean payload (`0` or `1`) inside `Zval::Bool(bool)`.
    pub(crate) bool_byte_offset: u32,

    // `ArraySlot<Zval>` layout (16 bytes; Repr::Inline(Zval) shares niche space).
    pub(crate) slot_size_16: bool,
    pub(crate) slot_tag_long: u8,
    pub(crate) slot_tag_double: u8,
    pub(crate) slot_tag_bool: u8,
    pub(crate) slot_tag_null: u8,
    pub(crate) slot_tag_obj: u8,
    pub(crate) slot_scalar_tag_mask: u32,
    pub(crate) slot_raw_long_tag_word: u64,
    pub(crate) slot_raw_double_tag_word: u64,
    pub(crate) slot_raw_bool_false: [u64; 2],
    pub(crate) slot_raw_bool_true: [u64; 2],
    pub(crate) slot_raw_null: [u64; 2],
    pub(crate) slot_bool_byte_offset: u32,
    pub(crate) slot_tag_hole: u8,
    pub(crate) slot_inline_matches_zval: bool,
    /// `ArraySlot<Key>` inside 32-byte `Bucket`: `Key::Str(s)` matches `Zval::Str(s)`
    /// bit-for-bit, `Key::Int(i)` has tag `key_tag_int` and payload `i` at offset 8,
    /// and `bucket_key_minus_val` is `+16` or `-16`.
    pub(crate) slot_key_matches_zval: bool,
    pub(crate) key_tag_int: u8,
    pub(crate) bucket_key_minus_val: isize,
    // `ZObject` direct-access layout for zero-C-call OOP & PIC dispatch!
    pub(crate) zobj_fast_layout: bool,
    /// Byte delta from `Zval::Obj` raw payload (`*const RcInner<ZObject>`) to `*const ZObject`.
    pub(crate) zobj_rc_delta: u32,
    pub(crate) zobj_ce_off: u32,
    pub(crate) zobj_flags_off: u32,
    /// Byte offset from the raw `Rc<ClassEntry>` pointer to `ClassEntryData::id: u32`.
    pub(crate) ce_rc_id_off: u32,
    /// Byte offset from the raw `Rc<ClassEntry>` pointer to `ClassEntryData::flags: u32`.
    pub(crate) ce_rc_flags_off: u32,
    /// Byte offset inside `ZObject` of `props` RefCell borrow flag (`isize`, 0 = unborrowed).
    pub(crate) zobj_props_borrow_off: u32,
    /// Byte offset inside `ZObject` of `ObjectProps` discriminant (`0=Empty, 1=One, 2=Two, 3=Heap`).
    pub(crate) zobj_props_tag_off: u32,
    /// Byte offset inside `ZObject` of `ObjectProps::One`/`Two` inline `Zval` base.
    pub(crate) zobj_props_inline_off: u32,
    /// Byte offset inside `ZObject` of `ObjectProps::Heap` data pointer (`*mut Zval`).
    pub(crate) zobj_props_ptr_off: u32,
    /// Byte offset inside `ZObject` of `ObjectProps::Heap` len (`usize`).
    pub(crate) zobj_props_len_off: u32,
    /// Byte offset inside `ZObject` of `slot_flags_inline: Cell<u32>`.
    pub(crate) zobj_slot_flags_off: u32,
    /// Byte offset inside `ZObject` of `gc_idx: Cell<u32>`.
    pub(crate) zobj_gc_idx_off: u32,
    /// Runtime-verified: `*(w1 as *const usize)` is the `usize` strong refcount
    /// for `Zval::Str`, `Zval::Arr`, and `Zval::Obj`.
    pub(crate) fast_rc_at_zero: bool,
}

static ZVAL_ABI: LazyLock<ZvalAbi> = LazyLock::new(ZvalAbi::detect);

// The supported JIT layouts use the first byte for the tag or string
// flags. Other bytes may be padding, even in two equal scalar values.
fn tag_byte<T>(value: &T) -> u8 {
    assert_eq!(std::mem::size_of::<T>(), 16);
    unsafe { std::ptr::from_ref(value).cast::<u8>().read() }
}

fn payload_offset<T, U>(value: &T, payload: &U) -> usize {
    std::ptr::from_ref(payload).addr() - std::ptr::from_ref(value).addr()
}

fn owner_ptr(value: &Zval) -> *const usize {
    match value {
        Zval::Str(s) => assert_eq!(payload_offset(value, s), 0),
        Zval::Arr(a) => assert_eq!(payload_offset(value, a), 8),
        Zval::Obj(o) => assert_eq!(payload_offset(value, o), 8),
        _ => unreachable!(),
    }
    // The string header pointer is at offset 8 within StringHandle.
    // Array and object handles contain the owning pointer directly.
    unsafe {
        std::ptr::from_ref(value)
            .cast::<u8>()
            .add(8)
            .cast::<*const usize>()
            .read()
    }
}

impl ZvalAbi {
    #[inline(always)]
    pub(crate) fn get() -> &'static Self {
        &ZVAL_ABI
    }

    fn detect() -> Self {
        let _pause = crate::mem::pause();
        const MAGIC_I64: i64 = 0x1122_3344_5566_7788;
        const MAGIC_F64: f64 = 123456.789;

        let undef = Zval::Undef;
        let null = Zval::Null;
        let bfalse = Zval::Bool(false);
        let btrue = Zval::Bool(true);
        let long = Zval::Long(MAGIC_I64);
        let double = Zval::Double(MAGIC_F64);
        let s = Zval::Str(ZStr::interned_empty());
        let arr = Zval::Arr(ArrayHandle::new(ZArray::new()));
        let r = Zval::Ref(ZRef::new(Zval::Null));

        assert!(matches!(&long, Zval::Long(v) if payload_offset(&long, v) == 8));
        assert!(matches!(&double, Zval::Double(v) if payload_offset(&double, v) == 8));
        assert!(tag_byte(&s) < 16, "Zval::Str tag must be in 0..16");

        let tag_undef = tag_byte(&undef);
        let tag_null = tag_byte(&null);
        let tag_bool = tag_byte(&bfalse);
        assert_eq!(tag_byte(&btrue), tag_bool, "Zval::Bool tag consistency");
        let Zval::Bool(payload) = &btrue else {
            unreachable!()
        };
        let bool_byte_offset = payload_offset(&btrue, payload);
        assert!((1..16).contains(&bool_byte_offset));
        let tag_long = tag_byte(&long);
        let tag_double = tag_byte(&double);
        let tag_arr = tag_byte(&arr);
        let tag_ref = tag_byte(&r);

        // Emit only the initialized fields. Zero padding keeps immediate
        // materialization independent of the stack contents during detection.
        let raw_null = [u64::from(tag_null), 0];
        let raw_bool_false = [u64::from(tag_bool), 0];
        let mut raw_bool_true = raw_bool_false;
        raw_bool_true[bool_byte_offset / 8] |= 1 << (8 * (bool_byte_offset % 8));

        // Probe Zval::Obj + ZObject direct offsets (both Inline and Heap ObjectProps).
        let (
            tag_obj,
            zobj_fast_layout,
            zobj_rc_delta,
            zobj_ce_off,
            zobj_flags_off,
            ce_rc_id_off,
            ce_rc_flags_off,
            zobj_props_borrow_off,
            zobj_props_tag_off,
            zobj_props_inline_off,
            zobj_props_ptr_off,
            zobj_props_len_off,
        ) = {
            const PROBE_CE_ID: u32 = 0x5A3C_7E91;
            const PROBE_CE_FLAGS: u32 = 0x2468_1357;
            let mut dummy_data = crate::class::ClassEntry::placeholder(PROBE_CE_ID, ZStr::empty());
            dummy_data.flags = PROBE_CE_FLAGS;
            let dummy_ce = crate::class::ClassEntry::shared(dummy_data);
            let obj_heap = ZObj::new_unregistered_for_probe(
                dummy_ce.clone(),
                vec![
                    Zval::Long(0x0102_0304),
                    Zval::Long(0x0506_0708),
                    Zval::Long(0x090A_0B0C),
                ],
            );
            let obj_one =
                ZObj::new_unregistered_for_probe(dummy_ce.clone(), vec![Zval::Long(0x2233_4455)]);
            let obj_two = ZObj::new_unregistered_for_probe(
                dummy_ce,
                vec![Zval::Long(0x1122_3344), Zval::Long(0x5566_7788)],
            );
            let obj_ptr = obj_heap.as_ptr() as *const u8;
            let one_ptr = obj_one.as_ptr() as *const u8;
            let two_ptr = obj_two.as_ptr() as *const u8;
            let obj_val = Zval::Obj(obj_heap.clone());
            let tag_obj = tag_byte(&obj_val);
            let rc_delta = (obj_ptr as usize).checked_sub(owner_ptr(&obj_val).addr());
            let ce_off = std::mem::offset_of!(ZObject, ce) as u32;
            let flags_off = std::mem::offset_of!(ZObject, flags) as u32;
            let props_off = std::mem::offset_of!(ZObject, props) as u32;

            // Find `PROBE_CE_ID` inside the `Rc<ClassEntry>` allocation.
            let ce_raw = unsafe { *(obj_ptr.add(ce_off as usize) as *const *const u8) };
            let ce_scan_len = std::mem::size_of::<crate::class::ClassEntry>() + 32;
            let ce_id_off = (0..ce_scan_len)
                .step_by(4)
                .find(|&off| unsafe { *(ce_raw.add(off) as *const u32) == PROBE_CE_ID })
                .map(|o| o as u32);
            let ce_flags_off = (0..ce_scan_len)
                .step_by(4)
                .find(|&off| unsafe { *(ce_raw.add(off) as *const u32) == PROBE_CE_FLAGS })
                .map(|o| o as u32);

            let props_size = std::mem::size_of::<std::cell::RefCell<crate::object::ObjectProps>>();
            let (expected_ptr, expected_len) = {
                let p = obj_heap.props.borrow();
                (p.as_ptr() as usize, p.len())
            };
            let mut ptr_off = None;
            let mut len_off = None;
            let mut borrow_off = None;
            for off in (0..props_size).step_by(8) {
                let w = unsafe { *(obj_ptr.add(props_off as usize + off) as *const usize) };
                if w == expected_ptr && ptr_off.is_none() {
                    ptr_off = Some(props_off + off as u32);
                } else if w == expected_len && len_off.is_none() {
                    len_off = Some(props_off + off as u32);
                }
            }
            {
                let _guard = obj_heap.props.borrow();
                for off in (0..props_size).step_by(8) {
                    let w = unsafe { *(obj_ptr.add(props_off as usize + off) as *const isize) };
                    if w == 1 && borrow_off.is_none() {
                        borrow_off = Some(props_off + off as u32);
                    }
                }
            }
            let borrow_verified = borrow_off
                .is_some_and(|off| unsafe { *(obj_ptr.add(off as usize) as *const isize) == 0 });

            // Probe `ObjectProps` discriminant (`1` on One, `2` on Two, `3` on Heap)
            // and verify One and Two share the exact same inline Zval base offset!
            let one_base = obj_one.props.borrow().as_ptr() as usize;
            let two_base = obj_two.props.borrow().as_ptr() as usize;
            let one_off = one_base.checked_sub(one_ptr as usize);
            let two_off = two_base.checked_sub(two_ptr as usize);
            let inline_off = one_off
                .filter(|&o| Some(o) == two_off && o < std::mem::size_of::<ZObject>())
                .map(|o| o as u32);
            let tag_off = (0..props_size)
                .find(|&off| {
                    let b_one = unsafe { *one_ptr.add(props_off as usize + off) };
                    let b_two = unsafe { *two_ptr.add(props_off as usize + off) };
                    let b_heap = unsafe { *obj_ptr.add(props_off as usize + off) };
                    let abs = props_off + off as u32;
                    b_one == 1
                        && b_two == 2
                        && b_heap == 3
                        && borrow_off.is_none_or(|bo| abs < bo || abs >= bo + 8)
                })
                .map(|o| props_off + o as u32);
            let inline_verified = inline_off.is_some_and(|io| unsafe {
                *(one_ptr.add(io as usize + 8) as *const i64) == 0x2233_4455
                    && *(two_ptr.add(io as usize + 8) as *const i64) == 0x1122_3344
                    && *(two_ptr.add(io as usize + 24) as *const i64) == 0x5566_7788
            });

            drop(obj_val);
            drop(obj_one);
            drop(obj_two);
            drop(obj_heap);

            if let (
                Some(rd),
                Some(cid),
                Some(cfl),
                Some(po),
                Some(lo),
                Some(bo),
                Some(to),
                Some(io),
            ) = (
                rc_delta,
                ce_id_off,
                ce_flags_off,
                ptr_off,
                len_off,
                borrow_off,
                tag_off,
                inline_off,
            ) && borrow_verified
                && inline_verified
                && rd <= 64
            {
                (
                    tag_obj, true, rd as u32, ce_off, flags_off, cid, cfl, bo, to, io, po, lo,
                )
            } else {
                (tag_obj, false, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
            }
        };

        for t in [
            tag_undef, tag_null, tag_bool, tag_long, tag_double, tag_arr, tag_obj, tag_ref,
        ] {
            assert!((16..32).contains(&t), "Zval tag {t} out of expected 16..32");
        }

        let scalar_tag_mask = (1u32 << tag_undef)
            | (1u32 << tag_null)
            | (1u32 << tag_bool)
            | (1u32 << tag_long)
            | (1u32 << tag_double);

        // Inline contains a real Zval. If it starts at the slot address,
        // all variants share the offsets and tags probed above.
        let slot_size_16 = std::mem::size_of::<ArraySlot<Zval>>() == 16;
        let (slot_tag_hole, slot_inline_matches_zval) = if slot_size_16 {
            let inline = ArraySlot::new(Zval::Long(MAGIC_I64));
            let hole_tag = tag_byte(&ArraySlot::<Zval>::hole());
            let mut promoted = ArraySlot::new(Zval::Null);
            drop(promoted.read());
            let read_tag = tag_byte(&promoted);
            let plain_mask = scalar_tag_mask | 0xffff | (1 << tag_arr) | (1 << tag_obj);
            let outside = |tag: u8| tag >= 32 || plain_mask & (1 << tag) == 0;
            let valid = std::ptr::eq(std::ptr::from_ref(&inline).cast::<Zval>(), &*inline)
                && outside(hole_tag)
                && outside(read_tag)
                && read_tag != hole_tag;
            (hole_tag, valid)
        } else {
            (0, false)
        };

        // Ensure PhpStringHeader::len offset is 16 as expected by JIT strlen.
        assert_eq!(std::mem::offset_of!(PhpStringHeader, len), 16);
        // Runtime-verify that `*(w1 as *const usize)` is the `usize` refcount
        // for `Zval::Str`, `Zval::Arr`, and `Zval::Obj`.
        let fast_rc_at_zero = {
            let s1 = Zval::Str(ZStr::from_slice(b"jit_rc_probe"));
            let p_s = owner_ptr(&s1);
            let s_ok = unsafe { *p_s == 1 } && {
                let s2 = s1.clone();
                let ok2 = unsafe { *p_s == 2 };
                drop(s2);
                ok2 && unsafe { *p_s == 1 }
            };
            drop(s1);

            let a1 = Zval::Arr(ArrayHandle::new(ZArray::new()));
            let p_a = owner_ptr(&a1);
            let a_ok = unsafe { *p_a == 1 } && {
                let a2 = a1.clone();
                let ok2 = unsafe { *p_a == 2 };
                drop(a2);
                ok2 && unsafe { *p_a == 1 }
            };
            drop(a1);

            let probe_ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
                0x5A3C_7E92,
                ZStr::empty(),
            ));
            let o1 = Zval::Obj(ZObj::new_unregistered_for_probe(probe_ce, vec![]));
            let p_o = owner_ptr(&o1);
            let o_ok = unsafe { *p_o == 1 } && {
                let o2 = o1.clone();
                let ok2 = unsafe { *p_o == 2 };
                drop(o2);
                ok2 && unsafe { *p_o == 1 }
            };
            drop(o1);

            s_ok && a_ok && o_ok
        };
        let zobj_slot_flags_off = std::mem::offset_of!(ZObject, slot_flags_inline) as u32;
        let zobj_gc_idx_off = std::mem::offset_of!(ZObject, gc_idx) as u32;

        // Probe `ArraySlot<Key>` inside 32-byte `Bucket` for zero-C-call keyed Hash `FeFetchR`.
        let (slot_key_matches_zval, key_tag_int, bucket_key_minus_val) =
            if std::mem::size_of::<crate::array::Bucket>() == 32
                && std::mem::size_of::<ArraySlot<Key>>() == 16
            {
                let key_off = std::mem::offset_of!(crate::array::Bucket, key) as isize;
                let val_off = std::mem::offset_of!(crate::array::Bucket, val) as isize;
                let delta = key_off - val_off;
                let ki = ArraySlot::new(Key::Int(MAGIC_I64));
                let ks = ArraySlot::new(Key::Str(ZStr::from("jit_key_probe")));
                let int_tag = tag_byte(&ki);
                let mut promoted = ArraySlot::new(Key::Int(0));
                drop(promoted.read());
                let read_tag = tag_byte(&promoted);
                let ok = (delta == 16 || delta == -16)
                    && read_tag >= 16
                    && read_tag != int_tag
                    && int_tag >= 16
                    && matches!(&*ki, Key::Int(v) if payload_offset(&ki, v) == 8)
                    && matches!(&*ks, Key::Str(v) if payload_offset(&ks, v) == 0);
                (ok, int_tag, delta)
            } else {
                (false, 0, 0)
            };

        Self {
            tag_undef,
            tag_null,
            tag_bool,
            tag_long,
            tag_double,
            tag_arr,
            tag_obj,
            tag_ref,
            str_tag_limit: 16,
            scalar_tag_mask,
            raw_undef: [u64::from(tag_undef), 0],
            raw_null,
            raw_bool_false,
            raw_bool_true,
            raw_long_tag_word: u64::from(tag_long),
            raw_double_tag_word: u64::from(tag_double),
            bool_byte_offset: bool_byte_offset as u32,
            slot_size_16: slot_inline_matches_zval,
            slot_tag_long: tag_long,
            slot_tag_double: tag_double,
            slot_tag_bool: tag_bool,
            slot_tag_null: tag_null,
            slot_tag_obj: tag_obj,
            slot_scalar_tag_mask: scalar_tag_mask & !(1 << tag_undef),
            slot_raw_long_tag_word: u64::from(tag_long),
            slot_raw_double_tag_word: u64::from(tag_double),
            slot_raw_bool_false: raw_bool_false,
            slot_raw_bool_true: raw_bool_true,
            slot_raw_null: raw_null,
            slot_bool_byte_offset: bool_byte_offset as u32,
            slot_tag_hole,
            slot_inline_matches_zval,
            slot_key_matches_zval,
            key_tag_int,
            bucket_key_minus_val,
            zobj_fast_layout,
            zobj_rc_delta,
            zobj_ce_off,
            zobj_flags_off,
            ce_rc_id_off,
            ce_rc_flags_off,
            zobj_props_borrow_off,
            zobj_props_tag_off,
            zobj_props_inline_off,
            zobj_props_ptr_off,
            zobj_props_len_off,
            zobj_slot_flags_off,
            zobj_gc_idx_off,
            fast_rc_at_zero,
        }
    }
}

/// Result returned from a JIT-compiled OSR loop to `Vm::run_ops`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopExit {
    /// Bytecode IP where `Vm::run_ops` should resume execution.
    pub(crate) next_ip: usize,
    /// Remaining timeout countdown after the loop ran.
    pub(crate) timeout_remaining: u64,
}

/// View of a packed `ZArray` buffer returned to JIT loop pre-headers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct PackedView {
    pub(crate) ptr: *mut ArraySlot<Zval>,
    pub(crate) len: usize,
}

impl PackedView {
    const MISS: Self = Self {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
}

/// Bind a read-only row at the start of an iteration. The caller bounds
/// checks the source in a pinned packed view and supplies a distinct CV.
/// A miss leaves the old CV intact. On success the frame owns the row, so
/// every subsequent side exit already sees the correct array and COW count.
pub(crate) unsafe extern "C" fn jit_bind_packed_row(
    source: *const ArraySlot<Zval>,
    dst: *mut Zval,
) -> PackedView {
    let Zval::Arr(row) = (unsafe { &**source }) else {
        return PackedView::MISS;
    };
    let Some((ptr, len)) = row.jit_packed_slice_ptr() else {
        return PackedView::MISS;
    };
    if !bind_row(unsafe { &mut *dst }, row) {
        return PackedView::MISS;
    }
    PackedView { ptr, len }
}

/// Return the value in a separate word so every i64, including zero, is valid.
#[repr(C)]
pub(crate) struct RowColumn {
    hit: usize,
    value: i64,
}

#[inline]
pub(crate) fn integer_column(row: &ZArray, key: &Zval) -> Option<i64> {
    crate::vm::execute::query_plain_dimension(row, key, |v| match v {
        Zval::Long(n) => Some(*n),
        _ => None,
    })??
}

/// The caller bounds checks the outer packed view and supplies distinct
/// destination and key slots. Resolve the current key before committing the
/// assignment. A miss can therefore restart at the loop header.
pub(crate) unsafe extern "C" fn jit_bind_row_column(
    source: *const ArraySlot<Zval>,
    dst: *mut Zval,
    key: *const Zval,
) -> RowColumn {
    const MISS: RowColumn = RowColumn { hit: 0, value: 0 };
    let Zval::Arr(row) = (unsafe { &**source }) else {
        return MISS;
    };
    let Some(value) = integer_column(row, unsafe { &*key }) else {
        return MISS;
    };
    if !bind_row(unsafe { &mut *dst }, row) {
        return MISS;
    }
    RowColumn { hit: 1, value }
}

#[inline]
fn bind_row(dst: &mut Zval, row: &ArrayHandle) -> bool {
    // A cached loop may enter on the first iteration of a fresh frame.
    // Never release a last owner or write through a reference here.
    match dst {
        Zval::Arr(old) if ArrayHandle::strong_count(old) > 1 => {
            if !ArrayHandle::ptr_eq(old, row) {
                *old = row.clone();
            }
        }
        slot @ (Zval::Undef | Zval::Null | Zval::Long(_) | Zval::Bool(_) | Zval::Double(_)) => {
            *slot = Zval::Arr(row.clone());
        }
        _ => return false,
    }
    true
}

/// Resolve a loop-invariant array (or reference to array) for packed READS.
/// Returns `ptr == null` if the value is not a packed inline `ZArray`.
pub(crate) unsafe extern "C" fn jit_packed_read_view(slot: *const Zval) -> PackedView {
    let val = unsafe { &*slot };
    let view = match val {
        Zval::Arr(arr) => arr.jit_packed_slice_ptr(),
        Zval::Ref(r) => {
            if let Ok(inner) = r.0.val.try_borrow()
                && let Zval::Arr(arr) = &*inner
            {
                arr.jit_packed_slice_ptr()
            } else {
                None
            }
        }
        _ => None,
    };
    match view {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView::MISS,
    }
}

/// Resolve a loop-invariant array (or reference to array) for packed SCALAR WRITES.
/// Requires exclusive ownership (`strong == 1 && weak == 0`) so COW is preserved.
pub(crate) unsafe extern "C" fn jit_packed_write_view(slot: *mut Zval) -> PackedView {
    let val = unsafe { &mut *slot };
    let view = match val {
        Zval::Arr(arr) => ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr()),
        Zval::Ref(r) => {
            if let Ok(mut inner) = r.0.val.try_borrow_mut()
                && let Zval::Arr(arr) = &mut *inner
            {
                ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr())
            } else {
                None
            }
        }
        _ => None,
    };
    match view {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView::MISS,
    }
}

/// Read `count($arr)` for a plain `Zval::Arr` (or `Zval::Ref` to `Zval::Arr`).
/// Returns `-1` on miss (e.g., Countable object or non-array).
pub(crate) unsafe extern "C" fn jit_array_count(slot: *const Zval) -> i64 {
    let val = unsafe { &*slot };
    match val {
        Zval::Arr(arr) => arr.len() as i64,
        Zval::Ref(r) => {
            if let Ok(inner) = r.0.val.try_borrow()
                && let Zval::Arr(arr) = &*inner
            {
                arr.len() as i64
            } else {
                -1
            }
        }
        _ => -1,
    }
}

/// Resolve a loop-invariant declared property slot `*mut Zval` for reading or writing.
///
/// `write_mask`: `0` for read-only; non-zero requires `accepted.mask & write_mask != 0`
/// and `slot_flags[slot] == 0`.
pub(crate) unsafe extern "C" fn jit_resolve_declared_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
    write_mask: u32,
) -> *mut Zval {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let op = &oa.ops[op_ip];
    let scope_id = frame.scope.as_ref().map(|s| s.id);
    let obj = match op.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return std::ptr::null_mut();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 {
        return std::ptr::null_mut();
    }
    let ce_id = obj.ce().id;
    let slot = if write_mask == 0 {
        if op.ext == 0 {
            return std::ptr::null_mut();
        }
        let Some(slot) = oa.property_cache.get(op.ext, ce_id, scope_id) else {
            return std::ptr::null_mut();
        };
        slot
    } else {
        let site = op.jmp & !crate::opcode::INTEGER_PROPERTY_UPDATE;
        if site == 0 {
            return std::ptr::null_mut();
        }
        let Some((slot, accepted)) = oa.property_cache.get_write(site, ce_id, scope_id) else {
            return std::ptr::null_mut();
        };
        if accepted.mask & write_mask == 0 {
            return std::ptr::null_mut();
        }
        if obj.slot_flag(slot) != 0 {
            return std::ptr::null_mut();
        }
        slot
    };
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if slot >= props.len() {
        return std::ptr::null_mut();
    }
    unsafe { props.as_mut_ptr().add(slot) }
}

/// Resolve a loop-invariant dynamic property bucket `*mut ArraySlot<Zval>` for scalar writes.
pub(crate) unsafe extern "C" fn jit_resolve_dynamic_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
) -> *mut ArraySlot<Zval> {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let op = &oa.ops[op_ip];
    let obj = match op.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return std::ptr::null_mut();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 {
        return std::ptr::null_mut();
    }
    let Operand::Const(ci) = op.op2 else {
        return std::ptr::null_mut();
    };
    let Zval::Str(name) = &oa.literals[ci as usize] else {
        return std::ptr::null_mut();
    };
    let ce = obj.ce();
    if !ce.plain_dynamic_properties
        || name.first() == Some(&0)
        || (!ce.props.is_empty() && ce.props.contains_key(name))
    {
        return std::ptr::null_mut();
    }
    let Ok(mut dyn_props) = obj.dyn_props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    let Some(table) = dyn_props.as_mut() else {
        return std::ptr::null_mut();
    };
    table
        .jit_string_bucket_ptr(name)
        .unwrap_or(std::ptr::null_mut())
}

/// Resolve a loop-invariant declared property holding a packed array (`$obj->items[k] = v`).
pub(crate) unsafe extern "C" fn jit_resolve_prop_packed_write(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    begin_ip: usize,
) -> PackedView {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let frame = &vm.frames[fi];
    let begin = &oa.ops[begin_ip];
    let prop_op = &oa.ops[begin_ip + 1];
    let scope_id = frame.scope.as_ref().map(|s| s.id);
    let obj = match begin.op1 {
        Operand::Unused => frame.this.as_ref(),
        Operand::Cv(cv) => match frame.slots.get(cv as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        },
        _ => None,
    };
    let Some(obj) = obj else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.flags() & BLOCKED != 0 || prop_op.jmp == 0 {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let Some(slot) = oa.property_cache.get(prop_op.jmp, obj.ce().id, scope_id) else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    if obj.slot_flag(slot) != 0 {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    let Some(Zval::Arr(arr)) = props.get_mut(slot) else {
        return PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    };
    match ArrayHandle::get_mut(arr).and_then(|a| a.jit_packed_slice_ptr()) {
        Some((ptr, len)) => PackedView { ptr, len },
        None => PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        },
    }
}

/// Resolve a loop-invariant static property cell `*mut Zval` for scalar writes (`C::$v = $i`).
pub(crate) unsafe extern "C" fn jit_resolve_static_prop(
    vm: *const Vm<'_>,
    fi: usize,
    oa: *const OpArray,
    op_ip: usize,
    write_mask: u32,
) -> *mut Zval {
    let vm = unsafe { &*vm };
    let oa = unsafe { &*oa };
    let op = &oa.ops[op_ip];
    let Operand::Const(ci) = op.op1 else {
        return std::ptr::null_mut();
    };
    let Operand::Const(pi) = op.op2 else {
        return std::ptr::null_mut();
    };
    let (Zval::Str(cname), Zval::Str(pname)) =
        (&oa.literals[ci as usize], &oa.literals[pi as usize])
    else {
        return std::ptr::null_mut();
    };
    let cname = cname
        .as_bytes()
        .strip_prefix(b"\\")
        .unwrap_or(cname.as_bytes());
    let lc = cname.to_ascii_lowercase();
    if vm.linking.contains_key(lc.as_slice()) {
        return std::ptr::null_mut();
    }
    let Some(ce) = vm.classes.get(lc.as_slice()) else {
        return std::ptr::null_mut();
    };
    if !ce.statics_ready.get() {
        return std::ptr::null_mut();
    }
    let scope = vm.frames[fi].scope.as_deref();
    let Some(info) = ce.props.get(pname) else {
        return std::ptr::null_mut();
    };
    if !info.is_static() || info.is_readonly() || info.has_hooks() {
        return std::ptr::null_mut();
    }
    // Check visibility.
    let visible = if info.flags & crate::func::acc::PUBLIC != 0 {
        true
    } else if info.flags & crate::func::acc::PRIVATE != 0 {
        scope.is_some_and(|s| s.id == info.ce)
    } else {
        scope.is_some_and(|s| s.id == ce.id || s.id == info.ce)
    };
    if !visible {
        return std::ptr::null_mut();
    }
    if write_mask != 0
        && let Some(ty) = &info.ty
        && ty.mask & write_mask == 0
    {
        return std::ptr::null_mut();
    }
    let Some(cell) = ce.statics.get(info.slot as usize) else {
        return std::ptr::null_mut();
    };
    let Ok(mut val) = cell.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if matches!(&*val, Zval::Ref(_)) {
        return std::ptr::null_mut();
    }
    &mut *val as *mut Zval
}

/// Check that a resolved function cache slot still points to `expected_func`.
pub(crate) unsafe extern "C" fn jit_verify_fn_cache(
    oa: *const OpArray,
    call_ip: usize,
    expected_func: *const crate::func::Func,
) -> usize {
    let oa = unsafe { &*oa };
    let Ok(cache) = oa.fn_cache.try_borrow() else {
        return 0;
    };
    let Some(Some(weak)) = cache.get(call_ip) else {
        return 0;
    };
    let Some(func) = weak.upgrade() else {
        return 0;
    };
    usize::from(std::ptr::eq(&*func as *const _, expected_func))
}

/// The emitter passes a borrowed CV and a distinct scalar result slot.
/// Leave both intact for the interpreter on an undefined or indirect read.
pub(crate) extern "C" fn jit_fetch_class_name(value: &Zval, out: &mut Zval) -> usize {
    let Zval::Obj(obj) = value else {
        return 0;
    };
    *out = Zval::Str(obj.class_name().clone());
    1
}

/// Check that a receiver slot holds an object of `expected_ce_id` with no blocked flags,
/// and return its `*const ZObject` (or null on miss).
pub(crate) unsafe extern "C" fn jit_check_obj_class(
    vm: *const Vm<'_>,
    fi: usize,
    receiver_op: u32,
    is_this: u32,
    expected_ce_id: u32,
) -> *const ZObject {
    let vm = unsafe { &*vm };
    let frame = &vm.frames[fi];
    let obj = if is_this != 0 {
        frame.this.as_ref()
    } else {
        match frame.slots.get(receiver_op as usize) {
            Some(Zval::Obj(o)) => Some(o),
            _ => None,
        }
    };
    let Some(obj) = obj else {
        return std::ptr::null();
    };
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    if obj.ce().id != expected_ce_id || obj.flags() & BLOCKED != 0 {
        return std::ptr::null();
    }
    obj.as_ptr()
}

/// Resolve a property slot `*mut Zval` on a known `*const ZObject` at `slot_idx`.
pub(crate) unsafe extern "C" fn jit_obj_prop_ptr(
    obj: *const ZObject,
    slot_idx: usize,
) -> *mut Zval {
    let obj = unsafe { &*obj };
    let Ok(mut props) = obj.props.try_borrow_mut() else {
        return std::ptr::null_mut();
    };
    if slot_idx >= props.len() {
        return std::ptr::null_mut();
    }
    unsafe { props.as_mut_ptr().add(slot_idx) }
}

/// Active packed-array foreach cursor returned to JIT pre-headers.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ForeachView {
    pub(crate) ptr: *mut ArraySlot<Zval>,
    pub(crate) len: usize,
    pub(crate) pos: usize,
}

/// Inspect an active `FeIter::Arr` on `frame.cold.iters` for `iter_tmp`.
/// Writes `(ptr, len, pos)` into `out` and returns `1` on packed array hit, `0` on miss.
pub(crate) unsafe extern "C" fn jit_foreach_enter(
    vm: *const Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    out: *mut ForeachView,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(cold) = vm.frames[fi].cold.as_deref() else {
        return 0;
    };
    let Some((id, iter)) = cold.iters.last() else {
        return 0;
    };
    if *id != iter_tmp {
        return 0;
    }
    let crate::vm::iter::FeIter::Arr { arr, pos } = iter else {
        return 0;
    };
    let Some((ptr, len)) = arr.jit_packed_slice_ptr() else {
        return 0;
    };
    unsafe {
        out.write(ForeachView {
            ptr,
            len,
            pos: *pos,
        });
    }
    1
}

/// Commit updated packed-array cursor `new_pos` back to `frame.cold.iters`.
pub(crate) unsafe extern "C" fn jit_foreach_sync(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    new_pos: usize,
) {
    let vm = unsafe { &mut *vm };
    if let Some(cold) = vm.frames[fi].cold.as_deref_mut()
        && let Some((id, crate::vm::iter::FeIter::Arr { pos, .. })) = cold.iters.last_mut()
        && *id == iter_tmp
    {
        *pos = new_pos;
    }
}

/// Commit updated packed-array cursor `new_pos` and copy the last yielded
/// object (`arr[new_pos - 1]`) into `frame.slots[val_cv]` on exit/deopt.
pub(crate) unsafe extern "C" fn jit_foreach_sync_obj(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    new_pos: usize,
    val_cv: u32,
) {
    let vm = unsafe { &mut *vm };
    let mut last_val: Option<Zval> = None;
    if let Some(cold) = vm.frames[fi].cold.as_deref_mut()
        && let Some((id, crate::vm::iter::FeIter::Arr { arr, pos })) = cold.iters.last_mut()
        && *id == iter_tmp
    {
        if new_pos > *pos {
            last_val = arr.query(&Key::Int((new_pos - 1) as i64), Clone::clone);
        }
        *pos = new_pos;
    }
    if let Some(v) = last_val {
        vm.frames[fi].slots[val_cv as usize] = v;
    }
}

/// Materialize an elided `FeIter::Arr` at `pos` in `frame.cold.iters` when a
/// nested JIT foreach loop deopts mid-iteration.
pub(crate) unsafe extern "C" fn jit_materialize_foreach_iter(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    arr_cv: u32,
    pos: usize,
) {
    let vm = unsafe { &mut *vm };
    let arr = match vm.frames[fi].slots.get(arr_cv as usize) {
        Some(Zval::Arr(a)) => a.clone(),
        Some(Zval::Ref(r)) => match &*r.0.val.borrow() {
            Zval::Arr(a) => a.clone(),
            _ => return,
        },
        _ => return,
    };
    let iters = &mut vm.frame_cold_mut(fi).iters;
    iters.retain(|(s, _)| *s != iter_tmp);
    iters.push((iter_tmp, crate::vm::iter::FeIter::Arr { arr, pos }));
}

/// Verify that `slots[cl_cv]` holds a closure whose `Func` pointer matches
/// `expected_func` and (when `check_statics != 0`) whose `statics` still match
/// the compiled capture snapshot. Runs once in the loop pre-header (immune to
/// LIFO slab address reuse!).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExpectedCapture {
    pub(crate) idx: usize,
    /// `0` = Long, `1` = Double (bits), `2` = Closure (`*const Func` + `statics` len 0).
    pub(crate) kind: u8,
    pub(crate) value: u64,
}

pub(crate) unsafe extern "C" fn jit_verify_closure(
    vm: *const Vm<'_>,
    fi: usize,
    cl_cv: u32,
    expected_func: *const crate::func::Func,
    caps_ptr: *const ExpectedCapture,
    caps_len: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(Zval::Obj(obj)) = vm.frames[fi].slots.get(cl_cv as usize) else {
        return 0;
    };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(cl) = &*extra else {
        return 0;
    };
    if cl.fake
        || cl.magic_name.is_some()
        || cl.this.is_some()
        || !std::ptr::eq(&*cl.func as *const _, expected_func)
    {
        return 0;
    }
    if caps_len != 0 {
        let Ok(statics) = cl.statics.try_borrow() else {
            return 0;
        };
        let caps = unsafe { std::slice::from_raw_parts(caps_ptr, caps_len) };
        for cap in caps {
            let Some(v) = statics.get(cap.idx) else {
                return 0;
            };
            match cap.kind {
                0 => {
                    let Zval::Long(n) = v else { return 0 };
                    if *n as u64 != cap.value {
                        return 0;
                    }
                }
                1 => {
                    let Zval::Double(f) = v else { return 0 };
                    if f.to_bits() != cap.value {
                        return 0;
                    }
                }
                2 => {
                    let Zval::Obj(inner) = v else { return 0 };
                    let Ok(iex) = inner.extra.try_borrow() else {
                        return 0;
                    };
                    let crate::object::Extra::Closure(icl) = &*iex else {
                        return 0;
                    };
                    if icl.fake
                        || icl.magic_name.is_some()
                        || icl.this.is_some()
                        || !std::ptr::eq(
                            &*icl.func as *const _,
                            cap.value as *const crate::func::Func,
                        )
                        || !icl.statics.borrow().is_empty()
                    {
                        return 0;
                    }
                }
                _ => return 0,
            }
        }
    }
    1
}

/// Allocate a plain 2-property object with two optional child `ZObj` handles
/// (`0` = `Zval::Null`, non-zero = owned `ZObj` transferred by raw bits),
/// preserving constructor GC root semantics. Returns owned `ZObj` raw bits.
/// Takes a direct `*const ClassEntry` (avoiding `class_by_id` TLS lookup).
pub(crate) unsafe extern "C" fn jit_new_obj_two_opt(
    ce_ptr: *const crate::class::ClassEntry,
    p0_raw: usize,
    p1_raw: usize,
) -> usize {
    const _: () = assert!(std::mem::size_of::<ZObj>() == std::mem::size_of::<usize>());
    let ce = unsafe {
        std::rc::Rc::increment_strong_count(ce_ptr);
        std::rc::Rc::from_raw(ce_ptr)
    };
    let v0 = if p0_raw == 0 {
        Zval::Null
    } else {
        Zval::Obj(unsafe { std::mem::transmute::<usize, ZObj>(p0_raw) })
    };
    let v1 = if p1_raw == 0 {
        Zval::Null
    } else {
        Zval::Obj(unsafe { std::mem::transmute::<usize, ZObj>(p1_raw) })
    };
    let obj = ZObj::new_two_plain_with_root(ce, v0, v1);
    unsafe { std::mem::transmute::<ZObj, usize>(obj) }
}

/// Drop a raw owned `ZObj` handle during a JIT factory deopt unwind.
pub(crate) unsafe extern "C" fn jit_drop_raw_obj(raw: usize) {
    if raw != 0 {
        drop(unsafe { std::mem::transmute::<usize, ZObj>(raw) });
    }
}

/// Materialize `slots[dst_cv] = literals[prefix_ci] . val` in place (reusing unique
/// string capacity when possible). Used on loop exit/deopt for deferred string concat.
pub(crate) unsafe extern "C" fn jit_concat_prefix_int(
    dst_slot: *mut Zval,
    literals: *const Zval,
    prefix_ci: usize,
    val: i64,
) {
    let Zval::Str(prefix) = (unsafe { &*literals.add(prefix_ci) }) else {
        return;
    };
    if prefix.is_empty() {
        let _infallible = crate::mem::infallible();
        unsafe { *dst_slot = Zval::Str(ZStr::from_integer(val)) };
        return;
    }
    let mut ibuf = itoa::Buffer::new();
    let digits = ibuf.format(val).as_bytes();
    let valid_utf8 = prefix.is_valid_utf8();
    let slot = unsafe { &mut *dst_slot };
    if let Zval::Str(dst_str) = slot
        && dst_str.try_overwrite_concat_bytes(prefix.as_bytes(), digits, valid_utf8)
    {
        return;
    }
    let _infallible = crate::mem::infallible();
    *slot = Zval::Str(ZStr::concat_bytes(prefix.as_bytes(), digits, valid_utf8));
}

/// Fused `$arr[prefix . val] = ($arr[prefix . val] ?? default_val) + delta_val`
/// using a stack-allocated key buffer (zero heap allocation on hash hit!).
///
/// Returns:
/// - `1` on fast-path success
/// - `2` on success where `safepoint::OVERFLOW` became set (caller should advance
///   deferred key state and deopt right after the fused span)
/// - `0` on bailout with zero mutation to `arr_slot` (caller deopts to `Concat`)
pub(crate) unsafe extern "C" fn jit_hashmap_prefix_int_add(
    arr_slot: *mut Zval,
    literals: *const Zval,
    prefix_ci: usize,
    val: i64,
    default_val: i64,
    delta_val: i64,
) -> usize {
    let Zval::Str(prefix) = (unsafe { &*literals.add(prefix_ci) }) else {
        return 0;
    };
    let pbytes = prefix.as_bytes();
    let plen = pbytes.len();
    if plen > 40 {
        return 0;
    }
    let Zval::Arr(owner) = (unsafe { &mut *arr_slot }) else {
        return 0;
    };
    if ArrayHandle::strong_count(owner) != 1 {
        return 0;
    }
    let Some(arr) = ArrayHandle::get_mut(owner) else {
        return 0;
    };
    let mut kbuf = [0u8; 64];
    kbuf[..plen].copy_from_slice(pbytes);
    let total_len = if (0..10_000).contains(&val) {
        let v = val as usize;
        if v < 10 {
            kbuf[plen] = b'0' + v as u8;
            plen + 1
        } else if v < 100 {
            kbuf[plen] = b'0' + (v / 10) as u8;
            kbuf[plen + 1] = b'0' + (v % 10) as u8;
            plen + 2
        } else if v < 1000 {
            kbuf[plen] = b'0' + (v / 100) as u8;
            kbuf[plen + 1] = b'0' + ((v / 10) % 10) as u8;
            kbuf[plen + 2] = b'0' + (v % 10) as u8;
            plen + 3
        } else {
            kbuf[plen] = b'0' + (v / 1000) as u8;
            kbuf[plen + 1] = b'0' + ((v / 100) % 10) as u8;
            kbuf[plen + 2] = b'0' + ((v / 10) % 10) as u8;
            kbuf[plen + 3] = b'0' + (v % 10) as u8;
            plen + 4
        }
    } else {
        let mut ibuf = itoa::Buffer::new();
        let digits = ibuf.format(val).as_bytes();
        let dlen = digits.len();
        kbuf[plen..plen + dlen].copy_from_slice(digits);
        plen + dlen
    };
    match arr.update_or_insert_bytes_int(
        &kbuf[..total_len],
        prefix.is_valid_utf8(),
        default_val,
        delta_val,
    ) {
        0 => 0,
        1 => 1,
        _ => {
            if crate::safepoint::test(crate::safepoint::OVERFLOW) {
                2
            } else {
                1
            }
        }
    }
}

// ============================================================================
// General-Purpose Method JIT C-ABI Bridges
// ============================================================================

/// Sentinel `MethodExit::next_ip_or_status`: method returned normally; result in `*out_ret`.
pub(crate) const METHOD_EXIT_RETURN: usize = usize::MAX;
/// Sentinel `MethodExit::next_ip_or_status`: frame already returned/unwound/child-paused.
pub(crate) const METHOD_EXIT_FRAME_DONE: usize = usize::MAX - 1;

/// Result returned from a General Method JIT entry point in `(RET0, RET1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct MethodExit {
    pub(crate) next_ip_or_status: usize,
    pub(crate) timeout_remaining: u64,
}

/// Result returned by `jit_exec_op_slow` in `(RET0, RET1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlowOpResult {
    pub(crate) next_ip: usize,
    /// `0` = continue JIT at `next_ip`, `1` = exit JIT to interpreter at `next_ip`,
    /// `2` = frame returned/unwound (`METHOD_EXIT_FRAME_DONE`).
    pub(crate) status: usize,
}

/// Raw 16-byte `Zval` returned in `(RET0, RET1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawZval {
    pub(crate) w0: u64,
    pub(crate) w1: u64,
}

/// Move a temporary into reserved argument storage in the current frame.
pub(crate) unsafe extern "C" fn jit_reserved_send(vm: *mut Vm<'_>, fi: usize, ip: usize) -> usize {
    let vm = unsafe { &mut *vm };
    usize::from(vm.try_jit_reserved_send(fi, ip))
}

/// Execute a single bytecode op (or fused call sequence) through the exact VM
/// dispatcher on behalf of the General Method JIT.
pub(crate) unsafe extern "C" fn jit_exec_op_slow(
    vm: *mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let vm = unsafe { &mut *vm };
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip);
    SlowOpResult { next_ip, status }
}

/// Drop an owned 16-byte `Zval` passed by raw words `(w0, w1)`.
#[allow(dead_code)]
pub(crate) unsafe extern "C" fn jit_zval_drop_raw(w0: u64, w1: u64) {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
}

/// Drop an owned 16-byte `Zval` on the Framed JIT path; runs deferred dtors if queued.
/// Returns `1` if a destructor caused an exception/exit/bailout, `0` otherwise.
pub(crate) unsafe extern "C" fn jit_zval_drop_raw_framed(
    w0: u64,
    w1: u64,
    vm: *mut Vm<'_>,
) -> usize {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
        return usize::from(
            vm.exception.is_some()
                || vm.exiting
                || vm.bailout
                || vm.abandoning
                || vm.delayed_oom.is_some(),
        );
    }
    0
}

/// Drop an owned 16-byte `Zval` on the Frameless JIT path.
/// Returns `1` if a destructor was queued (`safepoint & DTORS != 0`, requiring
/// post-store materialization so `__destruct` observes the frame), `0` otherwise.
pub(crate) unsafe extern "C" fn jit_zval_drop_raw_frameless(
    w0: u64,
    w1: u64,
    vm: *const Vm<'_>,
) -> usize {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
    let vm = unsafe { &*vm };
    usize::from(vm.safepoint.get() & crate::safepoint::DTORS != 0)
}

/// Return `1` if the `Zval::Arr` at `arr_ptr` is non-empty, `0` if empty.
pub(crate) unsafe extern "C" fn jit_arr_is_nonempty(arr_ptr: usize) -> usize {
    let borrowed =
        std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ArrayHandle>(arr_ptr) });
    usize::from(!borrowed.is_empty())
}

/// Fast `Assign` when the destination slot holds an untyped `Zval::Ref`.
/// Returns: `0` = miss (run slow path), `1` = assigned cleanly, `2` = assigned + dtor/exc exit needed.
pub(crate) unsafe extern "C" fn jit_assign_ref_slot(
    vm: *mut Vm<'_>,
    dst: *mut Zval,
    src: *mut Zval,
    is_src_tmp: usize,
    is_frameless: usize,
) -> usize {
    let dst_ref = unsafe { &*dst };
    let Zval::Ref(r) = dst_ref else {
        return 0;
    };
    if !r.0.sources.try_borrow().is_ok_and(|s| s.is_empty()) {
        return 0;
    }
    let Ok(mut cell) = r.0.val.try_borrow_mut() else {
        return 0;
    };
    let src_slot = unsafe { &mut *src };
    if matches!(src_slot, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let val = if is_src_tmp != 0 {
        std::mem::replace(src_slot, Zval::Undef)
    } else {
        src_slot.clone()
    };
    let old = std::mem::replace(&mut *cell, val);
    drop(cell);
    drop(old);
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        if is_frameless != 0 {
            return 2;
        }
        vm.run_dtors_safe();
        if vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.abandoning
            || vm.delayed_oom.is_some()
        {
            return 2;
        }
    }
    1
}

/// Clone a borrowed 16-byte `Zval` passed by raw words `(w0, w1)`, returning the
/// new owned raw words in `(RET0, RET1)`.
pub(crate) unsafe extern "C" fn jit_zval_clone_raw(w0: u64, w1: u64) -> RawZval {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    let cloned = val.clone();
    std::mem::forget(val);
    let [c0, c1] = unsafe { std::mem::transmute::<Zval, [u64; 2]>(cloned) };
    RawZval { w0: c0, w1: c1 }
}

/// Compare two `Zval::Str` values passed by raw words `(a0, a1, b0, b1)`.
/// Returns `1` if byte-equal, `0` otherwise.
pub(crate) unsafe extern "C" fn jit_str_eq_raw(a0: u64, a1: u64, b0: u64, b1: u64) -> usize {
    let a = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<[u64; 2], Zval>([a0, a1]) });
    let b = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<[u64; 2], Zval>([b0, b1]) });
    match (&*a, &*b) {
        (Zval::Str(sa), Zval::Str(sb)) => usize::from(sa.as_bytes() == sb.as_bytes()),
        _ => 0,
    }
}

/// Check whether a 1-byte `Zval::Str` is truthy (i.e. byte != b'0').
pub(crate) unsafe extern "C" fn jit_str_len1_truthy(w0: u64, w1: u64) -> usize {
    let v = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) });
    match &*v {
        Zval::Str(s) => usize::from(s.as_bytes() != b"0"),
        _ => 0,
    }
}

/// Fast `CaseDispatch` lookup for `CaseStrict` / `Case`.
/// Returns target bytecode IP on hit, or `usize::MAX` on miss.
pub(crate) unsafe extern "C" fn jit_case_dispatch(
    oa: *const OpArray,
    ip: usize,
    slot: *const Zval,
) -> usize {
    let oa = unsafe { &*oa };
    let val = unsafe { &*slot };
    oa.case_dispatch.lookup(ip, val).unwrap_or(usize::MAX)
}

/// Compare borrowed scalars (`0 = Lt`, `1 = Le`, `2 = Eq`, `3 = Ne`).
/// Return 2 before consuming anything when VM coercion is required.
/// The emitter releases any temporary strings after a successful comparison.
pub(crate) unsafe extern "C" fn jit_scalar_cmp(
    a: *const Zval,
    b: *const Zval,
    kind: usize,
) -> usize {
    let (fa, fb) = match (unsafe { &*a }, unsafe { &*b }) {
        (Zval::Double(x), Zval::Double(y)) => (*x, *y),
        (Zval::Long(x), Zval::Double(y)) => (*x as f64, *y),
        (Zval::Double(x), Zval::Long(y)) => (*x, *y as f64),
        (Zval::Str(x), Zval::Str(y)) => {
            let order = crate::vm::ops::smart_strcmp(x, y);
            return usize::from(match kind {
                0 => order < 0,
                1 => order <= 0,
                2 => order == 0,
                _ => order != 0,
            });
        }
        (Zval::Long(x), Zval::Long(y)) => {
            let b = match kind {
                0 => x < y,
                1 => x <= y,
                2 => x == y,
                _ => x != y,
            };
            return usize::from(b);
        }
        _ => return 2,
    };
    let res = match kind {
        0 => fa < fb,
        1 => fa <= fb,
        2 => fa == fb,
        _ => fa != fb,
    };
    usize::from(res)
}

/// Ultra-fast `strspn` (`accept != 0`) / `strcspn` (`accept == 0`) with a
/// compile-time precomputed 256-bit mask (`[u64; 4]`) — zero `memset`, zero
/// `eval_fast_fused_builtin` dispatch! Returns `1` on hit (`*out` written), `0` on slow.
pub(crate) unsafe extern "C" fn jit_strspn_mask256(
    subj: *const Zval,
    mask: *const [u64; 4],
    off_or_null: *const Zval,
    len_or_null: *const Zval,
    accept: usize,
    out: *mut Zval,
) -> usize {
    let Zval::Str(st) = (unsafe { &*subj }) else {
        return 0;
    };
    let off = if off_or_null.is_null() {
        0i64
    } else {
        let Zval::Long(o) = (unsafe { &*off_or_null }) else {
            return 0;
        };
        *o
    };
    let length = if len_or_null.is_null() {
        None
    } else {
        match unsafe { &*len_or_null } {
            Zval::Long(l) => Some(*l),
            Zval::Null => None,
            _ => return 0,
        }
    };
    let bytes = st.as_bytes();
    let len = bytes.len() as i64;
    let start = if off < 0 {
        (len + off).max(0)
    } else {
        off.min(len)
    } as usize;
    let end = match length {
        Some(ln) if ln < 0 => (len + ln).max(start as i64) as usize,
        Some(ln) => start + ln.min(len - start as i64) as usize,
        None => bytes.len(),
    };
    let seg = &bytes[start..end];
    let m = unsafe { &*mask };
    let mut n = 0usize;
    if accept != 0 {
        while n < seg.len() {
            let b = unsafe { *seg.get_unchecked(n) } as usize;
            if ((m[b >> 6] >> (b & 63)) & 1) == 0 {
                break;
            }
            n += 1;
        }
    } else {
        while n < seg.len() {
            let b = unsafe { *seg.get_unchecked(n) } as usize;
            if ((m[b >> 6] >> (b & 63)) & 1) != 0 {
                break;
            }
            n += 1;
        }
    }
    unsafe { out.write(Zval::Long(n as i64)) };
    1
}

/// Fast `strcspn` via SIMD `memchr`/`memchr2`/`memchr3` for 1..=3 byte masks.
pub(crate) unsafe extern "C" fn jit_strcspn_memchr(
    subj: *const Zval,
    packed: usize,
    off_or_null: *const Zval,
    len_or_null: *const Zval,
    out: *mut Zval,
) -> usize {
    let Zval::Str(st) = (unsafe { &*subj }) else {
        return 0;
    };
    let off = if off_or_null.is_null() {
        0i64
    } else {
        let Zval::Long(o) = (unsafe { &*off_or_null }) else {
            return 0;
        };
        *o
    };
    let length = if len_or_null.is_null() {
        None
    } else {
        match unsafe { &*len_or_null } {
            Zval::Long(l) => Some(*l),
            Zval::Null => None,
            _ => return 0,
        }
    };
    let bytes = st.as_bytes();
    let len = bytes.len() as i64;
    let start = if off < 0 {
        (len + off).max(0)
    } else {
        off.min(len)
    } as usize;
    let end = match length {
        Some(ln) if ln < 0 => (len + ln).max(start as i64) as usize,
        Some(ln) => start + ln.min(len - start as i64) as usize,
        None => bytes.len(),
    };
    let seg = &bytes[start..end];
    let count = (packed >> 24) & 0xFF;
    let b0 = (packed & 0xFF) as u8;
    let b1 = ((packed >> 8) & 0xFF) as u8;
    let b2 = ((packed >> 16) & 0xFF) as u8;
    let found = match count {
        1 => memchr::memchr(b0, seg),
        2 => memchr::memchr2(b0, b1, seg),
        3 => memchr::memchr3(b0, b1, b2, seg),
        _ => return 0,
    };
    let n = found.unwrap_or(seg.len());
    unsafe { out.write(Zval::Long(n as i64)) };
    1
}

/// Direct leaf `substr_compare` bypassing `jit_eval_fast_builtin` + `eval_other_builtin`.
pub(crate) unsafe extern "C" fn jit_substr_compare(
    main_s: *const Zval,
    cmp_s: *const Zval,
    off_v: *const Zval,
    len_or_null: *const Zval,
    ci_or_null: *const Zval,
    out: *mut Zval,
) -> usize {
    let (Zval::Str(h), Zval::Str(n), Zval::Long(off)) =
        (unsafe { &*main_s }, unsafe { &*cmp_s }, unsafe { &*off_v })
    else {
        return 0;
    };
    let len = if len_or_null.is_null() {
        None
    } else {
        match unsafe { &*len_or_null } {
            Zval::Long(l) => Some(*l),
            Zval::Null => None,
            _ => return 0,
        }
    };
    let ci = if ci_or_null.is_null() {
        false
    } else {
        let Zval::Bool(b) = (unsafe { &*ci_or_null }) else {
            return 0;
        };
        *b
    };
    let Some(val) =
        crate::vm::calls_fast::fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, len, ci)
    else {
        return 0;
    };
    unsafe { out.write(val) };
    1
}

/// Direct leaf `strpos` bypassing `jit_eval_fast_builtin` + `eval_other_builtin`.
pub(crate) unsafe extern "C" fn jit_strpos(
    hay: *const Zval,
    needle: *const Zval,
    off_or_null: *const Zval,
    out: *mut Zval,
) -> usize {
    let (Zval::Str(h), Zval::Str(n)) = (unsafe { &*hay }, unsafe { &*needle }) else {
        return 0;
    };
    let hb = h.as_bytes();
    let start = if off_or_null.is_null() {
        0usize
    } else {
        let Zval::Long(off) = (unsafe { &*off_or_null }) else {
            return 0;
        };
        if *off < 0 {
            let Some(s) = hb.len().checked_add_signed(*off as isize) else {
                return 0;
            };
            s
        } else {
            let s = *off as usize;
            if s > hb.len() {
                return 0;
            }
            s
        }
    };
    let nb = n.as_bytes();
    let val = match nb {
        [] => Zval::Long(start as i64),
        [b0] => match memchr::memchr(*b0, &hb[start..]) {
            Some(p) => Zval::Long((start + p) as i64),
            None => Zval::Bool(false),
        },
        _ => match memchr::memmem::find(&hb[start..], nb) {
            Some(p) => Zval::Long((start + p) as i64),
            None => Zval::Bool(false),
        },
    };
    unsafe { out.write(val) };
    1
}

/// Direct leaf `substr` bypassing `jit_eval_fast_builtin` + `eval_other_builtin`.
pub(crate) unsafe extern "C" fn jit_substr(
    s: *const Zval,
    off_v: *const Zval,
    len_or_null: *const Zval,
    out: *mut Zval,
) -> usize {
    let (Zval::Str(st), Zval::Long(off)) = (unsafe { &*s }, unsafe { &*off_v }) else {
        return 0;
    };
    let len = if len_or_null.is_null() {
        None
    } else {
        match unsafe { &*len_or_null } {
            Zval::Long(l) => Some(*l),
            Zval::Null => None,
            _ => return 0,
        }
    };
    let val = crate::builtins::string::substr_value(st, *off, len);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(val);
        return 0;
    }
    unsafe { out.write(val) };
    1
}

/// Direct leaf `strtolower` bypassing `jit_eval_fast_builtin` + `eval_other_builtin`.
pub(crate) unsafe extern "C" fn jit_strtolower(s: *const Zval, out: *mut Zval) -> usize {
    let Zval::Str(st) = (unsafe { &*s }) else {
        return 0;
    };
    let val = Zval::Str(st.to_ascii_lowercase());
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(val);
        return 0;
    }
    unsafe { out.write(val) };
    1
}

/// Direct leaf `str_starts_with` bypassing `jit_eval_fast_builtin`.
pub(crate) unsafe extern "C" fn jit_str_starts_with(
    hay: *const Zval,
    needle: *const Zval,
    out: *mut Zval,
) -> usize {
    let (Zval::Str(h), Zval::Str(n)) = (unsafe { &*hay }, unsafe { &*needle }) else {
        return 0;
    };
    unsafe { out.write(Zval::Bool(h.as_bytes().starts_with(n.as_bytes()))) };
    1
}

/// Direct leaf 3-arg `strtr($s, $from, $to)` bypassing `jit_eval_fast_builtin`.
pub(crate) unsafe extern "C" fn jit_strtr_3arg(
    s: *const Zval,
    from: *const Zval,
    to: *const Zval,
    out: *mut Zval,
) -> usize {
    let (Zval::Str(st), Zval::Str(fr), Zval::Str(t)) =
        (unsafe { &*s }, unsafe { &*from }, unsafe { &*to })
    else {
        return 0;
    };
    let val = crate::builtins::string::translate_string(st, fr, t);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    unsafe { out.write(val) };
    1
}

/// The compiled method owns the immutable table. A failed type check or
/// allocation leaves the output untouched for ordinary argument processing.
pub(crate) unsafe extern "C" fn jit_byte_table<const TRANSLATE: bool>(
    input: *const Zval,
    table: *const [u8; 256],
    out: *mut Zval,
) -> usize {
    let Zval::Str(s) = (unsafe { &*input }) else {
        return 0;
    };
    let table = unsafe { &*table };
    let val = if TRANSLATE {
        crate::builtins::string::translate_bytes(s, table)
    } else {
        match s.iter().position(|&b| table[b as usize] != 0) {
            Some(i) => Zval::Str(ZStr::from_slice(&s[i..])),
            None => Zval::Bool(false),
        }
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(val);
        return 0;
    }
    unsafe { out.write(val) };
    1
}

/// Fast plain object `clone` for `VirtualInterOp::CloneThisProp` (e.g., `clone $this->cursor`).
/// Returns `1` on hit (`*out` written), `0` on miss.
pub(crate) unsafe extern "C" fn jit_clone_plain_obj(
    src_slot: *const Zval,
    out_slot: *mut Zval,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*src_slot }) else {
        return 0;
    };
    let ce = o.ce();
    if ce.has_internal_handlers
        || ce.is_enum()
        || ce.magic.clone.is_some()
        || ce.builtin.is_some_and(|b| b.no_clone)
        || o.flags() & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT) != 0
        || !o
            .extra
            .try_borrow()
            .is_ok_and(|e| matches!(*e, crate::object::Extra::None))
    {
        return 0;
    }
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let Ok(dyn_props) = o.dyn_props.try_borrow() else {
        return 0;
    };
    // Dynamic properties need the VM's property-table rebuild, including
    // reference separation. Leave the source untouched on that slow path.
    if dyn_props.is_some() {
        return 0;
    }
    let cloned_props =
        crate::object::ObjectProps::from_exact_iter(props.iter().map(Vm::separate_clone_prop));
    drop(props);
    drop(dyn_props);
    let n = ZObj::new_owned(ce.clone(), cloned_props, crate::object::Extra::None);
    n.clone_slot_flags_from(o);
    n.set_flag(o.flags() & (oflags::HAS_UNSET_PROP | oflags::PROPS_FROZEN));
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(n);
        return 0;
    }
    unsafe { out_slot.write(Zval::Obj(n)) };
    1
}

/// Megamorphic frameless method resolution (`$obj->method(...)`).
/// Looks up `name` on `obj.ce`, checks visibility & frameless eligibility (compiling on-demand),
/// and populates `ClosureCallTarget`. Returns `1` on hit, `0` on miss.
pub(crate) unsafe extern "C" fn jit_prepare_method_call(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    name_ptr: *const ZStr,
    scope_id_plus_1: usize,
    nargs: usize,
    out: *mut ClosureCallTarget,
) -> usize {
    let vm = unsafe { &mut *vm };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    let obj = unsafe { &*obj_ptr };
    let name = unsafe { &*name_ptr };
    let ce = &obj.ce;
    if ce.has_internal_handlers {
        return 0;
    }
    let Some(m) = ce.methods.get(name) else {
        return 0;
    };
    use crate::func::acc;
    let resolved;
    let m = if m.flags & (acc::PPP_MASK | acc::CHANGED) == acc::PUBLIC {
        m
    } else {
        let scope = scope_id_plus_1
            .checked_sub(1)
            .map(|id| crate::class::class_by_id(id as ClassId));
        let crate::vm::objects::MethodLookup::Found(method) =
            vm.find_method(ce, name, scope.as_ref())
        else {
            return 0;
        };
        resolved = method;
        &resolved
    };
    if m.flags & (acc::STATIC | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
        return 0;
    }
    let crate::func::FuncBody::User(callee_oa) = &m.body else {
        return 0;
    };
    let num_params = m.num_params();
    if num_params > callee_oa.num_slots as usize
        || !m.accepts_positional_values(nargs.min(num_params))
    {
        return 0;
    }
    let mut entry = callee_oa.jit().frameless_entry.get();
    if entry != 0 && !callee_oa.jit().check_or_bind_scope(m.scope) {
        return 0;
    }
    if entry == 0 {
        if !super::method_jit::is_frameless_eligible(m, callee_oa) {
            return 0;
        }
        let callee_scope = m.scope.map(crate::class::class_by_id);
        callee_oa
            .jit()
            .compile_frameless_now(vm, m, callee_oa, callee_scope, None);
        entry = callee_oa.jit().frameless_entry.get();
        if entry == 0 {
            return 0;
        }
    }
    let out = unsafe { &mut *out };
    out.entry = entry;
    out.slots_and_params = (num_params << 32) | (callee_oa.num_slots as usize);
    out.this_obj = obj_ptr;
    out.prev_closure_obj = 0;
    1
}

/// Polymorphic `AssignObj` for `$obj->prop = $rhs` when `$obj` has multiple subclasses
/// (e.g., CommonMark `Node::insertAfter` across 15 `Node` subclasses).
/// `flags`: bit 0 = `is_rhs_tmp`, bit 1 = `is_frameless`.
/// Returns: `0` = miss, `1` = written cleanly, `2` = written + dtor/exc exit needed.
pub(crate) unsafe extern "C" fn jit_assign_obj_poly(
    vm: *mut Vm<'_>,
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_id_plus_1: usize,
    rhs_slot: *mut Zval,
    flags: usize,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let ce = o.ce();
    if ce.has_internal_property_handlers
        || o.flags()
            & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN)
            != 0
    {
        return 0;
    }
    if std::ptr::eq(obj_slot, rhs_slot.cast_const()) {
        return 0;
    }
    let name = unsafe { &*name_ptr };
    let scope = scope_id_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let vm = unsafe { &mut *vm };
    let crate::vm::objects::PropLookup::Slot(slot, info) =
        vm.prop_lookup_inner(ce, name.as_bytes(), scope.as_ref(), true)
    else {
        return 0;
    };
    if info.is_virtual() || info.is_readonly() || !Vm::has_set_access(&info, scope.as_ref()) {
        return 0;
    }
    if o.slot_flag(slot) != 0 {
        return 0;
    }
    let rhs_v = unsafe { &mut *rhs_slot };
    if matches!(rhs_v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    if let Some(ty) = info.ty.as_ref()
        && !crate::vm::calls::accepts_plain_value_cached(ty, rhs_v, None)
    {
        return 0;
    }
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    if slot >= props.len() || matches!(props[slot], Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let new_val = if flags & 1 != 0 {
        std::mem::take(rhs_v)
    } else {
        rhs_v.clone()
    };
    let old = std::mem::replace(&mut props[slot], new_val);
    drop(props);
    drop(old);
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        if flags & 2 != 0 {
            return 2;
        }
        vm.run_dtors_safe();
        if vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.abandoning
            || vm.delayed_oom.is_some()
        {
            return 2;
        }
    }
    1
}

/// Fast `FetchStaticPropR` from a compile-time resolved `RefCell<Zval>` cell pointer.
/// Returns `1` on hit (`*out` written), `0` on slow path.
pub(crate) unsafe extern "C" fn jit_fetch_static_prop_r(
    cell_ptr: *const std::cell::RefCell<Zval>,
    out: *mut Zval,
) -> usize {
    let cell = unsafe { &*cell_ptr };
    let Ok(val) = cell.try_borrow() else {
        return 0;
    };
    if matches!(&*val, Zval::Undef | Zval::Ref(_)) {
        return 0;
    }
    unsafe { out.write(val.clone()) };
    1
}

/// Fast numeric binary arithmetic (`0 = Add`, `1 = Sub`, `2 = Mul`) for
/// `Long`/`Double` pairs (including int overflow to float). Returns `1` on hit, `0` on slow.
pub(crate) unsafe extern "C" fn jit_num_arith(
    a: *const Zval,
    b: *const Zval,
    kind: usize,
    out: *mut Zval,
) -> usize {
    let (fa, fb) = match (unsafe { &*a }, unsafe { &*b }) {
        (Zval::Double(x), Zval::Double(y)) => (*x, *y),
        (Zval::Long(x), Zval::Double(y)) => (*x as f64, *y),
        (Zval::Double(x), Zval::Long(y)) => (*x, *y as f64),
        (Zval::Long(x), Zval::Long(y)) => (*x as f64, *y as f64),
        _ => return 0,
    };
    let res = match kind {
        0 => fa + fb,
        1 => fa - fb,
        2 => fa * fb,
        _ => return 0,
    };
    unsafe { out.write(Zval::Double(res)) };
    1
}

/// The emitter guarantees distinct slots. Shared string storage is fine:
/// append detaches it before writing. A miss must leave both operands live.
#[inline]
pub(crate) extern "C" fn jit_append_string(dst: &mut Zval, rhs: &Zval) -> usize {
    let (Zval::Str(current), Zval::Str(suffix)) = (dst, rhs) else {
        return 0;
    };
    // An append can double the previous capacity when it outgrows it.
    // Bail before mutation if growth could require a delayed OOM diagnostic.
    let bound = current
        .len()
        .saturating_add(suffix.len())
        .saturating_mul(2)
        .saturating_add(crate::kernel::string::HEADER_SIZE);
    if !crate::mem::has_string_result_headroom(bound) {
        return 0;
    }
    current.append(suffix);
    1
}

pub(crate) extern "C" fn jit_append_string_tmp(dst: &mut Zval, rhs: &mut Zval) -> usize {
    if jit_append_string(dst, rhs) == 0 {
        return 0;
    }
    *rhs = Zval::Undef;
    1
}

/// Fast string/scalar concatenation for `Concat` / `FastConcat`.
/// Returns `1` on fast success (`*out` overwritten), `0` if operands need slow path.
pub(crate) unsafe extern "C" fn jit_concat_zvals(
    lhs: *const Zval,
    rhs: *const Zval,
    out: *mut Zval,
) -> usize {
    let a = unsafe { &*lhs };
    let b = unsafe { &*rhs };
    let Some(res) = crate::vm::ops::plain_concat(a, b) else {
        return 0;
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(res);
        return 0;
    }
    unsafe { out.write(Zval::Str(res)) };
    1
}

pub(crate) extern "C" fn jit_reference_matches(slot: &Zval, mask: u32) -> usize {
    usize::from(crate::vm::calls::reference_matches_mask(slot, mask))
}

/// The called class is stable for this activation, including after an
/// interpreter round trip. Reserve zero for frames without a called class.
pub(crate) extern "C" fn jit_called_scope(vm: &Vm<'_>, fi: usize) -> usize {
    vm.frames[fi]
        .called_scope
        .as_ref()
        .map_or(0, |ce| ce.id as usize + 1)
}

/// The active frame carries the late-bound class, including forwarded static
/// calls and rebound closures. Never cache this answer on the shared op array.
pub(crate) extern "C" fn jit_static_return_matches(vm: &Vm<'_>, fi: usize, slot: usize) -> usize {
    let frame = &vm.frames[fi];
    usize::from(matches!(
        (&frame.slots[slot], &frame.called_scope),
        (Zval::Obj(object), Some(called)) if object.ce().instance_of(called)
    ))
}

/// Check `instanceof` for a `Zval::Obj` raw payload against a target `ClassId`.
pub(crate) unsafe extern "C" fn jit_instanceof_ce(obj_w1: u64, target_ce: u32) -> usize {
    let obj_raw = obj_w1 as usize;
    let obj = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(obj_raw) });
    usize::from(obj.ce().instance_of_id(target_ce))
}

/// Check `TypeCheck` for a non-trivial slot (e.g., `RESOURCE` mask rejecting closed resources).
pub(crate) unsafe extern "C" fn jit_type_check_slow(slot: *const Zval, mask_bits: u32) -> usize {
    let val = unsafe { &*slot };
    if matches!(val, Zval::Undef | Zval::Ref(_)) {
        return 2; // deopt to slow path
    }
    let ok = match val {
        Zval::Resource(r) if mask_bits == crate::types::mask::RESOURCE => !r.is_closed(),
        _ => crate::vm::typecheck::plain_type_mask_pub(val) & mask_bits != 0,
    };
    usize::from(ok)
}

/// Evaluate a positional builtin without taking ownership of its arguments.
/// Returns 1 after initializing `out`, or 0 without touching it.
///
/// # Safety
/// The emitter fills `argc` consecutive, aligned pointer slots with shared
/// borrows of live values. The slots and their referents must remain valid
/// until return. The output scratch space must be disjoint from both.
pub(crate) unsafe extern "C" fn jit_eval_fast_builtin(
    vm: *const Vm<'_>,
    builtin_u8: usize,
    argc: usize,
    arg_ptrs: *const &Zval,
    out: *mut Zval,
) -> usize {
    let Some(builtin) = crate::func::FastBuiltin::from_u8(builtin_u8 as u8) else {
        return 0;
    };
    if argc == 0 || argc > 5 {
        return 0;
    }
    let vm = unsafe { &*vm };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    // OFF_ARGV already holds exactly the slice the evaluator consumes.
    let args = unsafe { std::slice::from_raw_parts(arg_ptrs, argc) };
    if args.iter().any(|v| matches!(v, Zval::Undef | Zval::Ref(_))) {
        return 0;
    }
    let Some(val) = vm.eval_fast_fused_builtin(builtin, args) else {
        return 0;
    };
    if !matches!(
        val,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ) && crate::safepoint::test(crate::safepoint::OVERFLOW)
    {
        drop(val);
        return 0;
    }
    unsafe { out.write(val) };
    1
}

/// Direct fast `preg_match($pat, $subj, &$matches[, $flags[, $offset]])`.
/// Works in BOTH Framed and Frameless modes by taking `matches_slot: *mut Zval` directly!
/// `arg_ptrs` holds `[pat, subj, flags_or_null, offset_or_null]`.
/// Returns `1` on hit (`*out` written and `*matches_slot` updated), `0` on miss.
pub(crate) unsafe extern "C" fn jit_eval_preg_match_matches(
    vm: *mut Vm<'_>,
    matches_slot: *mut Zval,
    arg_ptrs: *const *const Zval,
    out: *mut Zval,
) -> usize {
    let vm = unsafe { &mut *vm };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    let pat_v = unsafe { &**arg_ptrs.add(0) };
    let subj_v = unsafe { &**arg_ptrs.add(1) };
    let (Zval::Str(pat), Zval::Str(subj)) = (pat_v, subj_v) else {
        return 0;
    };
    let flags_ptr = unsafe { *arg_ptrs.add(2) };
    let flags = if flags_ptr.is_null() {
        0
    } else if let Zval::Long(n) = unsafe { &*flags_ptr } {
        *n
    } else {
        return 0;
    };
    let off_ptr = unsafe { *arg_ptrs.add(3) };
    let offset = if off_ptr.is_null() {
        0
    } else if let Zval::Long(n) = unsafe { &*off_ptr } {
        *n
    } else {
        return 0;
    };
    let mslot = unsafe { &mut *matches_slot };
    let matches_ok = match &*mslot {
        Zval::Ref(r) => !r.has_sources() && crate::vm::calls_fast::can_replace_matches(&r.borrow()),
        value => crate::vm::calls_fast::can_replace_matches(value),
    };
    if !matches_ok {
        return 0;
    }
    let Some((ret_val, matches_arr)) =
        crate::builtins::pcre::fast_preg_match_matches(vm, pat, subj.as_bytes(), flags, offset)
    else {
        return 0;
    };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(ret_val);
        drop(matches_arr);
        return 0;
    }
    let old_m = match mslot {
        Zval::Ref(r) => r.set(Zval::arr(matches_arr)),
        slot => std::mem::replace(slot, Zval::arr(matches_arr)),
    };
    drop(old_m);
    unsafe { out.write(ret_val) };
    1
}

/// Read a dimension without observable side effects. List reads require an array.
/// A miss leaves the operands and output untouched for the interpreter.
pub(crate) unsafe extern "C" fn jit_fetch_dim_r(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
    flags: usize,
) -> usize {
    let container = unsafe { &*container };
    if flags & 2 != 0 && !matches!(container, Zval::Arr(_)) {
        return 0;
    }
    let kind = if flags & 1 == 0 {
        crate::vm::execute::DimensionRead::Read
    } else {
        crate::vm::execute::DimensionRead::Silent
    };
    let Some(value) = kind.query(container, unsafe { &*key }) else {
        return 0;
    };
    unsafe { out.write(value) };
    1
}

/// Like `jit_fetch_dim_r`, leave the output untouched on fallback. Test the
/// borrowed value so empty() needs no temporary owner or extra destructor.
pub(crate) unsafe extern "C" fn jit_isset_dim<const EMPTY: bool>(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    let Zval::Arr(array) = (unsafe { &*container }) else {
        return 0;
    };
    let key = unsafe { &*key };
    let Some(value) = crate::vm::execute::query_plain_dimension_predicate(array, key, EMPTY) else {
        return 0;
    };
    unsafe { out.write(Zval::Bool(value)) };
    1
}

/// A guarded read returns 1 with an owned value, 2 for the missing
/// branch, or 0 to retry the original test. Only a hit writes the output.
pub(crate) unsafe extern "C" fn jit_guarded_dim<const ISSET: bool>(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    let Zval::Arr(array) = (unsafe { &*container }) else {
        return 0;
    };
    let Some(found) = crate::vm::execute::query_plain_dimension_get(array, unsafe { &*key }) else {
        return 0;
    };
    let Some(value) = found else { return 2 };
    if ISSET && value.is_null() {
        return 2;
    }
    unsafe { out.write(value) };
    1
}

/// Missing keys produce false and null-valued entries produce true.
/// Only unsupported operands defer to the interpreter without writing a result.
pub(crate) unsafe extern "C" fn jit_array_key_exists(
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    let array = unsafe { &*container };
    let key = unsafe { &*key };
    let Some(value) = crate::vm::execute::array_key_exists_fast(array, key) else {
        return 0;
    };
    unsafe { out.write(Zval::Bool(value)) };
    1
}

/// Fast `AssignDim` (`$arr[] = $rhs` or `$arr[$k] = $rhs`) for plain arrays.
/// Returns `1` on hit, `0` on miss (no mutation on miss!).
pub(crate) unsafe extern "C" fn jit_assign_dim(
    container: *mut Zval,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    move_rhs: usize,
) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *container }) else {
        return 0;
    };
    let rhs_ref = unsafe { &*rhs_slot };
    if matches!(rhs_ref, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let key = if key_or_null.is_null() {
        None
    } else {
        match unsafe { &*key_or_null } {
            Zval::Long(i) => Some(Key::Int(*i)),
            Zval::Str(s) => Some(Key::from_zstr(s)),
            _ => return 0,
        }
    };
    if let Some(ref k) = key
        && let Some(existing) = owner.get(k)
        && !crate::vm::execute::can_release_slot(&existing)
    {
        return 0;
    }
    let val = if move_rhs != 0 {
        unsafe { std::mem::take(&mut *rhs_slot) }
    } else {
        rhs_ref.clone()
    };
    let arr = ArrayHandle::make_mut(owner);
    match key {
        None => {
            arr.push(val);
        }
        Some(k) => {
            arr.set(k, val);
        }
    }
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2; // mutated + overflow pending: exit JIT at next IP
    }
    1
}

/// Fast `FeFetchR` on by-value arrays and native SPL array iterators.
/// Returns: `0` = fetched next item (continue at `ip + 1`), `1` = exhausted (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_fetch_r(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    dst_cv: u32,
    key_tmp: u32, // `u32::MAX` if key unused
) -> usize {
    let vm = unsafe { &mut *vm };
    let frame = &mut vm.frames[fi];
    if !crate::vm::execute::can_release_slot(&frame.slots[dst_cv as usize]) {
        return 2;
    }
    if key_tmp != u32::MAX
        && !crate::vm::execute::slot_is_safe_overwrite(&frame.slots[key_tmp as usize])
    {
        return 2;
    }
    let Some(cold) = frame.cold.as_deref_mut() else {
        return 2;
    };
    let Some((id, iter)) = cold.iters.last_mut() else {
        return 2;
    };
    if *id != iter_tmp {
        return 2;
    }
    match iter {
        crate::vm::iter::FeIter::Arr { arr, pos } => {
            let Some((next, key, value)) = arr.next_valid_entry(*pos, key_tmp != u32::MAX) else {
                return 1;
            };
            *pos = next;
            frame.slots[dst_cv as usize] = value.unref();
            if key_tmp != u32::MAX {
                frame.slots[key_tmp as usize] = key;
            }
            0
        }
        crate::vm::iter::FeIter::SplArr {
            obj,
            by_ref: false,
            first,
            ..
        } => {
            if let Some(entry) =
                crate::builtins::spl_array::try_fetch_array(obj, first, key_tmp != u32::MAX)
            {
                let Some((key, value)) = entry else {
                    return 1;
                };
                frame.slots[dst_cv as usize] = value.unref();
                if key_tmp != u32::MAX {
                    frame.slots[key_tmp as usize] = key;
                }
                return 0;
            }
            let obj = obj.clone();
            let was_first = *first;
            *first = false;
            if !was_first {
                crate::builtins::spl_array::it_next(vm, &obj);
            }
            let entry = crate::builtins::spl_array::it_current_vm(vm, &obj);
            if vm.exception.is_some()
                || vm.exiting
                || vm.bailout
                || vm.abandoning
                || vm.delayed_oom.is_some()
            {
                return 2;
            }
            let Some((key, value)) = entry else {
                return 1;
            };
            let frame = &mut vm.frames[fi];
            frame.slots[dst_cv as usize] = value.unref();
            if key_tmp != u32::MAX {
                frame.slots[key_tmp as usize] = key.to_zval();
            }
            0
        }
        _ => 2,
    }
}

/// Fast `FeResetR` for Framed mode on a plain `Zval::Arr`.
/// Returns: `0` = started (fall through to `ip + 1`), `1` = empty array (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_reset_r_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    src_slot: *mut Zval,
    is_tmp: usize,
    iter_tmp: u32,
) -> usize {
    let slot = unsafe { &mut *src_slot };
    let Zval::Arr(arr) = slot else {
        return 2;
    };
    if arr.is_empty() {
        if is_tmp != 0 {
            if ArrayHandle::strong_count(arr) == 1 {
                return 2;
            }
            *slot = Zval::Undef;
        }
        return 1;
    }
    let owned = if is_tmp != 0 {
        let Zval::Arr(a) = std::mem::take(slot) else {
            unreachable!()
        };
        a
    } else {
        arr.clone()
    };
    let vm = unsafe { &mut *vm };
    // Reuse the iterator capacity retained when the previous frame returned.
    vm.frame_cold_mut(fi).iters.push((
        iter_tmp,
        crate::vm::iter::FeIter::Arr { arr: owned, pos: 0 },
    ));
    vm.frames[fi].slots[iter_tmp as usize] = Zval::Long(0);
    0
}

/// Fast `FeFree` for Framed mode when the top iterator is `FeIter::Arr`.
/// Returns `1` on hit, `0` on miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_free_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
) -> usize {
    let vm = unsafe { &mut *vm };
    let frame = &mut vm.frames[fi];
    let matched = frame
        .cold
        .as_deref()
        .and_then(|c| c.iters.last())
        .is_some_and(|(id, it)| {
            *id == iter_tmp && matches!(it, crate::vm::iter::FeIter::Arr { .. })
        });
    if !matched {
        return 0;
    }
    let popped = frame.cold.as_deref_mut().and_then(|c| c.iters.pop());
    frame.slots[iter_tmp as usize] = Zval::Undef;
    drop(popped);
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    1
}

/// Fast `BindStatic` for closure lexical captures (both by-value and by-reference).
/// Returns `1` on hit (`*dst` written), `0` on miss.
pub(crate) unsafe extern "C" fn jit_bind_static_closure(
    vm: *const Vm<'_>,
    fi: usize,
    idx: usize,
    dst: *mut Zval,
    bind_ref: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(c) = vm.frames[fi].closure.as_ref() else {
        return 0;
    };
    let Ok(extra) = c.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(d) = &*extra else {
        return 0;
    };
    let Ok(statics) = d.statics.try_borrow() else {
        return 0;
    };
    let Some(v) = statics.get(idx).filter(|v| !v.is_undef()) else {
        return 0;
    };
    if bind_ref != 0 && !v.is_ref() {
        return 0;
    }
    unsafe { *dst = v.clone() };
    1
}

/// Build the final property table directly for a proven positional initializer.
/// A miss (0) leaves the destination and all inputs untouched. A hit (1)
/// commits the object. If GC scheduled work (2), resume after DO_FCALL.
///
/// # Safety
/// The caller passes a live request class verified by `initializer_arity`,
/// `argc` aligned shared argument pointers, and a separate scalar result slot.
pub(crate) unsafe extern "C" fn jit_new_initialized_obj(
    vm: *const Vm<'_>,
    class_id: ClassId,
    argc: usize,
    argv: *const &Zval,
    out: *mut Zval,
) -> usize {
    let vm = unsafe { &*vm };
    if !vm.can_enter_direct_call() || !vm.can_omit_prefix_frame() || vm.abandoning {
        return 0;
    }
    let args = unsafe { std::slice::from_raw_parts(argv, argc) };
    if !args.iter().all(|arg| {
        matches!(
            arg,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
        )
    }) {
        return 0;
    }
    let ce = crate::class::class_by_id(class_id);
    let _infallible = crate::mem::infallible();
    let props = crate::object::ObjectProps::from_exact_iter(args.iter().copied().cloned());
    let obj = ZObj::new_owned(ce, props, crate::object::Extra::None);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    // The interpreter releases the constructor's extra $this owner here.
    obj.note_possible_root();
    unsafe { *out = Zval::Obj(obj) };
    1 + usize::from(vm.safepoint.get() != 0)
}

/// Fast `New` for plain no-constructor classes. Returns `1` on hit (`*out` written), `0` on OOM.
pub(crate) unsafe extern "C" fn jit_new_plain_obj(
    ce_ptr: *const crate::class::ClassEntry,
    out: *mut Zval,
) -> usize {
    let ce = unsafe {
        std::rc::Rc::increment_strong_count(ce_ptr);
        std::rc::Rc::from_raw(ce_ptr)
    };
    let _infallible = crate::mem::infallible();
    let obj = ZObj::from_defaults_owned(ce);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(obj);
        return 0;
    }
    unsafe { *out = Zval::Obj(obj) };
    1
}

/// On-stack native `foreach` iterator state (32 bytes per active loop in JIT frame).
/// A nonzero `arr_ptr` owns a raw `ArrayHandle`. With no array, position zero
/// means inactive and position one denotes an exhausted single-string snapshot.
/// In that case the iterator TMP owns the string until FE_FREE or materialization.
/// When the iterated array is packed & inline, `packed_ptr`/`packed_len` expose its
/// immutable `ArraySlot<Zval>` buffer for zero-C-call inline native `FeFetchR`!
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct JitFeIter {
    pub(crate) arr_ptr: usize,
    pub(crate) pos: usize,
    pub(crate) packed_ptr: usize,
    pub(crate) packed_len: usize,
}

/// Project a temporary split into a scalar result without materializing its array.
///
/// # Safety
/// The emitter passes a live VM, a readable CV and a distinct writable
/// temporary whose old value is scalar. A miss leaves both slots intact.
pub(crate) unsafe extern "C" fn jit_split_first(
    vm: *const Vm<'_>,
    delimiter: u8,
    input: *const Zval,
    builtin: u8,
    out: *mut Zval,
) -> usize {
    let Some(consumer) = crate::func::FastBuiltin::from_u8(builtin) else {
        return 0;
    };
    let Some(value) = crate::vm::calls_fast::split::evaluate(
        unsafe { &*vm },
        delimiter,
        unsafe { &*input },
        consumer,
    ) else {
        return 0;
    };
    unsafe { out.write(value) };
    1
}

/// Scalar-replace a one-piece split consumed by a by-value loop. Keep
/// the snapshot's extra string owner even across callbacks.
/// A miss leaves every slot untouched.
///
/// # Safety
/// The emitter passes live slots with distinct outputs and a scalar snapshot
/// slot. A null remaining pointer means the loop consumes a temporary.
/// The input can alias an output, so finish reading it before writing.
pub(crate) unsafe extern "C" fn jit_explode_singleton(
    vm: *const Vm<'_>,
    delimiter: u8,
    input: *const Zval,
    remaining: *mut Zval,
    value: *mut Zval,
    snapshot: *mut Zval,
) -> usize {
    let vm = unsafe { &*vm };
    let Zval::Str(s) = (unsafe { &*input }) else {
        return 0;
    };
    // Bound the duplicate scan on misses, especially for long final fields.
    if s.len() > 128
        || memchr::memchr(delimiter, s).is_some()
        || !vm.can_enter_direct_call()
        || !vm.can_omit_prefix_frame()
        || vm.abandoning
        || (!remaining.is_null()
            && !crate::vm::execute::slot_is_safe_overwrite(unsafe { &*remaining }))
        || !crate::vm::execute::slot_is_safe_overwrite(unsafe { &*value })
    {
        return 0;
    }
    // Match explode_parts, including its interned empty result.
    let piece = if s.is_empty() {
        ZStr::interned_empty()
    } else {
        s.clone()
    };
    unsafe {
        if !remaining.is_null() {
            *remaining = Zval::Arr(ArrayHandle::empty_next_free_1());
        }
        *value = Zval::Str(piece.clone());
        *snapshot = Zval::Str(piece);
    }
    1
}

/// Start a by-value `foreach` on `*arr_slot` directly into an on-stack `JitFeIter`
/// without `FrameCold`.
/// Returns: `0` = started (fall through to `ip + 1`), `1` = empty array (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_reset_r_inline(
    arr_slot: *mut Zval,
    is_tmp: usize,
    fe: *mut JitFeIter,
) -> usize {
    let slot = unsafe { &mut *arr_slot };
    let Zval::Arr(arr) = slot else {
        return 2;
    };
    if arr.is_empty() {
        if is_tmp != 0 {
            if ArrayHandle::strong_count(arr) == 1 {
                return 2;
            }
            *slot = Zval::Undef;
        }
        return 1;
    }
    let owned = if is_tmp != 0 {
        let Zval::Arr(a) = std::mem::take(slot) else {
            unreachable!()
        };
        a
    } else {
        arr.clone()
    };
    let (packed_ptr, packed_len) = match owned.jit_fe_read_slice_ptr() {
        Some((p, len, is_hash)) => (p as usize, len | (usize::from(is_hash) << 63)),
        None => (0, 0),
    };
    let raw = unsafe { std::mem::transmute::<ArrayHandle, usize>(owned) };
    let fe = unsafe { &mut *fe };
    fe.arr_ptr = raw;
    fe.pos = 0;
    fe.packed_ptr = packed_ptr;
    fe.packed_len = packed_len;
    0
}

/// Advance an on-stack `JitFeIter`, writing value into `*dst_val` and optional key into `*dst_key`.
/// Returns: `0` = fetched item (continue at `ip + 1`), `1` = exhausted (jump to `op.jmp`),
/// `2` = miss (run slow path).
pub(crate) unsafe extern "C" fn jit_fe_fetch_r_inline(
    fe: *mut JitFeIter,
    dst_val: *mut Zval,
    dst_key: *mut Zval,
) -> usize {
    let fe = unsafe { &mut *fe };
    if fe.arr_ptr == 0 {
        return if fe.pos == 1 { 1 } else { 2 };
    }
    let dst = unsafe { &mut *dst_val };
    if !crate::vm::execute::can_release_slot(dst) {
        return 2;
    }
    if !dst_key.is_null() && !crate::vm::execute::slot_is_safe_overwrite(unsafe { &*dst_key }) {
        return 2;
    }
    let borrowed = std::mem::ManuallyDrop::new(unsafe {
        std::mem::transmute::<usize, ArrayHandle>(fe.arr_ptr)
    });
    let Some((next, key, value)) = borrowed.next_valid_entry(fe.pos, !dst_key.is_null()) else {
        return 1;
    };
    fe.pos = next;
    *dst = value.unref();
    if !dst_key.is_null() {
        unsafe { *dst_key = key };
    }
    0
}

/// Explicit FE_FREE also releases the iterator TMP. On early native exits
/// the common slot cleanup already owns this job.
pub(crate) unsafe extern "C" fn jit_fe_finish_inline(fe: *mut JitFeIter, slot: *mut Zval) {
    unsafe {
        jit_fe_free_inline(fe);
        *slot = Zval::Undef;
    }
}

/// Release an on-stack `JitFeIter` (no-op if already inactive).
pub(crate) unsafe extern "C" fn jit_fe_free_inline(fe: *mut JitFeIter) {
    let fe = unsafe { &mut *fe };
    let ptr = fe.arr_ptr;
    fe.pos = 0;
    if ptr != 0 {
        fe.arr_ptr = 0;
        fe.packed_ptr = 0;
        fe.packed_len = 0;
        let handle = unsafe { std::mem::transmute::<usize, ArrayHandle>(ptr) };
        drop(handle);
    }
}

/// Fast `UnsetDim` on a plain `Zval::Arr`.
/// Returns `1` = ok, `0` = slow path, `2` = mutated + overflow pending.
/// Fast `\end($this->prop)` for `InitFcallByName("end") + PathBegin($this) + PathObj + SendVarEx + DoFcall`.
/// Moves the array's internal pointer to the last element (separating if shared) and writes the result to `*out`.
/// Returns `1` on hit, `0` on miss (falls back to interpreter).
pub(crate) unsafe extern "C" fn jit_end_this_prop(
    container: *mut Zval,
    out_slot: *mut Zval,
) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *container }) else {
        return 0;
    };
    let arr = ArrayHandle::make_mut(owner);
    arr.end_ip();
    let p = arr.ip();
    let val = arr
        .entry_at(p)
        .map(|(_, v)| v.deref())
        .unwrap_or(Zval::Bool(false));
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    unsafe { *out_slot = val };
    1
}

pub(crate) unsafe extern "C" fn jit_unset_dim(container: *mut Zval, key: *const Zval) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *container }) else {
        return 0;
    };
    let k = match unsafe { &*key } {
        Zval::Long(i) => Key::Int(*i),
        Zval::Str(s) => Key::from_zstr(s),
        _ => return 0,
    };
    if k == Key::Int(0) && owner.try_unset_shared_singleton() {
        return if crate::safepoint::test(crate::safepoint::OVERFLOW) {
            2
        } else {
            1
        };
    }
    if let Some(existing) = owner.get(&k) {
        if !crate::vm::execute::can_release_slot(&existing) {
            return 0;
        }
    } else {
        return 1; // key not present: no-op
    }
    let arr = ArrayHandle::make_mut(owner);
    arr.remove(&k);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fast `InitArray` (empty or 1 plain element).
/// Returns `1` = ok, `0` = slow path, `2` = allocated + overflow pending.
pub(crate) unsafe extern "C" fn jit_init_array(
    key_or_null: *const Zval,
    val_or_null: *mut Zval,
    move_val: usize,
    out: *mut Zval,
) -> usize {
    let mut body = crate::array::ZArray::new();
    if !val_or_null.is_null() {
        let vref = unsafe { &*val_or_null };
        if matches!(vref, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
            return 0;
        }
        let key = if key_or_null.is_null() {
            None
        } else {
            match unsafe { &*key_or_null } {
                Zval::Long(i) => Some(Key::Int(*i)),
                Zval::Str(s) => Some(Key::from_zstr(s)),
                _ => return 0,
            }
        };
        let val = if move_val != 0 {
            unsafe { std::mem::take(&mut *val_or_null) }
        } else {
            vref.clone()
        };
        match key {
            None => {
                body.push(val);
            }
            Some(k) => {
                body.set(k, val);
            }
        }
    }
    let handle = ArrayHandle::new(body);
    unsafe { *out = Zval::Arr(handle) };
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fast `AddArrayElement` onto a freshly-built `Zval::Arr` temporary.
/// Returns `1` = ok, `0` = slow path, `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_add_array_elem(
    arr_slot: *mut Zval,
    key_or_null: *const Zval,
    val_slot: *mut Zval,
    move_val: usize,
) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *arr_slot }) else {
        return 0;
    };
    let vref = unsafe { &*val_slot };
    if matches!(vref, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let key = if key_or_null.is_null() {
        None
    } else {
        match unsafe { &*key_or_null } {
            Zval::Long(i) => Some(Key::Int(*i)),
            Zval::Str(s) => Some(Key::from_zstr(s)),
            _ => return 0,
        }
    };
    if let Some(ref k) = key
        && let Some(existing) = owner.get(k)
        && !crate::vm::execute::can_release_slot(&existing)
    {
        return 0;
    }
    let val = if move_val != 0 {
        unsafe { std::mem::take(&mut *val_slot) }
    } else {
        vref.clone()
    };
    let arr = ArrayHandle::make_mut(owner);
    match key {
        None => {
            arr.push(val);
        }
        Some(k) => {
            arr.set(k, val);
        }
    }
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fast `RopeInit` (`is_init != 0`) and `RopeAdd` (`is_init == 0`) for string/int parts.
/// Returns `1` = ok, `0` = slow path, `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_rope_op(
    dst: *mut Zval,
    part: *const Zval,
    is_init: usize,
) -> usize {
    let dst_ref = unsafe { &mut *dst };
    let part_ref = unsafe { &*part };
    if is_init != 0 {
        if !crate::vm::execute::slot_is_safe_overwrite(dst_ref) {
            return 0;
        }
        let s = match part_ref {
            Zval::Str(s) => s.clone(),
            Zval::Long(n) => ZStr::from_integer(*n),
            _ => return 0,
        };
        *dst_ref = Zval::Str(s);
    } else {
        let Zval::Str(acc) = dst_ref else {
            return 0;
        };
        match part_ref {
            Zval::Str(s) => acc.extend_from_slice(s),
            Zval::Long(n) => acc.extend_from_slice(itoa::Buffer::new().format(*n).as_bytes()),
            _ => return 0,
        }
    }
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fast `BindStatic` inside a frameless closure via `vm.active_closure_obj`.
/// Returns `1` = hit (`*dst` written), `0` = miss.
pub(crate) unsafe extern "C" fn jit_bind_static_frameless(
    vm: *const Vm<'_>,
    idx: usize,
    dst: *mut Zval,
    bind_ref: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let ptr = vm.active_closure_obj;
    if ptr == 0 {
        return 0;
    }
    let obj = unsafe { &*(ptr as *const ZObject) };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(d) = &*extra else {
        return 0;
    };
    let Ok(statics) = d.statics.try_borrow() else {
        return 0;
    };
    let Some(v) = statics.get(idx).filter(|v| !v.is_undef()) else {
        return 0;
    };
    if bind_ref != 0 && !v.is_ref() {
        return 0;
    }
    unsafe { *dst = v.clone() };
    1
}

/// Resolved frameless closure/method call descriptor.
#[repr(C)]
pub(crate) struct ClosureCallTarget {
    pub(crate) entry: usize,
    /// Low 32 bits: `callee_num_slots`; high 32 bits: `callee_num_params`.
    pub(crate) slots_and_params: usize,
    pub(crate) this_obj: *const ZObject,
    pub(crate) prev_closure_obj: usize,
}

/// Check whether a `ZObject` is callable (`Closure` or class with `__invoke`).
pub(crate) unsafe extern "C" fn jit_is_callable_obj(obj_ptr: *const ZObject) -> usize {
    let obj = unsafe { &*obj_ptr };
    if let Ok(extra) = obj.extra.try_borrow()
        && matches!(&*extra, crate::object::Extra::Closure(_))
    {
        return 1;
    }
    usize::from(obj.ce.magic.invoke.is_some())
}

/// Inspect a `ZObject` closure for direct frameless `InitDynamicCall` dispatch.
/// If not yet compiled, eagerly compiles it framelessly (1-hop) on demand!
/// Sets `vm.active_closure_obj = obj_ptr` and writes `out` (returning `1`).
pub(crate) unsafe extern "C" fn jit_prepare_closure_call(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    nargs: usize,
    out: *mut ClosureCallTarget,
) -> usize {
    let obj = unsafe { &*obj_ptr };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(c) = &*extra else {
        return 0;
    };
    if c.magic_name.is_some() || c.fake || c.extra_named {
        return 0;
    }
    let crate::func::FuncBody::User(oa) = &c.func.body else {
        return 0;
    };
    let num_params = c.func.num_params();
    if num_params > oa.num_slots as usize
        || !c.func.accepts_positional_values(nargs.min(num_params))
    {
        return 0;
    }
    let vm = unsafe { &mut *vm };
    // A materialized native closure recovers its called class from the
    // receiver or lexical scope. A forwarded static closure can differ.
    if let Some(called) = &c.called_scope
        && c.this
            .as_ref()
            .map(|o| o.ce())
            .or(c.scope.as_ref())
            .map(|ce| ce.id)
            != Some(called.id)
    {
        return 0;
    }
    let mut entry = oa.jit().frameless_entry.get();
    if entry != 0
        && !oa
            .jit()
            .check_or_bind_scope(c.scope.as_ref().map(|ce| ce.id))
    {
        return 0;
    }
    if entry == 0 {
        entry = oa
            .jit()
            .compile_frameless_now(vm, &c.func, oa, c.scope.clone(), c.this.as_ref());
        if entry == 0 {
            return 0;
        }
    }
    let this_obj = c.this.as_ref().map_or(std::ptr::null(), ZObj::as_ptr);
    let num_slots = oa.num_slots as usize;
    drop(extra);
    let prev = vm.active_closure_obj;
    vm.active_closure_obj = obj_ptr as usize;
    crate::kernel::stack::set_active_closure(obj_ptr as usize);
    unsafe {
        (*out) = ClosureCallTarget {
            entry,
            slots_and_params: (num_params << 32) | num_slots,
            this_obj,
            prev_closure_obj: prev,
        };
    }
    1
}

/// Restore `vm.active_closure_obj` after a direct frameless closure call.
pub(crate) unsafe extern "C" fn jit_restore_closure_obj(vm: *mut Vm<'_>, prev: usize) {
    let vm = unsafe { &mut *vm };
    vm.active_closure_obj = prev;
    crate::kernel::stack::set_active_closure(prev);
}

/// Metadata owned by a compiled `FramelessMethod` so lazy frame materialization
/// (`jit_frameless_materialize`) can seamlessly reconstruct a real PHP `Frame`
/// at any opcode boundary on slow path, warning, or exception.
pub(crate) struct FramelessMeta {
    pub(crate) func: crate::func::FuncRef,
    pub(crate) oa: crate::opcode::OpArrayRef,
    pub(crate) scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
    pub(crate) num_slots: u32,
    pub(crate) fe_iter_tmps: Box<[u32]>,
    pub(crate) consecutive_exits: std::cell::Cell<u32>,
    /// Observation window used after the last unsuccessful frameless probe.
    pub(crate) retry_delay: std::cell::Cell<u16>,
}

/// The low word is the caller IP after the call (zero for synchronous VM
/// clients). The high word holds the argument count (16 bits), one plus
/// the caller's temporary receiver slot (14 bits, zero if absent), and two
/// flags. Compiled callers have at most 512 slots and frameless callees
/// have at most 128 locals plus one extra argument on VM entry.
pub(crate) const EXTRA_SCALAR_SLOT: usize = 1 << 63;
pub(crate) const BORROWED_THIS: usize = 1 << 62;

pub(crate) fn pack_frameless_call(
    caller_resume_ip: usize,
    nargs: usize,
    borrowed_this: bool,
    receiver_tmp: Option<u32>,
) -> usize {
    debug_assert!(u32::try_from(caller_resume_ip).is_ok() && u16::try_from(nargs).is_ok());
    let slot = receiver_tmp.map_or(0, |i| i as usize + 1);
    debug_assert!(slot < 1 << 14 && !(slot != 0 && borrowed_this));
    (slot << 48) | (nargs << 32) | caller_resume_ip | if borrowed_this { BORROWED_THIS } else { 0 }
}

/// Packet passed to `jit_frameless_materialize`.
#[repr(C)]
pub(crate) struct MaterializePacket {
    pub(crate) slots: *mut Zval,
    pub(crate) this_obj: *const ZObject,
    pub(crate) fe_iters: *mut JitFeIter,
    pub(crate) out_ret: *mut Zval,
    pub(crate) call_info: usize,
}

/// Return the thread-local `VmStackHeader` base pointer (`sp` at +0, `cap` at +8,
/// `has_holes` at +16, `slots_base` at +64) for 7-instruction native bump allocation.
pub(crate) unsafe extern "C" fn jit_ensure_vm_stack_hdr() -> *mut u8 {
    crate::kernel::stack::ensure_vm_stack_hdr()
}

/// Slow-path release of `VmStack` slots when `hdr.has_holes != 0`.
pub(crate) unsafe extern "C" fn jit_free_vm_stack_slots_slow(slots: *mut Zval, count: usize) {
    if let Some(nn) = std::ptr::NonNull::new(slots) {
        unsafe { crate::kernel::stack::free_frame_slots(nn, count) };
    }
}

/// Cleanup remaining non-scalar `Zval`s in `slots[0..count]` back to `Zval::Undef`
/// on frameless return and drain any queued PHP destructors.
/// Returns `0` on clean exit, `1` if a destructor raised an exception/bailout.
pub(crate) unsafe extern "C" fn jit_reset_frameless_slots(
    vm: *mut Vm<'_>,
    slots: *mut Zval,
    count: usize,
) -> usize {
    let slice = unsafe { std::slice::from_raw_parts_mut(slots, count) };
    for slot in slice {
        if !matches!(slot, Zval::Undef) {
            let old = std::mem::take(slot);
            drop(old);
        }
    }
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    usize::from(
        vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.abandoning
            || vm.delayed_oom.is_some(),
    )
}

/// Stack-allocated shadow link for nested Frameless-to-Frameless direct calls.
/// Linked into `VmStackHeader::frameless_top` before invoking a child frameless
/// callee; drained outermost-to-innermost on lazy materialization.
#[repr(C)]
pub(crate) struct FramelessLink {
    pub(crate) prev: usize,
    pub(crate) meta: *const FramelessMeta,
    pub(crate) pkt: *const MaterializePacket,
    pub(crate) call_ip: usize,
    pub(crate) closure_obj: usize,
    pub(crate) materialized: usize,
}

/// Build and push one real `Frame` from an active frameless execution packet.
unsafe fn push_materialized_frameless_frame(
    vm: &mut Vm<'_>,
    meta: &FramelessMeta,
    ip: usize,
    pkt: &MaterializePacket,
    closure_obj: usize,
) -> usize {
    let nargs = (pkt.call_info >> 32) as u16 as u32;
    let receiver_slot =
        ((pkt.call_info & !(EXTRA_SCALAR_SLOT | BORROWED_THIS)) >> 48).checked_sub(1);
    let extra_scalar = pkt.call_info & EXTRA_SCALAR_SLOT != 0;
    let num_params = meta.func.num_params();
    let extra_general = if !extra_scalar && (nargs as usize) > num_params {
        (nargs as usize) - num_params
    } else {
        0
    };
    let n = meta.num_slots as usize + usize::from(extra_scalar);
    let mut frame_slots = crate::value_buffer::ValueBuffer::undef(n);
    let src = unsafe { std::slice::from_raw_parts_mut(pkt.slots, n + extra_general) };
    for (dst, s) in frame_slots.iter_mut().zip(src[..n].iter_mut()) {
        if !matches!(s, Zval::Undef) {
            *dst = std::mem::take(s);
        }
    }
    let this = if pkt.this_obj.is_null() {
        None
    } else if let Some(slot) = receiver_slot {
        // Outer frames are already present, including materialized parents.
        // INIT_METHOD_CALL consumes the object even if the result reuses
        // its slot. Move it before any PHP code can inspect either frame.
        let caller = vm.frames.last_mut().unwrap();
        let Zval::Obj(owner) = std::mem::take(&mut caller.slots[slot]) else {
            unreachable!("guarded temporary receiver");
        };
        debug_assert_eq!(owner.as_ptr(), pkt.this_obj);
        Some(owner)
    } else if let Some((_, owner)) = vm
        .jit_pending_receiver
        .take_if(|(slots, _)| *slots == pkt.slots as usize)
    {
        // Transfer the VM entry's handle exactly once. Nested native calls
        // have distinct slot ranges even when they share this receiver.
        debug_assert_eq!(owner.as_ptr(), pkt.this_obj);
        Some(owner)
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (pkt.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    let called_scope = this
        .as_ref()
        .map(|o| o.ce().clone())
        .or_else(|| meta.scope.clone());
    let mut frame = crate::vm::Frame::with_slots_and_scope(
        meta.func.clone(),
        Some(meta.oa.clone()),
        frame_slots,
        meta.scope.clone(),
    );
    frame.ip = ip as u32;
    frame.num_args = nargs;
    if extra_scalar {
        frame.flags |= crate::vm::fflags::EXTRA_SCALAR;
    } else if extra_general > 0 {
        for s in &mut src[n..n + extra_general] {
            frame.args.push(std::mem::take(s));
        }
    }
    frame.this = this;
    if pkt.call_info & BORROWED_THIS != 0 {
        frame.flags |= crate::vm::fflags::BORROWED_THIS;
    }
    frame.called_scope = called_scope;
    frame.flags |= crate::vm::fflags::NESTED;
    if meta.func.is_closure() && closure_obj != 0 {
        let abi = ZvalAbi::get();
        let rc_ptr = closure_obj - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        frame.closure = Some((*borrowed).clone());
    }
    if !pkt.fe_iters.is_null() && !meta.fe_iter_tmps.is_empty() {
        let fe_slice =
            unsafe { std::slice::from_raw_parts_mut(pkt.fe_iters, meta.fe_iter_tmps.len()) };
        for (fe, &iter_tmp) in fe_slice.iter_mut().zip(meta.fe_iter_tmps.iter()) {
            let pos = fe.pos;
            let arr = if fe.arr_ptr != 0 {
                unsafe { std::mem::transmute::<usize, ArrayHandle>(fe.arr_ptr) }
            } else if pos == 1 {
                // Restore the normal VM iterator for exception cleanup and
                // nested resumes. The first (and only) element was consumed.
                let slot = &mut frame.slots[iter_tmp as usize];
                let piece = std::mem::replace(slot, Zval::Long(0));
                ArrayHandle::new(ZArray::from_exact_values(std::iter::once(piece)))
            } else {
                continue;
            };
            fe.arr_ptr = 0;
            fe.pos = 0;
            fe.packed_ptr = 0;
            fe.packed_len = 0;
            frame
                .cold_mut()
                .iters
                .push((iter_tmp, crate::vm::iter::FeIter::Arr { arr, pos }));
        }
    }
    if let Some(caller) = vm.frames.last_mut() {
        let caller_resume_ip = pkt.call_info as u32;
        if caller_resume_ip != 0 {
            caller.ip = caller_resume_ip;
        }
        frame.call_line = caller.line();
    }
    let base = vm.frames.len();
    vm.frames.push(frame);
    base
}

/// Drain any active outer frameless links and push their real `Frame`s
/// outermost-to-innermost so backtraces, exceptions, and fibers see the
/// exact PHP call stack.
unsafe fn materialize_frameless_chain(vm: &mut Vm<'_>) {
    let mut cur = crate::kernel::stack::take_frameless_top();
    if cur == 0 {
        return;
    }
    let mut links: Vec<*mut FramelessLink> = Vec::new();
    while cur != 0 {
        let link = unsafe { &mut *(cur as *mut FramelessLink) };
        if link.materialized == 0 {
            link.materialized = 1;
            links.push(cur as *mut FramelessLink);
        }
        cur = link.prev;
    }
    for &link_ptr in links.iter().rev() {
        let link = unsafe { &*link_ptr };
        let meta = unsafe { &*link.meta };
        let pkt = unsafe { &*link.pkt };
        unsafe {
            push_materialized_frameless_frame(vm, meta, link.call_ip + 1, pkt, link.closure_obj);
        }
    }
}

/// Resume a parent frameless function that was lazily materialized while its
/// nested frameless child was running.
pub(crate) unsafe extern "C" fn jit_resume_materialized_parent(
    vm: *mut Vm<'_>,
    child_status: usize,
    child_ret_ptr: *mut Zval,
    ret_dst_or_unused: usize,
    parent_out_ret: *mut Zval,
    parent_meta: *const FramelessMeta,
) -> usize {
    let vm = unsafe { &mut *vm };
    let child_ret = unsafe { std::mem::take(&mut *child_ret_ptr) };
    if vm.frames.is_empty() {
        drop(child_ret);
        return METHOD_EXIT_FRAME_DONE;
    }
    let parent_fi = vm.frames.len() - 1;
    if child_status == METHOD_EXIT_RETURN
        && vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && !vm.abandoning
        && vm.delayed_oom.is_none()
    {
        if ret_dst_or_unused != usize::MAX {
            vm.frames[parent_fi].slots[ret_dst_or_unused] = child_ret;
        } else {
            drop(child_ret);
        }
    } else {
        drop(child_ret);
    }
    let saved_nested = std::mem::replace(&mut vm.nested_ret, Zval::Undef);
    let saved_closure = std::mem::replace(&mut vm.active_closure_obj, 0);
    crate::kernel::stack::set_active_closure(0);
    vm.jit_materialization_depth += 1;
    vm.execute(parent_fi);
    vm.jit_materialization_depth -= 1;
    vm.active_closure_obj = saved_closure;
    crate::kernel::stack::set_active_closure(saved_closure);
    let ret_val = std::mem::replace(&mut vm.nested_ret, saved_nested);
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        drop(ret_val);
        return METHOD_EXIT_FRAME_DONE;
    }
    let meta = unsafe { &*parent_meta };
    meta.oa.jit().note_frameless_materialize(vm, meta);
    unsafe { *parent_out_ret = ret_val };
    METHOD_EXIT_RETURN
}

/// Lazily materialize a real PHP `Frame` on `vm.frames` from a running frameless
/// JIT activation at bytecode `ip`, move `slots[0..num_slots]` and any active
/// on-stack `fe_iters` into it (leaving `slots` all `Zval::Undef` and `fe_iters`
/// empty), execute the remainder of the call via `vm.execute`, and write the
/// return value to `*out_ret`.
///
/// Returns `METHOD_EXIT_RETURN` on normal completion, `METHOD_EXIT_FRAME_DONE`
/// if an exception/exit/bailout occurred.
pub(crate) unsafe extern "C" fn jit_frameless_materialize(
    vm: *mut Vm<'_>,
    meta: *const FramelessMeta,
    ip: usize,
    pkt: *const MaterializePacket,
) -> usize {
    let vm = unsafe { &mut *vm };
    let meta = unsafe { &*meta };
    let pkt = unsafe { &*pkt };
    unsafe { materialize_frameless_chain(vm) };
    let base =
        unsafe { push_materialized_frameless_frame(vm, meta, ip, pkt, vm.active_closure_obj) };
    let saved_nested = std::mem::replace(&mut vm.nested_ret, Zval::Undef);
    let saved_closure = std::mem::replace(&mut vm.active_closure_obj, 0);
    crate::kernel::stack::set_active_closure(0);
    vm.jit_materialization_depth += 1;
    // A committed release resumes after the operation. Run pending
    // destructors with the complete caller chain before its next instruction.
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    vm.execute(base);
    vm.jit_materialization_depth -= 1;
    vm.active_closure_obj = saved_closure;
    crate::kernel::stack::set_active_closure(saved_closure);
    let ret_val = std::mem::replace(&mut vm.nested_ret, saved_nested);
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        drop(ret_val);
        return METHOD_EXIT_FRAME_DONE;
    }
    meta.oa.jit().note_frameless_materialize(vm, meta);
    unsafe { *pkt.out_ret = ret_val };
    METHOD_EXIT_RETURN
}

/// Polymorphic `FetchObjR` fallback for AST hierarchies (CommonMark, PHP-Parser)
/// when a cached monomorphic `ce_id` misses. Avoids `jit_exec_op_slow` and
/// `jit_frameless_materialize`. Returns `1` on hit (writing cloned value to `*out`),
/// `0` on slow path.
pub(crate) unsafe extern "C" fn jit_fetch_obj_r_poly(
    vm: *mut Vm<'_>,
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_id_plus_1: usize,
    out: *mut Zval,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let ce = o.ce();
    if ce.has_internal_property_handlers
        || o.flags() & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT) != 0
    {
        return 0;
    }
    let name = unsafe { &*name_ptr };
    let scope = scope_id_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let vm = unsafe { &mut *vm };
    let crate::vm::objects::PropLookup::Slot(slot, info) =
        vm.prop_lookup_inner(ce, name.as_bytes(), scope.as_ref(), false)
    else {
        return 0;
    };
    if info.is_virtual() || info.has_hooks() {
        return 0;
    }
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let Some(v) = props.get(slot) else {
        return 0;
    };
    if matches!(v, Zval::Undef | Zval::Ref(_)) {
        return 0;
    }
    unsafe { out.write(v.clone()) };
    1
}

/// Fast `AssignStaticProp` for resolved non-hooked static property cells.
/// Returns `1` on hit, `0` on slow path.
pub(crate) unsafe extern "C" fn jit_assign_static_prop(
    cell_ptr: *const std::cell::RefCell<Zval>,
    rhs_slot: *mut Zval,
    is_tmp: usize,
) -> usize {
    let cell = unsafe { &*cell_ptr };
    let Ok(mut slot) = cell.try_borrow_mut() else {
        return 0;
    };
    if !crate::vm::execute::can_release_slot(&slot) {
        return 0;
    }
    let val = if is_tmp != 0 {
        std::mem::replace(unsafe { &mut *rhs_slot }, Zval::Undef)
    } else {
        unsafe { (&*rhs_slot).clone() }
    };
    *slot = val;
    1
}

/// Fast `Cast` for plain non-NaN values (`CAST_STRING`, `CAST_LONG`, `CAST_BOOL`,
/// `CAST_ARRAY`, `CAST_DOUBLE`). Returns `1` on hit (writing owned value to `*out`),
/// `0` on slow path.
pub(crate) unsafe extern "C" fn jit_cast_plain<const SPECULATIVE: bool>(
    src_ptr: *const Zval,
    cast_kind: usize,
    out: *mut Zval,
) -> usize {
    use crate::compile::expr::{CAST_ARRAY, CAST_BOOL, CAST_DOUBLE, CAST_LONG, CAST_STRING};
    let v = unsafe { &*src_ptr };
    if matches!(v, Zval::Undef | Zval::Ref(_)) {
        return 0;
    }
    if matches!(v, Zval::Double(d) if d.is_nan()) {
        return 0;
    }
    let res = match cast_kind as u32 {
        CAST_STRING => match v {
            Zval::Str(s) => Zval::Str(s.clone()),
            Zval::Null | Zval::Bool(false) => Zval::Str(ZStr::empty()),
            Zval::Bool(true) => Zval::Str(ZStr::from("1")),
            Zval::Long(n) => Zval::Str(ZStr::from_integer(*n)),
            _ => return 0,
        },
        CAST_LONG => match v {
            Zval::Long(n) => Zval::Long(*n),
            Zval::Bool(b) => Zval::Long(*b as i64),
            Zval::Null => Zval::Long(0),
            _ => return 0,
        },
        CAST_DOUBLE => match v {
            Zval::Double(d) => Zval::Double(*d),
            Zval::Long(n) => Zval::Double(*n as f64),
            Zval::Bool(b) => Zval::Double(if *b { 1.0 } else { 0.0 }),
            Zval::Null => Zval::Double(0.0),
            _ => return 0,
        },
        CAST_BOOL => match v {
            Zval::Bool(b) => Zval::Bool(*b),
            Zval::Null => Zval::Bool(false),
            Zval::Long(n) => Zval::Bool(*n != 0),
            Zval::Double(d) => Zval::Bool(*d != 0.0),
            Zval::Str(s) => {
                let b = s.as_bytes();
                Zval::Bool(!b.is_empty() && b != b"0")
            }
            Zval::Arr(a) => Zval::Bool(!a.is_empty()),
            Zval::Obj(o) if !o.ce().has_internal_handlers => Zval::Bool(true),
            _ => return 0,
        },
        CAST_ARRAY => match v {
            Zval::Arr(a) => Zval::Arr(a.clone()),
            Zval::Null => Zval::new_arr(),
            Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_) => {
                let mut a = crate::array::ZArray::new();
                a.push(v.clone());
                Zval::arr(a)
            }
            _ => return 0,
        },
        _ => return 0,
    };
    // An allocation during argument evaluation must not allow the fused
    // builtin to run past a pending memory error. Replay from INIT instead.
    if SPECULATIVE
        && matches!(res, Zval::Str(_))
        && crate::safepoint::test(crate::safepoint::OVERFLOW)
    {
        return 0;
    }
    unsafe { out.write(res) };
    1
}

/// Fast `AssertCheck`: returns `1` if `zend.assertions == 1`, `0` otherwise.
pub(crate) unsafe extern "C" fn jit_assertions_enabled(vm: *const Vm<'_>) -> usize {
    let vm = unsafe { &*vm };
    usize::from(vm.assertions == 1)
}

/// Silence unused import warnings for items used by loop_jit / func_jit.
#[allow(dead_code)]
fn _keep_imports(_: (&Op, &Key, &PropertyWrite, ClassId)) {}
