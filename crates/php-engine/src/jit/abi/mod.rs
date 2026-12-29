//! Runtime-verified ABI layout constants and C-ABI bridge helpers for the JIT.
//!
//! Instead of hardcoding rustc's enum discriminant numbering for `Zval` or
//! `ArraySlot<Zval>`, `ZvalAbi::get()` probes real instances once at process
//! startup and verifies every tag byte and payload offset.

mod builtins;
mod calls;
mod dim;
mod iter;
mod objects;
mod slots;

// Keep the ABI surface stable for emitters on both architectures.
pub(crate) use builtins::*;
pub(crate) use calls::*;
pub(crate) use dim::*;
pub(crate) use iter::*;
pub(crate) use objects::*;
pub(crate) use slots::*;

use std::sync::LazyLock;

use crate::array::{ArrayHandle, Key, ZArray};
use crate::array_storage::ArraySlot;
use crate::kernel::string::PhpStringHeader;
use crate::object::{ZObj, ZObject};
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

/// Runtime-verified 16-byte layout of `Zval`, `ArraySlot<Zval>`, and `ZObject`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZvalAbi {
    pub(super) frame: Option<FrameLayout>,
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
    pub(crate) slot_tag_read: u8,
    pub(crate) slot_read_fast: bool,
    pub(crate) slot_read_rc_delta: u32,
    pub(crate) slot_inline_matches_zval: bool,
    /// `ArraySlot<Key>` inside 32-byte `Bucket`: `Key::Str(s)` matches `Zval::Str(s)`
    /// bit-for-bit, `Key::Int(i)` has tag `key_tag_int` and payload `i` at offset 8,
    /// and `bucket_key_minus_val` is `+16` or `-16`.
    pub(crate) slot_key_matches_zval: bool,
    pub(crate) key_tag_int: u8,
    pub(crate) bucket_key_minus_val: isize,
    // `ZObject` direct-access layout for zero-C-call OOP & PIC dispatch!
    pub(crate) zobj_fast_layout: bool,
    /// Byte delta from `Zval::Obj` raw payload (`*const FlexRcInner<ZObject, Zval>`) to `*const ZObject`.
    pub(crate) zobj_rc_delta: u32,
    pub(crate) zobj_ce_off: u32,
    pub(crate) zobj_flags_off: u32,
    /// Byte offset from the raw `Rc<ClassEntry>` pointer to `ClassEntryData::id: u32`.
    pub(crate) ce_rc_id_off: u32,
    /// Byte offset from the raw `Rc<ClassEntry>` pointer to `ClassEntryData::flags: u32`.
    pub(crate) ce_rc_flags_off: u32,
    /// TailCell metadata relative to ZObject. Both fields are 32 bits.
    pub(crate) zobj_props_borrow_off: u32,
    pub(crate) zobj_props_len_off: u32,
    /// Constant displacement to the first declared slot in this slab.
    pub(crate) zobj_props_tail_off: u32,
    /// Byte offset inside `ZObject` of `slot_flags_inline: Cell<u32>`.
    pub(crate) zobj_slot_flags_off: u32,
    /// Byte offset inside `ZObject` of `gc_idx: Cell<u32>`.
    pub(crate) zobj_gc_idx_off: u32,
    /// Direct `Zval::Ref` -> `Reference.val` layout for inline `foreach` deref.
    pub(crate) zref_fast_layout: bool,
    pub(crate) zref_rc_delta: u32,
    pub(crate) zref_borrow_off: u32,
    pub(crate) zref_val_off: u32,
    #[cfg(target_arch = "aarch64")]
    pub(super) zref_sources: Option<(u32, u32)>,
    /// Runtime-verified: `*(w1 as *const usize)` is the `usize` strong refcount
    /// for `Zval::Str`, `Zval::Arr`, and `Zval::Obj`.
    pub(crate) fast_rc_at_zero: bool,
}

static ZVAL_ABI: LazyLock<ZvalAbi> = LazyLock::new(ZvalAbi::detect);

