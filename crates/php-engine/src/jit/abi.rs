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
                    Zval::Long(0x0D0E_0F10),
                    Zval::Long(0x1112_1314),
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
                        && b_heap == 5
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
            zobj_props_tag_off,
            zobj_props_inline_off,
            zobj_props_ptr_off,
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
pub(crate) extern "C" fn jit_array_count(val: &Zval) -> i64 {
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
    resume_slow_op(unsafe { &mut *vm }, fi, ip)
}

/// Keep dispatcher setup out of guarded bridges that rarely replay an op.
#[cold]
fn resume_slow_op(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, Vm::try_jit_dispatch);
    SlowOpResult { next_ip, status }
}

// Specialize dispatch at emission time, retaining the VM boundary for
// callbacks, call-tail fusion, errors and pending events.
macro_rules! framed_op {
    ($bridge:ident, $handler:ident) => {
        pub(super) extern "C" fn $bridge(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
            let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
                vm.$handler(fi, cursor.op);
                true
            });
            SlowOpResult { next_ip, status }
        }
    };
}

/// A reset can run arbitrary PHP, including IteratorAggregate::getIterator.
/// Finish that opcode before consuming the first item of a native cursor.
pub(super) extern "C" fn jit_reset_iterator(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_fe_reset(fi, cursor.op);
        true
    });
    if status == 0
        && next_ip == ip + 1
        && !vm.jit_has_pending_events()
        && !vm.timer.armed()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && vm.const_expr_loc.is_none()
        && !vm.main_finished
        && let Some(oa) = &vm.frames[fi].oa
        && let Some(fetch) = oa.ops.get(next_ip)
        && fetch.code == crate::opcode::Opcode::FeFetchR
        && fetch.op1 == oa.ops[ip].result
        && let Some(first) = FirstFetch::new(fetch)
        && first.fetch(vm, fi)
    {
        return SlowOpResult {
            next_ip: next_ip + 1,
            status: 0,
        };
    }
    SlowOpResult { next_ip, status }
}
framed_op!(jit_fetch_iterator, op_fe_fetch);
framed_op!(jit_begin_method, op_init_method_call);
framed_op!(jit_begin_static, op_init_static_method_call);
framed_op!(jit_begin_function, op_init_fcall);
framed_op!(jit_receive, op_recv);
framed_op!(jit_unpack, op_send_unpack);
framed_op!(jit_concat_assign, op_assign_op);

/// A local or implicit receiver and a literal property need no operand
/// evaluation. Build the path once, then let the normal dimension handler
/// resolve visibility, hooks, references and object offset callbacks.
pub(super) extern "C" fn jit_property_dimension(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    use crate::opcode::Opcode;
    use crate::vm::{PathBase, Seg};

    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        if vm.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
            || vm.const_expr_loc.is_some()
            || vm.main_finished
            || vm.frames.len() != fi + 1
            || vm.jit_has_pending_events()
        {
            return false;
        }
        let base = match cursor.op.op1 {
            Operand::Unused => PathBase::This,
            Operand::Cv(i) => PathBase::Slot(i),
            _ => unreachable!(),
        };
        let path = &mut vm.frame_cold_mut(fi).path;
        path.base = base;
        path.segs.clear();
        // Allocating cold storage or releasing an old path can request a
        // safepoint. In that case only PATH_BEGIN has committed.
        if vm.jit_has_pending_events() {
            return true;
        }
        // One segment fits inline. Reading a literal cannot enter PHP.
        let name = vm.rd(fi, cursor.ops[ip + 1].op2);
        vm.frames[fi].cold_mut().path.segs.push(Seg::Obj(name));
        cursor.ip = ip + 2;
        cursor.op = &cursor.ops[cursor.ip];
        cursor.timeout_countdown -= 2;
        vm.frames[fi].ip = cursor.ip as u32 + 1;
        if cursor.op.code == Opcode::UnsetDim {
            vm.op_unset_dim(fi, cursor.op);
        } else {
            vm.op_assign_dim(fi, cursor.op, cursor.ip);
        }
        true
    });
    SlowOpResult { next_ip, status }
}

/// Non-adjacent calls can start with an argument expression instead of
/// a SEND. Resolve the target before moving a temporary receiver.
#[inline]
fn cached_pending_call(
    frame: &mut crate::vm::Frame,
    ip: usize,
) -> Option<impl FnOnce() -> crate::vm::Call + use<>> {
    use crate::opcode::{METHOD_NAME_LOWERCASE, Opcode};
    use crate::vm::Call;

    let oa = frame.oa.as_ref()?;
    let op = &oa.ops[ip];
    let (func, called_scope, this, implicit_this) = match op.code {
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
            (oa.cached_function(ip)?, None, None, false)
        }
        Opcode::InitStaticMethodCall => {
            let (id, index) = oa.static_method_cache.get_named(op.jmp)?;
            let ce = frame
                .scope
                .as_ref()
                .filter(|scope| scope.id == id)
                .cloned()
                .unwrap_or_else(|| crate::class::class_by_id(id));
            let func = ce.methods.get_index(index)?.1.clone();
            (func, Some(ce), None, false)
        }
        Opcode::InitMethodCall => {
            let receiver = match op.op1 {
                Operand::Unused => frame.this.as_ref()?,
                Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                    Zval::Obj(o) => o,
                    _ => return None,
                },
                _ => return None,
            };
            let ce = receiver.ce();
            if ce.has_internal_handlers {
                return None;
            }
            let index = oa.method_cache.get_scoped(
                op.ext & !METHOD_NAME_LOWERCASE,
                ce.id,
                frame.scope.as_ref().map(|s| s.id),
            )?;
            let func = ce.methods.get_index(index)?.1.clone();
            let called_scope = ce.clone();
            // Transfer a temporary only after the last possible miss.
            let this = if let Operand::Tmp(i) = op.op1 {
                let Zval::Obj(o) = std::mem::take(&mut frame.slots[i as usize]) else {
                    unreachable!()
                };
                o
            } else {
                receiver.clone()
            };
            (func, Some(called_scope), Some(this), op.op1.is_unused())
        }
        _ => unreachable!(),
    };
    // Carry only the resolved target across buffer growth. Construct the
    // argument storage and remaining call fields in their final location.
    Some(
        #[inline(always)]
        move || Call {
            called_scope,
            this,
            implicit_this,
            ..Call::new(func)
        },
    )
}

pub(super) extern "C" fn jit_begin_pending(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let Some(init) = cached_pending_call(&mut vm.frames[fi], ip) else {
        return resume_slow_op(vm, fi, ip);
    };
    vm.push_resolved_call(fi, ip, init);
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 1,
        status: 0,
    }
}

/// Allocation can request a collection or an OOM check. The owner is
/// already visible to the VM, so only run the instruction's event boundary.
#[cold]
fn finish_committed_op(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |_, _, _| true);
    SlowOpResult { next_ip, status }
}

pub(super) extern "C" fn jit_adjacent_static(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        if !vm.try_jit_dispatch(fi, cursor) {
            vm.op_init_static_method_call(fi, cursor.op);
        }
        true
    });
    SlowOpResult { next_ip, status }
}

pub(super) extern "C" fn jit_assign_property(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_assign_obj(fi, cursor.op, ip);
        true
    });
    SlowOpResult { next_ip, status }
}

pub(super) extern "C" fn jit_begin_new(vm: &mut Vm<'_>, fi: usize, ip: usize) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_new(fi, cursor);
        true
    });
    SlowOpResult { next_ip, status }
}

pub(super) extern "C" fn jit_adjacent_call<const METHOD: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        debug_assert_ne!(cursor.op.jmp, 0);
        // A failed probe must not scan the same arguments again in dispatch.
        cursor.direct_fuse_tried = true;
        if METHOD {
            vm.try_direct_fused_method_call(fi, cursor)
        } else {
            vm.try_direct_fused_fcall(fi, cursor)
        }
    });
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

/// Compare flat arrays in insertion order. Even after a mismatch, check
/// every bucket before native cleanup can release the last temporary owner.
/// References, nested arrays and possible destructors need the VM.
pub(super) extern "C" fn jit_array_identity(left: &Zval, right: &Zval) -> usize {
    let (Zval::Arr(a), Zval::Arr(b)) = (left, right) else {
        return 2;
    };
    // Bound speculative work on sparse arrays and early mismatches.
    if a.len() != b.len() || a.used() > 16 || b.used() > 16 {
        return 2;
    }
    let mut equal = true;
    for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()) {
        equal &= *ka == *kb;
        equal &= match (&*va, &*vb) {
            (Zval::Null, Zval::Null) => true,
            (Zval::Long(x), Zval::Long(y)) => x == y,
            (Zval::Double(x), Zval::Double(y)) => x == y,
            (Zval::Bool(x), Zval::Bool(y)) => x == y,
            (Zval::Str(x), Zval::Str(y)) => x == y,
            _ => return 2,
        };
    }
    // An array is identical to itself even if a bucket contains NaN.
    usize::from(equal || ArrayHandle::ptr_eq(a, b))
}

/// A non-array or a final temporary needs the ordinary comparison path.
pub(super) extern "C" fn jit_empty_array_identity(value: &Zval, temporary: usize) -> usize {
    if temporary != 0 && !matches!(value, Zval::Arr(array) if ArrayHandle::strong_count(array) > 1)
    {
        return 2;
    }
    match jit_array_count(value) {
        -1 => 2,
        len => usize::from(len == 0),
    }
}

/// A captured counter may be an untyped reference. Leave conversions,
/// overflow and typed property constraints to the normal increment handler.
pub(crate) unsafe extern "C" fn jit_step_ref_long(slot: *const Zval, delta: i64) -> usize {
    let Zval::Ref(r) = (unsafe { &*slot }) else {
        return 0;
    };
    if !r.0.sources.try_borrow().is_ok_and(|s| s.is_empty()) {
        return 0;
    }
    let Ok(mut cell) = r.0.val.try_borrow_mut() else {
        return 0;
    };
    let Zval::Long(n) = &mut *cell else {
        return 0;
    };
    let Some(next) = n.checked_add(delta) else {
        return 0;
    };
    *n = next;
    1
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

/// Fast leaf global constant lookup for `Opcode::FetchConstant` (handles
/// primary + namespace fallback without materializing a frame). Returns `1` on
/// hit (`*out` written), `0` on miss/deprecated/lazy.
pub(crate) unsafe extern "C" fn jit_fetch_constant(
    vm: *const Vm<'_>,
    primary: *const ZStr,
    fallback: *const ZStr,
    out: *mut Zval,
) -> usize {
    let vm = unsafe { &*vm };
    let lookup_plain = |raw: &[u8]| -> Option<Zval> {
        let name = raw.strip_prefix(b"\\").unwrap_or(raw);
        if let Some(c) = vm.get_constant_entry(name) {
            if c.attrs.is_empty() && crate::builtins::declarations::deprecated_const(name).is_none()
            {
                return Some(c.value.clone());
            }
            return None;
        }
        if let Some(p) = name.iter().rposition(|&b| b == b'\\') {
            let mut k = name[..p].to_ascii_lowercase();
            k.extend_from_slice(&name[p..]);
            if let Some(c) = vm.get_constant_entry(k.as_slice())
                && c.attrs.is_empty()
                && crate::builtins::declarations::deprecated_const(&k).is_none()
            {
                return Some(c.value.clone());
            }
        }
        None
    };
    let prim_bytes = unsafe { (*primary).as_bytes() };
    if let Some(v) = lookup_plain(prim_bytes) {
        unsafe { *out = v };
        return 1;
    }
    if !fallback.is_null() {
        let fb_bytes = unsafe { (*fallback).as_bytes() };
        if let Some(v) = lookup_plain(fb_bytes) {
            unsafe { *out = v };
            return 1;
        }
    }
    0
}

/// Fast leaf `$container[$key] ?? $fallback` for `VirtualInterOp::CoalesceThisPropDim`.
/// Avoids cloning `$container`, returns in O(1) on empty arrays, and writes the
/// coalesced result into `*out`. Returns `1` on hit, `0` on bailout.
pub(crate) unsafe extern "C" fn jit_coalesce_dim(
    container: *const Zval,
    key: *const Zval,
    fallback: *const Zval,
    out: *mut Zval,
) -> usize {
    let c = unsafe { &*container };
    let fb = unsafe { &*fallback };
    if matches!(fb, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    // Borrow the bucket only for the copy. Creating a retained read
    // version would promote the slot even though no borrow escapes.
    let found = match c {
        Zval::Arr(arr) => match unsafe { &*key } {
            Zval::Bool(b) => arr.query_int(i64::from(*b), Zval::deref),
            // Null offsets need the VM's deprecation and error handler.
            key => match arr.read_dimension(key) {
                Some(found) => found,
                None => return 0,
            },
        },
        Zval::Null | Zval::Undef => None,
        _ => return 0,
    };
    let value = found.filter(|v| !v.is_null()).unwrap_or_else(|| fb.clone());
    unsafe { *out = value };
    1
}

enum PendingDispatch {
    General,
    User,
    Entered,
}

/// A positional SEND can reserve the callee's complete local area. If its
/// framed entry is already published, transfer those owners straight into
/// the child frame. Never retain a borrow of the call buffer across entry.
#[inline]
fn enter_prepared_method(vm: &mut Vm<'_>, fi: usize, op: &Op) -> PendingDispatch {
    use crate::func::acc;
    let Some(call) = vm.frames[fi].calls.last() else {
        return PendingDispatch::General;
    };
    let Some(oa) = call.func.op_array() else {
        return PendingDispatch::General;
    };
    // These also disqualify the VM's positional user path.
    if call.has_named
        || call.named.is_some()
        || call.magic_name.is_some()
        || call.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
        || !oa.auto_globals.is_empty()
    {
        return PendingDispatch::General;
    }
    let jit = oa.jit();
    let native = jit.frameless_entry.get() != 0;
    if (!native && jit.method_entry.get() == 0)
        || (!call.is_ctor && !matches!(jit.func_state.get(), super::FuncState::Unsupported))
        || call.closure.is_some()
        || call.dynamic
        || call.func.flags & acc::RETURN_REFERENCE != 0
        || oa.is_generator
        || !call.args.is_on_stack()
        || call.args.capacity() != oa.num_slots as usize
        || call.args.len() > call.func.num_params()
        || vm.frames.len() == vm.frames.capacity()
        || vm.depth >= 24
        // dispatch_framed_call already verified that fi is the top frame.
        || !can_push_direct_frame(vm)
        || !pending_context_allowed(vm)
    {
        return PendingDispatch::User;
    }
    let unused = op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
    let can_omit = native
        && if call.is_ctor {
            op.result.is_unused()
                && call
                    .this
                    .as_ref()
                    .is_some_and(|o| o.ce().magic.dtor.is_none())
        } else {
            unused
                || matches!(op.result, Operand::Tmp(i) if vm.frames[fi].slots[i as usize].is_undef())
        };
    // Resolve before detaching the call. A scope miss or refresh must leave
    // the reservation in place. Frameless entry can change the publication.
    let entry = if can_omit {
        None
    } else {
        let Some(entry) = jit.fast_method_entry(call.func.scope) else {
            return PendingDispatch::User;
        };
        Some(entry)
    };
    enter_reserved_method(vm, fi, op, entry, unused)
}

/// Only a reserved user frame needs space for the detached Call and
/// frameless return packet. Builtins finish on the dispatcher's stack.
#[inline(never)]
fn enter_reserved_method(
    vm: &mut Vm<'_>,
    fi: usize,
    op: &Op,
    entry: Option<super::method_jit::MethodEntryFn>,
    unused: bool,
) -> PendingDispatch {
    use crate::vm::fflags;
    let mut call = vm.frames[fi].calls.pop().unwrap();
    let oa = call.func.op_array().unwrap();
    // The detached call owns the called class through native execution.
    // Retain a second handle only if we actually install a lexical scope.
    let scope = call.func.scope.map(|sid| match &call.called_scope {
        Some(ce) if ce.id == sid => std::borrow::Cow::Borrowed(ce),
        called => std::borrow::Cow::Owned(vm.resolve_scope_ce(fi, sid, called.as_ref())),
    });
    let entry = if let Some(entry) = entry {
        entry
    } else {
        // Borrow the code through the detached function owner. As in
        // try_call_pending, materialization must recover the called scope
        // from the receiver or declaration and see only defined values.
        let scope_matches = match (&call.this, &call.called_scope) {
            (Some(obj), Some(ce)) => obj.ce().id == ce.id,
            (None, None) => scope.is_none(),
            (None, Some(ce)) => {
                call.func.is_static() && scope.as_ref().is_some_and(|s| s.id == ce.id)
            }
            _ => false,
        };
        if scope_matches
            && !call
                .args
                .iter()
                .any(|v| matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        {
            let nargs = call.args.len();
            let outcome = oa.jit().try_call_reserved(
                vm,
                &call.func,
                oa,
                scope.as_deref(),
                &mut call.this,
                call.implicit_this,
                call.is_ctor,
                &mut call.args,
                nargs,
            );
            #[cfg(test)]
            if !matches!(outcome, super::FramelessCallOutcome::Skipped(())) {
                super::TEST_PENDING_ENTRIES.set(super::TEST_PENDING_ENTRIES.get() + 1);
            }
            match outcome {
                super::FramelessCallOutcome::Skipped(()) => {}
                super::FramelessCallOutcome::Unwound => return PendingDispatch::Entered,
                super::FramelessCallOutcome::Returned(value) => {
                    #[cfg(test)]
                    if call.is_ctor {
                        super::TEST_RESERVED_CTORS.set(super::TEST_RESERVED_CTORS.get() + 1);
                    }
                    drop(call);
                    if unused {
                        drop(value);
                        if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                            vm.run_dtors_safe();
                        }
                    } else {
                        vm.set(fi, op.result, value);
                    }
                    return PendingDispatch::Entered;
                }
            }
        }
        // A frameless call can reenter PHP. Recheck the published framed
        // entry only if it declines the call.
        let Some(entry) = oa.jit().fast_method_entry(call.func.scope) else {
            vm.frames[fi].calls.push(call);
            return PendingDispatch::User;
        };
        entry
    };
    let scope = scope.map(std::borrow::Cow::into_owned);
    let count = call.args.len() as u32;
    let start = call.func.prepared_entry(count, &call.args);
    call.args.resize_undef(oa.num_slots as usize);
    // Build directly in the reserved frame slot. Keep the code owner
    // used by run_pending_entry independent of the child's lifetime.
    let oa = oa.clone();
    let child_oa = oa.clone();
    vm.frames.push_with(
        #[inline(always)]
        move || {
            let mut child =
                crate::vm::Frame::with_slots_and_scope(call.func, Some(child_oa), call.args, scope);
            child.ip = start;
            child.num_args = count;
            child.this = call.this;
            child.called_scope = call.called_scope.or_else(|| child.scope.clone());
            child.ret_op = op.result;
            child.call_line = op.line;
            if call.implicit_this {
                child.flags |= fflags::BORROWED_THIS;
            }
            if call.is_ctor {
                child.flags |= fflags::CTOR;
            }
            if op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                child.flags |= fflags::RESULT_UNUSED;
            }
            child
        },
    );
    #[cfg(test)]
    super::TEST_PREPARED_METHODS.set(super::TEST_PREPARED_METHODS.get() + 1);
    run_pending_entry(vm, fi + 1, &oa, entry, start);
    PendingDispatch::Entered
}

/// The prepared path already checked pending events in can_push_direct_frame.
/// A frame installed by the VM must check them after argument preparation.
#[inline]
fn pending_context_allowed(vm: &Vm<'_>) -> bool {
    #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
    if !vm.can_skip_dispatch_for_coverage() {
        return false;
    }
    vm.jit_materialization_depth < super::MAX_MATERIALIZATION_DEPTH
        && !vm.timer.armed()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && vm.const_expr_loc.is_none()
}

/// Enter a child installed by the VM after general argument preparation.
#[inline]
fn run_pending_frame(vm: &mut Vm<'_>, fi: usize) {
    if vm.jit_has_pending_events() || !pending_context_allowed(vm) {
        return;
    }
    let frame = &vm.frames[fi];
    let Some(oa) = &frame.oa else { return };
    if oa.is_generator || frame.func.returns_ref() || frame.flags & crate::vm::fflags::CTOR != 0 {
        return;
    }
    let Some(entry) = oa
        .jit()
        .fast_method_entry(frame.scope.as_ref().map(|ce| ce.id))
    else {
        return;
    };
    // Keep the code alive across reentry and match the execution depth
    // seen by nested calls, including destructors run during frame teardown.
    let oa = oa.clone();
    let start = frame.ip;
    run_pending_entry(vm, fi, &oa, entry, start);
}

fn run_pending_entry(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: super::method_jit::MethodEntryFn,
    start: u32,
) {
    let mut countdown = crate::timer::POLL_INTERVAL;
    vm.depth += 1;
    match oa
        .jit()
        .run_compiled_method(vm, fi, entry, start as usize, &mut countdown)
    {
        Some(super::MethodRunOutcome::Returned(output)) => {
            #[cfg(test)]
            super::TEST_PENDING_FRAMES.set(super::TEST_PENDING_FRAMES.get() + 1);
            finish_pending_return(vm, fi, oa, output);
        }
        Some(super::MethodRunOutcome::ResumeAt(ip)) if vm.frames.len() > fi => {
            vm.frames[fi].ip = ip as u32;
        }
        _ => {}
    }
    vm.depth -= 1;
}

#[inline]
fn finish_pending_return(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &OpArray,
    output: super::method_jit::FramedReturn,
) {
    let frame = &vm.frames[fi];
    let used = (oa.num_slots - output.untouched) as usize;
    if frame.flags & crate::vm::fflags::CTOR != 0 {
        // NEW already holds the result and owns failed-construction cleanup.
        drop(output.value);
        vm.retire_compiled_frame(fi, used);
    } else if let Operand::Tmp(dst) = frame.ret_op {
        // A pending DO_FCALL returns to the preceding frame. Retire
        // only the live prefix, then publish the result before dtors.
        debug_assert_eq!(frame.flags & crate::vm::fflags::NESTED, 0);
        vm.retire_compiled_frame(fi, used);
        vm.frames[fi - 1].slots[dst as usize] = output.value;
    } else {
        // An unused return may run a destructor with the callee visible.
        vm.leave_frame(fi, output.value);
        return;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
}

/// Direct `Opcode::DoFcall` for Framed Method JIT, bypassing `jit_exec_op_slow`
/// (`oa.clone()` + `DispatchCursor` + `match op.code`).
/// Returns `0` (continue JIT at `ip + 1`), `1` (exit to interpreter at `frame.ip`),
/// or `2` (frame unwound / depth limit / child left on stack).
#[inline]
pub(super) extern "C" fn jit_do_fcall_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    op: &Op,
) -> usize {
    dispatch_framed_call(vm, fi, ip, op, false)
}

/// A fused SEND can identify a builtin while validating the pending
/// argument list. No callback intervenes before DO_FCALL on a hit.
#[inline]
fn dispatch_framed_call(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    op: &Op,
    known_builtin: bool,
) -> usize {
    let depth = fi + 1;
    if vm.frames.len() != depth {
        return 2;
    }
    debug_assert_eq!(op.code, crate::opcode::Opcode::DoFcall);
    vm.frames[fi].ip = ip as u32 + 1;
    // Classify the pending target once. Only a user body that declined
    // prepared entry needs the VM's positional-call fast path.
    let dispatch = if known_builtin {
        PendingDispatch::General
    } else {
        enter_prepared_method(vm, fi, op)
    };
    let entered_user = match dispatch {
        PendingDispatch::Entered => false,
        PendingDispatch::User if vm.try_fast_do_fcall_user(fi, op) => true,
        _ => {
            vm.op_do_fcall(fi, op);
            false
        }
    };
    if vm.frames.len() == depth {
        return usize::from(vm.jit_has_pending_events());
    }
    finish_pending_child(vm, depth, entered_user)
}

/// Keep child entry and interpreter resumption off the stack of calls
/// that finish synchronously, including callback-backed builtins.
#[inline(never)]
fn finish_pending_child(vm: &mut Vm<'_>, depth: usize, entered_user: bool) -> usize {
    if vm.frames.len() < depth || vm.depth >= 24 {
        return 2;
    }
    if entered_user && vm.frames.len() == depth + 1 {
        run_pending_frame(vm, depth);
    }
    if vm.frames.len() > depth {
        vm.execute(depth);
    }
    if vm.frames.len() != depth {
        return 2;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
        if vm.frames.len() != depth {
            return 2;
        }
    }
    usize::from(vm.jit_has_pending_events())
}

/// Direct positional argument send for Framed Method JIT (`SendVal` / `SendVar` / `SendVarEx`),
/// bypassing `jit_exec_op_slow` (`oa.clone()` + `DispatchCursor` + `match op.code`).
/// `argno_and_flags`: bits 0..24 = `argno` (1-based), bit 24 = `is_tmp`, bit 25 = `is_send_var_ex_cv`.
/// Returns `1` on hit, `0` on bailout to slow path.
#[inline]
pub(crate) unsafe extern "C" fn jit_send_positional_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    argno_and_flags: usize,
) -> usize {
    let argno = argno_and_flags & 0x00FF_FFFF;
    if argno == 0 || fi >= vm.frames.len() {
        return 0;
    }
    let state: &mut crate::vm::VmState = vm;
    let Some(call) = state.frames[fi].calls.last_mut() else {
        return 0;
    };
    if call.magic_name.is_some() {
        return 0;
    }
    let is_tmp = (argno_and_flags & (1 << 24)) != 0;
    let is_send_var_ex_cv = (argno_and_flags & (1 << 25)) != 0;
    let by_ref = call.func.arg_by_ref(argno - 1);
    let value = if by_ref {
        if !is_send_var_ex_cv {
            return 0;
        }
        let slot = unsafe { &mut *src };
        match slot {
            Zval::Ref(r) => Zval::Ref(r.clone()),
            Zval::Indirect(_) => return 0,
            _ => {
                if !crate::mem::has_reference_headroom() {
                    return 0;
                }
                Zval::Ref(crate::vm::make_ref(slot))
            }
        }
    } else if is_tmp {
        let slot = unsafe { &mut *src };
        if matches!(slot, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
            return 0;
        }
        // Move the complete slot straight to its reservation without
        // merging the temporary with the cloned and by-reference cases.
        call.push_positional(&mut state.slot_pool, std::mem::take(slot));
        return 1;
    } else {
        // A literal send borrows immutable op-array storage.
        match unsafe { &*src } {
            Zval::Ref(r) if is_send_var_ex_cv => {
                let inner = r.borrow();
                if inner.is_undef() {
                    return 0;
                }
                inner.clone()
            }
            Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => return 0,
            v => v.clone(),
        }
    };
    call.push_positional(&mut state.slot_pool, value);
    1
}

