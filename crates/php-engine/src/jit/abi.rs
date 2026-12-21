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

    // `ZObject` direct-access layout for zero-C-call OOP & PIC dispatch!
    pub(crate) zobj_fast_layout: bool,
    /// Byte delta from `Zval::Obj` raw payload (`*const RcInner<ZObject>`) to `*const ZObject`.
    pub(crate) zobj_rc_delta: u32,
    pub(crate) zobj_ce_off: u32,
    pub(crate) zobj_flags_off: u32,
    /// Byte offset from the raw `Rc<ClassEntry>` pointer to `ClassEntryData::id: u32`.
    pub(crate) ce_rc_id_off: u32,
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
}

static ZVAL_ABI: LazyLock<ZvalAbi> = LazyLock::new(ZvalAbi::detect);

#[inline]
fn raw_bytes_16<T>(val: &T) -> [u8; 16] {
    assert_eq!(std::mem::size_of::<T>(), 16);
    unsafe { std::ptr::read(val as *const T as *const [u8; 16]) }
}

#[inline]
fn raw_u64x2<T>(val: &T) -> [u64; 2] {
    assert_eq!(std::mem::size_of::<T>(), 16);
    unsafe { std::ptr::read(val as *const T as *const [u64; 2]) }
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

        let b_undef = raw_bytes_16(&undef);
        let b_null = raw_bytes_16(&null);
        let b_bfalse = raw_bytes_16(&bfalse);
        let b_btrue = raw_bytes_16(&btrue);
        let b_long = raw_bytes_16(&long);
        let b_double = raw_bytes_16(&double);
        let b_str = raw_bytes_16(&s);
        let b_arr = raw_bytes_16(&arr);
        let b_ref = raw_bytes_16(&r);

        let u_long = raw_u64x2(&long);
        let u_double = raw_u64x2(&double);

        assert_eq!(u_long[1], MAGIC_I64 as u64, "Zval::Long payload offset");
        assert_eq!(
            u_double[1],
            MAGIC_F64.to_bits(),
            "Zval::Double payload offset"
        );
        assert!(b_str[0] < 16, "Zval::Str tag must be in 0..16");

        let tag_undef = b_undef[0];
        let tag_null = b_null[0];
        let tag_bool = b_bfalse[0];
        assert_eq!(b_btrue[0], tag_bool, "Zval::Bool tag consistency");
        let bool_byte_offset = (1..16)
            .find(|&i| b_bfalse[i] == 0 && b_btrue[i] == 1)
            .expect("Zval::Bool payload byte") as u32;
        let tag_long = b_long[0];
        let tag_double = b_double[0];
        let tag_arr = b_arr[0];
        let tag_ref = b_ref[0];

        // Probe Zval::Obj + ZObject direct offsets (both Inline and Heap ObjectProps).
        let (
            tag_obj,
            slot_tag_obj_probed,
            zobj_fast_layout,
            zobj_rc_delta,
            zobj_ce_off,
            zobj_flags_off,
            ce_rc_id_off,
            zobj_props_borrow_off,
            zobj_props_tag_off,
            zobj_props_inline_off,
            zobj_props_ptr_off,
            zobj_props_len_off,
        ) = {
            const PROBE_CE_ID: u32 = 0x5A3C_7E91;
            let dummy_ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
                PROBE_CE_ID,
                ZStr::empty(),
            ));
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
            let b_obj = raw_bytes_16(&obj_val);
            let u_obj = raw_u64x2(&obj_val);
            let tag_obj = b_obj[0];
            let slot_tag_obj_probed = if std::mem::size_of::<ArraySlot<Zval>>() == 16 {
                let s_obj = ArraySlot::new(Zval::Obj(obj_heap.clone()));
                raw_bytes_16(&s_obj)[0]
            } else {
                0
            };

            let rc_delta = (obj_ptr as usize).checked_sub(u_obj[1] as usize);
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

            if let (Some(rd), Some(cid), Some(po), Some(lo), Some(bo), Some(to), Some(io)) = (
                rc_delta, ce_id_off, ptr_off, len_off, borrow_off, tag_off, inline_off,
            ) && borrow_verified
                && inline_verified
                && rd <= 64
            {
                (
                    tag_obj,
                    slot_tag_obj_probed,
                    true,
                    rd as u32,
                    ce_off,
                    flags_off,
                    cid,
                    bo,
                    to,
                    io,
                    po,
                    lo,
                )
            } else {
                (
                    tag_obj,
                    slot_tag_obj_probed,
                    false,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                )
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

        // Probe `ArraySlot<Zval>` layout.
        let slot_size_16 = std::mem::size_of::<ArraySlot<Zval>>() == 16;
        let (
            slot_tag_long,
            slot_tag_double,
            slot_tag_bool,
            slot_tag_null,
            slot_scalar_tag_mask,
            slot_raw_long_tag_word,
            slot_raw_double_tag_word,
            slot_raw_bool_false,
            slot_raw_bool_true,
            slot_raw_null,
            slot_bool_byte_offset,
        ) = if slot_size_16 {
            let sl = ArraySlot::new(Zval::Long(MAGIC_I64));
            let sd = ArraySlot::new(Zval::Double(MAGIC_F64));
            let sbf = ArraySlot::new(Zval::Bool(false));
            let sbt = ArraySlot::new(Zval::Bool(true));
            let sn = ArraySlot::new(Zval::Null);
            let sh = ArraySlot::<Zval>::hole();

            let bl = raw_bytes_16(&sl);
            let bd = raw_bytes_16(&sd);
            let bbf = raw_bytes_16(&sbf);
            let bbt = raw_bytes_16(&sbt);
            let bn = raw_bytes_16(&sn);
            let bh = raw_bytes_16(&sh);

            let ul = raw_u64x2(&sl);
            let ud = raw_u64x2(&sd);

            let same_payload = ul[1] == MAGIC_I64 as u64
                && ud[1] == MAGIC_F64.to_bits()
                && bbf[0] == bbt[0]
                && bl[0] < 32
                && bd[0] < 32
                && bbf[0] < 32
                && bn[0] < 32
                && bh[0] != bl[0]
                && bh[0] != bd[0]
                && bh[0] != bbf[0]
                && bh[0] != bn[0];

            if same_payload {
                let s_bool_off = (1..16).find(|&i| bbf[i] == 0 && bbt[i] == 1).unwrap_or(1) as u32;
                let mask = (1u32 << bl[0]) | (1u32 << bd[0]) | (1u32 << bbf[0]) | (1u32 << bn[0]);
                (
                    bl[0],
                    bd[0],
                    bbf[0],
                    bn[0],
                    mask,
                    ul[0],
                    ud[0],
                    raw_u64x2(&sbf),
                    raw_u64x2(&sbt),
                    raw_u64x2(&sn),
                    s_bool_off,
                )
            } else {
                (0, 0, 0, 0, 0, 0, 0, [0; 2], [0; 2], [0; 2], 0)
            }
        } else {
            (0, 0, 0, 0, 0, 0, 0, [0; 2], [0; 2], [0; 2], 0)
        };

        // Ensure PhpStringHeader::len offset is 16 as expected by JIT strlen.
        assert_eq!(std::mem::offset_of!(PhpStringHeader, len), 16);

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
            raw_undef: raw_u64x2(&undef),
            raw_null: raw_u64x2(&null),
            raw_bool_false: raw_u64x2(&bfalse),
            raw_bool_true: raw_u64x2(&btrue),
            raw_long_tag_word: u_long[0],
            raw_double_tag_word: u_double[0],
            bool_byte_offset,
            slot_size_16: slot_size_16 && slot_scalar_tag_mask != 0,
            slot_tag_long,
            slot_tag_double,
            slot_tag_bool,
            slot_tag_null,
            slot_tag_obj: slot_tag_obj_probed,
            slot_scalar_tag_mask,
            slot_raw_long_tag_word,
            slot_raw_double_tag_word,
            slot_raw_bool_false,
            slot_raw_bool_true,
            slot_raw_null,
            slot_bool_byte_offset,
            zobj_fast_layout,
            zobj_rc_delta,
            zobj_ce_off,
            zobj_flags_off,
            ce_rc_id_off,
            zobj_props_borrow_off,
            zobj_props_tag_off,
            zobj_props_inline_off,
            zobj_props_ptr_off,
            zobj_props_len_off,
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
        None => PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        },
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
        None => PackedView {
            ptr: std::ptr::null_mut(),
            len: 0,
        },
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

/// Silence unused import warnings for items used by loop_jit / func_jit.
#[allow(dead_code)]
fn _keep_imports(_: (&Op, &Key, &PropertyWrite, ClassId)) {}