/// Locate the borrow flag and live length of the typed property sources.
/// Vec guarantees a pointer, capacity and length, in unspecified order.
/// With a nonzero reservation only the length can be zero. Decline the
/// specialization unless both container layouts can be verified.
#[cfg(target_arch = "aarch64")]
fn reference_source_offsets() -> Option<(u32, u32)> {
    use std::cell::RefCell;
    type Sources = Vec<crate::class::PropInfoRef>;
    let sources = RefCell::new(Sources::with_capacity(4));
    let base = std::ptr::from_ref(&sources);
    if size_of::<Sources>() != 3 * size_of::<usize>()
        || size_of::<RefCell<Sources>>() != 4 * size_of::<usize>()
        || sources.as_ptr().addr() != base.addr() + size_of::<usize>()
    {
        return None;
    }
    // The only word outside the Vec must track the RefCell borrow.
    let flag = base.cast::<isize>();
    let values = sources.borrow();
    // SAFETY: the layout checks above cover all four initialized words.
    let words = unsafe { sources.as_ptr().cast::<[usize; 3]>().read() };
    if unsafe { flag.read() } != 1
        || !words.contains(&values.as_ptr().addr())
        || !words.contains(&values.capacity())
    {
        return None;
    }
    drop(values);
    if unsafe { flag.read() } != 0 {
        return None;
    }
    let len = words.iter().position(|&word| word == 0)?;
    let borrow = std::mem::offset_of!(crate::zval::Reference, sources);
    Some((
        borrow as u32,
        (borrow + (len + 1) * size_of::<usize>()) as u32,
    ))
}