/// The final positional argument following a closure, optionally passed
/// through an already resolved unary builtin.
pub(super) struct ClosureTail {
    pub(super) cv: u32,
    pub(super) transform: Option<(crate::func::FastBuiltin, u32)>,
}

impl ClosureTail {
    #[inline(always)]
    fn source<'a>(
        &self,
        slots: &'a [Zval],
        target: &crate::func::Func,
        index: usize,
    ) -> Option<&'a Zval> {
        let value = &slots[self.cv as usize];
        if target.arg_by_ref(index)
            || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
        {
            return None;
        }
        Some(value)
    }

    /// A nested builtin needs access to the VM after the closure SEND.
    #[inline(never)]
    fn transformed(&self, vm: &Vm<'_>, fi: usize, index: usize) -> Option<Zval> {
        let frame = &vm.frames[fi];
        let value = self.source(&frame.slots, &frame.calls.last()?.func, index)?;
        let (builtin, tmp) = self.transform?;
        if !frame.slots[tmp as usize].is_undef()
            || vm.sandbox.is_some()
            || !crate::mem::has_reference_headroom()
        {
            return None;
        }
        vm.eval_fast_fused_builtin(builtin, &[value])
    }
}

/// A fresh closure sent positionally. A fused INIT still resolves the
/// actual target before any capture is read. No closure is shared by calls.
pub(super) struct ClosureSend {
    pub(super) init: bool,
    pub(super) target: Option<crate::func::FuncRef>,
    pub(super) declaration: usize,
    pub(super) func: crate::func::FuncRef,
    pub(super) tmp: usize,
    pub(super) captures: Box<[(usize, usize)]>,
    pub(super) argument: usize,
    pub(super) invoke: Option<(usize, Op)>,
    pub(super) tail: Option<ClosureTail>,
}

pub(super) extern "C" fn jit_send_closure(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
) -> SlowOpResult {
    let ip = site.declaration;
    let builtin = if let Some(target) = &site.target {
        if let Some((call_ip, call)) = &site.invoke
            && site.argument == 0
            && !target.arg_by_ref(0)
            && vm.frames.len() == fi + 1
            && site.tail.as_ref().is_none_or(|tail| {
                tail.transform.is_none() && tail.source(&vm.frames[fi].slots, target, 1).is_some()
            })
            && !vm.jit_has_pending_events()
            && !vm.timer.armed()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && let Some(args) =
                crate::args::ArgumentValues::try_stack_capacity(target.num_params().clamp(4, 8))
        {
            return invoke_closure_builtin(vm, fi, site, target, *call_ip, call, args);
        }
        // Build the pending call with its final SEND reservation. Stack
        // slots are preinitialized, uncharged and invisible at length zero.
        debug_assert!(site.init);
        vm.push_resolved_call(
            fi,
            ip - 1,
            #[inline(always)]
            || {
                let args = crate::args::ArgumentValues::try_stack_capacity(
                    target.num_params().clamp(4, 8),
                )
                .map(crate::value_buffer::ValueBuffer::from_values)
                .unwrap_or_default();
                crate::vm::Call::with_args(target.clone(), args)
            },
        );
        if vm.jit_has_pending_events() {
            release_closure_reservation(vm, fi);
            return finish_committed_op(vm, fi, ip - 1);
        }
        if site.argument != 0 || target.arg_by_ref(0) {
            return resume_closure_declaration(vm, fi, site);
        }
        true
    } else {
        if site.init {
            let result = jit_begin_pending(vm, fi, ip - 1);
            if result.status != 0 || result.next_ip != ip {
                return result;
            }
        }
        let Some(call) = vm.frames[fi].calls.last() else {
            return resume_closure_declaration(vm, fi, site);
        };
        if vm.jit_has_pending_events()
            || call.magic_name.is_some()
            || call.has_named
            || call.args.len() != site.argument
            || call.func.arg_by_ref(site.argument)
        {
            return resume_closure_declaration(vm, fi, site);
        }
        matches!(call.func.body, crate::func::FuncBody::Builtin(_))
    };
    if vm.timer.armed() || crate::builtins::pcntl::asynchronous_interrupts_enabled() {
        return resume_closure_declaration(vm, fi, site);
    }
    let Some(closure) = vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) else {
        return resume_closure_declaration(vm, fi, site);
    };
    if vm.jit_has_pending_events() {
        return finish_closure_declaration(vm, fi, site, closure);
    }
    let send = ip + 1 + site.captures.len();
    let frame = &mut vm.frames[fi];
    let pending = frame.calls.last_mut().unwrap();
    // The reserved case can send both owners through the same borrow.
    // Growth needs an event boundary and a fresh lookup of the call.
    let (pending, slots) = if pending.args.len() < pending.args.capacity() {
        pending.args.push(Zval::Obj(closure));
        (pending, &frame.slots)
    } else {
        if grow_closure_send(vm, fi, closure) {
            return finish_committed_op(vm, fi, send);
        }
        let frame = &mut vm.frames[fi];
        (frame.calls.last_mut().unwrap(), &frame.slots)
    };
    #[cfg(test)]
    super::TEST_CLOSURE_SENDS.set(super::TEST_CLOSURE_SENDS.get() + 1);
    if let Some((call_ip, call)) = &site.invoke {
        if let Some(tail) = &site.tail {
            // A rejected tail resumes after the committed closure SEND.
            let resume = SlowOpResult {
                next_ip: send + 1,
                status: 0,
            };
            let check_events = if tail.transform.is_none() {
                let Some(value) = tail.source(slots, &pending.func, site.argument + 1) else {
                    return resume;
                };
                let grew = pending.args.len() == pending.args.capacity();
                pending.args.push(value.clone());
                grew
            } else {
                let Some(value) = tail.transformed(vm, fi, site.argument + 1) else {
                    return resume;
                };
                vm.frames[fi].calls.last_mut().unwrap().args.push(value);
                true
            };
            #[cfg(test)]
            super::TEST_CLOSURE_TAILS.set(super::TEST_CLOSURE_TAILS.get() + 1);
            if check_events && vm.jit_has_pending_events() {
                return finish_committed_op(vm, fi, call_ip - 1);
            }
        }
        return SlowOpResult {
            next_ip: call_ip + 1,
            status: dispatch_framed_call(vm, fi, *call_ip, call, builtin),
        };
    }
    SlowOpResult {
        next_ip: send + 1,
        status: 0,
    }
}

#[cold]
fn grow_closure_send(vm: &mut Vm<'_>, fi: usize, closure: ZObj) -> bool {
    let state: &mut crate::vm::VmState = vm;
    let pending = state.frames[fi].calls.last_mut().unwrap();
    pending.push_positional(&mut state.slot_pool, Zval::Obj(closure));
    vm.jit_has_pending_events()
}

/// INIT through the final SEND cannot run PHP on this path. Dispatch the
/// resolved positional builtin directly without pushing a pending Call.
fn invoke_closure_builtin(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    target: &crate::func::FuncRef,
    call_ip: usize,
    op: &Op,
    mut args: crate::args::ArgumentValues,
) -> SlowOpResult {
    let init = site.declaration - 1;
    vm.frames[fi].ip = site.declaration as u32;
    let closure = match vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) {
        Some(obj) if !vm.jit_has_pending_events() => obj,
        closure => {
            drop(args);
            vm.push_resolved_call(fi, init, || crate::vm::Call::new(target.clone()));
            return match closure {
                Some(obj) => finish_closure_declaration(vm, fi, site, obj),
                None if vm.jit_has_pending_events() => finish_committed_op(vm, fi, init),
                None => resume_slow_op(vm, fi, site.declaration),
            };
        }
    };
    args.push(Zval::Obj(closure));
    #[cfg(test)]
    super::TEST_CLOSURE_SENDS.set(super::TEST_CLOSURE_SENDS.get() + 1);
    if let Some(tail) = &site.tail {
        // The declaration only copied captures. Acquire the checked CV
        // after the closure, in SEND order, without retaining a frame borrow.
        args.push(crate::kernel::vec::clone_slot(
            &vm.frames[fi].slots[tail.cv as usize],
        ));
        #[cfg(test)]
        super::TEST_CLOSURE_TAILS.set(super::TEST_CLOSURE_TAILS.get() + 1);
    }
    vm.frames[fi].ip = call_ip as u32 + 1;
    let args = crate::value_buffer::ValueBuffer::from_values(args);
    vm.dispatch_direct_positional_builtin(fi, op, target.clone(), args);
    let status = if vm.frames.len() == fi + 1 {
        usize::from(vm.jit_has_pending_events())
    } else {
        finish_pending_child(vm, fi + 1, false)
    };
    SlowOpResult {
        next_ip: call_ip + 1,
        status,
    }
}

/// Before SEND the interpreter expects an empty, unreserved Call. Give
/// back the speculative stack range before any diagnostic or reentry.
#[cold]
fn release_closure_reservation(vm: &mut Vm<'_>, fi: usize) {
    let args = &mut vm.frames[fi].calls.last_mut().unwrap().args;
    debug_assert!(args.is_empty());
    *args = Default::default();
}

#[cold]
fn resume_closure_declaration(vm: &mut Vm<'_>, fi: usize, site: &ClosureSend) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    resume_slow_op(vm, fi, site.declaration)
}

/// An allocation event belongs to DECLARE, before any BIND_LEXICAL.
/// The original CVs still own every speculative copy. Release those copies
/// without queuing GC roots before a handler can change the source slots.
#[cold]
fn finish_closure_declaration(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    closure: ZObj,
) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    if !site.captures.is_empty() {
        Vm::closure_data(&closure, |data| {
            crate::vm::gc::suppress_roots(|| data.statics.borrow_mut().fill(Zval::Undef));
        });
    }
    vm.frames[fi].slots[site.tmp] = Zval::Obj(closure);
    finish_committed_op(vm, fi, site.declaration)
}

/// Transfer a positional prefix or tail without entering the dispatcher
/// between sends. An incomplete run resumes at its first unconsumed operand.
pub(super) extern "C" fn jit_positional_run<const INIT: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    next: usize,
    invoke: Option<&Op>,
) -> SlowOpResult {
    let start = ip + usize::from(INIT);
    if INIT {
        let result = jit_begin_pending(vm, fi, ip);
        if result.status != 0 || result.next_ip != start {
            return result;
        }
    }
    let mut pos = start;
    if !vm.timer.armed()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && !vm.jit_has_pending_events()
    {
        let state: &mut crate::vm::VmState = vm;
        let frame = &mut state.frames[fi];
        let oa = frame.oa.as_ref().unwrap();
        let end = next - usize::from(invoke.is_some());
        if let Some(call) = frame.calls.last_mut()
            && !call.has_named
            && call.named.is_none()
            && call.magic_name.is_none()
            && call.args.len() + 1 == (oa.ops[start].ext & crate::compile::expr::SEND_ARGS) as usize
            && call
                .func
                .accepts_positional_values(call.args.len() + end - start)
        {
            for send in &oa.ops[start..end] {
                let value = match send.op1 {
                    Operand::Const(i) => &oa.literals[i as usize],
                    Operand::Cv(i) | Operand::Tmp(i) => &frame.slots[i as usize],
                    _ => unreachable!(),
                };
                if matches!(value, Zval::Undef | Zval::Indirect(_) | Zval::Ref(_)) {
                    break;
                }
                let grow = call.args.len() == call.args.capacity();
                let value = if let Operand::Tmp(i) = send.op1 {
                    std::mem::take(&mut frame.slots[i as usize])
                } else {
                    crate::kernel::vec::clone_slot(value)
                };
                call.push_positional(&mut state.slot_pool, value);
                pos += 1;
                // Only buffer growth can allocate. Preserve the SEND
                // location for an OOM or pending collection.
                if grow
                    && (state.safepoint.get() != 0
                        || state.delayed_oom.is_some()
                        || crate::builtins::pcntl::interrupt_requested())
                {
                    return finish_committed_op(vm, fi, pos - 1);
                }
            }
            if pos == end {
                #[cfg(test)]
                super::TEST_SEND_RUNS.set(super::TEST_SEND_RUNS.get() + 1);
                if let Some(call) = invoke {
                    let status = jit_do_fcall_framed(vm, fi, end, call);
                    return SlowOpResult {
                        next_ip: next,
                        status,
                    };
                }
                frame.ip = next as u32;
                return SlowOpResult {
                    next_ip: next,
                    status: 0,
                };
            }
        }
    }
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, pos, Vm::try_jit_dispatch);
    SlowOpResult { next_ip, status }
}

/// Complete the final positional SEND and its DO_FCALL in one bridge.
/// A miss still owns the source. After a committed SEND, buffer growth
/// can require an event check at the SEND before the call may run.
pub(super) unsafe extern "C" fn jit_send_and_call_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    flags: usize,
    ip: usize,
    call: &Op,
) -> SlowOpResult {
    // SAFETY: the emitter supplies the same live operand and flags as a
    // standalone send. Only temporary and by-reference CV sends can write.
    if unsafe { jit_send_positional_framed(vm, fi, src, flags) } == 0 {
        return resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 2,
        status: jit_do_fcall_framed(vm, fi, ip + 1, call),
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

// Share the vectorized scan across all short needle lengths.
#[inline(never)]
fn find_byte(byte: u8, hay: &[u8]) -> Option<usize> {
    memchr::memchr(byte, hay)
}

/// Alternate ends after a mismatch so a common first byte doesn't force
/// a probe at every position. Both windows index the same candidate starts.
#[inline]
fn find_short<const N: usize>(hay: &[u8], needle: &[u8; N]) -> Option<usize> {
    let end = hay.len() - (N - 1);
    let mut next = 0;
    for byte in [0, N - 1, 0, N - 1] {
        let at = next + find_byte(needle[byte], &hay[next + byte..end + byte])?;
        if hay[at..].starts_with(needle) {
            return Some(at);
        }
        next = at + 1;
    }
    // Both bytes are dense. Preserve overlaps when resuming the general search.
    memchr::memmem::find(&hay[next..], needle).map(|pos| next + pos)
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
    let hay = &hb[start..];
    let pos = if nb.len() > hay.len() {
        None
    } else {
        match nb {
            [] => Some(0),
            [a] => find_byte(*a, hay),
            [a, b] => find_short(hay, &[*a, *b]),
            [a, b, c] => find_short(hay, &[*a, *b, *c]),
            [a, b, c, d] => find_short(hay, &[*a, *b, *c, *d]),
            _ => memchr::memmem::find(hay, nb),
        }
    };
    let val = pos.map_or(Zval::Bool(false), |p| Zval::Long((start + p) as i64));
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
pub(crate) unsafe extern "C" fn jit_byte_table<const TRANSLATE: bool, const LEAF: bool>(
    input: *const Zval,
    table: *const [u8; 256],
    out: *mut Zval,
    vm: &Vm<'_>,
) -> usize {
    if LEAF && !leaf_context_available(vm) {
        return 0;
    }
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

/// The search and replacement arguments are constant arrays of strings
/// or a string replacement. A possible match needs the full ordered loop.
pub(crate) extern "C" fn jit_replace_miss<const LEAF: bool>(
    input: &Zval,
    starts: &[u8; 256],
    out: &mut std::mem::MaybeUninit<Zval>,
    vm: &Vm<'_>,
) -> usize {
    let Zval::Str(s) = input else { return 0 };
    let allowed = if LEAF {
        leaf_context_available(vm)
    } else {
        vm.can_enter_direct_call() && vm.can_omit_prefix_frame()
    };
    if !allowed || s.iter().any(|&b| starts[b as usize] != 0) {
        return 0;
    }
    out.write(Zval::Str(if s.is_empty() {
        ZStr::interned_empty()
    } else {
        s.clone()
    }));
    1
}

/// Dynamic properties require the VM's table rebuild and reference separation.
#[inline]
fn plain_clone_allowed(o: &ZObject) -> bool {
    let ce = &o.ce;
    !ce.has_internal_handlers
        && !ce.is_enum()
        && ce.magic.clone.is_none()
        && !ce.builtin.is_some_and(|b| b.no_clone)
        && o.flags.get() & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT) == 0
        && o.extra
            .try_borrow()
            .is_ok_and(|e| matches!(*e, crate::object::Extra::None))
        && o.dyn_props.try_borrow().is_ok_and(|props| props.is_none())
}

/// Fast `Clone` of a plain object directly from `*const ZObject` (`clone $this`).
pub(crate) unsafe extern "C" fn jit_clone_this_obj(
    this_ptr: *const ZObject,
    out_slot: *mut Zval,
) -> usize {
    let Some(o) = (unsafe { this_ptr.as_ref() }) else {
        return 0;
    };
    if !plain_clone_allowed(o) {
        return 0;
    }
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let cloned_props =
        crate::object::ObjectProps::from_exact_iter(props.iter().map(Vm::separate_clone_prop));
    drop(props);
    let n = ZObj::new_owned(o.ce.clone(), cloned_props, crate::object::Extra::None);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
    unsafe { *out_slot = Zval::Obj(n) };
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
    if !plain_clone_allowed(o) || o.props.try_borrow().is_err() {
        return 0;
    }
    // No callback can invalidate the borrow check. Copy and mark retained
    // references in the same pass as the VM's ordinary object clone.
    let n = o.clone_with_extra(crate::object::Extra::None);
    n.clone_slot_flags_from(o);
    n.set_flag(o.flags() & (oflags::HAS_UNSET_PROP | oflags::PROPS_FROZEN));
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(n);
        return 0;
    }
    unsafe { out_slot.write(Zval::Obj(n)) };
    1
}

/// Flag in `FramedCallTarget::argc_and_resume` (bit 60): receiver is `$this`
/// (implicit_this), so `Frame` borrows it without triggering `gc_possible_root`.
pub(crate) const FRAMED_CALL_IMPLICIT_THIS: usize = 1usize << 60;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 61): caller already ran a
/// side-effecting nested call, so this call must complete (never return `0`).
pub(crate) const FRAMED_CALL_MUST_COMPLETE: usize = 1usize << 61;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 62): `this_obj` points to
/// a `Tmp` `Zval` slot holding the receiver `ZObj`; move it out after guards.
pub(crate) const FRAMED_CALL_MOVE_THIS: usize = 1usize << 62;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 63): constructor call (`fflags::CTOR`).
pub(crate) const FRAMED_CALL_IS_CTOR: usize = 1usize << 63;

/// Target packet for a direct Framed-to-User JIT call when the callee has no
/// active `frameless_entry` (bypasses `jit_exec_op_slow`, `Call`, `op_init_*`,
/// `op_send`, `op_do_fcall`, and `Vm::run_ops`).
#[repr(C)]
pub(crate) struct FramedCallTarget {
    pub(crate) func: *const crate::func::FuncRef,
    pub(crate) oa: *const crate::opcode::OpArrayRef,
    pub(crate) this_obj: *const ZObject,
    pub(crate) call_line: u32,
    pub(crate) out_ret: *mut Zval,
    /// Bits 63..60 hold flags, 47..40 the temporary send mask, 39..32
    /// the argument count and 31..0 the caller resume IP.
    pub(crate) argc_and_resume: usize,
    // Only the positional prefix is initialized by the caller.
    pub(crate) argv: [std::mem::MaybeUninit<*const Zval>; 8],
}

impl FramedCallTarget {
    #[inline]
    fn argc(&self) -> usize {
        (self.argc_and_resume >> 32) & 0xff
    }

    #[inline]
    unsafe fn arguments(&self) -> &[*const Zval] {
        // SAFETY: the emitter writes exactly argc pointers into this packet.
        debug_assert!(self.argc() <= self.argv.len());
        unsafe { std::slice::from_raw_parts(self.argv.as_ptr().cast(), self.argc()) }
    }

    /// Called once per positional send after the last replay guard.
    /// SAFETY: The emitter supplies a distinct writable caller slot for
    /// each marked temporary. Other operands may alias and are read only.
    #[inline]
    unsafe fn take_argument(&self, index: usize, ptr: *const Zval) -> Zval {
        if self.argc_and_resume & (1 << (40 + index)) != 0 {
            std::mem::take(unsafe { &mut *ptr.cast_mut() })
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*ptr })
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn jit_call_user_framed_must_complete(
    vm: &mut Vm<'_>,
    fi: usize,
    target: &FramedCallTarget,
    func: &crate::func::FuncRef,
) -> usize {
    let move_this = target.argc_and_resume & FRAMED_CALL_MOVE_THIS != 0;
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let caller_resume_ip = target.argc_and_resume as u32;
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        return METHOD_EXIT_FRAME_DONE;
    }
    let this = if target.this_obj.is_null() {
        None
    } else if move_this {
        let slot = unsafe { &mut *(target.this_obj as *mut Zval) };
        match std::mem::take(slot) {
            Zval::Obj(o) => Some(o),
            _ => return METHOD_EXIT_FRAME_DONE,
        }
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (target.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    let mut call = crate::vm::Call::new(func.clone());
    call.called_scope = this
        .as_ref()
        .map(|o| o.ce().clone())
        .or_else(|| func.scope.map(crate::class::class_by_id));
    call.this = this;
    call.is_ctor = is_ctor;
    let argv = unsafe { target.arguments() };
    let args: Vec<Zval> = argv
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let v = unsafe { target.take_argument(i, p) };
            if v.is_undef() { Zval::Null } else { v }
        })
        .collect();
    if fi < vm.frames.len() {
        vm.frames[fi].ip = caller_resume_ip;
    }
    match vm.invoke_call(call, args) {
        Some(value) => unsafe { finish_direct_call(vm, fi, target.out_ret, value) },
        None => METHOD_EXIT_FRAME_DONE,
    }
}

#[inline(always)]
fn can_push_direct_frame(vm: &Vm<'_>) -> bool {
    vm.can_enter_direct_call()
        && !vm.exiting
        && !vm.bailout
        && !vm.abandoning
        && (vm.stack_limit == 0 || crate::vm::stack_position() > vm.stack_limit)
}

#[derive(Clone, Copy)]
pub(super) enum ShortReceiver {
    None,
    This,
    Local(u32),
    Constructor(u32),
    Temporary(u32),
}

/// The guarded target fixes lexical scope. The live receiver still supplies
/// the called class, including for inherited methods.
pub(super) struct ShortCall {
    pub(super) func: crate::func::FuncRef,
    pub(super) oa: crate::opcode::OpArrayRef,
    pub(super) scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
    pub(super) entry: u32,
    pub(super) resume: u32,
    pub(super) line: u32,
    pub(super) receiver: ShortReceiver,
    pub(super) moves: u8,
}

/// Receive up to two positional sends in registers. The caller has checked
/// the receiver and all values, and can still replay INIT on a guard miss.
///
/// # Safety
/// The first N argument pointers are live. Each move denotes a distinct
/// writable TMP. The result is a separate, write-only scratch slot.
pub(super) unsafe extern "C" fn jit_call_short<const N: usize>(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    first: *const Zval,
    second: *const Zval,
) -> usize {
    unsafe { call_fixed(vm, fi, site, out, &[first, second][..N]) }
}

/// Wider signatures pass just the operand addresses. The guarded arm
/// supplies all frame metadata, including scope and the prepared entry.
///
/// # Safety
/// The caller supplies 3..=8 live pointers with the same ownership and
/// destination guarantees as `jit_call_short`.
pub(super) unsafe extern "C" fn jit_call_wide(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    argv: *const *const Zval,
    argc: usize,
) -> usize {
    debug_assert!((3..=8).contains(&argc));
    let args = unsafe { std::slice::from_raw_parts(argv, argc) };
    unsafe { call_fixed(vm, fi, site, out, args) }
}

/// A stack reservation is already entirely Undef. Expose its full length
/// before joining the heap path so the stack case needs no tail checks.
#[inline(always)]
fn direct_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    if let Some(mut values) = crate::args::ArgumentValues::try_stack_capacity(count) {
        values.resize_undef(count);
        crate::value_buffer::ValueBuffer::from_values(values)
    } else if count == 0 {
        crate::value_buffer::ValueBuffer::new()
    } else {
        direct_heap_slots(vm, count)
    }
}

#[cold]
#[inline(never)]
fn direct_heap_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    let mut slots = vm.slot_pool.acquire(count);
    slots.resize_undef(count);
    slots
}

#[inline(always)]
unsafe fn call_fixed(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    args: &[*const Zval],
) -> usize {
    if vm.frames.len() != fi + 1 || !can_push_direct_frame(vm) {
        return 0;
    }
    // NEW allocates between the last value guard and entry. As on the
    // general packet path, recheck its arguments before taking any owner.
    if matches!(site.receiver, ShortReceiver::Constructor(_))
        && args.iter().any(|&arg| {
            matches!(
                unsafe { &*arg },
                Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
            )
        })
    {
        return 0;
    }
    // Carry the receiver's frame flags with the owner across compilation
    // and slot allocation. The frame installer need not decode the site again.
    use crate::vm::fflags;
    let caller = &mut vm.frames[fi];
    let (this, flags) = match site.receiver {
        ShortReceiver::None => (None, 0),
        ShortReceiver::This => {
            let Some(receiver) = caller.this.as_ref() else {
                return 0;
            };
            (Some(receiver.clone()), fflags::BORROWED_THIS)
        }
        ShortReceiver::Local(i) | ShortReceiver::Constructor(i) => {
            let Zval::Obj(receiver) = &caller.slots[i as usize] else {
                return 0;
            };
            let flags = if matches!(site.receiver, ShortReceiver::Constructor(_)) {
                fflags::CTOR
            } else {
                0
            };
            (Some(receiver.clone()), flags)
        }
        ShortReceiver::Temporary(i) => {
            // All guards have passed. Transfer this owner exactly once, even
            // when the return value will reuse the receiver's slot.
            let slot = &mut caller.slots[i as usize];
            if !matches!(slot, Zval::Obj(_)) {
                return 0;
            }
            let Zval::Obj(receiver) = std::mem::take(slot) else {
                unreachable!()
            };
            (Some(receiver), 0)
        }
    };
    // No guard can replay INIT once the receiver has transferred. Publish
    // the resume point while the caller is still borrowed.
    caller.ip = site.resume;
    let oa = &site.oa;
    // Published and paused entries both skip the compilation state borrow.
    oa.jit()
        .maybe_compile_frameless(vm, &site.func, oa, site.scope.as_ref(), this.as_ref());
    #[cfg(test)]
    super::TEST_SHORT_CALLS.set(super::TEST_SHORT_CALLS.get() + 1);
    let argc = args.len();
    let mut slots = direct_slots(vm, oa.num_slots as usize);
    // Write straight to each fresh slot. Keep moved and copied arguments
    // separate so neither needs a common intermediate Zval.
    if argc != 0 {
        let mut moves = site.moves;
        for (dst, &arg) in slots[..argc].iter_mut().zip(args) {
            if moves & 1 != 0 {
                let moved = std::mem::take(unsafe { &mut *arg.cast_mut() });
                super::OpArrayJit::install_argument(dst, moved);
            } else {
                let copy = crate::kernel::vec::clone_slot(unsafe { &*arg });
                super::OpArrayJit::install_argument(dst, copy);
            }
            moves >>= 1;
        }
    }
    // Capture the count by value so short calls keep their constant
    // arity through slot initialization and frame growth.
    vm.frames.push_with(
        #[inline(always)]
        move || {
            DirectFrame {
                func: &site.func,
                oa,
                scope: site.scope.clone(),
                this,
                entry: site.entry,
                argc: argc as u32,
                flags,
                line: site.line,
            }
            .into_frame(slots)
        },
    );
    unsafe { run_direct_frame(vm, fi, oa, site.entry, site.func.scope, out) }
}

/// Execute a user function/method directly from a Framed Method JIT caller
/// without creating a `Call` or going through `op_init_*` / `op_send` / `op_do_fcall`.
///
/// Returns:
/// - `0` = bailout before side effects (caller replays from `INIT`)
/// - `METHOD_EXIT_RETURN` = normal return (`*target.out_ret` written)
/// - `METHOD_EXIT_FRAME_DONE` = frame unwound / exception / exit / bailout
pub(crate) unsafe extern "C" fn jit_call_user_framed_direct(
    vm: *mut Vm<'_>,
    fi: usize,
    target_ptr: *const FramedCallTarget,
) -> usize {
    let vm = unsafe { &mut *vm };
    let target = unsafe { &*target_ptr };
    let func = unsafe { &*target.func };
    let oa = unsafe { &*target.oa };
    let implicit_this = target.argc_and_resume & FRAMED_CALL_IMPLICIT_THIS != 0;
    let must_complete = target.argc_and_resume & FRAMED_CALL_MUST_COMPLETE != 0;
    let move_this = target.argc_and_resume & FRAMED_CALL_MOVE_THIS != 0;
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let argc = target.argc();
    let caller_resume_ip = target.argc_and_resume as u32;
    if vm.frames.len() != fi + 1 || !can_push_direct_frame(vm) {
        if must_complete {
            return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
        }
        return 0;
    }
    let num_params = func.num_params();
    if argc > num_params && (func.is_variadic() || argc > num_params + 1) {
        if must_complete {
            return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
        }
        return 0;
    }
    let argv = unsafe { target.arguments() };
    // Ordinary sends have just passed emit_guard_user_arg. Only a
    // nested call can commit the outer call without those guards. Keep
    // the scan after NEW as well, since it allocates between guard and call.
    let invalid = || {
        argv.iter().any(|&p| {
            matches!(
                unsafe { &*p },
                Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
            )
        })
    };
    if must_complete || is_ctor {
        if invalid() {
            if must_complete {
                return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
            }
            return 0;
        }
    } else {
        debug_assert!(!invalid());
    }
    let mut this = if target.this_obj.is_null() {
        None
    } else if move_this {
        let slot = unsafe { &mut *(target.this_obj as *mut Zval) };
        let Zval::Obj(o) = std::mem::take(slot) else {
            return 0;
        };
        Some(o)
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (target.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    // Inherited methods can usually resolve their declaring class from
    // the receiver's parent chain without consulting the class arena.
    let scope = func
        .scope
        .map(|sid| vm.resolve_scope_ce(fi, sid, this.as_ref().map(ZObj::ce)));
    // Allow hot callees invoked through `jit_call_user_framed_direct` to
    // graduate to the frameless ABI so subsequent calls bypass this helper.
    oa.jit()
        .maybe_compile_frameless(vm, func, oa, scope.as_ref(), this.as_ref());
    let extra = argc > num_params;
    let count = oa.num_slots as usize;
    let capacity = count + usize::from(extra);
    let mut slots = vm.slot_pool.frame_with_args(
        capacity,
        argv.iter()
            .enumerate()
            .map(|(i, &p)| unsafe { target.take_argument(i, p) }),
    );
    if extra {
        slots.swap(num_params, count);
    }
    vm.frames[fi].ip = caller_resume_ip;
    // Nested argument evaluation has committed the call. The generated
    // caller cannot replay INIT, but a published entry can now consume the
    // same argument reservation and resume after DO_FCALL on a side exit.
    if must_complete
        && (!is_ctor || this.as_ref().is_some_and(|o| o.ce().magic.dtor.is_none()))
        && !extra
        && oa.jit().frameless_entry.get() != 0
        && vm.frames.len() < vm.frames.capacity()
        && !func.is_closure()
        && (this.is_some() || scope.is_none() || func.is_static())
    {
        match oa.jit().try_call_reserved(
            vm,
            func,
            oa,
            scope.as_ref(),
            &mut this,
            implicit_this,
            is_ctor,
            &mut slots,
            argc,
        ) {
            super::FramelessCallOutcome::Skipped(()) => {}
            super::FramelessCallOutcome::Unwound => return METHOD_EXIT_FRAME_DONE,
            super::FramelessCallOutcome::Returned(value) => {
                #[cfg(test)]
                super::TEST_COMMITTED_ENTRIES.set(super::TEST_COMMITTED_ENTRIES.get() + 1);
                drop(slots);
                if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                    vm.run_dtors_safe();
                }
                return unsafe { finish_direct_call(vm, fi, target.out_ret, value) };
            }
        }
    }
    // Every `argv[..argc]` was checked non-Undef above, so `slots[..argc]` has no holes.
    let entry = func.positional_entry(argc as u32);
    let scope_id = func.scope;
    vm.frames.push_with(
        #[inline(always)]
        move || {
            DirectFrame {
                func,
                oa,
                scope,
                this,
                entry,
                argc: argc as u32,
                flags: (u32::from(implicit_this) * crate::vm::fflags::BORROWED_THIS)
                    | (u32::from(is_ctor) * crate::vm::fflags::CTOR),
                line: target.call_line,
            }
            .into_frame(slots)
        },
    );
    if extra {
        install_extra_argument(&mut vm.frames[fi + 1], count);
    }

    unsafe { run_direct_frame(vm, fi, oa, entry, scope_id, target.out_ret) }
}

/// Keep the allocation for an owning extra argument off the ordinary
/// positional path. A scalar can stay in the reservation's last slot.
#[inline(never)]
fn install_extra_argument(frame: &mut crate::vm::Frame, count: usize) {
    if crate::vm::Call::extra_scalar(&frame.slots, count) {
        frame.flags |= crate::vm::fflags::EXTRA_SCALAR;
    } else {
        frame.args.push(frame.slots.pop().unwrap());
    }
}

struct DirectFrame<'a> {
    func: &'a crate::func::FuncRef,
    oa: &'a crate::opcode::OpArrayRef,
    scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
    this: Option<ZObj>,
    entry: u32,
    argc: u32,
    flags: u32,
    line: u32,
}

impl DirectFrame<'_> {
    #[inline(always)]
    fn into_frame(self, slots: crate::value_buffer::ValueBuffer) -> crate::vm::Frame {
        let mut frame = crate::vm::Frame::with_slots_and_scope(
            self.func.clone(),
            Some(self.oa.clone()),
            slots,
            self.scope,
        );
        // Both fields own their class through reentry. Only calls without
        // a receiver can derive the called class from the lexical scope.
        frame.called_scope = match &self.this {
            Some(receiver) => Some(receiver.ce().clone()),
            None => frame.scope.clone(),
        };
        frame.ip = self.entry;
        frame.num_args = self.argc;
        frame.this = self.this;
        frame.flags = crate::vm::fflags::NESTED | self.flags;
        frame.call_line = self.line;
        frame
    }
}