/// Native string offsets return the same immortal, interned byte strings
/// as the VM. Copy only initialized fields, including the byte-specific
/// UTF-8 flag. No request-local string or refcount is retained here.
pub(super) static BYTE_STRINGS: LazyLock<[[usize; 2]; 256]> = LazyLock::new(|| {
    std::array::from_fn(|byte| {
        let value = Zval::Str(ZStr::one_byte(byte as u8));
        let tag = tag_byte(&value);
        assert!(tag < 16 && tag & 4 != 0);
        [tag as usize, owner_ptr(&value) as usize]
    })
});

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

        // Verify the same tail displacement for short and wide objects.
        let (
            tag_obj,
            zobj_fast_layout,
            zobj_rc_delta,
            zobj_ce_off,
            zobj_flags_off,
            ce_rc_id_off,
            ce_rc_flags_off,
            zobj_props_borrow_off,
            zobj_props_tail_off,
            zobj_props_len_off,
        ) = {
            const PROBE_CE_ID: u32 = 0x5A3C_7E91;
            const PROBE_CE_FLAGS: u32 = 0x2468_1357;
            let mut dummy_data = crate::class::ClassEntry::placeholder(PROBE_CE_ID, ZStr::empty());
            dummy_data.flags = PROBE_CE_FLAGS;
            let dummy_ce = crate::class::ClassEntry::shared(dummy_data);
            let obj_five = ZObj::new_unregistered_for_probe(
                dummy_ce.clone(),
                vec![
                    Zval::Long(0x0102_0304),
                    Zval::Long(0x0506_0708),
                    Zval::Long(0x090A_0B0C),
                    Zval::Long(0x0D0E_0F10),
                    Zval::Long(0x1112_1314),
                ],
            );
            let obj_one = ZObj::new_unregistered_for_probe(dummy_ce, vec![Zval::Long(0x2233_4455)]);
            let obj_ptr = obj_five.as_ptr() as *const u8;
            let obj_val = Zval::Obj(obj_five.clone());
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

            let (borrow, len) = obj_five.props.jit_offsets();
            let borrow_off = props_off + borrow as u32;
            let len_off = props_off + len as u32;
            let tail_off = size_of::<ZObject>();
            let verified = [(&obj_one, 1), (&obj_five, 5)]
                .into_iter()
                .all(|(obj, count)| {
                    let props = obj.props.borrow();
                    obj.props.jit_offsets() == (borrow, len)
                        && props.len() == count
                        && props.as_ptr().addr() == obj.as_ptr().addr() + tail_off
                });
            if let (Some(16), Some(cid), Some(cfl)) = (rc_delta, ce_id_off, ce_flags_off)
                && verified
            {
                (
                    tag_obj,
                    true,
                    16,
                    ce_off,
                    flags_off,
                    cid,
                    cfl,
                    borrow_off,
                    tail_off as u32,
                    len_off,
                )
            } else {
                (tag_obj, false, 0, 0, 0, 0, 0, 0, 0, 0)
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
        let (
            slot_tag_hole,
            slot_tag_read,
            slot_read_fast,
            slot_read_rc_delta,
            slot_inline_matches_zval,
        ) = if slot_size_16 {
            let inline = ArraySlot::new(Zval::Long(MAGIC_I64));
            let hole_tag = tag_byte(&ArraySlot::<Zval>::hole());
            let mut promoted = ArraySlot::new(Zval::Null);
            drop(promoted.read());
            let read_tag = tag_byte(&promoted);
            let raw_read_ptr = unsafe {
                std::ptr::from_ref(&promoted)
                    .cast::<u8>()
                    .add(8)
                    .cast::<usize>()
                    .read()
            };
            let read_val_addr = std::ptr::from_ref(&*promoted).addr();
            let read_rc_delta = read_val_addr.checked_sub(raw_read_ptr);
            let plain_mask = scalar_tag_mask | 0xffff | (1 << tag_arr) | (1 << tag_obj);
            let outside = |tag: u8| tag >= 32 || plain_mask & (1 << tag) == 0;
            let valid = std::ptr::eq(std::ptr::from_ref(&inline).cast::<Zval>(), &*inline)
                && outside(hole_tag)
                && outside(read_tag)
                && read_tag != hole_tag;
            let (read_fast, delta) = match read_rc_delta {
                Some(d) if d < 4096 && d.is_multiple_of(8) => (valid, d as u32),
                _ => (false, 0),
            };
            (hole_tag, read_tag, read_fast, delta, valid)
        } else {
            (0, 0, false, 0, false)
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

        let (zref_fast_layout, zref_rc_delta, zref_borrow_off, zref_val_off) = {
            let probe_ref = Zval::Ref(ZRef::new(Zval::Long(MAGIC_I64)));
            let Zval::Ref(zr) = &probe_ref else {
                unreachable!()
            };
            let raw_rc = unsafe {
                std::ptr::from_ref(&probe_ref)
                    .cast::<u8>()
                    .add(8)
                    .cast::<usize>()
                    .read()
            };
            let ref_base = std::ptr::from_ref(&*zr.0).addr();
            let rc_delta = ref_base.checked_sub(raw_rc);
            let val_off = (zr.0.val.as_ptr() as usize).checked_sub(ref_base);
            let mut borrow_off = None;
            let ref_size = std::mem::size_of::<crate::zval::Reference>();
            let mut before = vec![0usize; ref_size / std::mem::size_of::<usize>()];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    ref_base as *const usize,
                    before.as_mut_ptr(),
                    before.len(),
                );
            }
            {
                let _b = zr.0.val.borrow();
                for (idx, &old) in before.iter().enumerate() {
                    let cur = unsafe { *(ref_base as *const usize).add(idx) };
                    if old == 0 && cur == 1 {
                        borrow_off = Some(idx * std::mem::size_of::<usize>());
                        break;
                    }
                }
            }
            if let (Some(d), Some(bo), Some(vo)) = (rc_delta, borrow_off, val_off)
                && d < 4096
                && bo < 4096
                && vo < 4096
                && d.is_multiple_of(8)
                && bo.is_multiple_of(8)
                && vo.is_multiple_of(8)
            {
                (true, d as u32, bo as u32, vo as u32)
            } else {
                (false, 0, 0, 0)
            }
        };

        Self {
            frame: FrameLayout::detect(),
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
            slot_tag_read,
            slot_read_fast,
            slot_read_rc_delta,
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
            zobj_props_tail_off,
            zobj_props_len_off,
            zobj_slot_flags_off,
            zobj_gc_idx_off,
            zref_fast_layout,
            zref_rc_delta,
            zref_borrow_off,
            zref_val_off,
            #[cfg(target_arch = "aarch64")]
            zref_sources: reference_source_offsets(),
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

/// Result returned by framed opcode handlers in `(RET0, RET1)`.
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

/// Keep dispatcher setup out of guarded bridges that rarely replay an op.
#[cold]
pub(super) fn resume_slow_op(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, Vm::try_jit_dispatch);
    SlowOpResult { next_ip, status }
}

pub(in crate::jit) const CLOSURE_SEND: u16 = u16::MAX - 3;
pub(in crate::jit) const NOTE_OVERFLOW: u16 = u16::MAX - 2;
pub(in crate::jit) const SLOW_OP: u16 = u16::MAX - 1;
pub(in crate::jit) const PENDING_INIT: u16 = u16::MAX;

/// Specialize the known opcode at emission time. All these spans have
/// the same cursor protocol, including replay before a failed INIT.
/// For CLOSURE_SEND the third argument points to the pinned span descriptor.
pub(super) unsafe extern "C" fn jit_frame_op<const OP: u16>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    use super::method_jit::{
        closures::{ClosureSend, jit_send_closure},
        fcall::jit_begin_pending,
    };
    use crate::opcode::Opcode;
    match OP {
        CLOSURE_SEND => return jit_send_closure(vm, fi, unsafe { &*(ip as *const ClosureSend) }),
        NOTE_OVERFLOW => {
            // Publish the op before delayed OOM records the PHP source line.
            if let Some(frame) = vm.frames.get_mut(fi) {
                frame.ip = (ip + 1) as u32;
            }
            if vm.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                vm.memory_overflow();
                vm.report_oom_now();
            }
            return SlowOpResult {
                next_ip: ip + 1,
                status: 1,
            };
        }
        SLOW_OP => return resume_slow_op(vm, fi, ip),
        x if x == Opcode::FeResetR as u16 => return jit_reset_iterator(vm, fi, ip),
        x if x == Opcode::PathBegin as u16 => return jit_property_dimension(vm, fi, ip),
        x if x == Opcode::SendVal as u16 => {
            return if vm.try_jit_reserved_send(fi, ip) {
                SlowOpResult {
                    next_ip: ip + 1,
                    status: 0,
                }
            } else {
                resume_slow_op(vm, fi, ip)
            };
        }
        PENDING_INIT => return jit_begin_pending(vm, fi, ip),
        _ => {}
    }
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        match OP {
            x if x == Opcode::FeFetchR as u16 => vm.op_fe_fetch(fi, cursor.op),
            x if x == Opcode::InitStaticMethodCall as u16 => {
                if cursor.op.class_call_span() == 0 || !vm.try_jit_dispatch(fi, cursor) {
                    vm.op_init_static_method_call(fi, cursor.op);
                }
            }
            x if x == Opcode::InitMethodCall as u16 => {
                if cursor.op.jmp != 0 {
                    cursor.direct_fuse_tried = true;
                    return vm.try_direct_fused_method_call(fi, cursor);
                }
                vm.op_init_method_call(fi, cursor.op);
            }
            x if x == Opcode::InitFcallByName as u16 => {
                if cursor.op.jmp != 0 {
                    cursor.direct_fuse_tried = true;
                    return vm.try_direct_fused_fcall(fi, cursor);
                }
                vm.op_init_fcall(fi, cursor.op);
            }
            x if x == Opcode::New as u16 => vm.op_new(fi, cursor),
            x if x == Opcode::RecvInit as u16 => vm.op_recv(fi, cursor.op),
            x if x == Opcode::SendUnpack as u16 => vm.op_send_unpack(fi, cursor.op),
            x if x == Opcode::AssignOp as u16 => vm.op_assign_op(fi, cursor.op),
            x if x == Opcode::AssignObj as u16 => vm.op_assign_obj(fi, cursor.op, ip),
            _ => unreachable!(),
        }
        true
    });
    SlowOpResult { next_ip, status }
}