/// Inline entry into the frame installer so the slot pointer and receiver
/// are still available. Share the uncommon VM and compilation paths.
#[inline(always)]
unsafe fn run_direct_frame(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: u32,
    scope_id: Option<ClassId>,
    out: *mut Zval,
) -> usize {
    let child_fi = fi + 1;
    let jit = oa.jit();
    // Native returns use their own packet. Leave an empty interpreter
    // result in place, even across nested compiled calls.
    let value = if vm.nested_ret.is_null()
        && vm.jit_materialization_depth < super::MAX_MATERIALIZATION_DEPTH
        && let Some(fast_fn) = jit.fast_method_entry(scope_id)
    {
        // Both empty sentinels can be replaced without a drop. Keep a
        // single native entry sequence and carry only the original tag.
        let restore_null = matches!(vm.nested_ret, Zval::Null);
        if restore_null {
            std::mem::forget(std::mem::take(&mut vm.nested_ret));
        }
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        let outcome = jit.run_compiled_method(
            vm,
            child_fi,
            fast_fn,
            entry as usize,
            &mut timeout_countdown,
        );
        let saved_nested = if restore_null {
            Zval::Null
        } else {
            Zval::Undef
        };
        direct_frame_result(vm, child_fi, oa, saved_nested, outcome)
    } else {
        run_direct_fallback(vm, child_fi, oa, entry)
    };
    unsafe { finish_direct_call(vm, fi, out, value) }
}

/// Keep the compilation and refresh path's return packet off the native
/// return path. Only the final PHP value crosses this boundary.
#[inline(never)]
fn run_direct_fallback(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: u32,
) -> Zval {
    let saved_nested = std::mem::take(&mut vm.nested_ret);
    let mut countdown = crate::timer::POLL_INTERVAL;
    let outcome = oa
        .jit()
        .try_method_jit(vm, child_fi, oa, entry as usize, true, &mut countdown);
    direct_frame_result(vm, child_fi, oa, saved_nested, outcome)
}

#[inline(always)]
fn direct_frame_result(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    saved_nested: Zval,
    outcome: Option<super::MethodRunOutcome>,
) -> Zval {
    match outcome {
        Some(super::MethodRunOutcome::Returned(super::method_jit::FramedReturn {
            value,
            untouched,
            ..
        })) => {
            let used = (oa.num_slots - untouched) as usize;
            vm.retire_compiled_frame(child_fi, used);
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
            // Only reentrant execution can leave an interpreter result
            // here. Restore the caller first, then retire any live owner.
            if vm.nested_ret.is_undef() {
                std::mem::forget(std::mem::replace(&mut vm.nested_ret, saved_nested));
            } else {
                restore_nested_result(vm, saved_nested);
            }
            return value;
        }
        Some(super::MethodRunOutcome::FrameDone) => {}
        // Match the exits separately so the native path never has to
        // repack a FramedReturn into another optional outcome for resumption.
        Some(super::MethodRunOutcome::ResumeAt(ip)) => resume_direct_frame(vm, child_fi, Some(ip)),
        None => resume_direct_frame(vm, child_fi, None),
    }
    // A return through the VM delivers its value in nested_ret instead.
    std::mem::replace(&mut vm.nested_ret, saved_nested)
}

#[cold]
fn restore_nested_result(vm: &mut Vm<'_>, saved: Zval) {
    drop(std::mem::replace(&mut vm.nested_ret, saved));
}

#[inline(never)]
fn resume_direct_frame(vm: &mut Vm<'_>, child_fi: usize, ip: Option<usize>) {
    if let Some(ip) = ip
        && let Some(child) = vm.frames.get_mut(child_fi)
    {
        child.ip = ip as u32;
    }
    vm.execute(child_fi);
}

/// Both entry paths must finish at the original caller. The caller owns
/// output storage for the entire synchronous call. It need not be
/// initialized on paths that only read it after METHOD_EXIT_RETURN.
#[inline(always)]
unsafe fn finish_direct_call(vm: &Vm<'_>, fi: usize, out: *mut Zval, value: Zval) -> usize {
    // These are all local fields. Combine the stop flags before branching
    // so every successful return has a single publication point.
    let stopped = vm.exception.is_some()
        | vm.exiting
        | vm.bailout
        | vm.abandoning
        | vm.delayed_oom.is_some()
        | (vm.frames.len() != fi + 1);
    if stopped {
        return discard_direct_result(value);
    }
    unsafe { out.write(value) };
    METHOD_EXIT_RETURN
}

/// An unwound caller has no destination. Release the unpublished value
/// with its normal destructor, outside each fixed-arity return path.
#[cold]
fn discard_direct_result(value: Zval) -> usize {
    drop(value);
    METHOD_EXIT_FRAME_DONE
}

/// A class owns the method table and its op arrays throughout the request.
/// Cache the address of the publication cell so a pause, scope conflict or
/// recompile takes effect on the very next dispatch. Class IDs fit in u32,
/// leaving usize::MAX available for an empty line, including for class zero.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct MethodLink {
    pub(super) class: usize,
    index: usize,
    pub(super) entry_slot: usize,
    pub(super) layout: usize,
}

impl Default for MethodLink {
    fn default() -> Self {
        Self {
            class: usize::MAX,
            index: 0,
            entry_slot: 0,
            layout: 0,
        }
    }
}

pub(super) const METHOD_LINKS: usize = 8;
pub(super) type FramedLinks = [std::cell::Cell<[usize; 2]>; METHOD_LINKS];

/// A compiled site fixes the literal name, caller scope and positional
/// sends. Linked class tables keep stable indices for the request. Never
/// cache a receiver, a native entry or a private ancestor substitution.
pub(super) struct MethodSite {
    pub(super) cold_cache: Option<(*const crate::opcode::ClassMemberCache, u32)>,
    pub(super) name: ZStr,
    pub(super) scope: Option<ClassId>,
    pub(super) nargs: usize,
    pub(super) entries: [std::cell::Cell<MethodLink>; METHOD_LINKS],
    // Only framed callers need these two stable table addresses. Keep the
    // native lookup stride unchanged and invalidate both rows together.
    pub(super) framed: Option<Box<FramedLinks>>,
}

/// Resolve a receiver outside the emitted arms. Return 1 for a native
/// entry and slot counts, 2 for framed FuncRef and OpArrayRef addresses,
/// or 0 to replay INIT in the VM. The output occupies two scratch words.
pub(super) unsafe extern "C" fn jit_prepare_method_call(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    site: &MethodSite,
    out: *mut [usize; 2],
) -> usize {
    #[cfg(test)]
    super::TEST_METHOD_RESOLUTIONS.set(super::TEST_METHOD_RESOLUTIONS.get() + 1);
    let vm = unsafe { &mut *vm };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    let obj = unsafe { &*obj_ptr };
    let ce = &obj.ce;
    if ce.has_internal_handlers {
        return 0;
    }
    use crate::func::acc;
    let row = ce.id as usize % site.entries.len();
    let slot = &site.entries[row];
    let link = slot.get();
    let cached = link.class == ce.id as usize;
    let (index, table_method) = if cached {
        let Some((_, method)) = ce.methods.get_index(link.index) else {
            return 0;
        };
        (link.index, method)
    } else {
        let Some((index, _, method)) = ce.methods.get_full(&site.name) else {
            return 0;
        };
        (index, method)
    };
    let is_public_direct = table_method.flags & (acc::PPP_MASK | acc::CHANGED) == acc::PUBLIC;
    let resolved;
    let m = if cached || is_public_direct {
        table_method
    } else {
        let scope = site.scope.map(crate::class::class_by_id);
        let crate::vm::objects::MethodLookup::Found(method) =
            vm.resolve_known_method(ce, &site.name, table_method, scope.as_ref())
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
        || !m.accepts_positional_values(site.nargs.min(num_params))
    {
        return 0;
    }
    // Mirror find_instance_method_in_frame: a scoped lookup can select
    // a different private method from the one in the receiver's table.
    let cacheable = cached
        || is_public_direct
        || (site.scope.is_some() && crate::func::FuncRef::ptr_eq(m, table_method));
    if !cached && cacheable {
        if let Some(framed) = &site.framed {
            framed[row].set([0; 2]);
        }
        slot.set(MethodLink {
            class: ce.id as usize,
            index,
            ..Default::default()
        });
        if is_public_direct && let Some((cache, id)) = site.cold_cache {
            // The caller's op array owns this native site and outlives
            // its code. Let the next compilation see receivers first
            // resolved by the native lookup, just as on a VM cache miss.
            let cache = unsafe { &*cache };
            if cache.get_named(id).is_none() {
                cache.insert(id, ce.id, index);
            }
        }
    }
    let mut entry = callee_oa.jit().frameless_entry.get();
    if entry != 0 && !callee_oa.jit().check_or_bind_scope(m.scope) {
        entry = 0;
    }
    // A paused or unsupported target cannot publish a new entry. Avoid
    // rescanning its bytecode for eligibility on every receiver miss.
    if entry == 0
        && matches!(
            *callee_oa.jit().frameless_state.borrow(),
            super::FramelessState::Cold
        )
    {
        let callee_scope = match m.scope {
            Some(sid) if sid == ce.id => Some(ce.clone()),
            Some(sid) => Some(crate::class::class_by_id(sid)),
            None => None,
        };
        callee_oa
            .jit()
            .compile_frameless_now(vm, m, callee_oa, callee_scope, None);
        entry = callee_oa.jit().frameless_entry.get();
    }
    if entry == 0 {
        if let Some(framed) = &site.framed
            && is_public_direct
            && super::method_jit::is_framed_direct_eligible(m, callee_oa)
        {
            // Only direct table entries live as long as the class. A
            // private ancestor substitution could point at a local clone.
            let target = [
                std::ptr::from_ref(table_method) as usize,
                std::ptr::from_ref(callee_oa) as usize,
            ];
            // A later publication must belong to the same trait scope.
            if callee_oa.jit().check_or_bind_scope(m.scope) {
                framed[row].set(target);
                slot.set(MethodLink {
                    class: ce.id as usize,
                    index,
                    entry_slot: callee_oa.jit().frameless_entry_ptr() as usize,
                    layout: (num_params << 32) | callee_oa.num_slots as usize,
                });
            }
            unsafe { out.write(target) };
            return 2;
        }
        return 0;
    }
    let layout = (num_params << 32) | callee_oa.num_slots as usize;
    if cacheable {
        slot.set(MethodLink {
            class: ce.id as usize,
            index,
            entry_slot: callee_oa.jit().frameless_entry_ptr() as usize,
            layout,
        });
    }
    unsafe { out.write([entry, layout]) };
    1
}

/// The write ABI passes a literal instead of a pinned site. Share a bounded
/// table across the request. A literal address only selects a line, since
/// code from a later eval may reuse the address for a different name.
#[derive(Clone, Copy)]
struct WriteLine {
    scope_plus_1: usize,
    class: ClassId,
    slot: u32,
}

const WRITE_LINES: usize = 256;
pub(crate) struct PropertyWriteCache([WriteLine; WRITE_LINES]);

impl PropertyWriteCache {
    #[cold]
    fn allocate() -> Box<Self> {
        let _pause = crate::mem::pause();
        Box::new(Self(
            [WriteLine {
                scope_plus_1: usize::MAX,
                class: 0,
                slot: 0,
            }; WRITE_LINES],
        ))
    }
}

#[inline]
fn writable_property<'a>(
    vm: &mut Vm<'_>,
    ce: &'a std::rc::Rc<crate::class::ClassEntry>,
    name: &ZStr,
    scope_plus_1: usize,
) -> Option<&'a crate::class::PropInfo> {
    // Spread adjacent literals over separate groups of receiver classes.
    let literal = std::ptr::from_ref(name).addr() / size_of::<Zval>();
    let index = (literal.wrapping_mul(37) ^ ce.id as usize) % WRITE_LINES;
    if let Some(cache) = &vm.jit_property_writes {
        let line = cache.0[index];
        if line.class == ce.id
            && line.scope_plus_1 == scope_plus_1
            && let Some(info) = ce.slots.get(line.slot as usize)
            && info.name == *name
        {
            return Some(info);
        }
    }
    let scope = scope_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let crate::vm::objects::PropLookup::Slot(slot, info) =
        vm.prop_lookup_inner(ce, name.as_bytes(), scope.as_ref(), true)
    else {
        return None;
    };
    let declared = ce.slots.get(slot)?;
    if info.is_virtual()
        || info.is_readonly()
        || !Vm::has_set_access(&info, scope.as_ref())
        || !crate::class::PropInfoRef::ptr_eq(declared, &info)
    {
        return None;
    }
    let cache = vm
        .jit_property_writes
        .get_or_insert_with(PropertyWriteCache::allocate);
    cache.0[index] = WriteLine {
        scope_plus_1,
        class: ce.id,
        slot: info.slot,
    };
    Some(declared)
}

/// Polymorphic `AssignObj` for `$obj->prop = $rhs`.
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
    let ce = &o.ce;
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
    let vm = unsafe { &mut *vm };
    let Some(info) = writable_property(vm, ce, name, scope_id_plus_1) else {
        return 0;
    };
    let slot = info.slot as usize;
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

pub(crate) extern "C" fn jit_func_num_args(vm: &Vm<'_>, fi: usize) -> usize {
    vm.frames[fi].num_args as usize
}

fn read_long(value: &Zval) -> Option<i64> {
    match value {
        Zval::Long(n) => Some(*n),
        Zval::Ref(r) => match &*r.0.val.try_borrow().ok()? {
            Zval::Long(n) => Some(*n),
            _ => None,
        },
        _ => None,
    }
}

/// Both operands are locals. Return 2 without consuming either on a miss.
pub(crate) extern "C" fn jit_identical_longs(a: &Zval, b: &Zval) -> usize {
    match (read_long(a), read_long(b)) {
        (Some(x), Some(y)) => usize::from(x == y),
        _ => 2,
    }
}

/// The destination is private. Reading the source in one borrow avoids
/// promoting each bucket to a versioned read. No entry is ever replaced.
fn extend_union(table: &mut ZArray, source: &ZArray) {
    source.for_each_entry(|key, value| {
        // Avoid even a temporary release of a duplicate reference or
        // object. Its drop can change the set of possible GC roots.
        if matches!(
            value,
            Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_) | Zval::Indirect(_)
        ) {
            if !table.contains_key(key) {
                table.set(key.clone(), value.clone());
            }
        } else {
            table.lookup_or_insert(key.clone(), crate::kernel::vec::clone_slot(value));
        }
    });
}

/// A miss leaves both operands intact. A committed array union can schedule
/// work while releasing its operands, in which case resume after the ADD.
/// The low two mask bits mark CVs and the next two mark owned temporaries.
/// Bit 4 marks a fresh, by-value array literal on the left.
pub(crate) unsafe extern "C" fn jit_binary_arith(
    a: *const Zval,
    b: *const Zval,
    kind: usize,
    out: *mut Zval,
    operands: usize,
    vm: *mut Vm<'_>,
) -> usize {
    use crate::opcode::Opcode;
    if kind == 0 && matches!(unsafe { (&*a, &*b) }, (Zval::Arr(_), Zval::Arr(_))) {
        let vm = unsafe { &mut *vm };
        if vm.jit_has_pending_events() || (a == b && operands & 12 != 0) {
            return 0;
        }
        // Match rd() for plain arrays. Move both temporary inputs before
        // publishing the result, which may reuse either temporary slot.
        let read = |p: *const Zval, bit| {
            if operands & bit != 0 {
                unsafe { std::mem::take(&mut *p.cast_mut()) }
            } else {
                unsafe { (*p).clone() }
            }
        };
        let mut left = read(a, 4);
        let right = read(b, 8);
        let (Zval::Arr(x), Zval::Arr(y)) = (&mut left, &right) else {
            unreachable!()
        };
        // A fresh, unshared literal has no iterator state or singleton
        // references to separate. All other inputs use the normal table copy.
        let result = if operands & 16 != 0
            && let Some(table) = ArrayHandle::get_mut(x)
        {
            extend_union(table, y);
            std::mem::take(&mut left)
        } else {
            let mut table = (**x).clone();
            extend_union(&mut table, y);
            Zval::arr(table)
        };
        unsafe { out.write(result) };
        drop(left);
        drop(right);
        return 1 + usize::from(vm.jit_has_pending_events());
    }
    let code = match kind {
        0 => Opcode::Add,
        1 => Opcode::Sub,
        2 => Opcode::Mul,
        _ => return 0,
    };
    // Only CVs survive the operation. A reference in a temporary must
    // take the VM path so its owner is released at the usual point.
    let (a, b) = unsafe { (&*a, &*b) };
    let local = |v: &Zval, bit| match v {
        Zval::Ref(_) if operands & bit != 0 => read_long(v).map(Zval::Long),
        _ => None,
    };
    let left = local(a, 1);
    let right = local(b, 2);
    let Some(result) = crate::vm::ops::plain_numeric_result(
        code,
        left.as_ref().unwrap_or(a),
        right.as_ref().unwrap_or(b),
    ) else {
        return 0;
    };
    unsafe { out.write(result) };
    1
}

/// Property compound assignment computes a separate result before the
/// write. Preserve the VM's sharing of either operand for an empty string.
pub(super) extern "C" fn jit_concat_property(dst: &mut Zval, rhs: &Zval) -> usize {
    let (Zval::Str(current), Zval::Str(suffix)) = (dst, rhs) else {
        return 0;
    };
    if !crate::mem::has_string_result_headroom(current.len().saturating_add(suffix.len())) {
        return 0;
    }
    *current = ZStr::concat_exact(current, suffix);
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

/// A by-value return of an aliased local copies its current value. Leave
/// conversions, undefined values and class resolution to VERIFY_RETURN_TYPE.
pub(super) extern "C" fn jit_return_reference(slot: &Zval, mask: u32, out: &mut Zval) -> usize {
    let Zval::Ref(reference) = slot else { return 0 };
    let Ok(value) = reference.0.val.try_borrow() else {
        return 0;
    };
    if value.is_undef() || crate::vm::typecheck::plain_type_mask_pub(&value) & mask == 0 {
        return 0;
    }
    *out = value.clone();
    1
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

/// Compare an empty stack with a nonempty one. Only the length and
/// capacity are zero in the empty header. Never probe uninitialized slots.
#[cfg(target_arch = "aarch64")]
pub(super) fn frame_offsets(frames: &crate::vm::FrameStack) -> Option<(u32, u32)> {
    use crate::vm::FrameStack;
    static OFFSETS: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
    if let Some(offsets) = OFFSETS.get() {
        return Some(*offsets);
    }
    if frames.is_empty() || frames.len() >= frames.capacity() || size_of::<FrameStack>() != 32 {
        return None;
    }
    let words = |stack: &FrameStack| {
        // SAFETY: OwnedVec contains only KernelVec. Its pointer, two
        // usize fields, two flag bytes and six-byte allocation ticket
        // occupy all 32 bytes, including in a new, unallocated stack.
        unsafe { std::ptr::from_ref(stack).cast::<[usize; 4]>().read() }
    };
    let empty = words(&FrameStack::new());
    let live = words(frames);
    if empty.iter().filter(|&&v| v == 0).count() != 2 || !live.contains(&frames.as_ptr().addr()) {
        return None;
    }
    let find = |v| {
        (0..4)
            .find(|&i| empty[i] == 0 && live[i] == v)
            .map(|i| i as u32 * 8)
    };
    let offsets = (find(frames.len())?, find(frames.capacity())?);
    Some(*OFFSETS.get_or_init(|| offsets))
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

pub(super) extern "C" fn jit_leaf_context(vm: &Vm<'_>) -> usize {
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

/// A nested argument may have entered PHP and invalidated the outer
/// target. Check the live artifact before the caller moves any arguments.
/// The original activation keeps an implicit receiver alive.
pub(super) extern "C" fn jit_nested_entry(vm: &Vm<'_>, func: &crate::func::FuncRef) -> usize {
    let Some(oa) = func.op_array() else { return 0 };
    let jit = oa.jit();
    let entry = jit.frameless_entry.get();
    if entry == 0
        || func.hook.is_some()
        || func.is_closure()
        || !vm.can_enter_direct_call()
        || !vm.can_omit_prefix_frame()
        || !super::OpArrayJit::can_enter_frameless(vm)
        || vm.frames.len() >= vm.frames.capacity()
        || !matches!(&*jit.frameless_state.borrow(), super::FramelessState::Compiled(f)
            if crate::func::FuncRef::ptr_eq(func, &f.meta.func))
    {
        return 0;
    }
    #[cfg(test)]
    super::TEST_COMMITTED_ENTRIES.set(super::TEST_COMMITTED_ENTRIES.get() + 1);
    entry
}

/// A forwarded constructor releases a temporary clone of $this at INIT.
/// The emitter has already checked ancestry and observed an unbuffered
/// receiver. A full buffer could queue an owning overflow entry twice if a
/// later argument guard replayed INIT, so leave that transition to the VM.
///
/// # Safety
/// The caller keeps the receiver alive through this call.
pub(super) unsafe extern "C" fn jit_root_forwarded_ctor(obj: &ZObject) -> usize {
    if obj.flags.get() & oflags::FREE_CALLED != 0 {
        return 0;
    }
    let (_, _, threshold, roots) = crate::vm::gc::status();
    if roots >= threshold.saturating_sub(1) {
        return 0;
    }
    unsafe { jit_note_obj_possible_root(obj) };
    usize::from(obj.gc_idx.get() != 0)
}

/// Check `instanceof` for a `Zval::Obj` raw payload against a target `ClassId`.
pub(crate) unsafe extern "C" fn jit_instanceof_ce(obj_w1: u64, target_ce: u32) -> usize {
    let obj_raw = obj_w1 as usize;
    let obj = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(obj_raw) });
    usize::from(obj.ce().instance_of_id(target_ce))
}

/// Each resolved type guard has its own table, so the target is implicit.
/// Linked classes keep their ancestry for the request. Cache both answers,
/// including negative instanceof tests, without retaining any receiver.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SubtypeLine {
    class: usize,
    matches: usize,
}

impl Default for SubtypeLine {
    fn default() -> Self {
        Self {
            class: usize::MAX,
            matches: 0,
        }
    }
}

// Keep the two most recent distinct classes in each set. A hit in
// either way stays read-only, including for negative instanceof tests.
pub(super) type SubtypeSet = [std::cell::Cell<SubtypeLine>; 2];
pub(super) type SubtypeCache = [SubtypeSet; 8];

pub(super) extern "C" fn jit_subtype<const INTERFACE: bool>(
    obj: &ZObject,
    target: ClassId,
    set: &SubtypeSet,
) -> usize {
    let matches = if INTERFACE {
        obj.ce.interfaces.iter().any(|ce| ce.id == target)
    } else {
        std::iter::successors(obj.ce.parent.as_deref(), |ce| ce.parent.as_deref())
            .any(|ce| ce.id == target)
    };
    set[1].set(set[0].replace(SubtypeLine {
        class: obj.ce.id as usize,
        matches: usize::from(matches),
    }));
    usize::from(matches)
}

/// A literal user class may be declared or aliased after compilation.
/// Mirror find_class_noload without autoloading or caching a negative result.
/// The emitter excludes lazy builtin definitions and aliases.
pub(super) extern "C" fn jit_instanceof_literal<const TEMPORARY: bool>(
    vm: &Vm<'_>,
    slot: &Zval,
    name: &ZStr,
) -> usize {
    let Zval::Obj(obj) = slot else {
        return 2;
    };
    // A temporary is released immediately after the comparison. Leave
    // final releases and new GC roots to the full opcode handler.
    if TEMPORARY && !obj.is_buffered_and_shared() {
        return 2;
    }
    let key = name.as_bytes();
    usize::from(
        vm.classes
            .get(key)
            .is_some_and(|target| !vm.linking.contains_key(key) && obj.ce().instance_of(target)),
    )
}

/// Dynamic `$obj instanceof $rhs` when `$rhs` is a runtime string class name or object.
/// Returns `0` = false, `1` = true, `2` = slow path (undef/ref/relative/non-str-obj).
pub(crate) unsafe extern "C" fn jit_instanceof_dynamic(
    vm: *const Vm<'_>,
    obj_w1: u64,
    rhs_slot: *const Zval,
) -> usize {
    let obj_raw = obj_w1 as usize;
    let obj = std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(obj_raw) });
    match unsafe { &*rhs_slot } {
        Zval::Obj(rhs_obj) => usize::from(obj.ce().instance_of(rhs_obj.ce())),
        Zval::Str(name) => {
            let b = name.as_bytes();
            let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
            if trimmed.eq_ignore_ascii_case(b"self")
                || trimmed.eq_ignore_ascii_case(b"parent")
                || trimmed.eq_ignore_ascii_case(b"static")
            {
                return 2;
            }
            let vm = unsafe { &*vm };
            let mut stack_buf = [0u8; 128];
            let ce = if trimmed.len() <= stack_buf.len() {
                for (dst, &src) in stack_buf[..trimmed.len()].iter_mut().zip(trimmed) {
                    *dst = src.to_ascii_lowercase();
                }
                vm.classes.get(&stack_buf[..trimmed.len()])
            } else {
                let lc = trimmed.to_ascii_lowercase();
                vm.classes.get(lc.as_slice())
            };
            match ce {
                Some(target) => usize::from(obj.ce().instance_of(target)),
                None => 0,
            }
        }
        _ => 2,
    }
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

/// Check whether a bundled internal builtin is safe to invoke directly from
/// the Method JIT without pushing a `Frame` or materializing a frameless caller
/// (never invokes PHP callbacks, never inspects caller frames, never throws
/// when argument types already match its arginfo).
pub(crate) fn is_direct_jit_safe_builtin(name: &[u8]) -> bool {
    matches!(
        name,
        b"preg_replace"
            | b"preg_split"
            | b"preg_quote"
            | b"preg_last_error"
            | b"preg_last_error_msg"
            | b"array_slice"
            | b"array_reverse"
            | b"array_flip"
            | b"array_diff_key"
            | b"array_intersect_key"
            | b"array_sum"
            | b"array_product"
            | b"array_replace"
            | b"array_replace_recursive"
            | b"array_merge_recursive"
            | b"array_change_key_case"
            | b"array_count_values"
            | b"array_is_list"
            | b"md5"
            | b"sha1"
            | b"crc32"
            | b"base64_encode"
            | b"base64_decode"
            | b"bin2hex"
            | b"hex2bin"
            | b"abs"
            | b"floor"
            | b"ceil"
            | b"round"
            | b"sqrt"
            | b"pow"
            | b"min"
            | b"max"
            | b"str_pad"
            | b"substr_replace"
            | b"rawurlencode"
            | b"rawurldecode"
            | b"urlencode"
            | b"urldecode"
            | b"htmlspecialchars"
            | b"strspn"
            | b"strcspn"
            | b"mb_strlen"
            | b"mb_strtolower"
            | b"mb_strtoupper"
            | b"json_encode"
            | b"json_decode"
            | b"strcasecmp"
            | b"strncasecmp"
            | b"strcmp"
            | b"strncmp"
            | b"str_ireplace"
            | b"strrev"
            | b"microtime"
            | b"time"
            | b"chr"
            | b"ucfirst"
            | b"lcfirst"
            | b"ucwords"
            | b"nl2br"
            | b"strip_tags"
            | b"addslashes"
            | b"stripslashes"
            | b"addcslashes"
            | b"stripcslashes"
            | b"quotemeta"
            | b"html_entity_decode"
            | b"htmlentities"
            | b"http_build_query"
            | b"parse_url"
            | b"mb_substr"
            | b"mb_strpos"
            | b"mb_strrpos"
            | b"mb_stripos"
            | b"mb_strripos"
            | b"spl_object_id"
            | b"spl_object_hash"
            | b"get_debug_type"
            | b"gettype"
            | b"intval"
            | b"floatval"
            | b"strval"
            | b"boolval"
            | b"dirname"
            | b"basename"
            | b"pathinfo"
            | b"ctype_alnum"
            | b"ctype_alpha"
            | b"ctype_cntrl"
            | b"ctype_digit"
            | b"ctype_graph"
            | b"ctype_lower"
            | b"ctype_print"
            | b"ctype_punct"
            | b"ctype_space"
            | b"ctype_upper"
            | b"ctype_xdigit"
            | b"dechex"
            | b"hexdec"
            | b"decbin"
            | b"bindec"
            | b"decoct"
            | b"octdec"
    )
}

/// Flag in `jit_call_builtin_direct`'s `argc` (bit 63): caller already ran a
/// side-effecting nested call, so this builtin call must complete (never return `0`).
pub(crate) const BUILTIN_MUST_COMPLETE: usize = 1usize << 63;

#[cold]
#[inline(never)]
unsafe fn jit_call_builtin_must_complete(
    vm: &mut Vm<'_>,
    func: &crate::func::FuncRef,
    argc: usize,
    arg_ptrs: *const &Zval,
    out: *mut Zval,
) -> usize {
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        return 2;
    }
    let raw_args = unsafe { std::slice::from_raw_parts(arg_ptrs, argc) };
    let args: Vec<Zval> = raw_args
        .iter()
        .map(|&v| if v.is_undef() { Zval::Null } else { v.clone() })
        .collect();
    match vm.invoke_call(crate::vm::Call::new(func.clone()), args) {
        Some(r) => unsafe { finish_builtin_direct(vm, r, out) },
        None => 2,
    }
}

/// Invoke a safe non-callback, non-frame-inspecting internal builtin directly
/// from the Method JIT without materializing a frameless caller.
/// Returns: `0` = bailout (no side effects; replay from `INIT`), `1` = ok (`*out` written),
/// `2` = ran with pending exception/OOM/interrupt (exit at `do_ip + 1`, do NOT replay).
pub(crate) unsafe extern "C" fn jit_call_builtin_direct(
    vm: *mut Vm<'_>,
    func_ptr: *const crate::func::FuncRef,
    argc: usize,
    arg_ptrs: *const &Zval,
    out: *mut Zval,
) -> usize {
    let must_complete = argc & BUILTIN_MUST_COMPLETE != 0;
    let argc = argc & !BUILTIN_MUST_COMPLETE;
    let vm = unsafe { &mut *vm };
    let func = unsafe { &*func_ptr };
    let miss = |vm: &mut Vm<'_>| {
        if must_complete {
            unsafe { jit_call_builtin_must_complete(vm, func, argc, arg_ptrs, out) }
        } else {
            0
        }
    };
    if !(1..=5).contains(&argc)
        || vm.sandbox.is_some()
        || !vm.error_handlers.is_empty()
        || vm.abandoning
        || vm.delayed_oom.is_some()
        || vm.exception.is_some()
        || (vm.timer.armed() && vm.timer.expired())
    {
        return miss(vm);
    }
    let raw_args = unsafe { std::slice::from_raw_parts(arg_ptrs, argc) };
    // Only inspect the function name for shapes with an exact shortcut.
    match raw_args {
        [Zval::Bool(true)] if func.name.as_bytes() == b"microtime" => {
            let d = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            unsafe { out.write(Zval::Double(d.as_secs_f64())) };
            return 1;
        }
        [Zval::Long(a), Zval::Long(b)] => {
            let result = match func.name.as_bytes() {
                b"min" => Some((*a).min(*b)),
                b"max" => Some((*a).max(*b)),
                _ => None,
            };
            if let Some(r) = result {
                unsafe { out.write(Zval::Long(r)) };
                return 1;
            }
        }
        _ => {}
    }
    // Both evaluators require plain arguments. A failed fast evaluation
    // leaves the borrowed inputs intact for the handler's type checks.
    if raw_args
        .iter()
        .any(|v| matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
    {
        return miss(vm);
    }
    let result = func
        .fast_builtin()
        .and_then(|fb| vm.eval_fast_fused_builtin(fb, raw_args))
        .or_else(|| direct_builtin_handler(vm, func, raw_args));
    match result {
        Some(r) => unsafe { finish_builtin_direct(vm, r, out) },
        None => miss(vm),
    }
}

/// Keep argument storage and its cleanup off the fast evaluator's stack.
/// Once the handler runs, even an exceptional result commits the call.
#[inline(never)]
fn direct_builtin_handler(
    vm: &mut Vm<'_>,
    func: &crate::func::FuncRef,
    args: &[&Zval],
) -> Option<Zval> {
    let handler = func.builtin_handler()?;
    if func.is_variadic() || !func.plain_builtin_arity(args.len()) {
        return None;
    }
    for (v, p) in args.iter().zip(&func.params) {
        if let Some(ty) = &p.ty
            && !ty.accepts_scalar(v.ty())
        {
            return None;
        }
    }
    let mut call_args = direct_builtin_args(vm, args, &func.params[args.len()..]);
    let result = handler(vm, &mut call_args);
    crate::vm::gc::suppress_roots(|| {
        if vm.args_pool.len() < 16 && call_args.clear_for_pool() {
            vm.args_pool.push(call_args);
        } else {
            drop(call_args);
        }
    });
    Some(result)
}

#[inline]
unsafe fn finish_builtin_direct(vm: &Vm<'_>, r: Zval, out: *mut Zval) -> usize {
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
        || vm.safepoint.get() & crate::safepoint::OVERFLOW != 0
        || crate::builtins::pcntl::interrupt_pending()
    {
        drop(r);
        return 2;
    }
    unsafe { out.write(r) };
    1
}

/// A recycled store normally reserves eight stack slots on its first push.
/// Fill the reservation before installing it, avoiding a storage lookup and
/// mutable borrow for each argument. Plain arity guarantees literal defaults.
#[inline]
fn direct_builtin_args(
    vm: &mut Vm<'_>,
    args: &[&Zval],
    defaults: &[crate::func::ParamInfo],
) -> crate::args::Arguments {
    let pooled = vm.args_pool.pop();
    let reuse = pooled.is_some();
    let mut store = pooled.unwrap_or_default();
    if reuse
        && args.len() + defaults.len() <= 8
        && let Some(mut values) = crate::args::ArgumentValues::try_stack_capacity(8)
    {
        for &arg in args {
            values.push(crate::kernel::vec::clone_slot(arg));
        }
        for param in defaults {
            values.push(crate::args::literal_default(param));
        }
        store.refill_from_buffer(crate::value_buffer::ValueBuffer::from_values(values));
        return store;
    }
    for &arg in args {
        store.push(crate::kernel::vec::clone_slot(arg));
    }
    store.push_defaults(defaults);
    store
}

/// Borrow a scalar array element for a by-value builtin. A failed lookup
/// must resume at INIT so the original path can report diagnostics.
///
/// # Safety
/// The emitter supplies a live VM, readable CV and key, and disjoint
/// scratch space for the owned result. Only a hit initializes the output.
pub(crate) unsafe extern "C" fn jit_dimension_builtin(
    vm: *const Vm<'_>,
    builtin: usize,
    container: *const Zval,
    key: *const Zval,
    out: *mut Zval,
) -> usize {
    let Some(builtin) = crate::func::FastBuiltin::from_u8(builtin as u8) else {
        return 0;
    };
    let Zval::Arr(array) = (unsafe { &*container }) else {
        return 0;
    };
    let vm = unsafe { &*vm };
    let key = unsafe { &*key };
    let Some(Some(Some(value))) =
        crate::vm::execute::query_plain_dimension(array, key, |v| vm.eval_unary_scalar(builtin, v))
    else {
        return 0;
    };
    unsafe { out.write(value) };
    1
}

/// Resolve one property offset while all arguments are still borrowed.
/// The array query limits the element borrow to this callback.
///
/// # Safety
/// As for jit_eval_fast_builtin, with a live key and the zero-based
/// argument index in the high bits of layout.
pub(super) unsafe extern "C" fn jit_builtin_with_offset(
    vm: &Vm<'_>,
    builtin: usize,
    layout: usize,
    args: *const &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    key: &Zval,
) -> usize {
    let argc = layout & 0xff;
    let index = layout >> 8;
    debug_assert!(index < argc && argc <= 5);
    let inputs = unsafe { std::slice::from_raw_parts(args, argc) };
    let Zval::Arr(array) = inputs[index] else {
        return 0;
    };
    crate::vm::execute::query_plain_dimension(array, key, |value| {
        if matches!(value, Zval::Indirect(_) | Zval::Ref(_) | Zval::Undef) {
            return 0;
        }
        let mut projected = [value; 5];
        projected[..argc].copy_from_slice(inputs);
        projected[index] = value;
        eval_borrowed_builtin(vm, builtin, &projected[..argc], out)
    })
    .flatten()
    .unwrap_or(0)
}

/// Evaluate a positional builtin without taking ownership of its arguments.
/// Returns 1 after initializing `out`, or 0 without touching it.
///
/// # Safety
/// The emitter fills `argc` consecutive, aligned pointer slots with shared
/// borrows of live values. The slots and their referents must remain valid
/// until return. The output scratch space must be disjoint from both.
pub(crate) unsafe extern "C" fn jit_eval_fast_builtin(
    vm: &Vm<'_>,
    builtin_u8: usize,
    argc: usize,
    arg_ptrs: *const &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    if argc == 0 || argc > 5 {
        return 0;
    }
    let args = unsafe { std::slice::from_raw_parts(arg_ptrs, argc) };
    eval_borrowed_builtin(vm, builtin_u8, args, out)
}

// The VM, builtin ID and output occupy three argument registers. The
// remaining registers carry borrowed inputs with no outgoing pointer array.
macro_rules! register_builtin {
    ($bridge:ident, $($arg:ident),+) => {
        pub(super) extern "C" fn $bridge(
            vm: &Vm<'_>,
            builtin: usize,
            out: &mut std::mem::MaybeUninit<Zval>,
            $($arg: &Zval),+
        ) -> usize {
            eval_borrowed_builtin(vm, builtin, &[$($arg),+], out)
        }
    };
}

register_builtin!(jit_builtin_one, first);
register_builtin!(jit_builtin_two, first, second);
register_builtin!(jit_builtin_three, first, second, third);