/// Allocation can request a collection or an OOM check. The owner is
/// already visible to the VM, so only run the instruction's event boundary.
#[cold]
pub(super) fn finish_committed_op(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |_, _, _| true);
    SlowOpResult { next_ip, status }
}

/// The signal handler can only post an interrupt after pcntl sets up
/// asynchronous delivery. Check the current request's pcntl slot in native
/// code. While requests overlap, or after a request with pcntl state has
/// ended, only the process-wide atomics in the Rust check are authoritative.
/// The high bit is sticky, the remaining bits count live requests.
#[cfg(target_arch = "aarch64")]
pub(super) static SIGNAL_GUARD: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(target_arch = "aarch64")]
pub(crate) struct SignalScope;

#[cfg(target_arch = "aarch64")]
impl SignalScope {
    pub(crate) fn enter() -> Self {
        SIGNAL_GUARD.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }

    pub(crate) fn disable() {
        SIGNAL_GUARD.fetch_or(1 << (usize::BITS - 1), std::sync::atomic::Ordering::Release);
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for SignalScope {
    fn drop(&mut self) {
        SIGNAL_GUARD.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

/// Only requests with SignalScope publish a process-wide invalidation word.
pub(super) fn frame_signals() -> Option<&'static std::sync::atomic::AtomicUsize> {
    #[cfg(all(target_arch = "aarch64", not(test)))]
    {
        Some(&SIGNAL_GUARD)
    }
    // Concurrent unit tests use independent requests. Exercise the same
    // native load without invalidating each other's code.
    #[cfg(all(target_arch = "aarch64", test))]
    {
        static SIGNALS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        Some(&SIGNALS)
    }
    #[cfg(target_arch = "x86_64")]
    {
        None
    }
}

#[cfg(target_arch = "aarch64")]
pub(super) fn frame_offsets(
    _frames: &crate::owned_vec::OwnedVec<crate::vm::Frame>,
) -> Option<(u32, u32)> {
    let l = ZvalAbi::get().frame.as_ref()?;
    let base = std::mem::offset_of!(crate::vm::VmState, frames) as u32;
    Some((l.frames_len - base, l.frames_cap - base))
}

#[inline(always)]
pub(super) fn leaf_context_available(vm: &Vm<'_>) -> bool {
    #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
    if !vm.can_skip_dispatch_for_coverage() {
        return false;
    }
    vm.can_enter_direct_call()
        && vm.frames.len() < vm.frames.capacity()
        && vm.can_omit_prefix_frame()
}

pub(super) fn jit_leaf_context(vm: &Vm<'_>) -> usize {
    let available = leaf_context_available(vm);
    #[cfg(target_arch = "aarch64")]
    if available {
        vm.timer.needs_check.set(false);
    }
    usize::from(available)
}

pub(super) extern "C" fn jit_can_inline_leaf(vm: &Vm<'_>, slots: usize) -> usize {
    usize::from(
        jit_leaf_context(vm) != 0
            && (slots == 0 || crate::kernel::stack::frame_slots_available(slots)),
    )
}

#[test]
fn object_tail_abi_is_direct_and_counted_at_zero() {
    let abi = ZvalAbi::get();
    assert!(abi.fast_rc_at_zero && abi.zobj_fast_layout);
    assert_eq!(abi.zobj_rc_delta, 16);
    assert_eq!(abi.zobj_props_tail_off as usize, size_of::<ZObject>());
    assert_eq!(abi.zobj_props_borrow_off, abi.zobj_props_len_off + 4);
}

/// Only copy initialized descriptor words. In particular an empty CallBuffer
/// is None, whose capacity and length are unspecified, and Frame contains
/// padding. Derive the borrowed flag from the VM's own constructor.
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameLayout {
    pub(super) empty_frame_words: [u64; size_of::<crate::vm::Frame>() / 8],
    pub(super) frames_ptr: u32,
    pub(super) frames_len: u32,
    pub(super) frames_cap: u32,
    pub(super) slots_ptr: u32,
    pub(super) slots_len: u32,
    pub(super) slots_cap: u32,
    pub(super) slots_descriptor: u32,
    pub(super) calls_owner: u32,
    pub(super) error_handlers_len: u32,
    pub(super) borrowed: u32,
    pub(super) timer: u32,
}

impl FrameLayout {
    fn detect() -> Option<Self> {
        use crate::args::{ArgumentValues, Arguments};
        use crate::func::{Func, FuncBody, FuncRef};
        use crate::opcode::Operand;
        use crate::owned_vec::OwnedVec;
        use crate::value_buffer::ValueBuffer;
        use crate::vm::{Call, Frame, VmState, call_buffer::CallBuffer};
        use std::mem::offset_of;
        const {
            assert!(size_of::<Frame>().is_multiple_of(8));
            assert!(size_of::<FuncRef>() == 8 && size_of::<crate::vm::FrameFunc>() == 8);
            assert!(size_of::<Arguments>() == 24);
            assert!(size_of::<CallBuffer<Call>>() == 32);
            assert!(size_of::<ValueBuffer>() == 32);
            // Const evaluation rejects reading any uninitialized bytes.
            assert!(matches!(
                unsafe { std::mem::transmute::<u64, Operand>(0) },
                Operand::Unused
            ));
            assert!(matches!(
                unsafe { std::mem::transmute::<u64, Option<u32>>(0) },
                None
            ));
            assert!(matches!(
                unsafe { std::mem::transmute::<u64, Option<u32>>(1 | (7 << 32)) },
                Some(7)
            ));
        }
        // KernelVec has three machine words, two flag bytes and a six-byte
        // allocation ticket, with no padding. Probe each instantiation.
        fn words<T>(v: &OwnedVec<T>) -> [u64; 4] {
            assert_eq!(size_of::<OwnedVec<T>>(), 32);
            unsafe { std::ptr::from_ref(v).cast::<[u64; 4]>().read() }
        }
        fn locate(words: &[u64], value: usize) -> Option<u32> {
            let mut found = words
                .iter()
                .enumerate()
                .filter(|(_, w)| **w == value as u64);
            let (i, _) = found.next()?;
            found.next().is_none().then_some(i as u32 * 8)
        }
        let probe = OwnedVec::<Frame>::with_capacity(7);
        let frames = words(&probe);
        let base = offset_of!(VmState, frames) as u32;
        let mut slots = ArgumentValues::try_stack_capacity(7)?;
        slots.resize_undef(3);
        let descriptor = words(&slots);
        let ptr = locate(&descriptor, slots.as_ptr().addr())?;
        let len = locate(&descriptor, slots.len())?;
        let cap = locate(&descriptor, slots.capacity())?;
        let other = (0..4)
            .map(|i| i * 8)
            .find(|v| ![ptr, len, cap].contains(v))?;
        let func = FuncRef::new(Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: vec![],
            required: 0,
            ret_type: None,
            body: FuncBody::None,
            attrs: vec![],
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        });
        let frame = Frame::new_borrowed(&func, ValueBuffer::from_values(slots), None);
        let slot = offset_of!(Frame, slots) as u32;
        if !frame.flags.is_power_of_two() || !FuncRef::ptr_eq(frame.func.as_func_ref(), &func) {
            return None;
        }
        let mut empty_frame_words = [0; size_of::<Frame>() / 8];
        empty_frame_words[((slot + other) / 8) as usize] = descriptor[(other / 8) as usize];
        // Arguments::new has an open-ended view (end == usize::MAX).
        const ARGS: [u64; 3] = unsafe { std::mem::transmute(Arguments::new()) };
        let args = offset_of!(Frame, args) / 8;
        empty_frame_words[args..args + ARGS.len()].copy_from_slice(&ARGS);
        let calls = OwnedVec::<Call>::with_capacity(2);
        let owner = locate(&words(&calls), calls.as_ptr().addr())?;
        let mut empty = CallBuffer::<Call>::new();
        // The NonNull pointer niche is the only initialized word in None.
        let raw = std::ptr::from_ref(&empty).cast::<u8>();
        if unsafe { raw.add(owner as usize).cast::<usize>().read() } != 0 {
            return None;
        }
        let live_ptr = calls.as_ptr().addr();
        empty.install_payload(calls);
        if unsafe {
            std::ptr::from_ref(&empty)
                .cast::<u8>()
                .add(owner as usize)
                .cast::<usize>()
                .read()
        } != live_ptr
        {
            return None;
        }
        const {
            assert!(size_of::<Vec<(Zval, i64)>>() == 3 * size_of::<usize>());
        }
        let handlers = Vec::<(Zval, i64)>::with_capacity(3);
        // Vec is exactly three initialized words in unspecified order.
        let h = unsafe { std::ptr::from_ref(&handlers).cast::<[u64; 3]>().read() };
        Some(Self {
            empty_frame_words,
            frames_ptr: base + locate(&frames, probe.as_ptr().addr())?,
            frames_len: base + locate(&frames, 0)?,
            frames_cap: base + locate(&frames, probe.capacity())?,
            slots_ptr: slot + ptr,
            slots_len: slot + len,
            slots_cap: slot + cap,
            slots_descriptor: slot + other,
            calls_owner: offset_of!(Frame, calls) as u32 + owner,
            error_handlers_len: offset_of!(VmState, error_handlers) as u32 + locate(&h, 0)?,
            borrowed: frame.flags,
            timer: timer_offset(),
        })
    }
}

#[cfg(target_arch = "aarch64")]
fn timer_offset() -> u32 {
    std::mem::offset_of!(crate::vm::VmState, timer.needs_check) as u32
}

#[cfg(target_arch = "x86_64")]
fn timer_offset() -> u32 {
    // This backend embeds ExecutionTimer directly. Match its three fields
    // and check the live discriminator against armed() in the timer test.
    #[allow(dead_code)]
    struct Timer {
        shared: std::sync::Arc<()>,
        thread: Option<std::thread::JoinHandle<()>>,
        armed: bool,
    }
    const {
        assert!(size_of::<Timer>() == size_of::<crate::timer::ExecutionTimer>());
    }
    (std::mem::offset_of!(crate::vm::VmState, timer) + std::mem::offset_of!(Timer, armed)) as u32
}