#[inline(always)]
fn eval_borrowed_builtin(
    vm: &Vm<'_>,
    builtin_u8: usize,
    args: &[&Zval],
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let Some(builtin) = crate::func::FastBuiltin::from_u8(builtin_u8 as u8) else {
        return 0;
    };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    if args.iter().any(|v| matches!(v, Zval::Undef | Zval::Ref(_))) {
        return 0;
    }
    let Some(val) = vm.eval_fast_fused_builtin(builtin, args) else {
        return 0;
    };
    if !matches!(
        val,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ) && vm.safepoint.get() & crate::safepoint::OVERFLOW != 0
    {
        drop(val);
        return 0;
    }
    out.write(val);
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

/// Share the VM's single-borrow string and integer read, including
/// numeric string conversion and dereferencing on a hit. Return
/// 0 for an unsupported key, 1 for a hit and 2 for the missing branch.
#[inline(always)]
fn copy_dimension<const ISSET: bool>(
    array: &ZArray,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    match array.read_dimension(key) {
        None => 0,
        Some(None) => 2,
        Some(Some(value)) if ISSET && value.is_null() => 2,
        Some(Some(value)) => {
            out.write(value);
            1
        }
    }
}

/// Read a dimension without observable side effects. List reads require an array.
/// A miss leaves the operands and output untouched for the interpreter.
pub(crate) extern "C" fn jit_fetch_dim_r(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    flags: usize,
) -> usize {
    if let Zval::Arr(array) = container
        && !key.is_ref()
    {
        return match copy_dimension::<false>(array, key, out) {
            2 if flags & 1 != 0 => {
                out.write(Zval::Null);
                1
            }
            2 => 0,
            status => status,
        };
    }
    fetch_other_dimension(container, key, out, flags)
}

/// References, string offsets and scalar reads need the VM's query rules.
#[inline(never)]
fn fetch_other_dimension(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
    flags: usize,
) -> usize {
    if flags & 2 != 0 && !matches!(container, Zval::Arr(_)) {
        return 0;
    }
    let kind = if flags & 1 == 0 {
        crate::vm::execute::DimensionRead::Read
    } else {
        crate::vm::execute::DimensionRead::Silent
    };
    // A silent offset on a non-string scalar is absent. An undefined key
    // can still invoke an error handler that replaces the container.
    if flags == 1
        && matches!(
            container,
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        )
        && matches!(key, Zval::Long(_) | Zval::Str(_))
    {
        out.write(Zval::Null);
        return 1;
    }
    let Some(value) = kind.query(container, key) else {
        return 0;
    };
    out.write(value);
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
pub(crate) extern "C" fn jit_guarded_dim<const ISSET: bool>(
    container: &Zval,
    key: &Zval,
    out: &mut std::mem::MaybeUninit<Zval>,
) -> usize {
    let Zval::Arr(array) = container else {
        return 0;
    };
    copy_dimension::<ISSET>(array, key, out)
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

/// The compiled dimension site fixes the property name and lexical scope.
#[derive(Default)]
pub(crate) struct ObjDimPic {
    entries: [Option<(ClassId, u32)>; PROPERTY_READ_LINES],
}

#[inline(always)]
fn resolve_obj_dim_slot(
    o: &ZObject,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    pic: &mut ObjDimPic,
) -> Option<usize> {
    if o.ce.has_internal_property_handlers
        || o.flags.get()
            & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN)
            != 0
    {
        return None;
    }
    let entry = &mut pic.entries[o.ce.id as usize % PROPERTY_READ_LINES];
    let slot = if let Some((id, slot)) = *entry
        && id == o.ce.id
    {
        slot as usize
    } else {
        let name = unsafe { &*name_ptr };
        let scope = scope_plus_1.checked_sub(1).map(|id| id as ClassId);
        let info = o.ce.props.get(name)?;
        if info.is_static()
            || info.is_readonly()
            || info.has_hooks()
            || info.is_virtual()
            || info.flags & (crate::func::acc::PRIVATE_SET | crate::func::acc::PROTECTED_SET) != 0
        {
            return None;
        }
        let accessible = info.visibility() == crate::func::acc::PUBLIC
            || scope == Some(info.ce)
            || (info.visibility() == crate::func::acc::PROTECTED
                && scope.is_some_and(|s| {
                    let sc = crate::class::class_by_id(s);
                    let decl = crate::class::class_by_id(info.ce);
                    sc.is_subclass_of_name(&decl.lcname) || decl.is_subclass_of_name(&sc.lcname)
                }));
        if !accessible {
            return None;
        }
        if let Some(ty) = &info.ty
            && ty.mask & crate::types::mask::ARRAY == 0
        {
            return None;
        }
        *entry = Some((o.ce.id, info.slot));
        info.slot as usize
    };
    if slot < 8 {
        if (o.slot_flags_inline.get() >> (slot * 4)) & 0xF != 0 {
            return None;
        }
    } else if o.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
        return None;
    }
    Some(slot)
}

/// Fast `$obj->prop[$k] = $v` / `$obj->prop[] = $v` with cached declared slots.
/// `tagged_pic` packs `move_rhs` in bit 63 and `*mut ObjDimPic` in bits `0..63`.
/// Returns `1` = ok, `0` = miss (run slow path), `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_assign_obj_dim_pic(
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    tagged_pic: usize,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let move_rhs = tagged_pic >> 63;
    let pic = unsafe { &mut *((tagged_pic & !(1usize << 63)) as *mut ObjDimPic) };
    let Some(slot) = resolve_obj_dim_slot(o, name_ptr, scope_plus_1, pic) else {
        return 0;
    };
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    let container = &mut props[slot] as *mut Zval;
    unsafe { jit_assign_dim(container, key_or_null, rhs_slot, move_rhs) }
}

/// Fast `unset($obj->prop[$k])` with cached declared slots.
/// Returns `1` = ok, `0` = miss (run slow path), `2` = mutated + overflow pending.
pub(crate) unsafe extern "C" fn jit_unset_obj_dim_pic(
    obj_slot: *const Zval,
    name_ptr: *const ZStr,
    scope_plus_1: usize,
    key: *const Zval,
    pic_ptr: *mut ObjDimPic,
) -> usize {
    let Zval::Obj(o) = (unsafe { &*obj_slot }) else {
        return 0;
    };
    let pic = unsafe { &mut *pic_ptr };
    let Some(slot) = resolve_obj_dim_slot(o, name_ptr, scope_plus_1, pic) else {
        return 0;
    };
    let Ok(mut props) = o.props.try_borrow_mut() else {
        return 0;
    };
    let container = &mut props[slot] as *mut Zval;
    unsafe { jit_unset_dim(container, key) }
}

/// Record a pending memory overflow at `op_ip` so `delayed_oom` captures the
/// exact PHP source line before returning to `Vm::execute`.
pub(crate) unsafe extern "C" fn jit_note_overflow_at(vm: *mut Vm<'_>, fi: usize, op_ip: usize) {
    let vm = unsafe { &mut *vm };
    if fi < vm.frames.len() {
        vm.frames[fi].ip = (op_ip + 1) as u32;
    }
    if vm.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
        vm.memory_overflow();
        vm.report_oom_now();
    }
}

/// Replacing a one-element list of scalars cannot trigger a PHP destructor,
/// even if the bucket owns its last handle. Keep the check local to writes
/// that retire the displaced value after releasing the table borrow.
#[inline(always)]
fn can_replace_dimension(value: &Zval) -> bool {
    crate::vm::execute::can_release_slot(value)
        || matches!(value, Zval::Arr(a) if scalar_singleton(a))
}

// Keep the final-owner probe out of both keyed write paths.
#[inline(never)]
fn scalar_singleton(array: &ZArray) -> bool {
    array.is_packed()
        && array.used() == 1
        && array.query_int(0, crate::vm::execute::slot_is_safe_overwrite) == Some(true)
}

/// A by-reference builtin can leave an ordinary array property wrapped.
/// A value read copies the array handle, never the reference itself.
pub(crate) extern "C" fn jit_read_array_reference(slot: &Zval, dst: &mut Zval) -> usize {
    let Zval::Ref(r) = slot else { return 0 };
    let Ok(value) = r.0.val.try_borrow() else {
        return 0;
    };
    let Zval::Arr(array) = &*value else { return 0 };
    *dst = Zval::Arr(array.clone());
    1
}

/// Assign a dimension of an array or an array held by a reference.
/// Return 0 before mutation on a miss, 1 on success or 2 for pending overflow.
pub(crate) unsafe extern "C" fn jit_assign_dim(
    container: *mut Zval,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    move_rhs: usize,
) -> usize {
    if std::ptr::eq(container, rhs_slot) || std::ptr::eq(container, key_or_null) {
        return 0;
    }
    with_array_mut(unsafe { &mut *container }, |owner| {
        // The emitter keeps the key and RHS live until a successful write.
        unsafe { assign_array_dim(owner, key_or_null, rhs_slot, move_rhs) }
    })
    .unwrap_or(0)
}

unsafe fn assign_array_dim(
    owner: &mut ArrayHandle,
    key_or_null: *const Zval,
    rhs_slot: *mut Zval,
    move_rhs: usize,
) -> usize {
    if matches!(
        unsafe { &*rhs_slot },
        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
    ) {
        return 0;
    }
    // The emitter may reuse a CV for the key and value, but a moved TMP
    // must stay distinct from the borrowed key until insertion completes.
    if move_rhs != 0 && std::ptr::eq(rhs_slot, key_or_null) {
        return 0;
    }
    let key = unsafe { key_or_null.as_ref() };
    let produce = move || {
        if move_rhs != 0 {
            unsafe { std::mem::take(&mut *rhs_slot) }
        } else {
            unsafe { (&*rhs_slot).clone() }
        }
    };
    let ok = if let Some(array) = ArrayHandle::get_mut(owner) {
        match key {
            None => {
                // A reserved packed append has no displaced owner. The
                // producer runs only after the next index and capacity fit.
                array.push_reserved(produce) || {
                    let next = array.next_index();
                    next != i64::MAX && array.try_set_int_releasable(next, produce, |_| false)
                }
            }
            Some(Zval::Long(i)) => array.try_set_int_releasable(*i, produce, can_replace_dimension),
            Some(Zval::Str(s)) => match crate::array::numeric_key(s) {
                Some(i) => array.try_set_int_releasable(i, produce, can_replace_dimension),
                None => array.try_set_zstr_releasable(s, produce, can_replace_dimension),
            },
            _ => return 0,
        }
    } else {
        assign_shared_dim(owner, key, produce)
    };
    if !ok {
        return 0;
    }
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Keep the separating copy off the unique writer's stack. An append can
/// reserve its new hash bucket during the copy just like a keyed insertion,
/// but must never displace a live bucket or consume its RHS on a miss.
#[inline(never)]
fn assign_shared_dim(
    owner: &mut ArrayHandle,
    key: Option<&Zval>,
    produce: impl FnOnce() -> Zval,
) -> bool {
    let append = key.is_none();
    let key = match key {
        None => {
            let next = owner.next_index();
            if next == i64::MAX {
                return false;
            }
            Key::Int(next)
        }
        Some(Zval::Long(i)) => Key::Int(*i),
        Some(Zval::Str(s)) => Key::from_zstr(s),
        _ => return false,
    };
    owner.try_set_shared_releasable(key, produce, |old| !append && can_replace_dimension(old))
}

/// Decoded destinations for an immediately following by-value fetch.
/// Keep the actual cursor in FrameCold across all calls and side exits.
pub(super) struct FirstFetch {
    iter: u32,
    dst: u32,
    key: u32,
    temporary: bool,
}

impl FirstFetch {
    pub(super) fn new(fetch: &Op) -> Option<Self> {
        let (Operand::Tmp(iter), Operand::Cv(dst) | Operand::Tmp(dst)) = (fetch.op1, fetch.op2)
        else {
            return None;
        };
        let key = match fetch.result {
            Operand::Unused => u32::MAX,
            Operand::Tmp(k) if k != iter && k != dst => k,
            _ => return None,
        };
        (iter != dst).then_some(Self {
            iter,
            dst,
            key,
            temporary: matches!(fetch.op2, Operand::Tmp(_)),
        })
    }

    #[inline]
    fn fetch(&self, vm: &mut Vm<'_>, fi: usize) -> bool {
        let hit =
            fetch_framed::<true, false>(vm, fi, self.iter, self.dst, self.key, self.temporary) == 0;
        #[cfg(test)]
        if hit {
            super::TEST_FIRST_FETCHES.set(super::TEST_FIRST_FETCHES.get() + 1);
        }
        hit
    }
}

/// Fast `FeFetchR` on by-value arrays and native SPL array iterators.
/// Returns: `0` = fetched next item (continue at `ip + 1`), `1` = exhausted (jump to `op.jmp`),
/// `2` = miss (run slow path), `3` = fetched, but keep the next leaf's
/// ordinary guard. Check only after assignment and any SPL callback.
pub(crate) extern "C" fn jit_fe_fetch_r<const CHECK_LEAF: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    dst: u32,
    key_tmp: u32, // `u32::MAX` if key unused
    dst_is_tmp: usize,
) -> usize {
    let result = fetch_framed::<false, false>(vm, fi, iter_tmp, dst, key_tmp, dst_is_tmp != 0);
    if CHECK_LEAF && result == 0 && !leaf_context_available(vm) {
        return 3;
    }
    result
}

/// FE_FETCH_R followed by a key assignment into a distinct CV. The
/// temporary stays Undef throughout. Validate both destinations before
/// advancing and exclude callback-backed cursors from this fused step.
pub(super) extern "C" fn jit_fe_fetch_pair<const CHECK_LEAF: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter: u32,
    dst: u32,
    key_tmp: u32,
    key_cv: u32,
) -> usize {
    if !vm.frames[fi].slots[key_tmp as usize].is_undef() {
        return 2;
    }
    let result = fetch_framed::<false, true>(vm, fi, iter, dst, key_cv, false);
    #[cfg(test)]
    if result == 0 {
        super::TEST_PAIR_FETCHES.set(super::TEST_PAIR_FETCHES.get() + 1);
    }
    if CHECK_LEAF && result == 0 && !leaf_context_available(vm) {
        return 3;
    }
    result
}

/// Destructuring a fetched row into locals. Each column records the integer
/// key, the intermediate FETCH_LIST_R temporary and the assignment target.
pub(super) struct FetchList {
    pub(super) fetch: FirstFetch,
    pub(super) columns: Box<[(u32, u32, u32)]>,
}

impl FetchList {
    pub(super) const LIMIT: usize = 8;
}

/// Commit FETCH exactly once. On a projection miss return 0 to continue at
/// the first list read, with the original row and key still in their slots.
/// Return 3 when the list assignments are complete. FREE still owns the row.
pub(super) extern "C" fn jit_fe_fetch_list(vm: &mut Vm<'_>, fi: usize, plan: &FetchList) -> usize {
    let f = &plan.fetch;
    let result = fetch_framed::<false, false>(vm, fi, f.iter, f.dst, f.key, true);
    if result != 0
        || vm.jit_has_pending_events()
        || vm.timer.armed()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
    {
        return result;
    }
    let slots = &mut vm.frames[fi].slots;
    // Keep the maximum-width staging array off the pair path.
    let [a, b] = &*plan.columns else {
        return fetch_list_columns(slots, plan);
    };
    let Zval::Arr(row) = &slots[f.dst as usize] else {
        return 0;
    };
    let Some(left) = read_list_column(slots, row, *a) else {
        return 0;
    };
    let Some(right) = read_list_column(slots, row, *b) else {
        return 0;
    };
    overwrite_scalar_slot(&mut slots[a.2 as usize], left);
    overwrite_scalar_slot(&mut slots[b.2 as usize], right);
    3
}

// A later miss must leave earlier destinations untouched. Only stage
// values whose speculative release cannot enqueue a root or run PHP.
#[inline]
fn read_list_column(
    slots: &[Zval],
    row: &ZArray,
    (index, tmp, dst): (u32, u32, u32),
) -> Option<Zval> {
    use crate::vm::execute::slot_is_safe_overwrite;
    if !slots[tmp as usize].is_undef() || !slot_is_safe_overwrite(&slots[dst as usize]) {
        return None;
    }
    row.query_int(i64::from(index), |v| {
        (!v.is_undef() && slot_is_safe_overwrite(v)).then(|| v.clone())
    })?
}

#[inline(never)]
fn fetch_list_columns(slots: &mut [Zval], plan: &FetchList) -> usize {
    let Zval::Arr(row) = &slots[plan.fetch.dst as usize] else {
        return 0;
    };
    let mut values = [const { Zval::Undef }; FetchList::LIMIT];
    for (column, value) in plan.columns.iter().zip(&mut values) {
        let Some(copy) = read_list_column(slots, row, *column) else {
            return 0;
        };
        *value = copy;
    }
    for (&(_, _, dst), value) in plan.columns.iter().zip(values) {
        overwrite_scalar_slot(&mut slots[dst as usize], value);
    }
    3
}

/// A fused first step must not run PHP or commit an exhausted SPL cursor.
/// The ordinary FETCH entry remains available on every miss.
#[inline(always)]
fn fetch_framed<const INITIAL: bool, const BIND_KEY: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
    dst: u32,
    key_slot: u32,
    dst_is_tmp: bool,
) -> usize {
    let frame = &mut vm.frames[fi];
    // Keep the validated destinations through a callback-free step. The
    // reentrant SPL path resolves them again after running user code.
    let keyed = BIND_KEY || key_slot != u32::MAX;
    let (value_dst, key_dst) = if keyed {
        let Ok([value, key]) = frame
            .slots
            .get_disjoint_mut([dst as usize, key_slot as usize])
        else {
            return 2;
        };
        if !crate::vm::execute::slot_is_safe_overwrite(key) {
            return 2;
        }
        (value, Some(key))
    } else {
        (&mut frame.slots[dst as usize], None)
    };
    if !crate::vm::execute::can_release_slot(value_dst) {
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
            let Some((next, key, value)) = arr.next_valid_entry(*pos, keyed) else {
                return 1;
            };
            *pos = next;
            // A fresh foreach destination has no owner to retire. Keep
            // the CV dereference and the value-before-key assignment.
            if INITIAL && value_dst.is_undef() {
                let value = if dst_is_tmp { value } else { value.unref() };
                std::mem::forget(std::mem::replace(value_dst, value));
                if let Some(dst) = key_dst {
                    overwrite_scalar_slot(dst, key);
                }
            } else {
                commit_fetch(value_dst, key_dst, key, value, dst_is_tmp);
            }
        }
        crate::vm::iter::FeIter::SplArr {
            obj,
            by_ref: false,
            first,
            ..
        } => {
            if INITIAL {
                return fetch_initial_spl(obj, first, value_dst, key_dst, dst_is_tmp);
            }
            // Consume both option layers together. A successful step moves
            // both owners into the frame without leaving an empty pair to drop.
            match crate::builtins::spl_array::try_fetch_array(obj, first, keyed) {
                Some(Some((key, value))) => {
                    commit_fetch(value_dst, key_dst, key, value, dst_is_tmp);
                }
                Some(None) => return 1,
                None => {
                    // Reentrant iteration resolves the destinations again
                    // after callbacks and cannot fuse a key assignment.
                    if BIND_KEY || dst_is_tmp {
                        return 2;
                    }
                    let obj = obj.clone();
                    let advance = !std::mem::replace(first, false);
                    return fetch_spl_slow(vm, fi, obj, advance, dst, key_slot);
                }
            }
        }
        _ => return 2,
    }
    0
}

/// The fused first fetch cannot enter PHP. On exhaustion leave the SPL
/// cursor at its first step for the ordinary FETCH to observe.
#[inline(never)]
fn fetch_initial_spl(
    obj: &ZObj,
    first: &mut bool,
    value_dst: &mut Zval,
    key_dst: Option<&mut Zval>,
    dst_is_tmp: bool,
) -> usize {
    if !*first {
        return 2;
    }
    match crate::builtins::spl_array::try_fetch_array(obj, first, key_dst.is_some()) {
        Some(Some((key, value))) => {
            commit_fetch(value_dst, key_dst, key, value, dst_is_tmp);
            0
        }
        Some(None) => {
            *first = true;
            1
        }
        None => 2,
    }
}

/// Consume each cursor's success payload in its own arm. Moving the two
/// owners directly into the frame avoids dropping a nested SPL result with
/// the displaced key and an empty value still inside it.
#[inline(always)]
fn commit_fetch(
    value_dst: &mut Zval,
    key_dst: Option<&mut Zval>,
    key: Zval,
    value: Zval,
    dst_is_tmp: bool,
) {
    match (value_dst, value) {
        // Object collections repeatedly replace just the handle. No
        // dereference or second dispatch on the displaced tag is needed.
        (Zval::Obj(dst), Zval::Obj(next)) => std::mem::replace(dst, next).drop_borrow(),
        (dst, next) => {
            let next = if dst_is_tmp { next } else { next.unref() };
            release_guarded_slot(std::mem::replace(dst, next));
        }
    }
    if let Some(dst) = key_dst {
        overwrite_scalar_slot(dst, key);
    }
}

/// The destination guard admits only scalars and strings. Only a string
/// can own storage, even when a projection writes the same local twice.
#[inline(always)]
pub(super) fn overwrite_scalar_slot(dst: &mut Zval, value: Zval) {
    debug_assert!(crate::vm::execute::slot_is_safe_overwrite(dst));
    match std::mem::replace(dst, value) {
        Zval::Str(text) => drop(text),
        scalar => std::mem::forget(scalar),
    }
}

/// The caller checked can_release_slot and has not run PHP since then.
/// A buffered object cannot add a root and still has another owner.
#[inline(always)]
pub(super) fn release_guarded_slot(old: Zval) {
    debug_assert!(crate::vm::execute::can_release_slot(&old));
    match old {
        Zval::Obj(obj) => obj.drop_borrow(),
        Zval::Arr(array) => drop(array),
        Zval::Str(text) => drop(text),
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {}
        other => drop(other),
    }
}

#[cold]
fn fetch_spl_slow(
    vm: &mut Vm<'_>,
    fi: usize,
    obj: ZObj,
    advance: bool,
    dst: u32,
    key_slot: u32,
) -> usize {
    if advance {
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
    frame.slots[dst as usize] = value.unref();
    if key_slot != u32::MAX {
        frame.slots[key_slot as usize] = key.to_zval();
    }
    0
}

/// Reset a framed array iterator. Return 0 to fetch normally, 1 on
/// exhaustion, 2 to replay RESET, 3 after also committing FETCH, or 4
/// when an empty array has no matching iterator or temporary to free.
pub(super) unsafe extern "C" fn jit_fe_reset_r_framed<const MATCHING_FREE: bool>(
    vm: *mut Vm<'_>,
    fi: usize,
    src_slot: *mut Zval,
    is_tmp: usize,
    iter_tmp: u32,
    first: Option<&FirstFetch>,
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
        if MATCHING_FREE {
            let vm = unsafe { &*vm };
            let frame = &vm.frames[fi];
            if frame.slots[iter_tmp as usize].is_undef()
                && !frame.iters().iter().any(|(id, _)| *id == iter_tmp)
            {
                return 4;
            }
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
    if let Some(first) = first
        && !vm.jit_has_pending_events()
        && !vm.timer.armed()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && first.fetch(vm, fi)
    {
        return 3;
    }
    0
}

/// Release the top array iterator or a shared, already rooted object.
/// Final object releases can run PHP and need the ordinary opcode boundary.
pub(crate) unsafe extern "C" fn jit_fe_free_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    iter_tmp: u32,
) -> usize {
    use crate::vm::iter::FeIter;

    let vm = unsafe { &mut *vm };
    let frame = &mut vm.frames[fi];
    let iters = frame.iters();
    match iters.last() {
        Some((id, it)) if *id == iter_tmp => match it {
            FeIter::Arr { .. } => {}
            FeIter::SplArr {
                obj, by_ref: false, ..
            }
            | FeIter::Gen { obj, .. }
                if obj.gc_idx.get() != 0
                    && obj.refcount() > 1
                    && frame.slots[iter_tmp as usize].is_undef() => {}
            _ => return 0,
        },
        // Empty arrays jump to FE_FREE without installing an iterator.
        _ => {
            return usize::from(
                frame.slots[iter_tmp as usize].is_undef()
                    && !iters.iter().any(|(id, _)| *id == iter_tmp),
            );
        }
    }
    let popped = frame.cold.as_deref_mut().and_then(|c| c.iters.pop());
    frame.slots[iter_tmp as usize] = Zval::Undef;
    drop(popped);
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    1
}

/// Bind consecutive lexical captures under a single closure borrow. Validate
/// the entire run before cloning so a missing capture can replay the first
/// BIND_STATIC without undoing any refcounts or publishing a GC root.
///
/// # Safety
/// The emitter supplies a distinct range of scalar local slots, and the
/// active closure is pinned by its caller for the duration of the call.
pub(super) unsafe extern "C" fn jit_bind_captures<const FRAMELESS: bool>(
    vm: &Vm<'_>,
    fi: usize,
    dst: *mut Zval,
    start: usize,
    count: usize,
    references: u64,
) -> usize {
    if vm.jit_has_pending_events()
        || vm.timer.armed()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
    {
        return 0;
    }
    let obj = if FRAMELESS {
        let Some(obj) = (unsafe { (vm.active_closure_obj as *const ZObject).as_ref() }) else {
            return 0;
        };
        obj
    } else {
        let Some(obj) = vm.frames[fi].closure.as_ref() else {
            return 0;
        };
        obj
    };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(data) = &*extra else {
        return 0;
    };
    let Ok(statics) = data.statics.try_borrow() else {
        return 0;
    };
    let Some(values) = statics.get(start..start + count) else {
        return 0;
    };
    if values
        .iter()
        .enumerate()
        .any(|(i, value)| value.is_undef() || (references & (1 << i) != 0 && !value.is_ref()))
    {
        return 0;
    }
    let slots = unsafe { std::slice::from_raw_parts_mut(dst, count) };
    for (slot, value) in slots.iter_mut().zip(values) {
        *slot = value.clone();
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

/// Compact plan for a simple property-initializing constructor (`__construct`)
/// that assigns `arity` scalar/string parameters directly into known object slots.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct InitPropsPlan {
    pub(crate) ce_ptr: usize,
    pub(crate) arity: u8,
    pub(crate) slots: [u8; 8],
    /// `0` = any non-ref scalar/str, `1` = Long, `2` = Bool, `3` = Double, `4` = Str.
    pub(crate) kinds: [u8; 8],
}

#[inline(always)]
fn initializer_accepts(arg: &Zval, expected: u8) -> bool {
    let kind = match arg {
        Zval::Null => 0,
        Zval::Long(_) => 1,
        Zval::Bool(_) => 2,
        Zval::Double(_) => 3,
        Zval::Str(_) => 4,
        _ => return false,
    };
    expected == 0 || expected == kind
}

/// The planner admits only scalars and strings. Keep the default-slot
/// copy for reevaluated defaults, which can acquire a new owner.
#[inline(always)]
fn initialized_props(
    class: &crate::class::ClassEntry,
    plan: &InitPropsPlan,
    args: &[&Zval],
) -> Option<crate::object::ObjectProps> {
    use crate::kernel::vec::clone_default_slot;
    use crate::object::ObjectProps;

    let count = class.slots.len();
    debug_assert!((1..=16).contains(&count) && (1..=count.min(8)).contains(&args.len()));
    if count <= 2 {
        if !initializer_accepts(args[0], plan.kinds[0]) {
            return None;
        }
        if count == 1 {
            return Some(ObjectProps::from_one(clone_default_slot(args[0])));
        }
        // The last argument always supplies one property. The other
        // keeps its default for a single write or a repeated destination.
        if args.len() == 2 && !initializer_accepts(args[1], plan.kinds[1]) {
            return None;
        }
        let last = args.len() - 1;
        let dst = plan.slots[last] as usize;
        let other = if plan.slots[0] as usize != dst {
            clone_default_slot(args[0])
        } else {
            clone_default_slot(&class.defaults.try_borrow().ok()?[1 - dst])
        };
        let value = clone_default_slot(args[last]);
        return Some(if dst == 0 {
            ObjectProps::from_two(value, other)
        } else {
            ObjectProps::from_two(other, value)
        });
    }

    // Preserve constant extents through validation and allocation for
    // short tables. Only the live prefix of the plan describes writes.
    if args.len() == count {
        match count {
            3 if plan.slots[..3] == [0, 1, 2] => return ordered_props(plan, &args[..3]),
            4 if plan.slots[..4] == [0, 1, 2, 3] => return ordered_props(plan, &args[..4]),
            5..=8 if plan.slots[..count] == [0, 1, 2, 3, 4, 5, 6, 7][..count] => {
                return ordered_props(plan, args);
            }
            _ => {}
        }
    }
    mapped_props(class, plan, args)
}

/// Validate every assignment before allocating. The default copy helper
/// handles scalars and strings inline without marking reference sources.
#[inline(always)]
fn ordered_props(plan: &InitPropsPlan, args: &[&Zval]) -> Option<crate::object::ObjectProps> {
    if !args
        .iter()
        .enumerate()
        .all(|(i, arg)| initializer_accepts(arg, plan.kinds[i]))
    {
        return None;
    }
    Some(crate::object::ObjectProps::Heap(
        crate::owned_vec::OwnedVec::from_exact_iter(
            args.iter()
                .copied()
                .map(crate::kernel::vec::clone_default_slot),
        ),
    ))
}

#[inline(never)]
fn mapped_props(
    class: &crate::class::ClassEntry,
    plan: &InitPropsPlan,
    args: &[&Zval],
) -> Option<crate::object::ObjectProps> {
    use crate::class::DefaultKind;
    use crate::kernel::vec::clone_default_slot;
    use crate::object::ObjectProps;
    use crate::owned_vec::OwnedVec;

    let count = class.slots.len();
    // Check even overwritten arguments, but retain only the last writer.
    // A byte per slot covers the entire plan without packing indices.
    const DEFAULT: u8 = u8::MAX;
    let mut sources = [DEFAULT; 16];
    for (i, &arg) in args.iter().enumerate() {
        if !initializer_accepts(arg, plan.kinds[i]) {
            return None;
        }
        sources[plan.slots[i] as usize] = i as u8;
    }
    // A complete permutation needs no borrow, even for general defaults.
    let sources = &sources[..count];
    if args.len() == count && !sources.contains(&DEFAULT) {
        return Some(ObjectProps::Heap(OwnedVec::from_exact_iter(
            sources
                .iter()
                .map(|&i| clone_default_slot(args[i as usize])),
        )));
    }
    let kind = if class.defaults_ready.get() {
        class.default_kind
    } else {
        DefaultKind::General
    };
    let defaults = if matches!(kind, DefaultKind::General | DefaultKind::Scalar) {
        Some(class.defaults.try_borrow().ok()?)
    } else {
        None
    };
    let values = OwnedVec::from_exact_iter(sources.iter().enumerate().map(|(slot, &source)| {
        if source != DEFAULT {
            clone_default_slot(args[source as usize])
        } else if let Some(values) = &defaults {
            clone_default_slot(&values[slot])
        } else if kind == DefaultKind::Null {
            Zval::Null
        } else {
            Zval::Undef
        }
    }));
    Some(ObjectProps::Heap(values))
}

/// Build the final property table directly for a proven positional initializer.
/// A miss (0) leaves the destination and all inputs untouched. A hit (1)
/// commits the object. If GC scheduled work (2), resume after DO_FCALL.
///
/// # Safety
/// The caller passes a live request class verified by `initializer_plan`,
/// `arity` aligned shared argument pointers, and a separate scalar result slot.
pub(crate) unsafe extern "C" fn jit_new_initialized_obj(
    vm: *const Vm<'_>,
    plan_ptr: *const InitPropsPlan,
    argv: *const &Zval,
    out: *mut Zval,
) -> usize {
    let vm = unsafe { &*vm };
    if !vm.can_inline_initializer() {
        return 0;
    }
    let plan = unsafe { &*plan_ptr };
    let argc = plan.arity as usize;
    let args = unsafe { std::slice::from_raw_parts(argv, argc) };
    let ptr = plan.ce_ptr as *const crate::class::ClassEntry;
    let class = unsafe { &*ptr };
    let _infallible = crate::mem::infallible();
    let Some(props) = initialized_props(class, plan, args) else {
        return 0;
    };
    // Acquire the object's class owner only after the last fallible guard.
    let ce = unsafe {
        std::rc::Rc::increment_strong_count(ptr);
        std::rc::Rc::from_raw(ptr)
    };
    // Register the handle and buffer the GC root under one store lookup.
    // On allocation overflow, skip rooting and bail back to the interpreter.
    let obj = ZObj::new_owned_with_root(ce, props, crate::object::Extra::None);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 0;
    }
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
    dst_is_tmp: usize,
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
    *dst = if dst_is_tmp != 0 {
        value
    } else {
        value.unref()
    };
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

/// Resolve both properties under the caller's scope before committing a
/// nested write. No callbacks or final releases may run with borrowed slots.
pub(crate) extern "C" fn jit_assign_nested_obj_prop(
    vm: &mut Vm<'_>,
    base: &ZObject,
    first: &Zval,
    second: &Zval,
    value: &Zval,
    scope_plus_1: usize,
) -> usize {
    use crate::vm::objects::PropLookup;
    const BLOCKED: u32 =
        oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;
    let (Zval::Str(first), Zval::Str(second)) = (first, second) else {
        return 0;
    };
    if base.ce.has_internal_property_handlers
        || base.flags.get() & BLOCKED != 0
        || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
    {
        return 0;
    }
    let scope = scope_plus_1
        .checked_sub(1)
        .map(|id| crate::class::class_by_id(id as ClassId));
    let PropLookup::Slot(index, info) = vm.prop_lookup_inner(&base.ce, first, scope.as_ref(), true)
    else {
        return 0;
    };
    if info.is_virtual() || base.slot_flag(index) != 0 {
        return 0;
    }
    let Ok(props) = base.props.try_borrow() else {
        return 0;
    };
    let Some(Zval::Obj(inner)) = props.get(index) else {
        return 0;
    };
    if inner.ce.has_internal_property_handlers || inner.flags() & BLOCKED != 0 {
        return 0;
    }
    let PropLookup::Slot(target, info) =
        vm.prop_lookup_inner(&inner.ce, second, scope.as_ref(), true)
    else {
        return 0;
    };
    if info.is_virtual()
        || info.is_readonly()
        || !Vm::has_set_access(&info, scope.as_ref())
        || inner.slot_flag(target) != 0
        || info
            .ty
            .as_ref()
            .is_some_and(|ty| !crate::vm::calls::accepts_plain_value_cached(ty, value, None))
    {
        return 0;
    }
    // A self-link conflicts with the outer borrow. The VM also handles
    // reference targets and displaced values that could invoke destructors.
    let Ok(mut slots) = inner.props.try_borrow_mut() else {
        return 0;
    };
    let Some(slot) = slots.get_mut(target) else {
        return 0;
    };
    if !crate::vm::execute::can_release_slot(slot) {
        return 0;
    }
    *slot = value.clone();
    1
}

// Locals and properties can remain wrapped after a by-reference send.
// Mutate only an existing array, preserving aliases and type sources.
// Return owned results so a self-reference is read after the borrow ends.
fn with_array_mut<T>(value: &mut Zval, op: impl FnOnce(&mut ArrayHandle) -> T) -> Option<T> {
    let mut inner;
    let value = if let Zval::Ref(r) = value {
        inner = r.0.val.try_borrow_mut().ok()?;
        &mut *inner
    } else {
        value
    };
    let Zval::Arr(owner) = value else {
        return None;
    };
    Some(op(owner))
}

/// Both operations return zero before mutation on a miss. Once the pointer
/// or array has changed, resume after the call even on pending overflow.
pub(crate) unsafe extern "C" fn jit_end_this_prop(
    container: *mut Zval,
    out_slot: *mut Zval,
) -> usize {
    let Some(val) = with_array_mut(unsafe { &mut *container }, |owner| {
        crate::builtins::array::pointer_element(ArrayHandle::make_mut(owner), b'e')
    }) else {
        return 0;
    };
    unsafe { *out_slot = val.unref() };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

pub(crate) unsafe extern "C" fn jit_array_pop_this_prop(
    container: *mut Zval,
    out_slot: *mut Zval,
) -> usize {
    let Some(val) = with_array_mut(unsafe { &mut *container }, |owner| {
        if owner.is_empty() {
            return Zval::Null;
        }
        crate::builtins::array::pop_element(ArrayHandle::make_mut(owner))
    }) else {
        return 0;
    };
    unsafe { *out_slot = val.unref() };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

pub(crate) unsafe extern "C" fn jit_unset_dim(container: *mut Zval, key: *const Zval) -> usize {
    let Zval::Arr(owner) = (unsafe { &mut *container }) else {
        return 0;
    };
    let index = match unsafe { &*key } {
        Zval::Long(i) => *i,
        Zval::Str(s) => match crate::array::numeric_key(s) {
            Some(i) => i,
            None => {
                if !owner.try_remove_zstr_releasable(s, crate::vm::execute::can_release_slot) {
                    return 0;
                }
                return 1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW));
            }
        },
        _ => return 0,
    };
    if let Some(arr) = ArrayHandle::get_mut(owner) {
        if !arr.try_remove_int_releasable(index, crate::vm::execute::can_release_slot) {
            return 0;
        }
    } else if index != 0 || !owner.try_unset_shared_singleton() {
        let k = Key::Int(index);
        match owner.query(&k, crate::vm::execute::can_release_slot) {
            Some(false) => return 0,
            None => return 1,
            Some(true) => {}
        }
        ArrayHandle::make_mut(owner).remove(&k);
    }
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        return 2;
    }
    1
}

/// Fill fresh buckets directly from a verified literal prefix. All fallible
/// reads precede the first move so an undefined CV can still warn at its own
/// opcode with the preceding elements already visible to the VM.
///
/// # Safety
/// The caller supplies the active frame's slots and its immutable op array.
/// array_prefix proved that keys are absent or distinct nonnumeric strings,
/// each temporary moves once, and the guarded destination is separate.
pub(super) unsafe extern "C" fn jit_array_prefix<const KEYED: bool>(
    slots: *mut Zval,
    oa: &OpArray,
    start: usize,
    end: usize,
) -> usize {
    let slots = unsafe { std::slice::from_raw_parts_mut(slots, oa.num_slots as usize) };
    build_array_prefix::<KEYED>(slots, oa, start, end)
}

#[inline(always)]
fn build_array_prefix<const KEYED: bool>(
    slots: &mut [Zval],
    oa: &OpArray,
    start: usize,
    end: usize,
) -> usize {
    let ops = &oa.ops[start..end];
    if !crate::mem::has_reference_headroom()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        || ops.iter().any(|op| {
            matches!(op.op1, Operand::Cv(i) | Operand::Tmp(i)
            if matches!(slots[i as usize], Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        })
    {
        return 0;
    }
    let mut value = |op: &Op| match op.op1 {
        Operand::Const(i) => crate::kernel::vec::clone_slot(&oa.literals[i as usize]),
        Operand::Cv(i) => crate::kernel::vec::clone_slot(&slots[i as usize]),
        Operand::Tmp(i) => std::mem::take(&mut slots[i as usize]),
        _ => unreachable!(),
    };
    let array = if KEYED {
        let capacity = ((ops[0].ext >> 1) as usize).max(ops.len());
        ZArray::from_unique_str_keys(
            capacity,
            ops.iter().map(|op| {
                let Operand::Const(i) = op.op2 else {
                    unreachable!()
                };
                let Zval::Str(key) = &oa.literals[i as usize] else {
                    unreachable!()
                };
                (key.clone(), value(op))
            }),
        )
    } else {
        ZArray::from_exact_values(ops.iter().map(value))
    };
    let Operand::Tmp(dst) = ops[0].result else {
        unreachable!()
    };
    slots[dst as usize] = Zval::arr(array);
    #[cfg(test)]
    super::TEST_ARRAY_PREFIXES.set(super::TEST_ARRAY_PREFIXES.get() + 1);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Build a literal and send its entire positional tail in one bridge.
/// On a miss the first array opcode still owns every input. After a
/// successful build, even a by-reference fallback resumes at SEND.
pub(super) extern "C" fn jit_send_array<const KEYED: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    start: usize,
    send: usize,
    next: usize,
    call: &Op,
) -> SlowOpResult {
    let frame = &mut vm.frames[fi];
    let oa = frame.oa.as_ref().unwrap();
    match build_array_prefix::<KEYED>(&mut frame.slots, oa, start, send) {
        0 => {
            let (next_ip, status) = vm.exec_single_op_for_jit(fi, start, Vm::try_jit_dispatch);
            SlowOpResult { next_ip, status }
        }
        1 => {
            #[cfg(test)]
            super::TEST_ARRAY_SENDS.set(super::TEST_ARRAY_SENDS.get() + 1);
            jit_positional_run::<false>(vm, fi, send, next, Some(call))
        }
        _ => SlowOpResult {
            next_ip: send,
            status: 1,
        },
    }
}

/// Build a packed positional argument. Validate every element before
/// moving temporary owners so a miss can replay the full expression.
///
/// # Safety
/// The emitter supplies count readable pointers and a disjoint scalar TMP.
/// Each set bit denotes a unique writable temporary produced by this plan.
pub(super) unsafe extern "C" fn jit_packed_argument(
    args: *const *mut Zval,
    count: usize,
    out: *mut Zval,
    moves: usize,
) -> usize {
    let inputs = unsafe { std::slice::from_raw_parts(args, count) };
    if !crate::mem::has_reference_headroom()
        || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        || inputs.iter().any(|&ptr| {
            !matches!(
                unsafe { &*ptr },
                Zval::Null | Zval::Long(_) | Zval::Bool(_) | Zval::Double(_) | Zval::Str(_)
            )
        })
    {
        return 0;
    }
    let list = ZArray::from_exact_values(inputs.iter().enumerate().map(|(index, &ptr)| {
        if moves & (1 << index) != 0 {
            std::mem::take(unsafe { &mut *ptr })
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*ptr })
        }
    }));
    unsafe { out.write(Zval::arr(list)) };
    usize::from(!crate::mem::overflow_pending())
}

/// Fast `InitArray` (empty or 1 plain element).
/// Returns `1` = ok, `0` = slow path, `2` = allocated + overflow pending.
pub(crate) unsafe extern "C" fn jit_init_array(
    key_or_null: *const Zval,
    val_or_null: *mut Zval,
    move_val: usize,
    out: *mut Zval,
) -> usize {
    let body = if val_or_null.is_null() {
        crate::array::ZArray::new()
    } else {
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
        // Explicit zero (including "0") is the same dense list as [v].
        // Keep the compact singleton hash allocation for string keys.
        match key {
            None | Some(Key::Int(0)) => ZArray::from_exact_values(std::iter::once(val)),
            Some(k) => {
                let mut body = ZArray::new();
                body.set(k, val);
                body
            }
        }
    };
    // INIT_ARRAY supplies Undef scratch. Virtual calls guard all produced
    // temporaries as non-owning scalars before evaluating their operands.
    debug_assert!(matches!(
        unsafe { &*out },
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ));
    unsafe { out.write(Zval::arr(body)) };
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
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
    // The literal owns its table. Use the same single-probe replacement
    // and deferred operand transfer as a dimension assignment.
    unsafe { assign_array_dim(owner, key_or_null, val_slot, move_val) }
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

/// Fast `DeclareLambdaFunction` for Framed Method JIT: creates the closure
/// directly into `*dst` without going through `jit_exec_op_slow`.
/// Returns `1` on hit, `0` on miss (no mutation).
pub(crate) unsafe extern "C" fn jit_declare_lambda_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    func_idx: usize,
    dst: *mut Zval,
) -> usize {
    let vm = unsafe { &mut *vm };
    let Some(oa) = vm.frames.get(fi).and_then(|f| f.oa.as_ref()) else {
        return 0;
    };
    let Some(f) = oa.funcs.get(func_idx).cloned() else {
        return 0;
    };
    let c = vm.create_closure_from_decl(fi, f);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(c);
        return 0;
    }
    unsafe { *dst = Zval::Obj(c) };
    1
}

/// Fast `BindLexical` for both Framed and Frameless Method JIT: binds a local
/// CV into a freshly declared closure's `statics[idx]` without cloning/dropping
/// the closure `ZObj`.
/// Returns `1` on hit, `0` on miss (e.g., undefined explicit capture needing warning).
pub(crate) unsafe extern "C" fn jit_bind_lexical(
    closure_slot: *const Zval,
    val_slot: *mut Zval,
    ext: u32,
) -> usize {
    let Zval::Obj(c) = (unsafe { &*closure_slot }) else {
        return 0;
    };
    let idx = (ext >> 2) as usize;
    let slot = unsafe { &mut *val_slot };
    let v = if ext & crate::compile::expr::BIND_REF != 0 {
        Zval::Ref(crate::vm::make_ref(slot))
    } else if ext & crate::compile::expr::BIND_IMPLICIT != 0 {
        let v = slot.deref();
        if v.is_undef() {
            return 1;
        }
        v
    } else {
        if slot.is_undef() {
            return 0;
        }
        slot.deref()
    };
    let Ok(extra) = c.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(d) = &*extra else {
        return 0;
    };
    let Ok(mut s) = d.statics.try_borrow_mut() else {
        return 0;
    };
    if s.len() <= idx {
        s.resize_undef(idx + 1);
    }
    s[idx] = v;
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

/// 4-entry inline polymorphic cache for `InitDynamicCall` closure targets.
/// Validated against `object::closure_drop_epoch()` so freed closure addresses
/// can never alias newly allocated closures.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ClosurePicEntry {
    pub(crate) obj_ptr: usize,
    pub(crate) entry_slot_ptr: usize,
    pub(crate) slots_and_params: usize,
    pub(crate) this_obj: usize,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct ClosurePic {
    pub(crate) epoch: u64,
    pub(crate) next_slot: u64,
    pub(crate) entries: [ClosurePicEntry; 4],
}

/// Record a borrowed `ZObject` as a GC possible root when its `gc_idx == 0`
/// (preserves PHP's `gc_status()['roots']` parity on borrowed closure calls).
pub(crate) unsafe extern "C" fn jit_note_obj_possible_root(obj_ptr: *const ZObject) {
    let abi = ZvalAbi::get();
    let rc_ptr = (obj_ptr as usize) - (abi.zobj_rc_delta as usize);
    let borrowed =
        std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
    borrowed.note_possible_root();
}

/// Inspect a `ZObject` closure for direct frameless `InitDynamicCall` dispatch
/// and populate the site's 4-entry inline `ClosurePic` on success.
pub(crate) unsafe extern "C" fn jit_prepare_closure_call_pic(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    nargs: usize,
    out: *mut ClosureCallTarget,
    pic_ptr: *mut ClosurePic,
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
    let entry_slot_ptr = oa.jit().frameless_entry.as_ptr() as usize;
    let this_obj = c.this.as_ref().map_or(std::ptr::null(), ZObj::as_ptr);
    let num_slots = oa.num_slots as usize;
    let slots_and_params = (num_params << 32) | num_slots;
    drop(extra);
    if !pic_ptr.is_null() {
        let pic = unsafe { &mut *pic_ptr };
        let epoch = crate::object::closure_drop_epoch();
        if pic.epoch != epoch {
            pic.entries = [ClosurePicEntry::default(); 4];
            pic.next_slot = 0;
            pic.epoch = epoch;
        }
        let target_obj = obj_ptr as usize;
        let new_entry = ClosurePicEntry {
            obj_ptr: target_obj,
            entry_slot_ptr,
            slots_and_params,
            this_obj: this_obj as usize,
        };
        if let Some(existing) = pic.entries.iter_mut().find(|e| e.obj_ptr == target_obj) {
            *existing = new_entry;
        } else {
            let slot = (pic.next_slot as usize) & 3;
            pic.entries[slot] = new_entry;
            pic.next_slot = pic.next_slot.wrapping_add(1);
        }
    }
    let prev = vm.active_closure_obj;
    vm.active_closure_obj = obj_ptr as usize;
    crate::kernel::stack::set_active_closure(obj_ptr as usize);
    if obj.gc_idx.get() == 0 {
        unsafe { jit_note_obj_possible_root(obj_ptr) };
    }
    unsafe {
        (*out) = ClosureCallTarget {
            entry,
            slots_and_params,
            this_obj,
            prev_closure_obj: prev,
        };
    }
    1
}

#[derive(Clone, Copy)]
pub(super) enum PendingReceiver {
    None,
    This,
    Local(u32),
    Constructor(u32),
}

/// An outer call suspended while its argument runs. Only literal sends
/// precede the inner call, so the prefix can be rebuilt without reading
/// mutable locals or re-evaluating PHP expressions.
pub(super) struct PendingOuter {
    pub(super) resume: std::ops::RangeInclusive<usize>,
    pub(super) func: crate::func::FuncRef,
    pub(super) receiver: PendingReceiver,
    pub(super) literals: Box<[u32]>,
}

/// The generated return path already pays down the exit score. Comparing
/// snapshots here detects intervening native returns without another store
/// on the successful path.
#[derive(Clone, Copy, Default)]
pub(super) struct ExitRun {
    ip: usize,
    score: u32,
    count: u32,
}

impl ExitRun {
    pub(super) fn record(&mut self, ip: usize, before: u32, after: u32) -> bool {
        self.count = if self.ip == ip && self.score == before {
            self.count + 1
        } else {
            1
        };
        self.ip = ip;
        self.score = after;
        self.count >= 4
    }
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
    pub(super) pending_outer: Vec<PendingOuter>,
    pub(crate) exit_score: std::cell::Cell<u32>,
    pub(super) exit_run: std::cell::Cell<ExitRun>,
    /// Observation window used after the last unsuccessful frameless probe.
    pub(crate) retry_delay: std::cell::Cell<u16>,
}

/// The low word is the caller IP after the call (zero for synchronous VM
/// clients). The high word holds the argument count (16 bits), one plus
/// the caller's temporary receiver slot (13 bits, zero if absent), and three
/// flags. An inherited static call has no receiver and uses the slot field
/// for its called class ID instead. Compiled callers have at most 512 slots
/// and frameless callees have at most 128 locals plus one extra argument.
pub(crate) const EXTRA_SCALAR_SLOT: usize = 1 << 63;
pub(crate) const BORROWED_THIS: usize = 1 << 62;
pub(super) const INHERITED_STATIC: usize = 1 << 61;
pub(super) const CALL_CONTEXT_MASK: usize = (1 << 13) - 1;
/// Outside the range of temporary slots. NEW retains the result in the
/// caller and needs constructor failure cleanup if the callee materializes.
pub(super) const NEW_RECEIVER: usize = CALL_CONTEXT_MASK;

/// A VM-owned reservation already has its caller IP and receiver owner.
/// Distinguish construction on materialization so exceptional unwinding
/// releases the object through the original NEW live range.
pub(super) fn reserved_call_info(nargs: usize, implicit_this: bool, is_ctor: bool) -> usize {
    let info = pack_frameless_call(0, nargs, implicit_this, None);
    if is_ctor {
        info | (NEW_RECEIVER << 48)
    } else {
        info
    }
}

pub(crate) fn pack_frameless_call(
    caller_resume_ip: usize,
    nargs: usize,
    borrowed_this: bool,
    receiver_tmp: Option<u32>,
) -> usize {
    debug_assert!(u32::try_from(caller_resume_ip).is_ok() && u16::try_from(nargs).is_ok());
    let slot = receiver_tmp.map_or(0, |i| i as usize + 1);
    debug_assert!(slot < NEW_RECEIVER && !(slot != 0 && borrowed_this));
    (slot << 48) | (nargs << 32) | caller_resume_ip | if borrowed_this { BORROWED_THIS } else { 0 }
}

/// Receive a by-value positional tail without losing the original arguments
/// needed for stack inspection. A type miss leaves all slots for the VM.
///
/// # Safety
/// The native caller allocated the locals followed by one slot per extra
/// argument. The variadic CV is a distinct, uninitialized local.
pub(super) unsafe extern "C" fn jit_receive_variadic(
    meta: &FramelessMeta,
    slots: *mut Zval,
    info: usize,
) -> usize {
    let fixed = meta.func.num_params();
    let count = ((info >> 32) as u16 as usize).saturating_sub(fixed);
    debug_assert_eq!(info & EXTRA_SCALAR_SLOT, 0);
    debug_assert!(fixed < meta.num_slots as usize);
    let tail = unsafe { std::slice::from_raw_parts(slots.add(meta.num_slots as usize), count) };
    if let Some(ty) = &meta.func.params[fixed].ty
        && !tail
            .iter()
            .all(|v| crate::vm::calls::accepts_plain_value_cached(ty, v, None))
    {
        return 0;
    }
    let _infallible = crate::mem::infallible();
    let array = ZArray::from_exact_values(tail.iter().cloned());
    let dst = unsafe { &mut *slots.add(fixed) };
    debug_assert!(dst.is_undef());
    *dst = Zval::arr(array);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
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
    if count == 0 {
        return;
    }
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
    if count > 0 {
        let slice = unsafe { std::slice::from_raw_parts_mut(slots, count) };
        crate::kernel::vec::reset_stack_values(slice);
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
    let context = (pkt.call_info >> 48) & CALL_CONTEXT_MASK;
    let inherited = pkt.call_info & INHERITED_STATIC != 0;
    let is_ctor = !inherited && context == NEW_RECEIVER;
    let receiver_slot = if inherited || is_ctor {
        None
    } else {
        context.checked_sub(1)
    };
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
            // The new frame supplies the Undef left in the native slot.
            std::mem::swap(dst, s);
        }
    }
    let closure_from_tmp = if meta.func.is_closure()
        && let Some(slot) = receiver_slot
    {
        let caller = vm.frames.last_mut().unwrap();
        let Zval::Obj(owner) = std::mem::take(&mut caller.slots[slot]) else {
            unreachable!("guarded temporary closure receiver");
        };
        debug_assert_eq!(owner.as_ptr() as usize, closure_obj);
        Some(owner)
    } else {
        None
    };
    let this = if pkt.this_obj.is_null() {
        None
    } else if !meta.func.is_closure()
        && let Some(slot) = receiver_slot
    {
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
    let called_scope = if inherited {
        debug_assert!(this.is_none() && meta.func.is_static());
        Some(crate::class::class_by_id(context as ClassId))
    } else {
        this.as_ref()
            .map(|o| o.ce().clone())
            .or_else(|| meta.scope.clone())
    };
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
    if is_ctor {
        frame.flags |= crate::vm::fflags::CTOR;
    }
    if pkt.call_info & BORROWED_THIS != 0 {
        frame.flags |= crate::vm::fflags::BORROWED_THIS;
    }
    frame.called_scope = called_scope;
    frame.flags |= crate::vm::fflags::NESTED;
    if let Some(owner) = closure_from_tmp {
        frame.closure = Some(owner);
    } else if meta.func.is_closure() && closure_obj != 0 {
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
    // An argument can resume at the nested call, a subsequent expression
    // or its SEND. Restore the pending call before any callback
    // can inspect, suspend or unwind the reconstructed stack.
    if let Some(outer) = meta.pending_outer.iter().find(|p| p.resume.contains(&ip)) {
        let mut call = crate::vm::Call::new(outer.func.clone());
        match outer.receiver {
            PendingReceiver::This => {
                let receiver = vm.frames[base].this.as_ref().expect("guarded receiver");
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
                call.implicit_this = true;
            }
            PendingReceiver::Local(slot) => {
                // Only an unaliased native local is eligible. Restore the
                // receiver before the child can run any PHP on a side exit.
                let Zval::Obj(receiver) = &vm.frames[base].slots[slot as usize] else {
                    unreachable!("guarded local receiver")
                };
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
            }
            PendingReceiver::Constructor(slot) => {
                // NEW has already published its result. As in op_new, the
                // pending constructor owns a second handle to that object.
                let Zval::Obj(receiver) = &vm.frames[base].slots[slot as usize] else {
                    unreachable!("live constructor result")
                };
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
                call.is_ctor = true;
            }
            PendingReceiver::None => {
                call.called_scope = outer.func.scope.map(crate::class::class_by_id);
            }
        }
        for &index in &outer.literals {
            call.push_positional(&mut vm.slot_pool, meta.oa.literals[index as usize].clone());
        }
        vm.push_call(base, call);
    }
    base
}

/// Drain any active outer frameless links and push their real `Frame`s
/// outermost-to-innermost so backtraces, exceptions, and fibers see the
/// exact PHP call stack.
unsafe fn materialize_frameless_chain(vm: &mut Vm<'_>) {
    let mut cur = crate::kernel::stack::take_frameless_top();
    // The stack header no longer owns these links. Generated callers
    // skip unlinking once marked materialized, so their prev fields can
    // hold the reverse chain without allocating a separate pointer stack.
    let mut outer = 0;
    while cur != 0 {
        let link = unsafe { &mut *(cur as *mut FramelessLink) };
        let prev = link.prev;
        if link.materialized == 0 {
            link.materialized = 1;
            link.prev = outer;
            outer = cur;
        }
        cur = prev;
    }
    while outer != 0 {
        let link = unsafe { &*(outer as *const FramelessLink) };
        outer = link.prev;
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
    link: &FramelessLink,
    child_slots: *mut Zval,
    child_count: usize,
) -> usize {
    // Materialization can put the parent's new slots above the child.
    // Release the reservation through the hole-aware allocator first.
    unsafe { jit_free_vm_stack_slots_slow(child_slots, child_count) };
    let meta = unsafe { &*link.meta };
    let parent_out_ret = unsafe { (*link.pkt).out_ret };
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
        // The link records the exact call instruction, even for a nested
        // argument. Only a used temporary receives the child's result.
        let call = &meta.oa.ops[link.call_ip];
        if let Operand::Tmp(dst) = call.result
            && call.ext & crate::compile::stmt::RESULT_UNUSED == 0
        {
            vm.frames[parent_fi].slots[dst as usize] = child_ret;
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
    // The child forced this activation to rebuild its frame too. Only
    // count completed returns, just as for the innermost side exit.
    meta.oa
        .jit()
        .note_frameless_materialize(vm, meta, link.call_ip);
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
    meta.oa.jit().note_frameless_materialize(vm, meta, ip);
    unsafe { *pkt.out_ret = ret_val };
    METHOD_EXIT_RETURN
}

/// The compiled site fixes the literal name and lexical scope. Cache only
/// declared offsets, never an object or a pointer into its property storage.
pub(super) struct PropertyReadSite {
    pub(super) name: ZStr,
    pub(super) scope: Option<ClassId>,
    pub(super) cache_site: u32,
    // Native readers load [class, slot] as a pair. usize::MAX is outside
    // the ClassId range, including when the first registered class is zero.
    pub(super) entries: [std::cell::Cell<[usize; 2]>; PROPERTY_READ_LINES],
}

pub(super) const PROPERTY_READ_LINES: usize = 32;

/// Only unresolved local receivers in frameless code need to sample
/// successful reads. The old activation and its pinned site stay live when
/// a replacement entry is published for subsequent calls.
pub(super) extern "C" fn jit_fetch_obj_r_cold(
    vm: &mut Vm<'_>,
    receiver: &Zval,
    site: &PropertyReadSite,
    out: &mut std::mem::MaybeUninit<Zval>,
    meta: &FramelessMeta,
) -> usize {
    let hit = jit_fetch_obj_r_poly(vm, receiver, site, out, &meta.oa.property_cache);
    if hit != 0 {
        meta.oa.jit().note_frameless_property_hit(vm, meta);
    }
    hit
}

/// A temporary receiver has no interpreter property cache. It can share
/// the lookup used for receivers outside a compiled class guard.
pub(super) extern "C" fn jit_fetch_obj_r_poly(
    vm: &mut Vm<'_>,
    receiver: &Zval,
    site: &PropertyReadSite,
    out: &mut std::mem::MaybeUninit<Zval>,
    cache: &crate::opcode::PropertyCache,
) -> usize {
    let Zval::Obj(o) = receiver else { return 0 };
    let ce = &o.ce;
    if ce.has_internal_property_handlers
        || ce.builtin.is_some()
        || o.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        // The caller releases a temporary immediately after the read.
        // Leave a possible last-owner destructor to the VM.
        || (site.cache_site == 0 && o.refcount() == 1)
    {
        return 0;
    }
    let entry = &site.entries[ce.id as usize % site.entries.len()];
    let [id, cached] = entry.get();
    let slot = if id == ce.id as usize {
        cached
    } else {
        let scope = site.scope.map(crate::class::class_by_id);
        // A speculative lookup must leave static-as-instance notices to
        // the opcode that replays the miss with a complete PHP frame.
        let crate::vm::objects::PropLookup::Slot(slot, info) =
            vm.prop_lookup_inner(ce, site.name.as_bytes(), scope.as_ref(), true)
        else {
            return 0;
        };
        if info.is_virtual() || info.has_hooks() {
            return 0;
        }
        // Feed cold-site recompilation for fixed receivers. Temporary
        // receivers have no corresponding slot in the bytecode cache.
        if site.cache_site != 0
            && cache
                .recent_for_scope(site.cache_site, site.scope)
                .is_none()
        {
            cache.insert(site.cache_site, ce.id, site.scope, info.slot);
        }
        entry.set([ce.id as usize, slot]);
        slot
    };
    let Ok(props) = o.props.try_borrow() else {
        return 0;
    };
    let Some(v) = props.get(slot) else {
        return 0;
    };
    if matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    out.write(crate::kernel::vec::clone_slot(v));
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
            Zval::Str(_) => Zval::Long(crate::vm::ops::to_long(v)),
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
            Zval::Obj(o)
                if !o.ce().has_internal_handlers
                    && o.flags()
                        & (oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT)
                        == 0
                    && o.dyn_props.try_borrow().is_ok_and(|d| d.is_none())
                    && o.cold
                        .try_borrow()
                        .is_ok_and(|c| c.as_ref().is_none_or(|c| c.prop_order.is_none())) =>
            {
                let Ok(props) = o.props.try_borrow() else {
                    return 0;
                };
                Zval::arr(crate::vm::objects::declared_properties_array(&o.ce, &props))
            }
            _ => return 0,
        },
        _ => return 0,
    };
    // An allocation during argument evaluation must not allow the fused
    // builtin to run past a pending memory error. Replay from INIT instead.
    if SPECULATIVE
        && matches!(res, Zval::Str(_) | Zval::Arr(_))
        && crate::safepoint::test(crate::safepoint::OVERFLOW)
    {
        return 0;
    }
    unsafe { out.write(res) };
    1
}

/// Silence unused import warnings for items used by loop_jit / func_jit.
#[allow(dead_code)]
fn _keep_imports(_: (&Op, &Key, &PropertyWrite, ClassId)) {}
