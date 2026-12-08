//! Optimizing ARM64 native JIT for hot PHP `OpArray`s in FPM fast mode.
//!
//! Compiles warmed `OpArray`s (after inline caches are populated) into native
//! ARM64 machine code in a thread-local `MAP_JIT` arena. Hot OOP operations
//! (`FetchObjR` with baked monomorphic property cache, `Assign`, `Jmp`/`JmpZ`/
//! `JmpNz`, `IsIdentical`/`IsNotIdentical`, `TypeCheck`, `IssetIsEmptyCv`,
//! `BoolNot`, `Recv`/`RecvInit`, `VerifyReturnType`, `Cast`, `IntArith`) run
//! directly in ARM64 registers with zero indirect-branch interpreter dispatch.

#![allow(clippy::too_many_arguments, dead_code)]

use std::cell::RefCell;
use std::ptr;
use std::sync::OnceLock;

use crate::class::ClassEntry;
use crate::compile::expr::{CAST_BOOL, CAST_LONG, CAST_STRING};
use crate::object::{ZObj, ZObject};
use crate::opcode::{FUSE_NEXT_BRANCH, OpArray, OpArrayRef, Opcode, Operand};
use crate::vm::execute::{DispatchCursor, OpcodeContinuation};
use crate::vm::{Vm, fflags};
use crate::zval::{ZStr, Zval};

// macOS MAP_JIT / pthread_jit_write_protect_np FFI
unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn pthread_jit_write_protect_np(enabled: i32);
    fn sys_icache_invalidate(start: *mut u8, len: usize);
}

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const PROT_EXEC: i32 = 4;
const MAP_PRIVATE: i32 = 0x0002;
const MAP_ANON: i32 = 0x1000;
const MAP_JIT: i32 = 0x0800;

/// Return codes from compiled ARM64 entry functions.
pub(crate) const RET_DONE: u64 = 0;
pub(crate) const RET_DEOPT: u64 = 1;

// ---------------------------------------------------------------------------
// Runtime layout probe (100% immune to Rust struct/enum field reordering)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub(crate) tag_off: usize,
    pub(crate) undef_tag: u8,
    pub(crate) null_tag: u8,
    pub(crate) bool_tag: u8,
    pub(crate) long_tag: u8,
    pub(crate) double_tag: u8,
    pub(crate) arr_tag: u8,
    pub(crate) obj_tag: u8,
    pub(crate) ref_tag: u8,
    pub(crate) bool_val_off: usize,
    pub(crate) long_off: usize,
    pub(crate) obj_ptr_off: usize,
    pub(crate) rc_box_bias: usize,
    /// True when Zval::Str (tag <= 0x0f), Zval::Arr, and Zval::Obj all store
    /// a non-null `*const RcBox` at offset 8 with `strong: usize` at `[ptr + 0]`.
    pub(crate) inline_rc_ok: bool,
    // True when undef..=double are contiguous scalar tags (no Drop needed)
    pub(crate) scalars_contiguous: bool,
    pub(crate) scalar_min: u8,
    pub(crate) scalar_max: u8,
    // ZObject offsets
    pub(crate) zobj_ce_off: usize,
    pub(crate) zobj_flags_off: usize,
    pub(crate) zobj_props_ptr_off: usize,
    pub(crate) zobj_props_len_off: usize,
    pub(crate) zobj_props_borrow_off: usize,
    // ClassEntry offsets
    pub(crate) ce_id_off: usize,
    // Property cache blocked flags mask
    pub(crate) prop_blocked_flags: u32,
    // Packed ZArray fast-read offsets (verified in probe_layout)
    pub(crate) packed_arr_ok: bool,
    pub(crate) arr_shared_off: usize,
    pub(crate) arr_borrow_off: usize,
    pub(crate) arr_flags_off: usize,
    pub(crate) arr_n_live_off: usize,
    pub(crate) arr_disc_off: usize,
    pub(crate) arr_packed_ptr_off: usize,
    pub(crate) arr_packed_len_off: usize,
    // Associative (Hash) ZArray fast-read offsets (verified in probe_layout)
    pub(crate) hash_arr_ok: bool,
    pub(crate) arr_has_dup_off: usize,
    pub(crate) arr_hash_buckets_ptr_off: usize,
    pub(crate) arr_hash_slots_ptr_off: usize,
    pub(crate) arr_hash_slots_len_off: usize,
    pub(crate) arr_bucket_key_off: usize,
    pub(crate) arr_bucket_val_off: usize,
    pub(crate) valid: bool,
}

static LAYOUT: OnceLock<Layout> = OnceLock::new();

pub(crate) fn layout() -> &'static Layout {
    LAYOUT.get_or_init(probe_layout)
}

fn zval_bytes(v: &Zval) -> [u8; 16] {
    unsafe { ptr::read(v as *const Zval as *const [u8; 16]) }
}

fn probe_layout() -> Layout {
    let mut l = Layout {
        tag_off: 0,
        undef_tag: 0,
        null_tag: 0,
        bool_tag: 0,
        long_tag: 0,
        double_tag: 0,
        arr_tag: 0,
        obj_tag: 0,
        ref_tag: 0,
        bool_val_off: 1,
        long_off: 8,
        obj_ptr_off: 8,
        rc_box_bias: 0,
        inline_rc_ok: false,
        scalars_contiguous: false,
        scalar_min: 0,
        scalar_max: 0,
        zobj_ce_off: std::mem::offset_of!(ZObject, ce),
        zobj_flags_off: std::mem::offset_of!(ZObject, flags),
        zobj_props_ptr_off: 0,
        zobj_props_len_off: 0,
        zobj_props_borrow_off: 0,
        ce_id_off: 0,
        prop_blocked_flags: crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS,
        packed_arr_ok: false,
        arr_shared_off: 0,
        arr_borrow_off: 0,
        arr_flags_off: 0,
        arr_n_live_off: 0,
        arr_disc_off: 0,
        arr_packed_ptr_off: 0,
        arr_packed_len_off: 0,
        hash_arr_ok: false,
        arr_has_dup_off: 0,
        arr_hash_buckets_ptr_off: 0,
        arr_hash_slots_ptr_off: 0,
        arr_hash_slots_len_off: 0,
        arr_bucket_key_off: 0,
        arr_bucket_val_off: 0,
        valid: false,
    };

    if size_of::<Zval>() != 16 || size_of::<ZObj>() != 8 {
        return l;
    }

    let b_undef = zval_bytes(&Zval::Undef);
    let b_null = zval_bytes(&Zval::Null);
    let b_false = zval_bytes(&Zval::Bool(false));
    let b_true = zval_bytes(&Zval::Bool(true));
    let b_long = zval_bytes(&Zval::Long(0x1122_3344_5566_7788_i64));
    let b_double = zval_bytes(&Zval::Double(1.5));
    let b_arr = zval_bytes(&Zval::new_arr());
    let b_ref = zval_bytes(&Zval::Ref(crate::zval::ZRef::new(Zval::Null)));
    let b_str = zval_bytes(&Zval::Str(ZStr::from("probe")));

    // Find tag byte offset where Undef, Null, Bool, Long, Double, Arr, Ref all differ.
    let mut tag_off = None;
    for i in 0..16 {
        let tags = [
            b_undef[i],
            b_null[i],
            b_false[i],
            b_long[i],
            b_double[i],
            b_arr[i],
            b_ref[i],
        ];
        if b_false[i] == b_true[i] {
            let mut uniq = true;
            for a in 0..tags.len() {
                for b in (a + 1)..tags.len() {
                    if tags[a] == tags[b] {
                        uniq = false;
                    }
                }
            }
            if uniq {
                tag_off = Some(i);
                break;
            }
        }
    }
    let Some(to) = tag_off else { return l };
    l.tag_off = to;
    l.undef_tag = b_undef[to];
    l.null_tag = b_null[to];
    l.bool_tag = b_false[to];
    l.long_tag = b_long[to];
    l.double_tag = b_double[to];
    l.arr_tag = b_arr[to];
    l.ref_tag = b_ref[to];

    // Bool payload offset
    let mut bool_off = None;
    for i in 0..16 {
        if b_false[i] == 0 && b_true[i] == 1 {
            bool_off = Some(i);
            break;
        }
    }
    let Some(bo) = bool_off else { return l };
    l.bool_val_off = bo;

    // Long payload offset (8-byte aligned)
    let long_target = 0x1122_3344_5566_7788_i64.to_ne_bytes();
    if b_long[8..16] == long_target {
        l.long_off = 8;
    } else if b_long[0..8] == long_target {
        l.long_off = 0;
    } else {
        return l;
    }

    // Probe ZObject + Zval::Obj layout using a temporary ClassEntry + ZObj
    let dummy_ce = ClassEntry::shared(ClassEntry::placeholder(0x1234, ZStr::from("JitProbe")));
    let ce_base = std::rc::Rc::as_ptr(&dummy_ce) as usize;
    let ce_id_rel = (&dummy_ce.id as *const u32 as usize) - ce_base;
    let mut probe_props = crate::owned_vec::OwnedVec::with_capacity(5);
    probe_props.push(Zval::Long(42));
    probe_props.push(Zval::Long(99));
    let dummy_obj = ZObj::new_owned(dummy_ce.clone(), probe_props, crate::object::Extra::None);
    let zobj_val = Zval::Obj(dummy_obj.clone());
    let b_obj = zval_bytes(&zobj_val);
    l.obj_tag = b_obj[to];

    // Find obj RcBox pointer offset inside Zval::Obj (`Rc<T>` stores `*const RcBox<T>`,
    // which is `rc_box_bias` bytes before `T`, typically 16 bytes on 64-bit).
    let raw_obj_ptr = dummy_obj.as_ptr() as usize;
    let p0 = usize::from_ne_bytes(b_obj[0..8].try_into().unwrap());
    let p8 = usize::from_ne_bytes(b_obj[8..16].try_into().unwrap());
    if p8 <= raw_obj_ptr && raw_obj_ptr - p8 <= 32 {
        l.obj_ptr_off = 8;
        l.rc_box_bias = raw_obj_ptr - p8;
    } else if p0 <= raw_obj_ptr && raw_obj_ptr - p0 <= 32 {
        l.obj_ptr_off = 0;
        l.rc_box_bias = raw_obj_ptr - p0;
    } else {
        return l;
    }
    l.ce_id_off = ce_id_rel + l.rc_box_bias;

    // Verify scalars_contiguous (undef, null, bool, long, double with no non-scalar inside)
    let scalars = [
        l.undef_tag,
        l.null_tag,
        l.bool_tag,
        l.long_tag,
        l.double_tag,
    ];
    let smin = *scalars.iter().min().unwrap();
    let smax = *scalars.iter().max().unwrap();
    if (smax - smin) as usize == scalars.len() - 1
        && !(smin..=smax).contains(&l.arr_tag)
        && !(smin..=smax).contains(&l.obj_tag)
        && !(smin..=smax).contains(&l.ref_tag)
        && !(smin..=smax).contains(&b_str[to])
    {
        l.scalars_contiguous = true;
        l.scalar_min = smin;
        l.scalar_max = smax;
    } else {
        return l;
    }

    // Probe RefCell<OwnedVec<Zval>> internal offsets inside ZObject
    let props_base = std::mem::offset_of!(ZObject, props);
    let props_size = size_of::<RefCell<crate::owned_vec::OwnedVec<Zval>>>();
    let obj_base_ptr = dummy_obj.as_ptr() as *const u8;
    let expected_vec_ptr = dummy_obj.props.borrow().as_ptr() as usize;
    let expected_vec_len = dummy_obj.props.borrow().len();

    let mut found_ptr = None;
    let mut found_len = None;
    let mut found_borrow = None;
    {
        // With an active borrow, RefCell::borrow is 1; without it, 0.
        let mut off = props_base;
        while off + 8 <= props_base + props_size {
            let v_unborrowed = unsafe { ptr::read(obj_base_ptr.add(off) as *const usize) };
            if v_unborrowed == expected_vec_ptr {
                found_ptr = Some(off);
            } else if v_unborrowed == expected_vec_len {
                found_len = Some(off);
            } else if v_unborrowed == 0 {
                let _b = dummy_obj.props.borrow();
                let v_borrowed = unsafe { ptr::read(obj_base_ptr.add(off) as *const isize) };
                if v_borrowed == 1 {
                    found_borrow = Some(off);
                }
            }
            off += 8;
        }
    }
    #[cfg(test)]
    eprintln!(
        "props_base={props_base} props_size={props_size} b_str_tag={:#x} found_ptr={found_ptr:?} found_len={found_len:?} found_borrow={found_borrow:?} exp_ptr={expected_vec_ptr:#x}",
        b_str[to]
    );
    let (Some(pp), Some(pl), Some(pb)) = (found_ptr, found_len, found_borrow) else {
        return l;
    };
    l.zobj_props_ptr_off = pp;
    l.zobj_props_len_off = pl;
    l.zobj_props_borrow_off = pb;

    // Verify ce_id load through zobj_ce_off + ce_id_off
    unsafe {
        let ce_ptr = ptr::read(obj_base_ptr.add(l.zobj_ce_off) as *const *const u8);
        let ce_id = ptr::read(ce_ptr.add(l.ce_id_off) as *const u32);
        if ce_id != 0x1234 {
            return l;
        }
    }

    // Verify inline Rc strong-count layout for Zval::Str, Zval::Arr, and Zval::Obj at offset 8.
    if l.obj_ptr_off == 8 {
        let s1 = ZStr::from("jit_rc_probe_str");
        let s2 = s1.clone();
        let zv_s = Zval::Str(s1.clone());
        let bs = zval_bytes(&zv_s);
        let sp = usize::from_ne_bytes(bs[8..16].try_into().unwrap());
        let s_strong = if sp != 0 {
            unsafe { ptr::read(sp as *const usize) }
        } else {
            0
        };
        drop(s2);

        let a1 = crate::array::ArrayHandle::new(crate::array::ZArray::new());
        let a2 = a1.clone();
        let zv_a = Zval::Arr(a1.clone());
        let ba = zval_bytes(&zv_a);
        let ap = usize::from_ne_bytes(ba[8..16].try_into().unwrap());
        let a_strong = if ap != 0 {
            unsafe { ptr::read(ap as *const usize) }
        } else {
            0
        };
        drop(a2);

        let o_strong = unsafe { ptr::read(p8 as *const usize) };
        // s1 + s2 + zv_s = 3; a1 + a2 + zv_a = 3; dummy_obj + zobj_val = 2
        if bs[to] <= 0x0F && s_strong == 3 && a_strong == 3 && o_strong == 2 {
            l.inline_rc_ok = true;
        }
    }

    // Probe packed ZArray layout for zero-FFI FetchDimR.
    if l.inline_rc_ok && l.obj_ptr_off == 8 {
        let a_packed = crate::array::ArrayHandle::new(crate::array::ZArray::from_list(vec![
            Zval::Long(0x1111_2222_3333_4444_i64),
            Zval::Long(0x5555_6666_7777_8888_i64),
        ]));
        let a_empty = crate::array::ArrayHandle::new(crate::array::ZArray::new());
        let probe_key = ZStr::from("alpha");
        let a_hash = crate::array::ArrayHandle::new(crate::array::ZArray::from_entries(vec![(
            crate::array::Key::Str(probe_key.clone()),
            Zval::Long(0x1111_2222_3333_4444_i64),
        )]));
        let a_hash2 = crate::array::ArrayHandle::new(crate::array::ZArray::from_entries(
            (0..20)
                .map(|i| {
                    (
                        crate::array::Key::Str(ZStr::from(format!("k{i}"))),
                        Zval::Long(i),
                    )
                })
                .collect(),
        ));
        let zv_ap = Zval::Arr(a_packed.clone());
        let b_ap = zval_bytes(&zv_ap);
        let ap_rc = usize::from_ne_bytes(b_ap[8..16].try_into().unwrap());
        let ap_ptr = crate::array::ArrayHandle::as_ptr(&a_packed) as usize;
        if ap_rc + l.rc_box_bias == ap_ptr
            && let Some(info) = a_packed.probe_packed_info()
        {
            let shared_off = info.shared_off;
            let inline_base = info.inline_base;
            let inline_size = info.inline_size;
            let flags_off = info.flags_off;
            let n_live_off = info.n_live_off;
            let data_off = info.data_off;
            let data_size = info.data_size;
            let slots_ptr = info.slots_ptr;
            let slots_len = info.slots_len;
            let p_base = ap_ptr as *const u8;
            let e_base = crate::array::ArrayHandle::as_ptr(&a_empty) as *const u8;
            let h_base = crate::array::ArrayHandle::as_ptr(&a_hash) as *const u8;

            // Find RefCell borrow word inside inline RefCell<ArrayBody>.
            let mut found_borrow = None;
            let mut off = inline_base;
            while off + 8 <= inline_base + inline_size {
                if off < data_off || off >= data_off + data_size {
                    let before = unsafe { ptr::read(p_base.add(off) as *const usize) };
                    if before == 0 {
                        let during = a_packed.with_inline_borrow(|| unsafe {
                            ptr::read(p_base.add(off) as *const isize)
                        });
                        if during == 1 {
                            found_borrow = Some(off);
                            break;
                        }
                    }
                }
                off += 8;
            }

            // Find ptr, len, and Packed/Hash discriminant word inside ArrayData.
            let mut found_ptr = None;
            let mut found_len = None;
            let mut found_disc = None;
            let mut doff = data_off;
            while doff + 8 <= data_off + data_size {
                let pv = unsafe { ptr::read(p_base.add(doff) as *const usize) };
                let ev = unsafe { ptr::read(e_base.add(doff) as *const usize) };
                let hv = unsafe { ptr::read(h_base.add(doff) as *const usize) };
                if pv == slots_ptr {
                    found_ptr = Some(doff);
                } else if pv == slots_len && ev == 0 {
                    found_len = Some(doff);
                } else if pv == 0 && ev == 0 && hv != 0 && found_disc.is_none() {
                    found_disc = Some(doff);
                }
                doff += 8;
            }

            // Verify ArraySlot<Zval> inline representation matches raw Zval bytes,
            // and shared OnceCell starts at 0.
            let shared_zero = unsafe { ptr::read(p_base.add(shared_off) as *const usize) == 0 };
            let slot0_bytes: [u8; 16] = unsafe { ptr::read(slots_ptr as *const [u8; 16]) };
            let expected0 = zval_bytes(&Zval::Long(0x1111_2222_3333_4444_i64));
            let n_live_ok = n_live_off.is_multiple_of(4)
                && unsafe { ptr::read(p_base.add(n_live_off) as *const u32) == 2 }
                && unsafe { ptr::read(e_base.add(n_live_off) as *const u32) == 0 };
            if shared_zero
                && n_live_ok
                && slot0_bytes == expected0
                && let (Some(bo), Some(po), Some(lo), Some(disc)) =
                    (found_borrow, found_ptr, found_len, found_disc)
            {
                l.arr_shared_off = shared_off;
                l.arr_borrow_off = bo;
                l.arr_flags_off = flags_off;
                l.arr_n_live_off = n_live_off;
                l.arr_disc_off = disc;
                l.arr_packed_ptr_off = po;
                l.arr_packed_len_off = lo;
                l.packed_arr_ok = true;

                // Probe associative (Hash) ZArray layout for zero-FFI string-keyed reads.
                if let (Some(hinfo), Some(hinfo2)) =
                    (a_hash.probe_hash_info(), a_hash2.probe_hash_info())
                    && hinfo.bucket_size == 32
                    && hinfo.slots_len != hinfo2.slots_len
                {
                    let h2_base = crate::array::ArrayHandle::as_ptr(&a_hash2) as *const u8;
                    let mut found_bptr = None;
                    let mut found_sptr = None;
                    let mut found_slen = None;
                    let mut doff = data_off;
                    while doff + 8 <= data_off + data_size {
                        let hv = unsafe { ptr::read(h_base.add(doff) as *const usize) };
                        if hv == hinfo.buckets_ptr {
                            found_bptr = Some(doff);
                        } else if hv == hinfo.slots_ptr {
                            found_sptr = Some(doff);
                        }
                        doff += 8;
                    }
                    let mut doff4 = data_off;
                    while doff4 + 4 <= data_off + data_size {
                        let in_bptr = found_bptr.is_some_and(|b| doff4 >= b && doff4 < b + 8);
                        let in_sptr = found_sptr.is_some_and(|s| doff4 >= s && doff4 < s + 8);
                        if !in_bptr && !in_sptr {
                            let v1 = unsafe { ptr::read(h_base.add(doff4) as *const u32) };
                            let v2 = unsafe { ptr::read(h2_base.add(doff4) as *const u32) };
                            if v1 == hinfo.slots_len && v2 == hinfo2.slots_len {
                                found_slen = Some(doff4);
                                break;
                            }
                        }
                        doff4 += 4;
                    }
                    // Verify bucket key layout (tag <= 0x0F at +0, header ptr at +8) and val layout.
                    let b0_ptr = hinfo.buckets_ptr as *const u8;
                    let k_tag = unsafe { ptr::read(b0_ptr.add(hinfo.bucket_key_off)) };
                    let k_hdr =
                        unsafe { ptr::read(b0_ptr.add(hinfo.bucket_key_off + 8) as *const usize) };
                    let v_bytes: [u8; 16] =
                        unsafe { ptr::read(b0_ptr.add(hinfo.bucket_val_off) as *const [u8; 16]) };
                    if k_tag <= 0x0F
                        && k_hdr == probe_key.raw_header_ptr()
                        && v_bytes == expected0
                        && let (Some(bp), Some(sp), Some(sl)) = (found_bptr, found_sptr, found_slen)
                    {
                        l.arr_has_dup_off = hinfo.has_dup_off;
                        l.arr_hash_buckets_ptr_off = bp;
                        l.arr_hash_slots_ptr_off = sp;
                        l.arr_hash_slots_len_off = sl;
                        l.arr_bucket_key_off = hinfo.bucket_key_off;
                        l.arr_bucket_val_off = hinfo.bucket_val_off;
                        l.hash_arr_ok = true;
                    }
                }
            }
        }
    }

    l.valid = true;
    l
}

// ---------------------------------------------------------------------------
// Thread-local MAP_JIT code arena (4 MiB per worker thread)
// ---------------------------------------------------------------------------

const ARENA_SIZE: usize = 4 * 1024 * 1024;

struct CodeArena {
    base: *mut u8,
    used: usize,
    cap: usize,
}

impl CodeArena {
    fn new() -> Option<Self> {
        let base = unsafe {
            mmap(
                ptr::null_mut(),
                ARENA_SIZE,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANON | MAP_JIT,
                -1,
                0,
            )
        };
        if base.is_null() || base as isize == -1 {
            return None;
        }
        Some(Self {
            base,
            used: 0,
            cap: ARENA_SIZE,
        })
    }

    fn alloc_and_write(&mut self, code: &[u32]) -> Option<usize> {
        let bytes = code.len() * 4;
        // 16-byte align each function entry for Apple Silicon fetch efficiency
        let start = (self.used + 15) & !15;
        if start + bytes > self.cap {
            return None;
        }
        unsafe {
            let dst = self.base.add(start);
            pthread_jit_write_protect_np(0);
            ptr::copy_nonoverlapping(code.as_ptr() as *const u8, dst, bytes);
            pthread_jit_write_protect_np(1);
            sys_icache_invalidate(dst, bytes);
            self.used = start + bytes;
            Some(dst as usize)
        }
    }
}

thread_local! {
    static ARENA: RefCell<Option<CodeArena>> = const { RefCell::new(None) };
}

fn alloc_code(code: &[u32]) -> Option<usize> {
    ARENA.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_none() {
            *guard = CodeArena::new();
        }
        guard.as_mut()?.alloc_and_write(code)
    })
}

// ---------------------------------------------------------------------------
// Runtime context and helper function table
// ---------------------------------------------------------------------------

#[repr(C)]
pub(crate) struct HelperTable {
    pub(crate) exec_op: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) exec_op_seq: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) clone_to_slot: unsafe extern "C" fn(*mut Zval, *const Zval),
    pub(crate) drop_slot: unsafe extern "C" fn(*mut Zval),
    pub(crate) truthy_ptr: unsafe extern "C" fn(*const Zval) -> u64,
    pub(crate) identical_ptrs: unsafe extern "C" fn(*const Zval, *const Zval) -> u64,
    pub(crate) fast_return: unsafe extern "C" fn(*mut JitCtx, u32, u32) -> u64,
    pub(crate) fused_method_call: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fused_fcall: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fast_do_fcall: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) timer_tick: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fetch_dim: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) send_val: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) assign_dim: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) init_method_unfused: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) init_static_method: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) init_dynamic_call: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fetch_class_const: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) concat: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) instanceof_obj: unsafe extern "C" fn(*mut JitCtx, u32, *const Zval) -> u64,
    pub(crate) dim_raw: unsafe extern "C" fn(*const Zval, *const Zval, *mut Zval, u64) -> u64,
    pub(crate) concat_raw: unsafe extern "C" fn(*const Zval, *const Zval, *mut Zval) -> u64,
    pub(crate) assign_obj: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fe_fetch: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fast_cast: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fast_builtin_raw:
        unsafe extern "C" fn(*mut JitCtx, *const u8, usize, *const Zval, usize, *mut Zval) -> u64,
    pub(crate) accepts_plain:
        unsafe extern "C" fn(*const crate::types::TypeDecl, *const Zval) -> u64,
    pub(crate) instanceof_raw:
        unsafe extern "C" fn(*mut JitCtx, *const OpArray, u32, *const Zval) -> u64,
    pub(crate) op_new: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fe_reset: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) declare_lambda: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fe_free: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) init_fcall_unfused: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) arr_is_empty: unsafe extern "C" fn(*const Zval) -> u64,
    pub(crate) new_empty_array: unsafe extern "C" fn(*mut Zval),
    pub(crate) send_prop: unsafe extern "C" fn(*mut JitCtx, u32, u32, u32) -> u64,
    pub(crate) assign_prop_dim: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) add_array_elem: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fetch_list: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fetch_const: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fast_builtin_span: unsafe extern "C" fn(*mut JitCtx, u32, u32, u32, u64) -> u64,
    pub(crate) fetch_class_const_idx: unsafe extern "C" fn(*mut JitCtx, u32, u32, u32) -> u64,
    pub(crate) fetch_obj: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
    pub(crate) fused_method_call_frame: unsafe extern "C" fn(*mut JitCtx, u32) -> u64,
}

static HELPERS: HelperTable = HelperTable {
    exec_op: helper_exec_op,
    exec_op_seq: helper_exec_op_seq,
    clone_to_slot: helper_clone_to_slot,
    drop_slot: helper_drop_slot,
    truthy_ptr: helper_truthy_ptr,
    identical_ptrs: helper_identical_ptrs,
    fast_return: helper_fast_return,
    fused_method_call: helper_fused_method_call,
    fused_fcall: helper_fused_fcall,
    fast_do_fcall: helper_fast_do_fcall,
    timer_tick: helper_timer_tick,
    fetch_dim: helper_fetch_dim,
    send_val: helper_send_val,
    assign_dim: helper_assign_dim,
    init_method_unfused: helper_init_method_unfused,
    init_static_method: helper_init_static_method,
    init_dynamic_call: helper_init_dynamic_call,
    fetch_class_const: helper_fetch_class_const,
    concat: helper_concat,
    instanceof_obj: helper_instanceof_obj,
    dim_raw: helper_dim_raw,
    concat_raw: helper_concat_raw,
    assign_obj: helper_assign_obj,
    fe_fetch: helper_fe_fetch,
    fast_cast: helper_fast_cast,
    fast_builtin_raw: helper_fast_builtin_raw,
    accepts_plain: helper_accepts_plain,
    instanceof_raw: helper_instanceof_raw,
    op_new: helper_op_new,
    fe_reset: helper_fe_reset,
    declare_lambda: helper_declare_lambda,
    fe_free: helper_fe_free,
    init_fcall_unfused: helper_init_fcall_unfused,
    arr_is_empty: helper_arr_is_empty,
    new_empty_array: helper_new_empty_array,
    send_prop: helper_send_prop,
    assign_prop_dim: helper_assign_prop_dim,
    add_array_elem: helper_add_array_elem,
    fetch_list: helper_fetch_list,
    fetch_const: helper_fetch_const,
    fast_builtin_span: helper_fast_builtin_span,
    fetch_class_const_idx: helper_fetch_class_const_idx,
    fetch_obj: helper_fetch_obj,
    fused_method_call_frame: helper_fused_method_call_frame,
};

#[repr(C)]
pub(crate) struct JitCtx {
    pub(crate) vm: *mut Vm<'static>,
    pub(crate) oa: *const OpArray,
    pub(crate) slots: *mut Zval,
    pub(crate) this_ptr: *const ZObject,
    pub(crate) literals: *const Zval,
    pub(crate) helpers: *const HelperTable,
    pub(crate) fast_sp: *mut Zval,
    pub(crate) fast_sp_end: *mut Zval,
    pub(crate) fi: usize,
    pub(crate) base: usize,
    pub(crate) depth: usize,
    pub(crate) num_args: u64,
    pub(crate) timeout_countdown: i64,
    pub(crate) resume_ip: u32,
}

type JitEntryFn = unsafe extern "C" fn(*mut JitCtx) -> u64;

// ---------------------------------------------------------------------------
// Extern "C" helpers called from ARM64 JIT
// ---------------------------------------------------------------------------

unsafe extern "C" fn helper_clone_to_slot(dst: *mut Zval, src: *const Zval) {
    unsafe {
        let v = (*src).clone();
        let old = ptr::replace(dst, v);
        std::mem::forget(old);
    }
}

unsafe extern "C" fn helper_drop_slot(slot: *mut Zval) {
    unsafe {
        let old = ptr::replace(slot, Zval::Undef);
        drop(old);
    }
}

unsafe extern "C" fn helper_truthy_ptr(v: *const Zval) -> u64 {
    unsafe {
        let r = match &*v {
            Zval::Undef | Zval::Null => false,
            Zval::Bool(b) => *b,
            Zval::Long(n) => *n != 0,
            Zval::Double(d) => *d != 0.0,
            Zval::Str(s) => {
                let b = s.as_bytes();
                !b.is_empty() && b != b"0"
            }
            Zval::Arr(a) => !a.is_empty(),
            Zval::Obj(o) if !o.ce().has_internal_handlers => true,
            _ => return 2, // slow fallback needed
        };
        r as u64
    }
}

unsafe extern "C" fn helper_identical_ptrs(a: *const Zval, b: *const Zval) -> u64 {
    unsafe {
        match (&*a, &*b) {
            (Zval::Null, Zval::Null) => 1,
            (Zval::Bool(x), Zval::Bool(y)) => (x == y) as u64,
            (Zval::Long(x), Zval::Long(y)) => (x == y) as u64,
            (Zval::Double(x), Zval::Double(y)) => (x == y) as u64,
            (Zval::Str(x), Zval::Str(y)) => {
                (ZStr::ptr_eq(x, y) || x.as_bytes() == y.as_bytes()) as u64
            }
            (Zval::Obj(x), Zval::Obj(y)) => ZObj::ptr_eq(x, y) as u64,
            (Zval::Undef, _)
            | (_, Zval::Undef)
            | (Zval::Ref(_), _)
            | (_, Zval::Ref(_))
            | (Zval::Arr(_), Zval::Arr(_)) => 2,
            _ => 0,
        }
    }
}

/// Fast path for `Opcode::Return` from a JITted user frame.
/// Returns `0` (RET_DONE) if returned cleanly, or `1` (deopt to interpreter).
unsafe extern "C" fn helper_fast_return(ctx: *mut JitCtx, op_idx: u32, used_slots: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        if fi <= c.base
            || vm.frames[fi].flags
                & (fflags::MAIN | fflags::GENERATOR | fflags::NESTED | fflags::CTOR)
                != 0
            || vm.safepoint.get() != 0
        {
            c.resume_ip = op_idx;
            vm.frames[fi].ip = op_idx;
            return RET_DEOPT;
        }
        let op = &oa.ops[op_idx as usize];
        let ret_op = vm.frames[fi].ret_op;
        let val = match op.op1 {
            Operand::Unused => Some(Zval::Null),
            Operand::Const(i) => Some(oa.literals[i as usize].clone()),
            Operand::Cv(i) => match &vm.frames[fi].slots[i as usize] {
                Zval::Undef | Zval::Ref(_) => None,
                v => Some(v.clone()),
            },
            Operand::Tmp(i) => match &vm.frames[fi].slots[i as usize] {
                Zval::Undef | Zval::Ref(_) => None,
                _ => Some(std::mem::replace(
                    &mut vm.frames[fi].slots[i as usize],
                    Zval::Undef,
                )),
            },
            _ => None,
        };
        let Some(v) = val else {
            c.resume_ip = op_idx;
            vm.frames[fi].ip = op_idx;
            return RET_DEOPT;
        };
        if ret_op.is_unused() {
            drop(v);
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
            vm.pop_or_recycle_frame_used(fi, used_slots as usize);
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
        } else {
            vm.pop_or_recycle_frame_used(fi, used_slots as usize);
            match ret_op {
                Operand::Tmp(i) | Operand::Cv(i) => {
                    let dst = &mut vm.frames[fi - 1].slots[i as usize];
                    let old = std::mem::replace(dst, v);
                    if matches!(
                        old,
                        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                    ) {
                        std::mem::forget(old);
                    } else {
                        drop(old);
                    }
                }
                _ => {}
            }
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
        }
        RET_DONE
    }
}

/// Fused `InitMethodCall + Send* + DoFcall`.
/// Returns next_ip on inline/leaf completion, or `u64::MAX` to exit JIT (frame pushed / exception).
unsafe extern "C" fn helper_fused_method_call(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        let end = ip + op.jmp as usize;
        // Fast-ABI direct path for polymorphic / post-compile-cached method calls!
        if op.jmp != 0 && op.ext != 0 && end < oa.ops.len() {
            let recv_ptr: *const ZObject = match op.op1 {
                Operand::Unused => vm.frames[fi]
                    .this
                    .as_ref()
                    .map_or(ptr::null(), |o| o.as_ptr()),
                Operand::Cv(i) | Operand::Tmp(i) => match &vm.frames[fi].slots[i as usize] {
                    Zval::Obj(o) => o.as_ptr(),
                    _ => ptr::null(),
                },
                _ => ptr::null(),
            };
            if !recv_ptr.is_null() {
                let ce = &(*recv_ptr).ce;
                let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                let caller_scope = vm.frames[fi].scope.as_ref().map(|s| s.id);
                if !ce.has_internal_handlers
                    && let Some(index) = oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
                    && let Some((_, func)) = ce.methods.get_index(index)
                    && !func.is_static()
                    && let crate::func::FuncBody::User(callee_oa) = &func.body
                    && callee_oa.fast_abi_code.get() > 1
                {
                    let func = func.clone();
                    let callee_oa = callee_oa.clone();
                    if let Some(next_ip) = try_call_fast_abi_fused(
                        ctx, vm, oa, fi, ip, end, &func, &callee_oa, recv_ptr,
                    ) {
                        if let Operand::Tmp(ti) = op.op1 {
                            vm.frames[fi].slots[ti as usize] = Zval::Undef;
                        }
                        return next_ip;
                    }
                }
            }
        }
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        if vm.try_direct_fused_method_call(fi, &mut cursor) {
            c.timeout_countdown = cursor.timeout_countdown as i64;
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
                return (cursor.ip + 1) as u64;
            }
            vm.frames[fi].ip = cursor.ip as u32 + 1;
            return finish_slow_events(c, vm, oa, cursor.ip);
        }
        helper_exec_op(ctx, op_idx)
    }
}

/// Direct frame-pushing fused method call (skips Fast-ABI lookup when callee is known non-Fast-ABI).
unsafe extern "C" fn helper_fused_method_call_frame(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        if vm.try_direct_fused_method_call(fi, &mut cursor) {
            c.timeout_countdown = cursor.timeout_countdown as i64;
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            return vm.frames[fi].ip as u64;
        }
        vm.dispatch_cold(fi, &mut cursor);
        c.timeout_countdown = cursor.timeout_countdown as i64;
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        finish_slow_events(c, vm, oa, cursor.ip)
    }
}

/// Fused `InitFcallByName / InitNsFcallByName + Send* + DoFcall`.
/// Zero-frame Fast-ABI execution for any fused `Init* + Send* + DoFcall` sequence
/// (user functions, static methods, and closures with no `use` captures).
/// Returns `Some(next_ip)` on success, `None` to fall back cleanly (leaving caller
/// slots untouched on deopt).
#[inline]
unsafe fn try_call_fast_abi_fused(
    ctx: *mut JitCtx,
    vm: &mut Vm<'_>,
    oa: &OpArray,
    fi: usize,
    ip: usize,
    end: usize,
    func: &crate::func::Func,
    callee_oa: &OpArray,
    callee_this: *const ZObject,
) -> Option<u64> {
    unsafe {
        let fast_entry = callee_oa.fast_abi_code.get();
        if fast_entry <= 1 {
            return None;
        }
        let c = &mut *ctx;
        let len = (end - ip) as i64;
        if !vm.is_jit_enabled()
            || c.timeout_countdown <= len
            || vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.delayed_oom.is_some()
            || vm.safepoint.get() != 0
            || vm.exc_handler_call
            || vm.error_handler_call
            || func.flags
                & (crate::func::acc::ABSTRACT
                    | crate::func::acc::DEPRECATED
                    | crate::func::acc::NODISCARD)
                != 0
            || func.is_variadic()
        {
            return None;
        }
        let nargs = end - ip - 1;
        if nargs > func.num_params() {
            return None;
        }
        let num_slots = callee_oa.num_slots as usize;
        if c.fast_sp.add(num_slots) > c.fast_sp_end {
            return None;
        }
        let call_op = &oa.ops[end];
        let unused =
            call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || call_op.result.is_unused();
        let slots = &mut vm.frames[fi].slots;
        let ret_dst = if unused {
            ptr::null_mut()
        } else if let Operand::Tmp(d) | Operand::Cv(d) = call_op.result {
            if !is_scalar_slot(&slots[d as usize]) {
                return None;
            }
            slots.as_mut_ptr().add(d as usize)
        } else {
            return None;
        };
        for send in &oa.ops[ip + 1..end] {
            if !matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || send.op2 != Operand::Unused
            {
                return None;
            }
            let argno = (send.ext & crate::compile::expr::SEND_ARGS) as usize;
            if argno == 0 || func.arg_by_ref(argno - 1) {
                return None;
            }
            match send.op1 {
                Operand::Cv(i) | Operand::Tmp(i) => {
                    if matches!(slots[i as usize], Zval::Undef | Zval::Ref(_)) {
                        return None;
                    }
                }
                Operand::Const(_) => {}
                _ => return None,
            }
        }
        // Copy args into fast_sp[0..nargs] (preserving caller Tmp slots in case of deopt).
        let literals = &oa.literals;
        for (k, send) in oa.ops[ip + 1..end].iter().enumerate() {
            let v = match send.op1 {
                Operand::Cv(i) | Operand::Tmp(i) => slots[i as usize].clone(),
                Operand::Const(i) => literals[i as usize].clone(),
                _ => unreachable!(),
            };
            ptr::write(c.fast_sp.add(k), v);
        }
        let entry: FastAbiEntryFn = std::mem::transmute(fast_entry);
        let rc = entry(
            c.fast_sp,
            callee_this,
            nargs as u64,
            ret_dst,
            c.helpers,
            c.fast_sp_end,
            ctx,
        );
        if rc == 0 {
            let slots = &mut vm.frames[fi].slots;
            for send in &oa.ops[ip + 1..end] {
                if let Operand::Tmp(i) = send.op1 {
                    slots[i as usize] = Zval::Undef;
                }
            }
            vm.frames[fi].ip = end as u32 + 1;
            c.timeout_countdown -= len;
            return Some((end + 1) as u64);
        }
        None
    }
}

unsafe extern "C" fn helper_fused_fcall(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        let end = ip + op.jmp as usize;
        if end < oa.ops.len()
            && let Some(func) = oa.cached_function(ip)
            && let crate::func::FuncBody::User(callee_oa) = &func.body
            && let Some(next_ip) =
                try_call_fast_abi_fused(ctx, vm, oa, fi, ip, end, &func, callee_oa, ptr::null())
        {
            return next_ip;
        }
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        if vm.try_direct_fused_fcall(fi, &mut cursor) {
            c.timeout_countdown = cursor.timeout_countdown as i64;
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
                return (cursor.ip + 1) as u64;
            }
            vm.frames[fi].ip = cursor.ip as u32 + 1;
            return finish_slow_events(c, vm, oa, cursor.ip);
        }
        helper_exec_op(ctx, op_idx)
    }
}

type FastAbiEntryFn = unsafe extern "C" fn(
    *mut Zval,
    *const ZObject,
    u64,
    *mut Zval,
    *const HelperTable,
    *mut Zval,
    *mut JitCtx,
) -> u64;

/// Fast `DoFcall` for user functions/closures/constructors and pure builtins.
unsafe extern "C" fn helper_fast_do_fcall(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        // Zero-frame Fast-ABI dispatch for unfused calls (check fast_abi_code > 1 FIRST!)
        if let Some(call) = vm.frames[fi].calls.last()
            && let crate::func::FuncBody::User(callee_oa) = &call.func.body
            && callee_oa.fast_abi_code.get() > 1
            && vm.is_jit_enabled()
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && vm.delayed_oom.is_none()
            && vm.safepoint.get() == 0
            && !vm.exc_handler_call
            && !vm.error_handler_call
            && !call.has_named
            && call.named.is_none()
            && call.magic_name.is_none()
            && call.closure.is_none()
            && !call.is_ctor
            && call.args.len() <= call.func.num_params()
        {
            let fast_entry = callee_oa.fast_abi_code.get();
            let num_slots = callee_oa.num_slots as usize;
            let end_sp = c.fast_sp.add(num_slots);
            let unused = op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || op.result.is_unused();
            let ret_ok = unused
                || matches!(op.result, Operand::Tmp(d) | Operand::Cv(d) if is_scalar_slot(&vm.frames[fi].slots[d as usize]));
            if fast_entry > 1
                && end_sp <= c.fast_sp_end
                && ret_ok
                && call
                    .args
                    .iter()
                    .all(|v| !matches!(v, Zval::Undef | Zval::Ref(_)))
            {
                let nargs = call.args.len();
                let callee_this = call.this.as_ref().map_or(ptr::null(), |o| o.as_ptr());
                for (k, v) in call.args.iter().enumerate() {
                    ptr::write(c.fast_sp.add(k), v.clone());
                }
                let ret_dst = if unused {
                    ptr::null_mut()
                } else if let Operand::Tmp(d) | Operand::Cv(d) = op.result {
                    vm.frames[fi].slots.as_mut_ptr().add(d as usize)
                } else {
                    ptr::null_mut()
                };
                let entry: FastAbiEntryFn = std::mem::transmute(fast_entry);
                let rc = entry(
                    c.fast_sp,
                    callee_this,
                    nargs as u64,
                    ret_dst,
                    c.helpers,
                    c.fast_sp_end,
                    ctx,
                );
                if rc == 0 {
                    let _ = vm.frames[fi].calls.pop();
                    return (ip + 1) as u64;
                }
            }
        }
        if vm.try_fast_do_fcall_user(fi, op) {
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            if vm.safepoint.get() == 0 {
                return (ip + 1) as u64;
            }
            return finish_slow_events(c, vm, oa, ip);
        }
        // Fast pure builtin dispatch without Frame/Arguments allocation!
        if vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && vm.delayed_oom.is_none()
            && vm.safepoint.get() == 0
            && vm.sandbox.is_none()
            && !vm.exc_handler_call
            && !vm.error_handler_call
            && let Some(call) = vm.frames[fi].calls.last()
            && matches!(call.func.body, crate::func::FuncBody::Builtin(_))
            && call.args.len() <= 5
            && !call.has_named
            && call.named.is_none()
            && call.closure.is_none()
            && call.this.is_none()
            && !call.is_ctor
            && vm.bundled_function_semantics(&call.func)
        {
            let mut arg_refs: [&Zval; 5] = [&Zval::Undef; 5];
            let n = call.args.len();
            let mut all_plain = true;
            for (idx, v) in call.args.iter().enumerate() {
                if matches!(v, Zval::Undef | Zval::Ref(_)) {
                    all_plain = false;
                    break;
                }
                arg_refs[idx] = v;
            }
            if all_plain
                && let Some(val) =
                    vm.eval_fast_fused_builtin(call.func.name.as_bytes(), &arg_refs[..n])
            {
                let _ = vm.frames[fi].calls.pop();
                let unused =
                    op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || op.result.is_unused();
                if !unused && let Operand::Tmp(dst) | Operand::Cv(dst) = op.result {
                    write_slot_scalar_checked(&mut vm.frames[fi].slots[dst as usize], val);
                }
                return (ip + 1) as u64;
            }
        }
        helper_exec_op(ctx, op_idx)
    }
}

#[inline(always)]
fn is_scalar_slot(v: &Zval) -> bool {
    matches!(
        v,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    )
}

#[inline(always)]
fn write_slot_scalar_checked(dst: &mut Zval, val: Zval) {
    let old = std::mem::replace(dst, val);
    if is_scalar_slot(&old) {
        std::mem::forget(old);
    } else {
        drop(old);
    }
}

/// Fast `FetchDimR` / `FetchDimIs` / `IssetIsEmptyDimObj` without `dispatch_cold`.
/// Returns `0` on sequential advance, `1` on exit (`RET_DONE`), `2` on deopt,
/// or `next_ip | (1 << 63)` when `FUSE_NEXT_BRANCH` branched!
unsafe extern "C" fn helper_fetch_dim(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        let slots = &mut vm.frames[fi].slots;
        let literals = &oa.literals;
        if let Operand::Tmp(dst) = op.result
            && is_scalar_slot(&slots[dst as usize])
        {
            let arr_ref = match op.op1 {
                Operand::Cv(i) => match &slots[i as usize] {
                    Zval::Arr(a) => Some(a),
                    _ => None,
                },
                Operand::Tmp(i) => match &slots[i as usize] {
                    Zval::Arr(a) => Some(a),
                    _ => None,
                },
                Operand::Const(i) => match &literals[i as usize] {
                    Zval::Arr(a) => Some(a),
                    _ => None,
                },
                _ => None,
            };
            let key_ref = match op.op2 {
                Operand::Const(i) => Some(&literals[i as usize]),
                Operand::Cv(i) => match &slots[i as usize] {
                    Zval::Undef | Zval::Ref(_) => None,
                    v => Some(v),
                },
                Operand::Tmp(i) => match &slots[i as usize] {
                    Zval::Long(_) | Zval::Str(_) => Some(&slots[i as usize]),
                    _ => None,
                },
                _ => None,
            };
            if let (Some(a), Some(k)) = (arr_ref, key_ref) {
                let res = if op.code == Opcode::IssetIsEmptyDimObj && (op.ext & 1 == 0) {
                    crate::vm::execute::query_plain_dimension_isset(a, k).map(Zval::Bool)
                } else if matches!(op.code, Opcode::FetchDimR | Opcode::FetchDimIs) {
                    match crate::vm::execute::query_plain_dimension_get(a, k) {
                        Some(Some(v)) => Some(v),
                        Some(None) if op.code == Opcode::FetchDimIs => Some(Zval::Null),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(val) = res {
                    if let Operand::Tmp(ti) = op.op1 {
                        slots[ti as usize] = Zval::Undef;
                    }
                    if let Operand::Tmp(ti) = op.op2 {
                        slots[ti as usize] = Zval::Undef;
                    }
                    if op.code == Opcode::IssetIsEmptyDimObj
                        && op.ext & FUSE_NEXT_BRANCH != 0
                        && let Zval::Bool(b) = val
                    {
                        let br = &oa.ops[ip + 1];
                        let take = if br.code == Opcode::JmpZ { !b } else { b };
                        let next = if take { br.jmp as u64 } else { (ip + 2) as u64 };
                        return next;
                    }
                    write_slot_scalar_checked(&mut slots[dst as usize], val);
                    return (ip + 1) as u64;
                }
            } else if matches!(op.code, Opcode::FetchDimR | Opcode::FetchDimIs)
                && let Some(Zval::Long(idx)) = key_ref
            {
                let str_byte = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => match &slots[i as usize] {
                        Zval::Str(s) => {
                            let b = s.as_bytes();
                            let pos = if *idx < 0 {
                                b.len().checked_add_signed(*idx as isize)
                            } else {
                                Some(*idx as usize)
                            };
                            pos.and_then(|p| b.get(p).copied())
                        }
                        _ => None,
                    },
                    Operand::Const(i) => match &literals[i as usize] {
                        Zval::Str(s) => {
                            let b = s.as_bytes();
                            let pos = if *idx < 0 {
                                b.len().checked_add_signed(*idx as isize)
                            } else {
                                Some(*idx as usize)
                            };
                            pos.and_then(|p| b.get(p).copied())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(byte) = str_byte {
                    if let Operand::Tmp(ti) = op.op1 {
                        slots[ti as usize] = Zval::Undef;
                    }
                    if let Operand::Tmp(ti) = op.op2 {
                        slots[ti as usize] = Zval::Undef;
                    }
                    write_slot_scalar_checked(
                        &mut slots[dst as usize],
                        Zval::Str(ZStr::from_slice(&[byte])),
                    );
                    return (ip + 1) as u64;
                }
            }
        }
        helper_exec_op(ctx, op_idx)
    }
}

/// Fast `SendVal` / `SendVarEx` via `vm.try_send_value`.
unsafe extern "C" fn helper_send_val(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let op = &oa.ops[op_idx as usize];
        if vm.try_send_value(c.fi, op) {
            return 0;
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Fast `AssignDim` (`$arr[] = $v` / `$arr[$k] = $v`) without `dispatch_cold`.
/// Returns `next_ip` (`ip + 2`) or `u64::MAX` on exit.
unsafe extern "C" fn helper_assign_dim(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        let literals = &oa.literals;
        if op.result.is_unused()
            && let Operand::Cv(arr_slot) = op.op1
            && matches!(vm.frames[fi].slots[arr_slot as usize], Zval::Arr(_))
        {
            let data_op = oa.ops[ip + 1].op1;
            let key_ok = match op.op2 {
                Operand::Unused => Some(None),
                Operand::Const(i) => match &literals[i as usize] {
                    Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                    Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                    _ => None,
                },
                Operand::Cv(i) => match &vm.frames[fi].slots[i as usize] {
                    Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                    Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                    _ => None,
                },
                Operand::Tmp(i) => match &vm.frames[fi].slots[i as usize] {
                    Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                    Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                    _ => None,
                },
                _ => None,
            };
            let has_ref_at_key = match (&key_ok, &vm.frames[fi].slots[arr_slot as usize]) {
                (Some(Some(k)), Zval::Arr(a)) => {
                    a.query(k, |v| matches!(v, Zval::Ref(_))) == Some(true)
                }
                _ => false,
            };
            let val_ok = if key_ok.is_some() && !has_ref_at_key {
                match data_op {
                    Operand::Const(i) => Some(literals[i as usize].clone()),
                    Operand::Cv(i) => match &vm.frames[fi].slots[i as usize] {
                        Zval::Undef | Zval::Ref(_) => None,
                        v => Some(v.clone()),
                    },
                    Operand::Tmp(i) => match &vm.frames[fi].slots[i as usize] {
                        Zval::Undef | Zval::Ref(_) => None,
                        _ => Some(std::mem::replace(
                            &mut vm.frames[fi].slots[i as usize],
                            Zval::Undef,
                        )),
                    },
                    _ => None,
                }
            } else {
                None
            };
            if let (Some(key_opt), Some(val)) = (key_ok, val_ok) {
                if let Operand::Tmp(ti) = op.op2 {
                    vm.frames[fi].slots[ti as usize] = Zval::Undef;
                }
                let mut overflow = false;
                if let Zval::Arr(a) = &mut vm.frames[fi].slots[arr_slot as usize] {
                    let arr = crate::array::ArrayHandle::make_mut(a);
                    match key_opt {
                        None => {
                            if arr.push(val).is_none() {
                                overflow = true;
                            }
                        }
                        Some(k) => {
                            arr.set(k, val);
                        }
                    }
                }
                if overflow {
                    vm.frames[fi].ip = op_idx + 1;
                    vm.plain_error(
                        "Cannot add element to the array as the next element is already occupied",
                    );
                    return u64::MAX;
                }
                if vm.safepoint.get() == 0 {
                    return (ip + 2) as u64;
                }
                vm.frames[fi].ip = op_idx + 2;
                if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                    vm.run_dtors_safe();
                }
                if vm.exception.is_none()
                    && !vm.exiting
                    && !vm.bailout
                    && vm.frames.len() == c.depth
                {
                    return (ip + 2) as u64;
                }
                return u64::MAX;
            }
        }
        helper_exec_op(ctx, op_idx)
    }
}

/// Fast unfused `InitMethodCall` (`op.jmp == 0`, `op.ext != 0`) using `oa.method_cache`.
unsafe extern "C" fn helper_init_method_unfused(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        let frame = &mut vm.frames[fi];
        let recv = match op.op1 {
            Operand::Unused => frame.this.clone(),
            Operand::Cv(i) => match &frame.slots[i as usize] {
                Zval::Obj(o) => Some(o.clone()),
                _ => None,
            },
            Operand::Tmp(i) => match &frame.slots[i as usize] {
                Zval::Obj(_) => {
                    match std::mem::replace(&mut frame.slots[i as usize], Zval::Undef) {
                        Zval::Obj(o) => Some(o),
                        _ => unreachable!(),
                    }
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(o) = recv {
            let ce = o.ce();
            let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
            let caller_scope = frame.scope.as_ref().map(|s| s.id);
            if !ce.has_internal_handlers
                && let Some(index) = oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
                && let Some((_, func)) = ce.methods.get_index(index)
                && matches!(func.body, crate::func::FuncBody::User(_))
                && !func.is_static()
            {
                let mut call = crate::vm::Call::new(func.clone());
                call.called_scope = Some(ce.clone());
                call.this = Some(o);
                vm.push_call(fi, call);
                return 0;
            }
            if let Operand::Tmp(i) = op.op1 {
                frame.slots[i as usize] = Zval::Obj(o);
            } else {
                o.drop_borrow();
            }
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Fast `InitStaticMethodCall` using `oa.static_method_cache`.
unsafe extern "C" fn helper_init_static_method(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        if let Some((cid, midx)) = oa.static_method_cache.get_named(op.jmp) {
            let ce = crate::class::class_by_id(cid);
            if let Some((_, func)) = ce.methods.get_index(midx) {
                if func.is_static()
                    && let crate::func::FuncBody::User(callee_oa) = &func.body
                {
                    if callee_oa.fast_abi_code.get() > 1 {
                        let max_k = 5usize.min(oa.ops.len().saturating_sub(ip + 1));
                        let mut end = 0usize;
                        for k in 1..=max_k {
                            let no = &oa.ops[ip + k];
                            if no.code == Opcode::DoFcall {
                                end = ip + k;
                                break;
                            }
                            if !matches!(
                                no.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            ) || no.op2 != Operand::Unused
                            {
                                break;
                            }
                        }
                        if end != 0
                            && let Some(next_ip) = try_call_fast_abi_fused(
                                ctx,
                                vm,
                                oa,
                                fi,
                                ip,
                                end,
                                func,
                                callee_oa,
                                ptr::null(),
                            )
                        {
                            return next_ip;
                        }
                    }
                    vm.frames[fi].ip = op_idx + 1;
                    let mut cursor = DispatchCursor {
                        ops: &oa.ops,
                        op,
                        ip,
                        timeout_countdown: c.timeout_countdown.max(1) as u32,
                        can_fuse: true,
                        fast_pure: false,
                        direct_fuse_tried: true,
                    };
                    if vm.try_direct_fused_static_method_call(fi, &mut cursor, &ce, func) {
                        c.timeout_countdown = cursor.timeout_countdown as i64;
                        if vm.frames.len() != c.depth {
                            return u64::MAX;
                        }
                        if vm.safepoint.get() == 0 {
                            return (cursor.ip + 1) as u64;
                        }
                        return finish_slow_events(c, vm, oa, cursor.ip);
                    }
                }
                let mut call = crate::vm::Call::new(func.clone());
                call.called_scope = Some(ce);
                vm.push_call(fi, call);
                return (ip + 1) as u64;
            }
        }
        helper_exec_op(ctx, op_idx)
    }
}

/// Fast `InitDynamicCall` via zero-frame Fast-ABI (for closures with no `use` captures)
/// or `try_direct_fused_dynamic_call`.
unsafe extern "C" fn helper_init_dynamic_call(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        // Fast-ABI direct path for closures (including by-value `use` / arrow-fn captures)!
        if let Operand::Cv(ci) | Operand::Tmp(ci) = op.op2
            && let Zval::Obj(o) = &vm.frames[fi].slots[ci as usize]
        {
            let fast_closure = {
                let extra = o.extra.borrow();
                if let crate::object::Extra::Closure(cl) = &*extra
                    && cl.magic_name.is_none()
                    && let crate::func::FuncBody::User(callee_oa) = &cl.func.body
                    && callee_oa.fast_abi_code.get() > 1
                {
                    let this_ptr = cl.this.as_ref().map_or(ptr::null(), |t| t.as_ptr());
                    Some((
                        cl.func.clone(),
                        callee_oa.clone(),
                        this_ptr,
                        cl.statics.clone(),
                    ))
                } else {
                    None
                }
            };
            if let Some((func, callee_oa, this_ptr, statics)) = fast_closure {
                let max_k = 5usize.min(oa.ops.len().saturating_sub(ip + 1));
                let mut end = 0usize;
                for k in 1..=max_k {
                    let no = &oa.ops[ip + k];
                    if no.code == Opcode::DoFcall {
                        end = ip + k;
                        break;
                    }
                    if !matches!(
                        no.code,
                        Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    ) || no.op2 != Operand::Unused
                    {
                        break;
                    }
                }
                if end != 0 {
                    // Pre-populate by-value BindStatic slots from closure statics.
                    let mut binds_ok = true;
                    let mut bound_cvs: smallvec::SmallVec<[usize; 8]> = smallvec::SmallVec::new();
                    let st = statics.borrow();
                    for cop in &callee_oa.ops {
                        match cop.code {
                            Opcode::Recv | Opcode::RecvInit | Opcode::Nop | Opcode::Ticks => {}
                            Opcode::BindStatic => {
                                if cop.ext
                                    & (crate::compile::stmt::STATIC_BIND_REF
                                        | crate::compile::stmt::STATIC_INIT_OR_JMP)
                                    == 0
                                    && let Operand::Cv(cv) = cop.op1
                                {
                                    let idx =
                                        (cop.ext & crate::compile::stmt::STATIC_IDX_MASK) as usize;
                                    if let Some(sv) = st.get(idx)
                                        && !matches!(sv, Zval::Undef | Zval::Ref(_))
                                        && (cv as usize) < callee_oa.num_slots as usize
                                        && c.fast_sp.add(callee_oa.num_slots as usize)
                                            <= c.fast_sp_end
                                    {
                                        ptr::write(c.fast_sp.add(cv as usize), sv.clone());
                                        bound_cvs.push(cv as usize);
                                    } else {
                                        binds_ok = false;
                                        break;
                                    }
                                } else {
                                    binds_ok = false;
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    drop(st);
                    if !binds_ok {
                        for cv in bound_cvs {
                            ptr::drop_in_place(c.fast_sp.add(cv));
                            ptr::write(c.fast_sp.add(cv), Zval::Undef);
                        }
                    } else if let Some(next_ip) = try_call_fast_abi_fused(
                        ctx, vm, oa, fi, ip, end, &func, &callee_oa, this_ptr,
                    ) {
                        if let Operand::Tmp(ti) = op.op2 {
                            vm.frames[fi].slots[ti as usize] = Zval::Undef;
                        }
                        return next_ip;
                    } else {
                        // Fast-ABI either didn't run (pre-check failed) or deopted (already cleaned).
                        // In either case ensure no leaked non-Undef slot remains.
                        for cv in bound_cvs {
                            if !(*c.fast_sp.add(cv)).is_undef() {
                                ptr::drop_in_place(c.fast_sp.add(cv));
                                ptr::write(c.fast_sp.add(cv), Zval::Undef);
                            }
                        }
                    }
                }
            }
        }
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        if vm.try_direct_fused_dynamic_call(fi, &mut cursor) {
            c.timeout_countdown = cursor.timeout_countdown as i64;
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            if vm.safepoint.get() == 0 {
                return (cursor.ip + 1) as u64;
            }
            return finish_slow_events(c, vm, oa, cursor.ip);
        }
        helper_exec_op(ctx, op_idx)
    }
}

/// Fast `FetchClassConstant` using `oa.class_constant_cache` (both named and `self`/`parent`/`static`).
unsafe extern "C" fn helper_fetch_class_const(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        if let Operand::Tmp(dst) = op.result {
            if op.op1.is_unused() {
                if let Some(val) = vm.lexical_class_constant(fi, op) {
                    vm.frames[fi].slots[dst as usize] = val;
                    return 0;
                }
            } else if let Some((id, index)) = oa.class_constant_cache.get_named(op.jmp) {
                let frame = &vm.frames[fi];
                if let Some(Some(val)) = crate::class::query_class_by_id(id, |class| {
                    Vm::cached_class_constant_value(frame, class, index)
                }) {
                    vm.frames[fi].slots[dst as usize] = val;
                    return 0;
                }
            }
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Direct O(1) indexed `self::CONST` fetch bypassing hash lookup, TLS, and `dispatch_cold`.
unsafe extern "C" fn helper_fetch_class_const_idx(
    ctx: *mut JitCtx,
    op_idx: u32,
    ce_id: u32,
    const_idx: u32,
) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        if let Operand::Tmp(dst) = op.result
            && let Some(class) = vm.frames[fi].scope.as_deref()
            && class.id == ce_id
            && let Some((_, cc)) = class.consts.get_index(const_idx as usize)
        {
            let val = cc.value.borrow().clone();
            if !matches!(val, Zval::Undef) {
                vm.frames[fi].slots[dst as usize] = val;
                return 0;
            }
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Direct cached `FetchObjR` / `FetchObjIs` bypassing `dispatch_cold` and `op_literal_property_read`.
unsafe extern "C" fn helper_fetch_obj(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        if op.ext != 0
            && let Operand::Tmp(dst) = op.result
        {
            let frame = &vm.frames[fi];
            let obj_opt = match op.op1 {
                Operand::Unused => frame.this.as_ref(),
                Operand::Cv(si) => match &frame.slots[si as usize] {
                    Zval::Obj(o) => Some(o),
                    _ => None,
                },
                _ => None,
            };
            if let Some(obj) = obj_opt
                && obj.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0
                && let Some(slot) =
                    oa.property_cache
                        .get(op.ext, obj.ce().id, frame.scope.as_ref().map(|s| s.id))
                && let Some(val) = crate::vm::objects::defined_property(obj, slot)
                && !val.is_ref()
            {
                let old = std::mem::replace(&mut vm.frames[fi].slots[dst as usize], val);
                if matches!(
                    old,
                    Zval::Undef
                        | Zval::Null
                        | Zval::Bool(_)
                        | Zval::Long(_)
                        | Zval::Double(_)
                        | Zval::Str(_)
                ) {
                    drop(old);
                    return 0;
                }
                drop(old);
                if vm.frames.len() != c.depth {
                    return 1;
                }
                if vm.safepoint.get() == 0
                    && vm.exception.is_none()
                    && !vm.exiting
                    && !vm.bailout
                    && vm.delayed_oom.is_none()
                    && !crate::builtins::pcntl::interrupt_requested()
                {
                    return 0;
                }
                return if finish_slow_events(c, vm, oa, op_idx as usize) == u64::MAX {
                    1
                } else {
                    2
                };
            }
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Fast `Concat` for `Zval::Str + Zval::Str`.
unsafe extern "C" fn helper_concat(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        let slots = &mut vm.frames[fi].slots;
        let literals = &oa.literals;
        let lhs = match op.op1 {
            Operand::Const(i) => match &literals[i as usize] {
                Zval::Str(s) => Some(s.as_bytes()),
                _ => None,
            },
            Operand::Cv(i) | Operand::Tmp(i) => match &slots[i as usize] {
                Zval::Str(s) => Some(s.as_bytes()),
                _ => None,
            },
            _ => None,
        };
        let rhs = match op.op2 {
            Operand::Const(i) => match &literals[i as usize] {
                Zval::Str(s) => Some(s.as_bytes()),
                _ => None,
            },
            Operand::Cv(i) | Operand::Tmp(i) => match &slots[i as usize] {
                Zval::Str(s) => Some(s.as_bytes()),
                _ => None,
            },
            _ => None,
        };
        if let (Some(a), Some(b)) = (lhs, rhs)
            && let Operand::Tmp(dst) = op.result
            && is_scalar_slot(&slots[dst as usize])
        {
            let mut out = Vec::with_capacity(a.len() + b.len());
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            let res = Zval::Str(ZStr::new(out));
            if let Operand::Tmp(ti) = op.op1 {
                slots[ti as usize] = Zval::Undef;
            }
            if let Operand::Tmp(ti) = op.op2 {
                slots[ti as usize] = Zval::Undef;
            }
            write_slot_scalar_checked(&mut slots[dst as usize], res);
            return 0;
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Fast `InstanceOf` for an object operand using `oa.instanceof_cache`.
unsafe extern "C" fn helper_instanceof_obj(
    ctx: *mut JitCtx,
    op_idx: u32,
    obj_slot: *const Zval,
) -> u64 {
    unsafe {
        let Zval::Obj(o) = &*obj_slot else {
            return 0;
        };
        let c = &mut *ctx;
        let oa = &*c.oa;
        let ip = op_idx as usize;
        {
            let ic = oa.instanceof_cache.borrow();
            if let Some(Some(ce)) = ic.get(ip) {
                return o.ce().instance_of(ce) as u64;
            }
        }
        let op = &oa.ops[ip];
        let Operand::Const(ci) = op.op2 else {
            return 0;
        };
        let vm = &mut *c.vm;
        let found = match &oa.literals[ci as usize] {
            Zval::Str(s) => vm.find_class_noload(s),
            _ => None,
        };
        if let Some(ce) = found {
            let r = o.ce().instance_of(&ce) as u64;
            let mut ic = oa.instanceof_cache.borrow_mut();
            if ic.len() <= ip {
                ic.resize(oa.ops.len(), None);
            }
            ic[ip] = Some(ce);
            r
        } else {
            0
        }
    }
}

/// Frame-free dimension read for Fast-ABI callees.
/// `mode`: 0 = FetchDimR, 1 = FetchDimIs, 2 = IssetIsEmptyDimObj (isset).
/// Returns `0` on success, `1` on deopt.
unsafe extern "C" fn helper_dim_raw(
    arr_ptr: *const Zval,
    key_ptr: *const Zval,
    dst: *mut Zval,
    mode: u64,
) -> u64 {
    unsafe {
        let Zval::Arr(a) = &*arr_ptr else {
            return 1;
        };
        let k = &*key_ptr;
        if matches!(k, Zval::Undef | Zval::Ref(_)) {
            return 1;
        }
        let res = match mode {
            3 => match k {
                Zval::Long(i) => Some(Zval::Bool(a.contains_key(&crate::array::Key::Int(*i)))),
                Zval::Str(s) => Some(Zval::Bool(a.contains_key(&crate::array::Key::from_zstr(s)))),
                _ => None,
            },
            2 => crate::vm::execute::query_plain_dimension_isset(a, k).map(Zval::Bool),
            1 => match crate::vm::execute::query_plain_dimension_get(a, k) {
                Some(Some(v)) => Some(v),
                Some(None) => Some(Zval::Null),
                None => None,
            },
            _ => match crate::vm::execute::query_plain_dimension_get(a, k) {
                Some(Some(v)) => Some(v),
                _ => None,
            },
        };
        let Some(v) = res else {
            return 1;
        };
        write_slot_scalar_checked(&mut *dst, v);
        0
    }
}

/// Frame-free string concat for Fast-ABI callees. Returns `0` on success, `1` on deopt.
unsafe extern "C" fn helper_concat_raw(
    a_ptr: *const Zval,
    b_ptr: *const Zval,
    dst: *mut Zval,
) -> u64 {
    unsafe {
        let (Zval::Str(a), Zval::Str(b)) = (&*a_ptr, &*b_ptr) else {
            return 1;
        };
        let ab = a.as_bytes();
        let bb = b.as_bytes();
        let mut out = Vec::with_capacity(ab.len() + bb.len());
        out.extend_from_slice(ab);
        out.extend_from_slice(bb);
        write_slot_scalar_checked(&mut *dst, Zval::Str(ZStr::new(out)));
        0
    }
}

/// Fast `AssignObj` directly calling `vm.op_assign_obj` without `dispatch_cold`.
unsafe extern "C" fn helper_assign_obj(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 2;
        vm.op_assign_obj(fi, op, ip);
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        if vm.safepoint.get() == 0
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && vm.delayed_oom.is_none()
            && !crate::builtins::pcntl::interrupt_requested()
        {
            return vm.frames[fi].ip as u64;
        }
        finish_slow_events(c, vm, oa, ip)
    }
}

/// Fast `FeFetchR` directly calling `vm.op_fe_fetch` without `dispatch_cold`.
unsafe extern "C" fn helper_fe_fetch(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        if vm.op_fe_fetch_fast(fi, op) {
            return vm.frames[fi].ip as u64;
        }
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        if vm.safepoint.get() == 0
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && vm.delayed_oom.is_none()
            && !crate::builtins::pcntl::interrupt_requested()
        {
            return vm.frames[fi].ip as u64;
        }
        finish_slow_events(c, vm, oa, ip)
    }
}

/// Fast `New` with fused `New + Send* + DoFcall`, falling back to `vm.op_new`.
unsafe extern "C" fn helper_op_new(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        if vm.try_direct_fused_new(fi, &mut cursor) {
            c.timeout_countdown = cursor.timeout_countdown as i64;
            if vm.frames.len() != c.depth {
                return u64::MAX;
            }
            if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
                return (cursor.ip + 1) as u64;
            }
            vm.frames[fi].ip = cursor.ip as u32 + 1;
            return finish_slow_events(c, vm, oa, cursor.ip);
        }
        if vm.exception.is_some() || vm.exiting || vm.bailout {
            return finish_slow_events(c, vm, oa, ip);
        }
        vm.op_new(fi, op, ip);
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return vm.frames[fi].ip as u64;
        }
        finish_slow_events(c, vm, oa, ip)
    }
}

/// Fast `InitArray` / `AddArrayElement` bypassing `dispatch_cold`.
unsafe extern "C" fn helper_add_array_elem(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        vm.op_add_array_element(fi, op);
        if vm.frames.len() != c.depth {
            return 1;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return 0;
        }
        if finish_slow_events(c, vm, oa, ip) == u64::MAX {
            1
        } else {
            0
        }
    }
}

/// Fast `FetchListR` bypassing `dispatch_cold`.
unsafe extern "C" fn helper_fetch_list(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        vm.op_fetch_list(fi, op);
        if vm.frames.len() != c.depth {
            return 1;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return 0;
        }
        if finish_slow_events(c, vm, oa, ip) == u64::MAX {
            1
        } else {
            0
        }
    }
}

/// Fast `FetchConstant` bypassing `dispatch_cold`.
unsafe extern "C" fn helper_fetch_const(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        vm.op_fetch_constant(fi, op);
        if vm.frames.len() != c.depth {
            return 1;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return 0;
        }
        if finish_slow_events(c, vm, oa, ip) == u64::MAX {
            1
        } else {
            0
        }
    }
}

/// Fused `PathBegin(THIS|VAR) + PathObj(Const) + SendVarEx(Path)`.
/// Returns `1` on fast completion (advance to `ip + 3`), `0` to fall back cleanly to `PathBegin`.
unsafe extern "C" fn helper_send_prop(
    ctx: *mut JitCtx,
    op_idx: u32,
    expected_ce_id: u32,
    cached_slot: u32,
) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        if vm.exception.is_some() {
            return 0;
        }
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op_begin = &oa.ops[ip];
        let op_obj = &oa.ops[ip + 1];
        let op_send = &oa.ops[ip + 2];
        let argno = (op_send.ext & crate::compile::expr::SEND_ARGS) as usize;
        if argno == 0 {
            return 0;
        }
        let frame = &vm.frames[fi];
        let Some(call) = frame.calls.last() else {
            return 0;
        };
        if call.magic_name.is_some() || call.func.arg_by_ref(argno - 1) {
            return 0;
        }
        let obj: &crate::object::ZObj = match op_begin.ext & 0xff {
            crate::opcode::path_base::THIS => match &frame.this {
                Some(t) => t,
                None => return 0,
            },
            crate::opcode::path_base::VAR => {
                let Operand::Cv(cv) = op_begin.op1 else {
                    return 0;
                };
                match &frame.slots[cv as usize] {
                    Zval::Obj(o) => o,
                    _ => return 0,
                }
            }
            _ => return 0,
        };
        if obj.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
            return 0;
        }
        let ce = obj.ce();
        let slot_idx = if cached_slot != u32::MAX && ce.id == expected_ce_id {
            cached_slot as usize
        } else {
            let Operand::Const(ci) = op_obj.op2 else {
                return 0;
            };
            let Zval::Str(prop_name) = &oa.literals[ci as usize] else {
                return 0;
            };
            let Some(info) = ce.props.get(prop_name) else {
                return 0;
            };
            if info.flags & crate::func::acc::STATIC != 0 || info.hooks[0].is_some() {
                return 0;
            }
            if info.flags & crate::func::acc::PUBLIC == 0 {
                let Some(scope) = &frame.scope else {
                    return 0;
                };
                if info.flags & crate::func::acc::PRIVATE != 0 {
                    if info.ce != scope.id {
                        return 0;
                    }
                } else if !ce.instance_of(scope) && !scope.instance_of(ce) {
                    return 0;
                }
            }
            info.slot as usize
        };
        let sf = obj.slot_flags.borrow();
        if sf.get(slot_idx).copied().unwrap_or(1) != 0 {
            return 0;
        }
        drop(sf);
        let props = obj.props.borrow();
        let Some(v) = props.get(slot_idx) else {
            return 0;
        };
        if matches!(v, Zval::Undef | Zval::Ref(_)) {
            return 0;
        }
        let value = v.clone();
        drop(props);
        let call_mut = vm.frames[fi].calls.last_mut().unwrap();
        call_mut.args.push(value);
        1
    }
}

/// Returns `1` if `*val_ptr` is an empty `Zval::Arr`, `0` otherwise.
unsafe extern "C" fn helper_arr_is_empty(val_ptr: *const Zval) -> u64 {
    unsafe {
        match &*val_ptr {
            Zval::Arr(a) if a.is_empty() => 1,
            _ => 0,
        }
    }
}

unsafe extern "C" fn helper_new_empty_array(dst: *mut Zval) {
    unsafe {
        ptr::write(dst, Zval::new_arr());
    }
}

/// Fused `PathBegin(THIS|VAR) + PathObj(Const) + AssignDim(Path, key) + OpData(val)`.
/// Returns `(ip + 4)` on fast success, or `0` to fall back to `PathBegin`.
unsafe extern "C" fn helper_assign_prop_dim(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let p_begin = &oa.ops[ip];
        let p_obj = &oa.ops[ip + 1];
        let p_dim = &oa.ops[ip + 2];
        let p_data = &oa.ops[ip + 3];
        let frame = &vm.frames[fi];
        let obj = match p_begin.ext & 0xff {
            crate::opcode::path_base::THIS => match &frame.this {
                Some(o) => o,
                None => return 0,
            },
            crate::opcode::path_base::VAR => match p_begin.op1 {
                Operand::Cv(si) => match &frame.slots[si as usize] {
                    Zval::Obj(o) => o,
                    _ => return 0,
                },
                _ => return 0,
            },
            _ => return 0,
        };
        if obj.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
            return 0;
        }
        let Operand::Const(prop_ci) = p_obj.op2 else {
            return 0;
        };
        let Zval::Str(prop_name) = &oa.literals[prop_ci as usize] else {
            return 0;
        };
        let ce = obj.ce();
        let Some(pinfo) = ce.props.get(prop_name) else {
            return 0;
        };
        if pinfo.flags
            & (crate::func::acc::STATIC
                | crate::func::acc::READONLY
                | crate::func::acc::PROTECTED_SET
                | crate::func::acc::PRIVATE_SET)
            != 0
            || pinfo.hooks[0].is_some()
            || pinfo.hooks[1].is_some()
        {
            return 0;
        }
        if pinfo.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) != 0 {
            let scope_id = frame.scope.as_ref().map(|s| s.id);
            if pinfo.flags & crate::func::acc::PRIVATE != 0 {
                if scope_id != Some(pinfo.ce) {
                    return 0;
                }
            } else if !frame.scope.as_ref().is_some_and(|s| {
                s.id == pinfo.ce || s.instance_of(&crate::class::class_by_id(pinfo.ce))
            }) {
                return 0;
            }
        }
        let slot = pinfo.slot as usize;
        if obj.slot_flags.borrow().get(slot).copied().unwrap_or(0) != 0 {
            return 0;
        }
        let key_opt: Option<Option<crate::array::Key>> = match p_dim.op2 {
            Operand::Unused => Some(None),
            Operand::Const(ci) => match &oa.literals[ci as usize] {
                Zval::Long(i) => Some(Some(crate::array::Key::Int(*i))),
                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                _ => None,
            },
            Operand::Cv(si) | Operand::Tmp(si) => match &frame.slots[si as usize] {
                Zval::Long(i) => Some(Some(crate::array::Key::Int(*i))),
                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                _ => None,
            },
            _ => None,
        };
        let Some(key) = key_opt else { return 0 };
        let val_ok = match p_data.op1 {
            Operand::Const(_) => true,
            Operand::Cv(si) | Operand::Tmp(si) => {
                !matches!(frame.slots[si as usize], Zval::Undef | Zval::Ref(_))
            }
            _ => false,
        };
        if !val_ok {
            return 0;
        }
        {
            let Ok(props) = obj.props.try_borrow() else {
                return 0;
            };
            if !matches!(props.get(slot), Some(Zval::Arr(_))) {
                return 0;
            }
        }
        let obj = obj.clone();
        let val = match p_data.op1 {
            Operand::Const(ci) => oa.literals[ci as usize].clone(),
            Operand::Cv(si) => vm.frames[fi].slots[si as usize].clone(),
            Operand::Tmp(si) => {
                std::mem::replace(&mut vm.frames[fi].slots[si as usize], Zval::Undef)
            }
            _ => unreachable!(),
        };
        if let Operand::Tmp(ki) = p_dim.op2 {
            vm.frames[fi].slots[ki as usize] = Zval::Undef;
        }
        {
            let mut props = obj.props.borrow_mut();
            if let Zval::Arr(arr) = &mut props[slot] {
                let m = crate::array::ArrayHandle::make_mut(arr);
                match key {
                    None => {
                        m.push(val);
                    }
                    Some(k) => m.set(k, val),
                }
            }
        }
        (ip + 4) as u64
    }
}

/// Fast `FeFree` bypassing `dispatch_cold`.
unsafe extern "C" fn helper_fe_free(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        if let Operand::Tmp(t) = op.op1 {
            if let Some(cold) = vm.frames[fi].cold.as_deref_mut() {
                cold.iters.retain(|(s, _)| *s != t);
            }
            vm.frames[fi].slots[t as usize] = Zval::Undef;
        }
        0
    }
}

/// Fast unfused `InitFcallByName` / `InitNsFcallByName` (`op.jmp == 0`) bypassing `dispatch_cold`.
unsafe extern "C" fn helper_init_fcall_unfused(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        vm.op_init_fcall(fi, op);
        if vm.frames.len() != c.depth {
            return 1;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return 0;
        }
        if finish_slow_events(c, vm, oa, ip) == u64::MAX {
            1
        } else {
            0
        }
    }
}

/// Fast `DeclareLambdaFunction` bypassing `dispatch_cold`.
unsafe extern "C" fn helper_declare_lambda(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        let f = oa.funcs[op.ext as usize].clone();
        let closure = vm.create_closure_from_decl(fi, f);
        if let Operand::Tmp(dst) | Operand::Cv(dst) = op.result {
            write_slot_scalar_checked(&mut vm.frames[fi].slots[dst as usize], Zval::Obj(closure));
        }
        0
    }
}

/// Fast `FeResetR` directly calling `vm.op_fe_reset` without `dispatch_cold`.
unsafe extern "C" fn helper_fe_reset(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        vm.op_fe_reset(fi, op);
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        if vm.safepoint.get() == 0 && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            return vm.frames[fi].ip as u64;
        }
        finish_slow_events(c, vm, oa, ip)
    }
}

/// Frame-free `accepts_plain_value` check for class/interface/union param & return types.
/// Returns `1` if accepted, `0` if not.
unsafe extern "C" fn helper_accepts_plain(
    ty_ptr: *const crate::types::TypeDecl,
    val_ptr: *const Zval,
) -> u64 {
    unsafe { crate::vm::calls::accepts_plain_value(&*ty_ptr, &*val_ptr) as u64 }
}

/// Frame-free `InstanceOf` check for Fast-ABI callees (explicit `oa_ptr`).
unsafe extern "C" fn helper_instanceof_raw(
    ctx: *mut JitCtx,
    oa_ptr: *const OpArray,
    op_idx: u32,
    obj_slot: *const Zval,
) -> u64 {
    unsafe {
        let Zval::Obj(o) = &*obj_slot else {
            return 0;
        };
        let oa = &*oa_ptr;
        let ip = op_idx as usize;
        {
            let ic = oa.instanceof_cache.borrow();
            if let Some(Some(ce)) = ic.get(ip) {
                return o.ce().instance_of(ce) as u64;
            }
        }
        let op = &oa.ops[ip];
        let Operand::Const(ci) = op.op2 else {
            return 0;
        };
        let vm = &mut *(*ctx).vm;
        let found = match &oa.literals[ci as usize] {
            Zval::Str(s) => vm.find_class_noload(s),
            _ => None,
        };
        if let Some(ce) = found {
            let r = o.ce().instance_of(&ce) as u64;
            let mut ic = oa.instanceof_cache.borrow_mut();
            if ic.len() <= ip {
                ic.resize(oa.ops.len(), None);
            }
            ic[ip] = Some(ce);
            r
        } else {
            0
        }
    }
}

/// Frame-free pure builtin evaluator for Fast-ABI and direct call sites.
/// Returns `0` on success, `1` on deopt.
unsafe extern "C" fn helper_fast_builtin_raw(
    ctx: *mut JitCtx,
    name_ptr: *const u8,
    name_len: usize,
    args_ptr: *const Zval,
    nargs: usize,
    ret_dst: *mut Zval,
) -> u64 {
    unsafe {
        let c = &*ctx;
        let vm = &*c.vm;
        let name = std::slice::from_raw_parts(name_ptr, name_len);
        let args_slice = std::slice::from_raw_parts(args_ptr, nargs);
        let mut refs: [&Zval; 5] = [&Zval::Undef; 5];
        for (i, v) in args_slice.iter().enumerate() {
            if matches!(v, Zval::Undef | Zval::Ref(_)) {
                return 1;
            }
            refs[i] = v;
        }
        let Some(val) = vm.eval_fast_fused_builtin(name, &refs[..nargs]) else {
            return 1;
        };
        if !ret_dst.is_null() {
            write_slot_scalar_checked(&mut *ret_dst, val);
        }
        0
    }
}

/// Fused pure builtin evaluator for `InitFcallByName + (Send* | PathBegin+PathObj+SendVarEx)*1..=5 + DoFcall`.
/// Borrows property and slot arguments directly with zero `Call`/`ValueBuffer`/`Zval::clone()` overhead.
/// Returns `0` on success, `1` on bailout (caller falls through to unfused JIT execution).
unsafe extern "C" fn helper_fast_builtin_span(
    ctx: *mut JitCtx,
    init_ip: u32,
    end_ip: u32,
    expected_ce_id: u32,
    packed_slots: u64,
) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        if vm.exception.is_some() {
            return 1;
        }
        let oa = &*c.oa;
        let fi = c.fi;
        let Some(callee) = oa.cached_function(init_ip as usize) else {
            return 1;
        };
        let frame = &vm.frames[fi];
        let is_preg_match = callee.name.as_bytes() == b"preg_match";
        let mut matches_cv: Option<u32> = None;
        let mut guards: [Option<std::cell::Ref<'_, crate::owned_vec::OwnedVec<Zval>>>; 5] =
            [None, None, None, None, None];
        let mut ptrs: [*const Zval; 5] = [std::ptr::null(); 5];
        let mut nargs = 0usize;
        let mut k = init_ip as usize + 1;
        let end = end_ip as usize;
        while k < end {
            if nargs >= 5 {
                return 1;
            }
            let sop = &oa.ops[k];
            if is_preg_match && nargs == 2 {
                if matches!(
                    sop.code,
                    Opcode::SendVar | Opcode::SendVarEx | Opcode::SendRef
                ) && let Operand::Cv(si) = sop.op1
                {
                    if let Zval::Ref(r) = &frame.slots[si as usize]
                        && r.has_sources()
                    {
                        return 1;
                    }
                    matches_cv = Some(si);
                    ptrs[nargs] = &Zval::Undef as *const Zval;
                    nargs += 1;
                    k += 1;
                    continue;
                }
                return 1;
            }
            match sop.code {
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                    let v: &Zval = match sop.op1 {
                        Operand::Const(ci) => &oa.literals[ci as usize],
                        Operand::Cv(si) => {
                            let v = &frame.slots[si as usize];
                            if matches!(v, Zval::Undef | Zval::Ref(_)) {
                                return 1;
                            }
                            v
                        }
                        Operand::Tmp(si) => {
                            let v = &frame.slots[si as usize];
                            if !matches!(
                                v,
                                Zval::Null
                                    | Zval::Bool(_)
                                    | Zval::Long(_)
                                    | Zval::Double(_)
                                    | Zval::Str(_)
                            ) {
                                return 1;
                            }
                            v
                        }
                        _ => return 1,
                    };
                    ptrs[nargs] = v as *const Zval;
                    nargs += 1;
                    k += 1;
                }
                Opcode::PathBegin => {
                    if k + 2 >= end {
                        return 1;
                    }
                    let op_obj = &oa.ops[k + 1];
                    let obj: &crate::object::ZObj = match sop.ext & 0xff {
                        crate::opcode::path_base::THIS => match &frame.this {
                            Some(t) => t,
                            None => return 1,
                        },
                        crate::opcode::path_base::VAR => {
                            let Operand::Cv(cv) = sop.op1 else {
                                return 1;
                            };
                            match &frame.slots[cv as usize] {
                                Zval::Obj(o) => o,
                                _ => return 1,
                            }
                        }
                        _ => return 1,
                    };
                    if obj.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
                        return 1;
                    }
                    let ce = obj.ce();
                    let pre_slot = ((packed_slots >> (nargs * 12)) & 0xFFF) as usize;
                    let slot_idx = if pre_slot != 0xFFF && ce.id == expected_ce_id {
                        pre_slot
                    } else {
                        let Operand::Const(ci) = op_obj.op2 else {
                            return 1;
                        };
                        let Zval::Str(prop_name) = &oa.literals[ci as usize] else {
                            return 1;
                        };
                        let Some(info) = ce.props.get(prop_name) else {
                            return 1;
                        };
                        if info.flags & crate::func::acc::STATIC != 0 || info.hooks[0].is_some() {
                            return 1;
                        }
                        if info.flags & crate::func::acc::PUBLIC == 0 {
                            let Some(scope) = &frame.scope else {
                                return 1;
                            };
                            if info.flags & crate::func::acc::PRIVATE != 0 {
                                if info.ce != scope.id {
                                    return 1;
                                }
                            } else if !ce.instance_of(scope) && !scope.instance_of(ce) {
                                return 1;
                            }
                        }
                        info.slot as usize
                    };
                    {
                        let sf = obj.slot_flags.borrow();
                        if sf.get(slot_idx).copied().unwrap_or(1) != 0 {
                            return 1;
                        }
                    }
                    let Ok(props) = obj.props.try_borrow() else {
                        return 1;
                    };
                    let Some(v) = props.get(slot_idx) else {
                        return 1;
                    };
                    if matches!(v, Zval::Undef | Zval::Ref(_)) {
                        return 1;
                    }
                    ptrs[nargs] = v as *const Zval;
                    guards[nargs] = Some(props);
                    nargs += 1;
                    k += 3;
                }
                _ => return 1,
            }
        }
        let mut refs: [&Zval; 5] = [&Zval::Undef; 5];
        for i in 0..nargs {
            refs[i] = &*ptrs[i];
        }
        let (val, preg_matches) = if is_preg_match && nargs >= 3 {
            let Some(mcv) = matches_cv else {
                drop(guards);
                return 1;
            };
            if vm.sandbox.is_some()
                || crate::builtins::pcntl::asynchronous_interrupts_enabled()
                || !vm.bundled_function_semantics(&callee)
                || (vm.timer.armed() && vm.timer.expired())
            {
                drop(guards);
                return 1;
            }
            let Zval::Str(pat) = refs[0] else {
                drop(guards);
                return 1;
            };
            let Zval::Str(subj) = refs[1] else {
                drop(guards);
                return 1;
            };
            let flags = if nargs >= 4 {
                let Zval::Long(f) = refs[3] else {
                    drop(guards);
                    return 1;
                };
                *f
            } else {
                0
            };
            let offset = if nargs >= 5 {
                let Zval::Long(o) = refs[4] else {
                    drop(guards);
                    return 1;
                };
                *o
            } else {
                0
            };
            let res = crate::builtins::pcre::fast_preg_match_matches(
                vm,
                pat,
                subj.as_bytes(),
                flags,
                offset,
            );
            drop(guards);
            let Some((ret_val, matches_arr)) = res else {
                return 1;
            };
            (ret_val, Some((mcv, matches_arr)))
        } else {
            let res = vm.eval_fast_fused_builtin(callee.name.as_bytes(), &refs[..nargs]);
            drop(guards);
            let Some(val) = res else {
                return 1;
            };
            (val, None)
        };
        // Consume any `Operand::Tmp` argument slots (matching `Send*` semantics).
        let mut ck = init_ip as usize + 1;
        while ck < end {
            let sop = &oa.ops[ck];
            match sop.code {
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::SendRef => {
                    if let Operand::Tmp(si) = sop.op1 {
                        vm.frames[fi].slots[si as usize] = Zval::Undef;
                    }
                    ck += 1;
                }
                Opcode::PathBegin => ck += 3,
                _ => break,
            }
        }
        if let Some((mcv, matches_arr)) = preg_matches {
            let old_m = match &mut vm.frames[fi].slots[mcv as usize] {
                Zval::Ref(r) => r.set(Zval::arr(matches_arr)),
                slot => std::mem::replace(slot, Zval::arr(matches_arr)),
            };
            drop(old_m);
        }
        let call_op = &oa.ops[end];
        if call_op.ext & crate::compile::stmt::RESULT_UNUSED == 0
            && let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
        {
            vm.frames[fi].slots[dst as usize] = val;
        }
        0
    }
}

/// Fast `Cast` for common scalar/array/string conversions without `dispatch_cold`.
unsafe extern "C" fn helper_fast_cast(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        use crate::compile::expr::CAST_ARRAY;
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let op = &oa.ops[op_idx as usize];
        let slots = &mut vm.frames[fi].slots;
        let literals = &oa.literals;
        if let Operand::Tmp(dst) | Operand::Cv(dst) = op.result
            && is_scalar_slot(&slots[dst as usize])
        {
            let src = match op.op1 {
                Operand::Const(i) => Some(&literals[i as usize]),
                Operand::Cv(i) | Operand::Tmp(i) => match &slots[i as usize] {
                    Zval::Undef | Zval::Ref(_) => None,
                    v => Some(v),
                },
                _ => None,
            };
            if let Some(v) = src {
                let res = match op.ext {
                    CAST_STRING => match v {
                        Zval::Str(s) => Some(Zval::Str(s.clone())),
                        Zval::Null => Some(Zval::Str(ZStr::empty())),
                        Zval::Bool(true) => Some(Zval::Str(ZStr::from("1"))),
                        Zval::Bool(false) => Some(Zval::Str(ZStr::empty())),
                        Zval::Long(n) => Some(Zval::Str(ZStr::from(n.to_string()))),
                        _ => None,
                    },
                    CAST_LONG => match v {
                        Zval::Long(n) => Some(Zval::Long(*n)),
                        Zval::Bool(b) => Some(Zval::Long(*b as i64)),
                        Zval::Null => Some(Zval::Long(0)),
                        _ => None,
                    },
                    CAST_BOOL => match v {
                        Zval::Bool(b) => Some(Zval::Bool(*b)),
                        Zval::Null => Some(Zval::Bool(false)),
                        Zval::Long(n) => Some(Zval::Bool(*n != 0)),
                        Zval::Double(d) => Some(Zval::Bool(*d != 0.0)),
                        Zval::Str(s) => {
                            let b = s.as_bytes();
                            Some(Zval::Bool(!b.is_empty() && b != b"0"))
                        }
                        Zval::Arr(a) => Some(Zval::Bool(!a.is_empty())),
                        Zval::Obj(o) if !o.ce().has_internal_handlers => Some(Zval::Bool(true)),
                        _ => None,
                    },
                    CAST_ARRAY => match v {
                        Zval::Arr(a) => Some(Zval::Arr(a.clone())),
                        Zval::Null => Some(Zval::new_arr()),
                        Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_) => {
                            let mut a = crate::array::ZArray::new();
                            a.push(v.clone());
                            Some(Zval::arr(a))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(r) = res {
                    if let Operand::Tmp(ti) = op.op1 {
                        if matches!(slots[ti as usize], Zval::Obj(_) | Zval::Arr(_)) {
                            return helper_exec_op_seq(ctx, op_idx);
                        }
                        slots[ti as usize] = Zval::Undef;
                    }
                    write_slot_scalar_checked(&mut slots[dst as usize], r);
                    return 0;
                }
            }
        }
        helper_exec_op_seq(ctx, op_idx)
    }
}

/// Sequential fallback opcode execution.
/// Returns `0` if execution stays in this frame at `op_idx + 1`, else `1` (exit JIT).
unsafe extern "C" fn helper_exec_op_seq(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let next = helper_exec_op(ctx, op_idx);
        if next == (op_idx as u64 + 1) {
            0
        } else {
            let c = &mut *ctx;
            if next != u64::MAX {
                c.resume_ip = next as u32;
                let vm = &mut *c.vm;
                vm.frames[c.fi].ip = next as u32;
                2 // deopt at resume_ip
            } else {
                1 // RET_DONE
            }
        }
    }
}

/// General fallback opcode execution via `dispatch_cold`.
/// Returns `next_ip` (0..ops.len()) or `u64::MAX` to exit JIT (`RET_DONE`).
unsafe extern "C" fn helper_exec_op(ctx: *mut JitCtx, op_idx: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        let oa = &*c.oa;
        let fi = c.fi;
        let ip = op_idx as usize;
        let op = &oa.ops[ip];
        vm.frames[fi].ip = op_idx + 1;
        let mut cursor = DispatchCursor {
            ops: &oa.ops,
            op,
            ip,
            timeout_countdown: c.timeout_countdown.max(1) as u32,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: true,
        };
        vm.dispatch_cold(fi, &mut cursor);
        c.timeout_countdown = cursor.timeout_countdown as i64;
        if cursor.fast_pure {
            return vm.frames[fi].ip as u64;
        }
        if vm.frames.len() != c.depth {
            return u64::MAX;
        }
        if vm.safepoint.get() == 0
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && vm.delayed_oom.is_none()
            && !crate::builtins::pcntl::interrupt_requested()
        {
            return vm.frames[fi].ip as u64;
        }
        finish_slow_events(c, vm, oa, cursor.ip)
    }
}

unsafe fn finish_slow_events(c: &mut JitCtx, vm: &mut Vm<'_>, oa: &OpArray, cur_ip: usize) -> u64 {
    let pending = vm.safepoint.get() != 0;
    if (pending | vm.exception.is_some() | vm.exiting | vm.bailout)
        || crate::builtins::pcntl::interrupt_requested()
    {
        let mut loc = None;
        match vm.service_opcode_events(c.depth, oa, cur_ip, &mut loc) {
            OpcodeContinuation::RunTail => {}
            OpcodeContinuation::NextCatch => return vm.frames[c.fi].ip as u64,
            OpcodeContinuation::Leave => return u64::MAX,
        }
    }
    if vm.delayed_oom.is_some() {
        vm.handle_delayed_oom();
        return u64::MAX;
    }
    vm.frames[c.fi].ip as u64
}

unsafe extern "C" fn helper_timer_tick(ctx: *mut JitCtx, target_ip: u32) -> u64 {
    unsafe {
        let c = &mut *ctx;
        let vm = &mut *c.vm;
        vm.frames[c.fi].ip = target_ip;
        c.timeout_countdown = crate::timer::POLL_INTERVAL as i64;
        if vm.timer_tick_at(true) { 0 } else { 1 }
    }
}

// ---------------------------------------------------------------------------
// ARM64 Assembler
// ---------------------------------------------------------------------------

struct Asm {
    code: Vec<u32>,
    fixups: Vec<(usize, usize, FixupKind)>, // (instr_idx, target_op_ip, kind)
    local_fixups: Vec<(usize, usize, FixupKind)>, // (instr_idx, local_label_id, kind)
    local_labels: Vec<Option<usize>>,
}

#[derive(Clone, Copy)]
enum FixupKind {
    B,
    BCond(u32),
    Cbz64(u32),
    Cbnz64(u32),
    Cbz32(u32),
    Cbnz32(u32),
}

// Condition codes
const COND_EQ: u32 = 0x0;
const COND_NE: u32 = 0x1;
const COND_HS: u32 = 0x2; // unsigned >=
const COND_LS: u32 = 0x9; // unsigned <=
const COND_LO: u32 = 0x3; // unsigned <
const COND_VS: u32 = 0x6; // signed overflow
const COND_HI: u32 = 0x8; // unsigned >
const COND_GE: u32 = 0xA;
const COND_LT: u32 = 0xB;
const COND_GT: u32 = 0xC;
const COND_LE: u32 = 0xD;

// Pinned registers
const X_CTX: u32 = 19;
const X_SLOTS: u32 = 20;
const X_THIS: u32 = 21;
const X_LITS: u32 = 22;
const X_NARGS: u32 = 23;
const X_HELPERS: u32 = 24;
const X_TIMEOUT: u32 = 25;

impl Asm {
    fn new() -> Self {
        Self {
            code: Vec::with_capacity(256),
            fixups: Vec::new(),
            local_fixups: Vec::new(),
            local_labels: Vec::new(),
        }
    }

    #[inline]
    fn emit(&mut self, ins: u32) {
        self.code.push(ins);
    }

    #[inline]
    fn pos(&self) -> usize {
        self.code.len()
    }

    fn new_local(&mut self) -> usize {
        let id = self.local_labels.len();
        self.local_labels.push(None);
        id
    }

    fn bind_local(&mut self, id: usize) {
        self.local_labels[id] = Some(self.code.len());
    }

    fn mov_u64(&mut self, rd: u32, val: u64) {
        self.emit(0xD280_0000 | (((val & 0xFFFF) as u32) << 5) | rd);
        let h1 = ((val >> 16) & 0xFFFF) as u32;
        let h2 = ((val >> 32) & 0xFFFF) as u32;
        let h3 = ((val >> 48) & 0xFFFF) as u32;
        if h1 != 0 {
            self.emit(0xF2A0_0000 | (h1 << 5) | rd);
        }
        if h2 != 0 {
            self.emit(0xF2C0_0000 | (h2 << 5) | rd);
        }
        if h3 != 0 {
            self.emit(0xF2E0_0000 | (h3 << 5) | rd);
        }
    }

    fn mov_reg(&mut self, rd: u32, rm: u32) {
        self.emit(0xAA00_03E0 | (rm << 16) | rd);
    }

    fn add_imm(&mut self, rd: u32, rn: u32, imm: u32) {
        if imm < 4096 {
            self.emit(0x9100_0000 | (imm << 10) | (rn << 5) | rd);
        } else {
            self.mov_u64(15, imm as u64);
            self.emit(0x8B00_0000 | (15 << 16) | (rn << 5) | rd);
        }
    }

    fn sub_imm(&mut self, rd: u32, rn: u32, imm: u32) {
        debug_assert!(imm < 4096);
        self.emit(0xD100_0000 | (imm << 10) | (rn << 5) | rd);
    }

    fn add_x_lsl6(&mut self, rd: u32, rn: u32, rm: u32) {
        // ADD Xd, Xn, Xm, LSL #6
        self.emit(0x8B00_1800 | (rm << 16) | (rn << 5) | rd);
    }

    fn adds_reg(&mut self, rd: u32, rn: u32, rm: u32) {
        self.emit(0xAB00_0000 | (rm << 16) | (rn << 5) | rd);
    }

    fn subs_reg(&mut self, rd: u32, rn: u32, rm: u32) {
        self.emit(0xEB00_0000 | (rm << 16) | (rn << 5) | rd);
    }

    fn cmn_x_imm1(&mut self, rn: u32) {
        // ADDS XZR, Xn, #1 — sets Z=1 iff Xn == u64::MAX (1 instruction vs 5!).
        self.emit(0xB100_041F | (rn << 5));
    }

    fn cmp_x_imm(&mut self, rn: u32, imm: u32) {
        debug_assert!(imm < 4096);
        self.emit(0xF100_001F | (imm << 10) | (rn << 5));
    }

    fn cmp_w_imm(&mut self, rn: u32, imm: u32) {
        if imm < 4096 {
            self.emit(0x7100_001F | (imm << 10) | (rn << 5));
        } else {
            self.mov_u64(15, imm as u64);
            self.emit(0x6B00_001F | (15 << 16) | (rn << 5));
        }
    }

    fn cmp_x_reg(&mut self, rn: u32, rm: u32) {
        self.emit(0xEB00_001F | (rm << 16) | (rn << 5));
    }

    fn cmp_w_reg(&mut self, rn: u32, rm: u32) {
        self.emit(0x6B00_001F | (rm << 16) | (rn << 5));
    }

    fn tst_w_reg(&mut self, rn: u32, rm: u32) {
        self.emit(0x6A00_001F | (rm << 16) | (rn << 5));
    }

    fn and_w_0xff(&mut self, rd: u32, rn: u32) {
        self.emit(0x1200_1C00 | (rn << 5) | rd);
    }

    fn eor_w_1(&mut self, rd: u32, rn: u32) {
        // EOR Wd, Wn, #1 (immr=0, imms=0)
        self.emit(0x5200_0000 | (rn << 5) | rd);
    }

    fn ldr_x(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 32768 && off.is_multiple_of(8) {
            self.emit(0xF940_0000 | (((off / 8) as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xF940_0000 | (15 << 5) | rt);
        }
    }

    fn str_x(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 32768 && off.is_multiple_of(8) {
            self.emit(0xF900_0000 | (((off / 8) as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xF900_0000 | (15 << 5) | rt);
        }
    }

    fn ldr_w(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 16384 && off.is_multiple_of(4) {
            self.emit(0xB940_0000 | (((off / 4) as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xB940_0000 | (15 << 5) | rt);
        }
    }

    fn str_w(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 16384 && off.is_multiple_of(4) {
            self.emit(0xB900_0000 | (((off / 4) as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xB900_0000 | (15 << 5) | rt);
        }
    }

    fn ldrb(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 4096 {
            self.emit(0x3940_0000 | ((off as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0x3940_0000 | (15 << 5) | rt);
        }
    }

    fn strb(&mut self, rt: u32, rn: u32, off: usize) {
        if off < 4096 {
            self.emit(0x3900_0000 | ((off as u32) << 10) | (rn << 5) | rt);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0x3900_0000 | (15 << 5) | rt);
        }
    }

    fn ldp_x(&mut self, rt1: u32, rt2: u32, rn: u32, off: usize) {
        if off <= 504 && off.is_multiple_of(8) {
            let imm7 = ((off / 8) as u32) & 0x7F;
            self.emit(0xA940_0000 | (imm7 << 15) | (rt2 << 10) | (rn << 5) | rt1);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xA940_0000 | (rt2 << 10) | (15 << 5) | rt1);
        }
    }

    fn stp_x(&mut self, rt1: u32, rt2: u32, rn: u32, off: usize) {
        if off <= 504 && off.is_multiple_of(8) {
            let imm7 = ((off / 8) as u32) & 0x7F;
            self.emit(0xA900_0000 | (imm7 << 15) | (rt2 << 10) | (rn << 5) | rt1);
        } else {
            self.add_imm(15, rn, off as u32);
            self.emit(0xA900_0000 | (rt2 << 10) | (15 << 5) | rt1);
        }
    }

    fn stp_pre_sp(&mut self, rt1: u32, rt2: u32, off_neg: i32) {
        let imm7 = ((off_neg / 8) as u32) & 0x7F;
        self.emit(0xA980_0000 | (imm7 << 15) | (rt2 << 10) | (31 << 5) | rt1);
    }

    fn ldp_post_sp(&mut self, rt1: u32, rt2: u32, off_pos: i32) {
        let imm7 = ((off_pos / 8) as u32) & 0x7F;
        self.emit(0xA8C0_0000 | (imm7 << 15) | (rt2 << 10) | (31 << 5) | rt1);
    }

    fn blr(&mut self, rn: u32) {
        self.emit(0xD63F_0000 | (rn << 5));
    }

    fn br(&mut self, rn: u32) {
        self.emit(0xD61F_0000 | (rn << 5));
    }

    fn ret(&mut self) {
        self.emit(0xD65F_03C0);
    }

    fn call_helper(&mut self, helper_off: usize) {
        self.ldr_x(16, X_HELPERS, helper_off);
        self.blr(16);
    }

    fn b_op(&mut self, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::B));
    }

    fn b_cond_op(&mut self, cond: u32, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::BCond(cond)));
    }

    fn cbz_w_op(&mut self, rt: u32, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::Cbz32(rt)));
    }

    fn cbnz_w_op(&mut self, rt: u32, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::Cbnz32(rt)));
    }

    fn cbz_x_op(&mut self, rt: u32, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::Cbz64(rt)));
    }

    fn cbnz_x_op(&mut self, rt: u32, target_ip: usize) {
        let idx = self.pos();
        self.emit(0);
        self.fixups.push((idx, target_ip, FixupKind::Cbnz64(rt)));
    }

    fn b_local(&mut self, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::B));
    }

    fn b_cond_local(&mut self, cond: u32, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::BCond(cond)));
    }

    fn cbz_x_local(&mut self, rt: u32, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::Cbz64(rt)));
    }

    fn cbnz_x_local(&mut self, rt: u32, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::Cbnz64(rt)));
    }

    fn cbz_w_local(&mut self, rt: u32, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::Cbz32(rt)));
    }

    fn cbnz_w_local(&mut self, rt: u32, lbl: usize) {
        let idx = self.pos();
        self.emit(0);
        self.local_fixups.push((idx, lbl, FixupKind::Cbnz32(rt)));
    }

    fn patch_branch(&mut self, idx: usize, target: usize, kind: FixupKind) -> bool {
        let rel = target as isize - idx as isize;
        let ins = match kind {
            FixupKind::B => {
                if !(-(1 << 25)..(1 << 25)).contains(&rel) {
                    return false;
                }
                0x1400_0000 | ((rel as u32) & 0x03FF_FFFF)
            }
            FixupKind::BCond(c) => {
                if !(-(1 << 18)..(1 << 18)).contains(&rel) {
                    return false;
                }
                0x5400_0000 | (((rel as u32) & 0x0007_FFFF) << 5) | c
            }
            FixupKind::Cbz64(rt) => {
                if !(-(1 << 18)..(1 << 18)).contains(&rel) {
                    return false;
                }
                0xB400_0000 | (((rel as u32) & 0x0007_FFFF) << 5) | rt
            }
            FixupKind::Cbnz64(rt) => {
                if !(-(1 << 18)..(1 << 18)).contains(&rel) {
                    return false;
                }
                0xB500_0000 | (((rel as u32) & 0x0007_FFFF) << 5) | rt
            }
            FixupKind::Cbz32(rt) => {
                if !(-(1 << 18)..(1 << 18)).contains(&rel) {
                    return false;
                }
                0x3400_0000 | (((rel as u32) & 0x0007_FFFF) << 5) | rt
            }
            FixupKind::Cbnz32(rt) => {
                if !(-(1 << 18)..(1 << 18)).contains(&rel) {
                    return false;
                }
                0x3500_0000 | (((rel as u32) & 0x0007_FFFF) << 5) | rt
            }
        };
        self.code[idx] = ins;
        true
    }

    fn resolve_all(&mut self, op_offsets: &[usize]) -> bool {
        let fixups = std::mem::take(&mut self.fixups);
        for (idx, op_ip, kind) in fixups {
            let Some(&target) = op_offsets.get(op_ip) else {
                return false;
            };
            if !self.patch_branch(idx, target, kind) {
                return false;
            }
        }
        let locals = std::mem::take(&mut self.local_fixups);
        for (idx, lbl, kind) in locals {
            let Some(target) = self.local_labels[lbl] else {
                return false;
            };
            if !self.patch_branch(idx, target, kind) {
                return false;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Code generation helpers
// ---------------------------------------------------------------------------

/// Emit check that slot `idx` holds a scalar (`scalar_min..=scalar_max`), else jump to `slow`.
/// Like `emit_check_slot_scalar`, but ALSO allows overwriting a shared `Zval::Str`
/// (`tag <= 0x0f`, `strong > 1`) by decrementing its refcount inline!
/// Only call AFTER validating the RHS and verifying `dst != src`!
fn emit_prepare_assign_dst(a: &mut Asm, l: &Layout, slot_idx: u32, slow: usize) {
    let off = slot_idx as usize * 16;
    let non_scalar = a.new_local();
    let ready = a.new_local();
    a.ldrb(0, X_SLOTS, off + l.tag_off);
    a.sub_imm(1, 0, l.scalar_min as u32);
    a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
    a.b_cond_local(COND_HI, non_scalar);
    a.b_local(ready);
    a.bind_local(non_scalar);
    if l.inline_rc_ok {
        a.cmp_w_imm(0, 0x0F);
        a.b_cond_local(COND_HI, slow);
        a.ldr_x(1, X_SLOTS, off + 8);
        a.ldr_x(2, 1, 0);
        a.cmp_x_imm(2, 1);
        a.b_cond_local(COND_EQ, slow);
        a.sub_imm(2, 2, 1);
        a.str_x(2, 1, 0);
    } else {
        a.b_local(slow);
    }
    a.bind_local(ready);
}

fn emit_check_slot_scalar(a: &mut Asm, l: &Layout, slot_idx: u32, scratch_w: u32, slow: usize) {
    a.ldrb(scratch_w, X_SLOTS, slot_idx as usize * 16 + l.tag_off);
    a.sub_imm(scratch_w, scratch_w, l.scalar_min as u32);
    a.cmp_w_imm(scratch_w, (l.scalar_max - l.scalar_min) as u32);
    a.b_cond_local(COND_HI, slow);
}

/// Emit writing `Zval::Bool(val)` into `slots[dst]` (caller already verified `dst` is scalar).
fn emit_store_bool(a: &mut Asm, l: &Layout, dst: u32, val_reg_w: u32) {
    let off = dst as usize * 16;
    a.mov_u64(14, l.bool_tag as u64);
    a.strb(14, X_SLOTS, off + l.tag_off);
    a.strb(val_reg_w, X_SLOTS, off + l.bool_val_off);
}

/// Emit writing `Zval::Undef` tag into `slots[dst]` (only valid when `dst` is scalar or moved).
fn emit_store_undef(a: &mut Asm, l: &Layout, dst: u32) {
    let off = dst as usize * 16;
    a.mov_u64(14, l.undef_tag as u64);
    a.strb(14, X_SLOTS, off + l.tag_off);
}

/// Emit inline ARM64 clone of a non-scalar Zval (`Str`, `Arr`, `Obj`) when `l.inline_rc_ok`,
/// avoiding an `extern "C"` call to `helper_clone_to_slot`!
/// `tag_reg_w` must hold the source tag byte. Clobbers x0..x3.
fn emit_clone_non_scalar(
    a: &mut Asm,
    l: &Layout,
    dst_base: u32,
    dst_off: usize,
    src_base: u32,
    src_off: usize,
    tag_reg_w: u32,
) {
    if !l.inline_rc_ok {
        a.add_imm(0, dst_base, dst_off as u32);
        a.add_imm(1, src_base, src_off as u32);
        a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
        return;
    }
    let do_inline = a.new_local();
    let do_helper = a.new_local();
    let done = a.new_local();
    // Str (<= 0x0f), Arr, or Obj all have `*const RcBox` at offset 8 with strong_count at [ptr + 0].
    a.cmp_w_imm(tag_reg_w, 0x0F);
    a.b_cond_local(COND_LO, do_inline);
    a.b_cond_local(COND_EQ, do_inline);
    a.cmp_w_imm(tag_reg_w, l.arr_tag as u32);
    a.b_cond_local(COND_EQ, do_inline);
    a.cmp_w_imm(tag_reg_w, l.obj_tag as u32);
    a.b_cond_local(COND_NE, do_helper);
    a.bind_local(do_inline);
    a.ldp_x(0, 1, src_base, src_off);
    a.stp_x(0, 1, dst_base, dst_off);
    a.ldr_x(2, 1, 0);
    a.add_imm(2, 2, 1);
    a.str_x(2, 1, 0);
    a.b_local(done);
    a.bind_local(do_helper);
    a.add_imm(0, dst_base, dst_off as u32);
    a.add_imm(1, src_base, src_off as u32);
    a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
    a.bind_local(done);
}

/// Emit truthiness test on 16-byte Zval at `[base + off]`.
/// Branches to `if_true` or `if_false`, or `slow` if Undef/Ref/internal-object.
fn emit_truthy_branch(
    a: &mut Asm,
    l: &Layout,
    base: u32,
    off: usize,
    if_true: usize,
    if_false: usize,
    slow: usize,
) {
    a.ldrb(0, base, off + l.tag_off);
    // Null -> false
    a.cmp_w_imm(0, l.null_tag as u32);
    a.b_cond_local(COND_EQ, if_false);
    // Bool -> check bool_val_off
    let not_bool = a.new_local();
    a.cmp_w_imm(0, l.bool_tag as u32);
    a.b_cond_local(COND_NE, not_bool);
    a.ldrb(1, base, off + l.bool_val_off);
    a.cbnz_w_local(1, if_true);
    a.b_local(if_false);
    a.bind_local(not_bool);
    // Long -> check payload != 0
    let not_long = a.new_local();
    a.cmp_w_imm(0, l.long_tag as u32);
    a.b_cond_local(COND_NE, not_long);
    a.ldr_x(1, base, off + l.long_off);
    a.cbnz_x_local(1, if_true);
    a.b_local(if_false);
    a.bind_local(not_long);
    // Undef or Ref -> slow
    a.cmp_w_imm(0, l.undef_tag as u32);
    a.b_cond_local(COND_EQ, slow);
    a.cmp_w_imm(0, l.ref_tag as u32);
    a.b_cond_local(COND_EQ, slow);
    // Str / Arr / Obj / Double -> fast tiny helper_truthy_ptr(ptr)
    a.add_imm(0, base, off as u32);
    a.call_helper(std::mem::offset_of!(HelperTable, truthy_ptr));
    a.cmp_x_imm(0, 2);
    a.b_cond_local(COND_EQ, slow);
    a.cbnz_x_local(0, if_true);
    a.b_local(if_false);
}

// ---------------------------------------------------------------------------
// OpArray Compiler
// ---------------------------------------------------------------------------

pub(crate) fn compile_op_array(
    oa: &OpArray,
    func: &crate::func::Func,
    caller_scope: Option<u32>,
) -> usize {
    let l = layout();
    if !l.valid || oa.ops.is_empty() || oa.ops.len() > 4096 || oa.num_slots > 1024 {
        return 1; // permanently skip
    }
    let is_generator = oa.is_generator
        || oa.ops.iter().any(|op| {
            matches!(
                op.code,
                Opcode::GeneratorCreate
                    | Opcode::Yield
                    | Opcode::YieldFrom
                    | Opcode::GeneratorReturn
            )
        });
    // Always attempt Fast-ABI compilation alongside full JIT for non-generators so
    // callers (including polymorphic sites, static methods, user functions, and
    // callbacks) can hit zero-frame Fast-ABI on the very next invocation!
    if !is_generator && oa.fast_abi_code.get() == 0 {
        let _ = get_or_compile_fast_abi(oa, func, caller_scope);
    }

    let mut a = Asm::new();
    let ops = &oa.ops;
    let nops = ops.len();
    let mut op_offsets = vec![usize::MAX; nops + 1];

    // Precompute earliest backward jump target so early Returns before any loop
    // only reset the prefix of slots actually reachable in `0..=ip`.
    let mut earliest_back_target = nops;
    for (i, op) in ops.iter().enumerate() {
        if matches!(
            op.code,
            Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::Coalesce
                | Opcode::FeResetR
                | Opcode::FeResetRw
                | Opcode::FeFetchR
                | Opcode::FeFetchRw
        ) && (op.jmp as usize) <= i
            && (op.jmp as usize) < earliest_back_target
        {
            earliest_back_target = op.jmp as usize;
        }
    }
    let mut prefix_max_slot = func.num_params();
    let mut prefix_slots = vec![oa.num_slots; nops];
    for (i, op) in ops.iter().enumerate() {
        for operand in [op.op1, op.op2, op.result] {
            if let Operand::Cv(s) | Operand::Tmp(s) = operand {
                let s1 = s as usize + 1;
                if s1 > prefix_max_slot {
                    prefix_max_slot = s1;
                }
            }
        }
        if i < earliest_back_target {
            prefix_slots[i] = (prefix_max_slot as u32).min(oa.num_slots);
        }
    }

    // Labels for shared epilogues
    let lbl_ret_done = a.new_local();
    let lbl_ret_deopt = a.new_local();
    let lbl_real_deopt = a.new_local();
    let lbl_dispatch_ip = a.new_local();

    // --- Prologue: save x19..x25, x29, x30 (9 regs -> 80 bytes stack frame) ---
    a.stp_pre_sp(29, 30, -80);
    a.stp_x(19, 20, 31, 16);
    a.stp_x(21, 22, 31, 32);
    a.stp_x(23, 24, 31, 48);
    a.stp_x(25, 26, 31, 64);

    // Pin registers from ctx (x0)
    a.mov_reg(X_CTX, 0);
    a.ldr_x(X_SLOTS, X_CTX, std::mem::offset_of!(JitCtx, slots));
    a.ldr_x(X_THIS, X_CTX, std::mem::offset_of!(JitCtx, this_ptr));
    a.ldr_x(X_LITS, X_CTX, std::mem::offset_of!(JitCtx, literals));
    a.ldr_x(X_NARGS, X_CTX, std::mem::offset_of!(JitCtx, num_args));
    a.ldr_x(X_HELPERS, X_CTX, std::mem::offset_of!(JitCtx, helpers));
    a.ldr_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );

    // Entry jump: if resume_ip == 0, fall straight into op 0; else dispatch via jump table!
    a.ldr_w(0, X_CTX, std::mem::offset_of!(JitCtx, resume_ip));
    a.cbnz_w_local(0, lbl_dispatch_ip);

    let mut ip = 0usize;
    while ip < nops {
        op_offsets[ip] = a.pos();
        let op = &ops[ip];

        match op.code {
            Opcode::Recv | Opcode::RecvInit => {
                if let Operand::Const(li) = op.op1
                    && let Zval::Long(argno) = oa.literals[li as usize]
                    && argno >= 1
                {
                    let idx = (argno - 1) as usize;
                    if let Some(p) = func.params.get(idx)
                        && !p.by_ref
                    {
                        let slow = a.new_local();
                        let missing = a.new_local();
                        let done = a.new_local();
                        a.cmp_x_imm(X_NARGS, idx as u32);
                        a.b_cond_local(COND_LE, missing);
                        a.ldrb(0, X_SLOTS, idx * 16 + l.tag_off);
                        a.cmp_w_imm(0, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        if let Some(ty) = p.ty.as_ref() {
                            let cached_cid = oa.param_ce_cache.get(idx).map_or(0, |c| c.get());
                            if !emit_type_check(
                                &mut a,
                                l,
                                ty,
                                X_SLOTS,
                                idx * 16,
                                done,
                                slow,
                                false,
                                cached_cid,
                            ) {
                                a.b_local(slow);
                            }
                        } else {
                            a.b_local(done);
                        }
                        a.bind_local(missing);
                        if op.code == Opcode::RecvInit
                            && let Operand::Const(di) = op.op2
                        {
                            emit_check_slot_scalar(&mut a, l, idx as u32, 0, slow);
                            let def = &oa.literals[di as usize];
                            if matches!(
                                def,
                                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                            ) {
                                a.ldp_x(0, 1, X_LITS, di as usize * 16);
                                a.stp_x(0, 1, X_SLOTS, idx * 16);
                            } else {
                                a.add_imm(0, X_SLOTS, (idx * 16) as u32);
                                a.add_imm(1, X_LITS, di * 16);
                                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                            }
                            a.b_local(done);
                        }
                        a.bind_local(slow);
                        emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                        a.bind_local(done);
                        ip += 1;
                        continue;
                    }
                }
            }

            Opcode::VerifyReturnType
                if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && (op.result.is_unused() || matches!(op.result, Operand::Tmp(_))) =>
            {
                if let Some(ty) = func.ret_type.as_ref() {
                    let (base, off) = match op.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                        Operand::Const(i) => (X_LITS, i as usize * 16),
                        _ => unreachable!(),
                    };
                    let slow = a.new_local();
                    let verified = a.new_local();
                    let done = a.new_local();
                    if let Operand::Tmp(dst) = op.result
                        && op.result != op.op1
                    {
                        emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                    }
                    let cached_cid = oa.ret_ce_cache.get();
                    if !emit_type_check(&mut a, l, ty, base, off, verified, slow, false, cached_cid)
                    {
                        a.b_local(slow);
                    }
                    a.bind_local(verified);
                    if let Operand::Tmp(dst) = op.result
                        && op.result != op.op1
                    {
                        match op.op1 {
                            Operand::Tmp(ti) => {
                                a.ldp_x(1, 2, X_SLOTS, ti as usize * 16);
                                a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                                emit_store_undef(&mut a, l, ti);
                            }
                            Operand::Cv(si) => {
                                a.add_imm(0, X_SLOTS, dst * 16);
                                a.add_imm(1, X_SLOTS, si * 16);
                                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                            }
                            Operand::Const(ci) => {
                                a.add_imm(0, X_SLOTS, dst * 16);
                                a.add_imm(1, X_LITS, ci * 16);
                                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                            }
                            _ => unreachable!(),
                        }
                    }
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::Nop | Opcode::Ticks => {
                ip += 1;
                continue;
            }

            Opcode::Jmp => {
                let target = op.jmp as usize;
                if target <= ip {
                    // Backward jump: decrement timeout_countdown
                    let ok = a.new_local();
                    a.sub_imm(X_TIMEOUT, X_TIMEOUT, 1);
                    a.cbnz_x_local(X_TIMEOUT, ok);
                    a.str_x(
                        X_TIMEOUT,
                        X_CTX,
                        std::mem::offset_of!(JitCtx, timeout_countdown),
                    );
                    a.mov_reg(0, X_CTX);
                    a.mov_u64(1, target as u64);
                    a.call_helper(std::mem::offset_of!(HelperTable, timer_tick));
                    a.cbnz_x_local(0, lbl_ret_done);
                    a.ldr_x(
                        X_TIMEOUT,
                        X_CTX,
                        std::mem::offset_of!(JitCtx, timeout_countdown),
                    );
                    a.bind_local(ok);
                }
                a.b_op(target);
                ip += 1;
                continue;
            }

            Opcode::JmpZ | Opcode::JmpNz => {
                let is_jmpz = op.code == Opcode::JmpZ;
                let target = op.jmp as usize;
                let next = ip + 1;
                let slow = a.new_local();
                let taken = a.new_local();
                let not_taken = a.new_local();

                let src_info = match op.op1 {
                    Operand::Cv(i) => Some((X_SLOTS, i as usize * 16, None)),
                    Operand::Tmp(i) => Some((X_SLOTS, i as usize * 16, Some(i))),
                    Operand::Const(i) => Some((X_LITS, i as usize * 16, None)),
                    _ => None,
                };
                if let Some((base, off, tmp_slot)) = src_info {
                    if is_jmpz {
                        emit_truthy_branch(&mut a, l, base, off, not_taken, taken, slow);
                    } else {
                        emit_truthy_branch(&mut a, l, base, off, taken, not_taken, slow);
                    }
                    // Taken path
                    a.bind_local(taken);
                    if let Some(ti) = tmp_slot {
                        let skip_drop = a.new_local();
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.sub_imm(1, 1, l.scalar_min as u32);
                        a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, skip_drop);
                        emit_store_undef(&mut a, l, ti);
                        let after_clear = a.new_local();
                        a.b_local(after_clear);
                        a.bind_local(skip_drop);
                        a.add_imm(0, X_SLOTS, ti * 16);
                        a.call_helper(std::mem::offset_of!(HelperTable, drop_slot));
                        a.bind_local(after_clear);
                    }
                    if target <= ip {
                        let ok = a.new_local();
                        a.sub_imm(X_TIMEOUT, X_TIMEOUT, 1);
                        a.cbnz_x_local(X_TIMEOUT, ok);
                        a.str_x(
                            X_TIMEOUT,
                            X_CTX,
                            std::mem::offset_of!(JitCtx, timeout_countdown),
                        );
                        a.mov_reg(0, X_CTX);
                        a.mov_u64(1, target as u64);
                        a.call_helper(std::mem::offset_of!(HelperTable, timer_tick));
                        a.cbnz_x_local(0, lbl_ret_done);
                        a.ldr_x(
                            X_TIMEOUT,
                            X_CTX,
                            std::mem::offset_of!(JitCtx, timeout_countdown),
                        );
                        a.bind_local(ok);
                    }
                    a.b_op(target);

                    // Not-taken path
                    a.bind_local(not_taken);
                    if let Some(ti) = tmp_slot {
                        let need_drop = a.new_local();
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.sub_imm(1, 1, l.scalar_min as u32);
                        a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, need_drop);
                        emit_store_undef(&mut a, l, ti);
                        a.b_op(next);
                        a.bind_local(need_drop);
                        a.add_imm(0, X_SLOTS, ti * 16);
                        a.call_helper(std::mem::offset_of!(HelperTable, drop_slot));
                    }
                    a.b_op(next);

                    // Slow path
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                }
            }

            Opcode::Assign
                if op.result.is_unused()
                    && op.op2 != Operand::Path
                    && matches!(op.op1, Operand::Cv(_)) =>
            {
                let Operand::Cv(dst) = op.op1 else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                match op.op2 {
                    Operand::Const(ci) => {
                        emit_prepare_assign_dst(&mut a, l, dst, slow);
                        let src_lit = &oa.literals[ci as usize];
                        if matches!(
                            src_lit,
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        } else if l.inline_rc_ok && matches!(src_lit, Zval::Str(_) | Zval::Arr(_)) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.ldr_x(2, 1, 0);
                            a.add_imm(2, 2, 1);
                            a.str_x(2, 1, 0);
                        } else {
                            a.add_imm(0, X_SLOTS, dst * 16);
                            a.add_imm(1, X_LITS, ci * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                        a.b_local(done);
                    }
                    Operand::Tmp(ti) => {
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        emit_prepare_assign_dst(&mut a, l, dst, slow);
                        // Move 16 bytes from Tmp to Cv, set Tmp to Undef (zero refcount!)
                        a.ldp_x(2, 3, X_SLOTS, ti as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, ti);
                        a.b_local(done);
                    }
                    Operand::Cv(si) if si != dst => {
                        a.ldrb(1, X_SLOTS, si as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        emit_prepare_assign_dst(&mut a, l, dst, slow);
                        a.ldrb(1, X_SLOTS, si as usize * 16 + l.tag_off);
                        let non_scalar = a.new_local();
                        a.sub_imm(2, 1, l.scalar_min as u32);
                        a.cmp_w_imm(2, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, non_scalar);
                        a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        a.b_local(done);
                        a.bind_local(non_scalar);
                        emit_clone_non_scalar(
                            &mut a,
                            l,
                            X_SLOTS,
                            dst as usize * 16,
                            X_SLOTS,
                            si as usize * 16,
                            1,
                        );
                        a.b_local(done);
                    }
                    _ => {
                        emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                        ip += 1;
                        continue;
                    }
                }
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::QmAssign
                if matches!(op.result, Operand::Tmp(_) | Operand::Cv(_))
                    && matches!(op.op1, Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)) =>
            {
                let dst = match op.result {
                    Operand::Tmp(i) | Operand::Cv(i) => i,
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                match op.op1 {
                    Operand::Const(ci) => {
                        let src_lit = &oa.literals[ci as usize];
                        if matches!(
                            src_lit,
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        } else if l.inline_rc_ok && matches!(src_lit, Zval::Str(_) | Zval::Arr(_)) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.ldr_x(2, 1, 0);
                            a.add_imm(2, 2, 1);
                            a.str_x(2, 1, 0);
                        } else {
                            a.add_imm(0, X_SLOTS, dst * 16);
                            a.add_imm(1, X_LITS, ci * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    }
                    Operand::Tmp(ti) => {
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.ldp_x(2, 3, X_SLOTS, ti as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, ti);
                    }
                    Operand::Cv(si) => {
                        a.ldrb(1, X_SLOTS, si as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        let non_scalar = a.new_local();
                        a.sub_imm(2, 1, l.scalar_min as u32);
                        a.cmp_w_imm(2, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, non_scalar);
                        a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        a.b_local(done);
                        a.bind_local(non_scalar);
                        a.add_imm(0, X_SLOTS, dst * 16);
                        a.add_imm(1, X_SLOTS, si * 16);
                        a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                    }
                    _ => unreachable!(),
                }
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::Free => {
                if let Operand::Tmp(ti) = op.op1 {
                    let need_drop = a.new_local();
                    let done = a.new_local();
                    a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                    a.sub_imm(0, 0, l.scalar_min as u32);
                    a.cmp_w_imm(0, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, need_drop);
                    emit_store_undef(&mut a, l, ti);
                    a.b_local(done);
                    a.bind_local(need_drop);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                }
                ip += 1;
                continue;
            }

            Opcode::FetchObjR | Opcode::FetchObjIs
                if op.ext != 0 && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                // Check 2-way polymorphic property cache matching caller_scope, or statically
                // seed `$this->prop` from `caller_scope` even on cold branches!
                let (r_opt, p_opt) = oa.property_cache.peek_two(op.ext);
                let mut c0 = r_opt.filter(|(_, sc, _)| *sc == caller_scope);
                let c1 = p_opt.filter(|(_, sc, _)| *sc == caller_scope);
                if c0.is_none()
                    && op.op1 == Operand::Unused
                    && let Some(sid) = caller_scope
                    && let Operand::Const(ci) = op.op2
                    && let Zval::Str(prop_name) = &oa.literals[ci as usize]
                {
                    let ce = crate::class::class_by_id(sid);
                    if let Some(info) = ce.props.get(prop_name)
                        && info.flags & crate::func::acc::STATIC == 0
                        && info.hooks[0].is_none()
                        && (info.flags & crate::func::acc::PRIVATE == 0 || info.ce == sid)
                    {
                        c0 = Some((sid, caller_scope, info.slot));
                    }
                }
                if let Some((expected_ce_id, _, prop_slot)) = c0
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_) | Operand::Tmp(_))
                {
                    let slow = a.new_local();
                    let done = a.new_local();
                    let tmp_recv = match op.op1 {
                        Operand::Tmp(ti) => Some(ti),
                        _ => None,
                    };
                    // Load *const ZObject into x2
                    match op.op1 {
                        Operand::Unused => {
                            a.cbz_x_local(X_THIS, slow);
                            a.mov_reg(2, X_THIS);
                        }
                        Operand::Cv(si) => {
                            a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                            if l.rc_box_bias != 0 {
                                a.add_imm(2, 2, l.rc_box_bias as u32);
                            }
                        }
                        Operand::Tmp(ti) => {
                            if !l.inline_rc_ok {
                                a.b_local(slow);
                            }
                            a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.ldr_x(7, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
                            // Only fast-path Tmp receiver when strong > 1 (no dtor on consume!)
                            a.ldr_x(8, 7, 0);
                            a.cmp_x_imm(8, 1);
                            a.b_cond_local(COND_EQ, slow);
                            if l.rc_box_bias != 0 {
                                a.add_imm(2, 7, l.rc_box_bias as u32);
                            } else {
                                a.mov_reg(2, 7);
                            }
                        }
                        _ => unreachable!(),
                    }
                    // Check ce.id == expected_ce_id (or 2nd polymorphic entry c1!)
                    a.ldr_x(3, 2, l.zobj_ce_off);
                    a.ldr_w(4, 3, l.ce_id_off);
                    let load_prop = a.new_local();
                    a.cmp_w_imm(4, expected_ce_id);
                    if let Some((ce_id_2, _, prop_slot_2)) = c1 {
                        let try_c1 = a.new_local();
                        a.b_cond_local(COND_NE, try_c1);
                        a.mov_u64(6, (prop_slot as usize * 16) as u64);
                        a.b_local(load_prop);
                        a.bind_local(try_c1);
                        a.cmp_w_imm(4, ce_id_2);
                        a.b_cond_local(COND_NE, slow);
                        a.mov_u64(6, (prop_slot_2 as usize * 16) as u64);
                    } else {
                        a.b_cond_local(COND_NE, slow);
                        a.mov_u64(6, (prop_slot as usize * 16) as u64);
                    }
                    a.bind_local(load_prop);
                    // Check flags & PROPERTY_CACHE_BLOCKED_FLAGS == 0
                    a.ldr_w(4, 2, l.zobj_flags_off);
                    a.mov_u64(5, l.prop_blocked_flags as u64);
                    a.tst_w_reg(4, 5);
                    a.b_cond_local(COND_NE, slow);
                    // Check props RefCell borrow == 0
                    a.ldr_x(4, 2, l.zobj_props_borrow_off);
                    a.cbnz_x_local(4, slow);
                    // Load props.as_ptr() + prop_off into x3
                    a.ldr_x(3, 2, l.zobj_props_ptr_off);
                    a.emit(0x8B00_0000 | (6 << 16) | (3 << 5) | 3); // ADD x3, x3, x6
                    // Load tag byte of props[prop_slot]
                    a.ldrb(4, 3, l.tag_off);
                    a.cmp_w_imm(4, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(4, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    // All bailout checks on receiver & property have passed.
                    // Now validate & prepare `dst` (scalar OR shared Str/Arr/Obj with strong > 1).
                    if tmp_recv != Some(dst) {
                        let dst_ok = a.new_local();
                        let check_dst_rc = a.new_local();
                        let dec_dst_rc = a.new_local();
                        a.ldrb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                        a.sub_imm(5, 0, l.scalar_min as u32);
                        a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, check_dst_rc);
                        a.b_local(dst_ok);
                        a.bind_local(check_dst_rc);
                        if l.inline_rc_ok {
                            a.cmp_w_imm(0, 0x0F);
                            a.b_cond_local(COND_LO, dec_dst_rc);
                            a.b_cond_local(COND_EQ, dec_dst_rc);
                            a.cmp_w_imm(0, l.arr_tag as u32);
                            a.b_cond_local(COND_EQ, dec_dst_rc);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.bind_local(dec_dst_rc);
                            a.ldr_x(5, X_SLOTS, dst as usize * 16 + 8);
                            a.ldr_x(6, 5, 0);
                            a.cmp_x_imm(6, 1);
                            a.b_cond_local(COND_EQ, slow);
                            a.sub_imm(6, 6, 1);
                            a.str_x(6, 5, 0);
                        } else {
                            a.b_local(slow);
                        }
                        a.bind_local(dst_ok);
                    }
                    // If receiver was Tmp(ti), save rc_box ptr in x15 before writing dst
                    // (in case dst == ti!) and release receiver ref after copying property!
                    if let Some(ti) = tmp_recv {
                        a.ldr_x(15, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
                        if ti != dst {
                            emit_store_undef(&mut a, l, ti);
                        }
                    }
                    // Scalar property -> direct 16-byte copy, ZERO function call!
                    let non_scalar = a.new_local();
                    let after_copy = a.new_local();
                    a.sub_imm(5, 4, l.scalar_min as u32);
                    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, non_scalar);
                    a.ldp_x(0, 1, 3, 0);
                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                    a.b_local(after_copy);
                    // Non-scalar property (Str/Arr/Obj) -> inline 5-instruction Rc inc!
                    a.bind_local(non_scalar);
                    emit_clone_non_scalar(&mut a, l, X_SLOTS, dst as usize * 16, 3, 0, 4);
                    a.bind_local(after_copy);
                    if tmp_recv.is_some() {
                        // Release strong > 1 on Tmp receiver (cannot trigger dtor!)
                        a.ldr_x(8, 15, 0);
                        a.sub_imm(8, 8, 1);
                        a.str_x(8, 15, 0);
                    }
                    a.b_local(done);
                    // Slow fallback
                    a.bind_local(slow);
                    emit_fast_seq_helper(
                        &mut a,
                        ip as u32,
                        std::mem::offset_of!(HelperTable, fetch_obj),
                        lbl_ret_done,
                        lbl_ret_deopt,
                    );
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fetch_obj),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::IssetIsEmptyCv
                if (op.ext & 1 == 0)
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let slow = a.new_local();
                let is_false = a.new_local();
                let is_true = a.new_local();
                let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                if !fused {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, is_false);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_false);
                a.b_local(is_true);

                if fused {
                    let br = &ops[ip + 1];
                    let target = br.jmp as usize;
                    let fall = ip + 2;
                    a.bind_local(is_true);
                    if br.code == Opcode::JmpNz {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(is_false);
                    if br.code == Opcode::JmpZ {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                } else {
                    let done = a.new_local();
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::TypeCheck
                if matches!(op.op1, Operand::Cv(_)) && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mask = op.ext & !FUSE_NEXT_BRANCH;
                // Handle the common single-type checks inline: NULL, BOOL, LONG, DOUBLE, STRING, ARRAY, OBJECT
                let target_tag = match mask {
                    m if m == crate::types::mask::NULL => Some((l.null_tag, l.null_tag)),
                    m if m == crate::types::mask::BOOL => Some((l.bool_tag, l.bool_tag)),
                    m if m == crate::types::mask::LONG => Some((l.long_tag, l.long_tag)),
                    m if m == crate::types::mask::DOUBLE => Some((l.double_tag, l.double_tag)),
                    m if m == crate::types::mask::ARRAY => Some((l.arr_tag, l.arr_tag)),
                    m if m == crate::types::mask::OBJECT => Some((l.obj_tag, l.obj_tag)),
                    m if m == crate::types::mask::STRING => Some((0x00, 0x0F)),
                    _ => None,
                };
                if let Some((tmin, tmax)) = target_tag {
                    let slow = a.new_local();
                    let is_true = a.new_local();
                    let is_false = a.new_local();
                    let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                    if !fused {
                        emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                    }
                    a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                    a.cmp_w_imm(0, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(0, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    if tmin == tmax {
                        a.cmp_w_imm(0, tmin as u32);
                        a.b_cond_local(COND_EQ, is_true);
                    } else {
                        a.cmp_w_imm(0, tmax as u32);
                        a.b_cond_local(COND_LO, is_true);
                        a.cmp_w_imm(0, tmax as u32);
                        a.b_cond_local(COND_EQ, is_true);
                    }
                    a.b_local(is_false);

                    if fused {
                        let br = &ops[ip + 1];
                        let target = br.jmp as usize;
                        let fall = ip + 2;
                        a.bind_local(is_true);
                        if br.code == Opcode::JmpNz {
                            a.b_op(target);
                        } else {
                            a.b_op(fall);
                        }
                        a.bind_local(is_false);
                        if br.code == Opcode::JmpZ {
                            a.b_op(target);
                        } else {
                            a.b_op(fall);
                        }
                        a.bind_local(slow);
                        emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                        ip += 2;
                        if ip <= nops {
                            op_offsets[ip - 1] = a.pos();
                        }
                        continue;
                    } else {
                        let done = a.new_local();
                        a.bind_local(is_true);
                        a.mov_u64(1, 1);
                        emit_store_bool(&mut a, l, dst, 1);
                        a.b_local(done);
                        a.bind_local(is_false);
                        a.mov_u64(1, 0);
                        emit_store_bool(&mut a, l, dst, 1);
                        a.b_local(done);
                        a.bind_local(slow);
                        emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                        a.bind_local(done);
                        ip += 1;
                        continue;
                    }
                }
            }

            Opcode::IsIdentical | Opcode::IsNotIdentical
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let invert = op.code == Opcode::IsNotIdentical;
                let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                let slow = a.new_local();
                let is_eq = a.new_local();
                let is_ne = a.new_local();
                if !fused {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                // Fast inline Null/Bool/Long check, else helper_identical_ptrs
                a.ldrb(0, b1, o1 + l.tag_off);
                a.ldrb(1, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(1, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(1, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                // Preserve immediate destructor timing if a Tmp operand holds Arr/Obj/Resource.
                if matches!(op.op1, Operand::Tmp(_)) {
                    let t1_ok = a.new_local();
                    a.cmp_w_imm(0, 0x0F);
                    a.b_cond_local(COND_LO, t1_ok);
                    a.cmp_w_imm(0, 0x0F);
                    a.b_cond_local(COND_EQ, t1_ok);
                    a.sub_imm(5, 0, l.scalar_min as u32);
                    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, slow);
                    a.bind_local(t1_ok);
                }
                if matches!(op.op2, Operand::Tmp(_)) {
                    let t2_ok = a.new_local();
                    a.cmp_w_imm(1, 0x0F);
                    a.b_cond_local(COND_LO, t2_ok);
                    a.cmp_w_imm(1, 0x0F);
                    a.b_cond_local(COND_EQ, t2_ok);
                    a.sub_imm(5, 1, l.scalar_min as u32);
                    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, slow);
                    a.bind_local(t2_ok);
                }
                // Fast inline Str-vs-non-Str and Str-pointer-equality before helper_identical_ptrs
                let check_str = a.new_local();
                let call_hlp = a.new_local();
                a.cmp_w_imm(0, 0x0F);
                a.b_cond_local(COND_LO, check_str);
                a.b_cond_local(COND_EQ, check_str);
                a.cmp_w_reg(0, 1);
                a.b_cond_local(COND_NE, is_ne);
                // Tags equal and non-string:
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_eq);
                let not_bool = a.new_local();
                a.cmp_w_imm(0, l.bool_tag as u32);
                a.b_cond_local(COND_NE, not_bool);
                a.ldrb(2, b1, o1 + l.bool_val_off);
                a.ldrb(3, b2, o2 + l.bool_val_off);
                a.cmp_w_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_bool);
                let not_long = a.new_local();
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, not_long);
                a.ldr_x(2, b1, o1 + l.long_off);
                a.ldr_x(3, b2, o2 + l.long_off);
                a.cmp_x_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_long);
                a.b_local(call_hlp);
                // op1 is Str (tag <= 0x0f): if op2 is not Str -> is_ne; if same tag & ptr -> is_eq!
                a.bind_local(check_str);
                a.cmp_w_imm(1, 0x0F);
                a.b_cond_local(COND_HI, is_ne);
                a.cmp_w_reg(0, 1);
                a.b_cond_local(COND_NE, call_hlp);
                a.ldr_x(2, b1, o1 + 8);
                a.ldr_x(3, b2, o2 + 8);
                a.cmp_x_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.bind_local(call_hlp);
                a.add_imm(0, b1, o1 as u32);
                a.add_imm(1, b2, o2 as u32);
                a.call_helper(std::mem::offset_of!(HelperTable, identical_ptrs));
                a.cmp_x_imm(0, 2);
                a.b_cond_local(COND_EQ, slow);
                a.cbnz_x_local(0, is_eq);
                a.b_local(is_ne);

                let (is_true, is_false) = if invert {
                    (is_ne, is_eq)
                } else {
                    (is_eq, is_ne)
                };
                if fused {
                    let br = &ops[ip + 1];
                    let target = br.jmp as usize;
                    let fall = ip + 2;
                    a.bind_local(is_true);
                    if br.code == Opcode::JmpNz {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(is_false);
                    if br.code == Opcode::JmpZ {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                } else {
                    let done = a.new_local();
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::IsEqual | Opcode::IsNotEqual
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let invert = op.code == Opcode::IsNotEqual;
                let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                let slow = a.new_local();
                let is_eq = a.new_local();
                let is_ne = a.new_local();
                if !fused {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.ldrb(0, b1, o1 + l.tag_off);
                a.ldrb(1, b2, o2 + l.tag_off);
                // Fast path: identical scalar tags (Long/Bool/Null); everything else bails to slow.
                a.cmp_w_reg(0, 1);
                a.b_cond_local(COND_NE, slow);
                let not_long = a.new_local();
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, not_long);
                a.ldr_x(2, b1, o1 + l.long_off);
                a.ldr_x(3, b2, o2 + l.long_off);
                a.cmp_x_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_long);
                let not_bool = a.new_local();
                a.cmp_w_imm(0, l.bool_tag as u32);
                a.b_cond_local(COND_NE, not_bool);
                a.ldrb(2, b1, o1 + l.bool_val_off);
                a.ldrb(3, b2, o2 + l.bool_val_off);
                a.cmp_w_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_bool);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(slow);

                let (is_true, is_false) = if invert {
                    (is_ne, is_eq)
                } else {
                    (is_eq, is_ne)
                };
                if fused {
                    let br = &ops[ip + 1];
                    let target = br.jmp as usize;
                    let fall = ip + 2;
                    a.bind_local(is_true);
                    if br.code == Opcode::JmpNz {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(is_false);
                    if br.code == Opcode::JmpZ {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                } else {
                    let done = a.new_local();
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::BoolNot
                if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.bool_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldrb(1, X_SLOTS, si as usize * 16 + l.bool_val_off);
                a.eor_w_1(1, 1);
                if is_tmp {
                    emit_store_undef(&mut a, l, si);
                }
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::Add | Opcode::Sub
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                let tmp1 = match op.op1 {
                    Operand::Tmp(i) => Some(i),
                    _ => None,
                };
                let tmp2 = match op.op2 {
                    Operand::Tmp(i) => Some(i),
                    _ => None,
                };
                if tmp1 != Some(dst) && tmp2 != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.ldrb(0, b1, o1 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, b1, o1 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                if op.code == Opcode::Add {
                    a.adds_reg(1, 1, 2);
                } else {
                    a.subs_reg(1, 1, 2);
                }
                a.b_cond_local(COND_VS, slow);
                if let Some(ti) = tmp1
                    && ti != dst
                {
                    emit_store_undef(&mut a, l, ti);
                }
                if let Some(ti) = tmp2
                    && ti != dst
                    && tmp2 != tmp1
                {
                    emit_store_undef(&mut a, l, ti);
                }
                a.mov_u64(0, l.long_tag as u64);
                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                a.str_x(1, X_SLOTS, dst as usize * 16 + l.long_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::AssignOp
                if op.result.is_unused()
                    && (op.ext == Opcode::Add as u32 || op.ext == Opcode::Sub as u32)
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Cv(dst) = op.op1 else {
                    unreachable!()
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let done = a.new_local();
                a.ldrb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, X_SLOTS, dst as usize * 16 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                if op.ext == Opcode::Add as u32 {
                    a.adds_reg(1, 1, 2);
                } else {
                    a.subs_reg(1, 1, 2);
                }
                a.b_cond_local(COND_VS, slow);
                if let Operand::Tmp(ti) = op.op2 {
                    emit_store_undef(&mut a, l, ti);
                }
                a.str_x(1, X_SLOTS, dst as usize * 16 + l.long_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let cond = if op.code == Opcode::IsSmaller {
                    COND_LT
                } else {
                    COND_LE
                };
                let tmp1 = match op.op1 {
                    Operand::Tmp(i) => Some(i),
                    _ => None,
                };
                let tmp2 = match op.op2 {
                    Operand::Tmp(i) => Some(i),
                    _ => None,
                };
                let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                let slow = a.new_local();
                let is_true = a.new_local();
                let is_false = a.new_local();
                if !fused && tmp1 != Some(dst) && tmp2 != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.ldrb(0, b1, o1 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, b1, o1 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                if let Some(ti) = tmp1 {
                    emit_store_undef(&mut a, l, ti);
                }
                if let Some(ti) = tmp2
                    && tmp2 != tmp1
                {
                    emit_store_undef(&mut a, l, ti);
                }
                a.cmp_x_reg(1, 2);
                a.b_cond_local(cond, is_true);
                a.b_local(is_false);

                if fused {
                    let br = &ops[ip + 1];
                    let target = br.jmp as usize;
                    let fall = ip + 2;
                    a.bind_local(is_true);
                    if br.code == Opcode::JmpNz {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(is_false);
                    if br.code == Opcode::JmpZ {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                } else {
                    let done = a.new_local();
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::PreDec | Opcode::PostDec
                if op.result.is_unused() && matches!(op.op1, Operand::Cv(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.mov_u64(2, 1);
                a.subs_reg(1, 1, 2);
                a.b_cond_local(COND_VS, slow);
                a.str_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::BwAnd | Opcode::BwOr | Opcode::BwXor
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                a.ldrb(0, b1, o1 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, b1, o1 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                match op.code {
                    // AND X1, X1, X2
                    Opcode::BwAnd => a.emit(0x8A00_0000 | (2 << 16) | (1 << 5) | 1),
                    // ORR X1, X1, X2
                    Opcode::BwOr => a.emit(0xAA00_0000 | (2 << 16) | (1 << 5) | 1),
                    // EOR X1, X1, X2
                    Opcode::BwXor => a.emit(0xCA00_0000 | (2 << 16) | (1 << 5) | 1),
                    _ => unreachable!(),
                }
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    emit_store_undef(&mut a, l, ti);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                    && op.op2 != op.op1
                {
                    emit_store_undef(&mut a, l, ti);
                }
                a.mov_u64(0, l.long_tag as u64);
                if l.long_off == 8 {
                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                } else {
                    a.stp_x(1, 0, X_SLOTS, dst as usize * 16);
                }
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::Coalesce
                if l.inline_rc_ok
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_) | Operand::Cv(_)) =>
            {
                let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
                    unreachable!()
                };
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let target = op.jmp as usize;
                let slow = a.new_local();
                let fall = a.new_local();
                if !is_tmp || si != dst {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, fall);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, fall);
                if is_tmp {
                    if si != dst {
                        a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                        a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, si);
                    }
                    a.b_op(target);
                } else {
                    let non_sc = a.new_local();
                    a.sub_imm(1, 0, l.scalar_min as u32);
                    a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, non_sc);
                    a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                    a.b_op(target);
                    a.bind_local(non_sc);
                    let do_rc = a.new_local();
                    a.cmp_w_imm(0, 0x0F);
                    a.b_cond_local(COND_LS, do_rc);
                    a.cmp_w_imm(0, l.arr_tag as u32);
                    a.b_cond_local(COND_EQ, do_rc);
                    a.cmp_w_imm(0, l.obj_tag as u32);
                    a.b_cond_local(COND_NE, slow);
                    a.bind_local(do_rc);
                    a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                    a.ldr_x(4, 1, 0);
                    a.add_imm(4, 4, 1);
                    a.str_x(4, 1, 0);
                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                    a.b_op(target);
                }
                a.bind_local(slow);
                emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                a.bind_local(fall);
                if is_tmp {
                    emit_store_undef(&mut a, l, si);
                }
                ip += 1;
                continue;
            }

            Opcode::Case | Opcode::CaseStrict
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (Operand::Cv(s1) | Operand::Tmp(s1)) = op.op1 else {
                    unreachable!()
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let is_eq = a.new_local();
                let is_ne = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                a.ldrb(0, X_SLOTS, s1 as usize * 16 + l.tag_off);
                a.ldrb(1, b2, o2 + l.tag_off);
                let same_tag = a.new_local();
                a.cmp_w_reg(0, 1);
                a.b_cond_local(COND_EQ, same_tag);
                if op.code == Opcode::CaseStrict {
                    a.cmp_w_imm(0, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(0, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(1, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(1, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(0, 0x0F);
                    a.b_cond_local(COND_HI, is_ne);
                    a.cmp_w_imm(1, 0x0F);
                    a.b_cond_local(COND_HI, is_ne);
                }
                a.b_local(slow);
                a.bind_local(same_tag);
                let not_long = a.new_local();
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, not_long);
                a.ldr_x(2, X_SLOTS, s1 as usize * 16 + l.long_off);
                a.ldr_x(3, b2, o2 + l.long_off);
                a.cmp_x_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_long);
                let not_bool = a.new_local();
                a.cmp_w_imm(0, l.bool_tag as u32);
                a.b_cond_local(COND_NE, not_bool);
                a.ldrb(2, X_SLOTS, s1 as usize * 16 + l.bool_val_off);
                a.ldrb(3, b2, o2 + l.bool_val_off);
                a.cmp_w_reg(2, 3);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(is_ne);
                a.bind_local(not_bool);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_eq);
                a.b_local(slow);
                a.bind_local(is_eq);
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(is_ne);
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::IssetIsEmptyPropObj
                if op.ext == 0
                    && op.op1 == Operand::Unused
                    && let Operand::Const(ci) = op.op2
                    && let Operand::Tmp(dst) = op.result
                    && let Some(sid) = caller_scope
                    && let Zval::Str(prop_name) = &oa.literals[ci as usize] =>
            {
                let ce = crate::class::class_by_id(sid);
                if let Some(info) = ce.props.get(prop_name)
                    && info.flags & crate::func::acc::STATIC == 0
                    && info.hooks[0].is_none()
                    && (info.flags & crate::func::acc::PRIVATE == 0 || info.ce == sid)
                {
                    let slow = a.new_local();
                    let ret_true = a.new_local();
                    let ret_false = a.new_local();
                    let done = a.new_local();
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                    a.cbz_x_local(X_THIS, slow);
                    a.ldr_x(3, X_THIS, l.zobj_ce_off);
                    a.ldr_w(4, 3, l.ce_id_off);
                    a.cmp_w_imm(4, sid);
                    a.b_cond_local(COND_NE, slow);
                    a.ldr_w(4, X_THIS, l.zobj_flags_off);
                    a.mov_u64(
                        5,
                        (l.prop_blocked_flags | crate::object::oflags::HAS_UNSET_PROP) as u64,
                    );
                    a.tst_w_reg(4, 5);
                    a.b_cond_local(COND_NE, slow);
                    a.ldr_x(4, X_THIS, l.zobj_props_borrow_off);
                    a.cmp_x_imm(4, 0);
                    a.b_cond_local(COND_LT, slow);
                    a.ldr_x(3, X_THIS, l.zobj_props_ptr_off);
                    a.ldrb(0, 3, info.slot as usize * 16 + l.tag_off);
                    a.cmp_w_imm(0, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, slow);
                    a.cmp_w_imm(0, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, ret_false);
                    a.cmp_w_imm(0, l.null_tag as u32);
                    a.b_cond_local(COND_EQ, ret_false);
                    a.b_local(ret_true);
                    a.bind_local(ret_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(ret_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::PreInc if op.result.is_unused() && matches!(op.op1, Operand::Cv(_)) => {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.mov_u64(2, 1);
                a.adds_reg(1, 1, 2);
                a.b_cond_local(COND_VS, slow);
                a.str_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::Cast
                if matches!(op.ext, CAST_STRING | CAST_LONG | CAST_BOOL)
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                if !is_tmp || si != dst {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                match op.ext {
                    CAST_LONG => {
                        a.cmp_w_imm(0, l.long_tag as u32);
                        a.b_cond_local(COND_NE, slow);
                        if !is_tmp || si != dst {
                            a.ldp_x(1, 2, X_SLOTS, si as usize * 16);
                            a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                            if is_tmp {
                                emit_store_undef(&mut a, l, si);
                            }
                        }
                    }
                    CAST_STRING => {
                        a.cmp_w_imm(0, 0x0F);
                        a.b_cond_local(COND_HI, slow);
                        if is_tmp {
                            if si != dst {
                                a.ldp_x(1, 2, X_SLOTS, si as usize * 16);
                                a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                                emit_store_undef(&mut a, l, si);
                            }
                        } else {
                            a.add_imm(0, X_SLOTS, dst * 16);
                            a.add_imm(1, X_SLOTS, si * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    }
                    CAST_BOOL => {
                        if is_tmp {
                            // Only inline Tmp -> Bool for scalar Tmp (no dtor on consume).
                            a.sub_imm(1, 0, l.scalar_min as u32);
                            a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                            a.b_cond_local(COND_HI, slow);
                        }
                        let is_t = a.new_local();
                        let is_f = a.new_local();
                        emit_truthy_branch(&mut a, l, X_SLOTS, si as usize * 16, is_t, is_f, slow);
                        a.bind_local(is_t);
                        if is_tmp && si != dst {
                            emit_store_undef(&mut a, l, si);
                        }
                        a.mov_u64(1, 1);
                        emit_store_bool(&mut a, l, dst, 1);
                        a.b_local(done);
                        a.bind_local(is_f);
                        if is_tmp && si != dst {
                            emit_store_undef(&mut a, l, si);
                        }
                        a.mov_u64(1, 0);
                        emit_store_bool(&mut a, l, dst, 1);
                    }
                    _ => unreachable!(),
                }
                a.b_local(done);
                a.bind_local(slow);
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fast_cast),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::Cast => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fast_cast),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::InstanceOf
                if matches!(op.op2, Operand::Const(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let fused = op.ext & FUSE_NEXT_BRANCH != 0 && ip + 1 < nops;
                let slow = a.new_local();
                let is_true = a.new_local();
                let is_false = a.new_local();
                if !fused && (!is_tmp || si != dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow);
                if is_tmp {
                    let check_obj = a.new_local();
                    a.sub_imm(1, 0, l.scalar_min as u32);
                    a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, check_obj);
                    emit_store_undef(&mut a, l, si);
                    a.b_local(is_false);
                    a.bind_local(check_obj);
                    if !l.inline_rc_ok {
                        a.b_local(slow);
                    }
                    a.cmp_w_imm(0, l.obj_tag as u32);
                    a.b_cond_local(COND_NE, slow);
                    // Check strong > 1 so consuming Tmp cannot run a dtor!
                    a.ldr_x(1, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                    a.ldr_x(2, 1, 0);
                    a.cmp_x_imm(2, 1);
                    a.b_cond_local(COND_EQ, slow);
                    a.mov_reg(0, X_CTX);
                    a.mov_u64(1, ip as u64);
                    a.add_imm(2, X_SLOTS, si * 16);
                    a.call_helper(std::mem::offset_of!(HelperTable, instanceof_obj));
                    // Decref Tmp object (strong was > 1, instanceof_obj does not drop it)
                    a.ldr_x(1, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                    a.ldr_x(2, 1, 0);
                    a.sub_imm(2, 2, 1);
                    a.str_x(2, 1, 0);
                    emit_store_undef(&mut a, l, si);
                    a.cbnz_x_local(0, is_true);
                    a.b_local(is_false);
                } else {
                    a.cmp_w_imm(0, l.obj_tag as u32);
                    a.b_cond_local(COND_NE, is_false);
                    // Object -> cached instanceof check
                    a.mov_reg(0, X_CTX);
                    a.mov_u64(1, ip as u64);
                    a.add_imm(2, X_SLOTS, si * 16);
                    a.call_helper(std::mem::offset_of!(HelperTable, instanceof_obj));
                    a.cbnz_x_local(0, is_true);
                    a.b_local(is_false);
                }

                if fused {
                    let br = &ops[ip + 1];
                    let target = br.jmp as usize;
                    let fall = ip + 2;
                    a.bind_local(is_true);
                    if br.code == Opcode::JmpNz {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(is_false);
                    if br.code == Opcode::JmpZ {
                        a.b_op(target);
                    } else {
                        a.b_op(fall);
                    }
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    ip += 1;
                    continue;
                } else {
                    let done = a.new_local();
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_false);
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                    a.bind_local(done);
                    ip += 1;
                    continue;
                }
            }

            Opcode::FetchDimR | Opcode::FetchDimIs | Opcode::IssetIsEmptyDimObj => {
                // Inline ARM64 fast path for ZArray reads (both Packed int-keyed and
                // Hash string-keyed) + fused `if (isset($arr[$k]))` branch:
                // - FetchDimR / FetchDimIs: `$arr[$k]` (FetchDimIs returns Null on miss)
                // - IssetIsEmptyDimObj (`isset`, ext == 0 or FUSE_NEXT_BRANCH)
                let is_fetch_r = op.code == Opcode::FetchDimR;
                let is_fetch_is = op.code == Opcode::FetchDimIs;
                let is_isset_plain = op.code == Opcode::IssetIsEmptyDimObj && op.ext == 0;
                let is_isset_fused = op.code == Opcode::IssetIsEmptyDimObj
                    && op.ext == FUSE_NEXT_BRANCH
                    && ip + 1 < nops
                    && matches!(ops[ip + 1].code, Opcode::JmpZ | Opcode::JmpNz)
                    && (ops[ip + 1].jmp as usize) > ip;
                let is_isset_dim = is_isset_plain || is_isset_fused;
                let isset_true_target = if is_isset_fused {
                    if ops[ip + 1].code == Opcode::JmpNz {
                        ops[ip + 1].jmp as usize
                    } else {
                        ip + 2
                    }
                } else {
                    0
                };
                let isset_false_target = if is_isset_fused {
                    if ops[ip + 1].code == Opcode::JmpZ {
                        ops[ip + 1].jmp as usize
                    } else {
                        ip + 2
                    }
                } else {
                    0
                };
                let mut done_inline = None;
                if (is_fetch_r || is_fetch_is || is_isset_dim)
                    && l.packed_arr_ok
                    && l.inline_rc_ok
                    && let Operand::Cv(arr_cv) = op.op1
                    && let Operand::Tmp(dst) = op.result
                {
                    let const_idx = match op.op2 {
                        Operand::Const(ci) => match oa.literals[ci as usize] {
                            Zval::Long(k) if k >= 0 => Some(k as u64),
                            _ => None,
                        },
                        _ => None,
                    };
                    let const_str_key: Option<(u32, u64, &[u8])> = if l.hash_arr_ok {
                        match op.op2 {
                            Operand::Const(ci) => match &oa.literals[ci as usize] {
                                Zval::Str(s)
                                    if crate::array::numeric_key(s.as_bytes()).is_none() =>
                                {
                                    Some((
                                        s.array_hash() as u32,
                                        s.raw_header_ptr() as u64,
                                        s.as_bytes(),
                                    ))
                                }
                                _ => None,
                            },
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let cv_idx = match op.op2 {
                        Operand::Cv(si) => Some(si),
                        _ => None,
                    };
                    if const_idx.is_some() || const_str_key.is_some() || cv_idx.is_some() {
                        let slow = a.new_local();
                        let done = a.new_local();
                        let found_val = a.new_local();
                        let oob_lbl = if is_fetch_is || is_isset_dim {
                            a.new_local()
                        } else {
                            slow
                        };
                        // Guard 1: destination Tmp must be scalar (no Drop on overwrite),
                        // unless fused isset skips writing `dst`.
                        if !is_isset_fused {
                            emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                        }
                        // Guard 2: op1 is Zval::Arr.
                        a.ldrb(0, X_SLOTS, arr_cv as usize * 16 + l.tag_off);
                        a.cmp_w_imm(0, l.arr_tag as u32);
                        a.b_cond_local(COND_NE, slow);
                        // x2 = *const ZArray (rc_ptr + rc_box_bias)
                        a.ldr_x(2, X_SLOTS, arr_cv as usize * 16 + 8);
                        if l.rc_box_bias != 0 {
                            a.add_imm(2, 2, l.rc_box_bias as u32);
                        }
                        // Guard 3: inline (shared == 0), unborrowed (borrow >= 0), !hash_reset.
                        a.ldr_x(4, 2, l.arr_shared_off);
                        a.cbnz_x_local(4, slow);
                        a.ldr_x(4, 2, l.arr_borrow_off);
                        a.cmp_x_imm(4, 0);
                        a.b_cond_local(COND_LT, slow);
                        a.ldrb(4, 2, l.arr_flags_off);
                        // TST W4, #1 (bit 0 = hash_reset)
                        a.emit(0x7200_001F | (4 << 5));
                        a.b_cond_local(COND_NE, slow);

                        // Helper closure to emit the HashIndex probe once x6 = key_hdr_ptr,
                        // w7 = hash32, and x2 = *const ZArray are loaded.
                        let emit_hash_probe = |a: &mut Asm, const_bytes: Option<&[u8]>| {
                            // Packed array (disc == 0) cannot hold a non-numeric string key.
                            a.ldr_x(4, 2, l.arr_disc_off);
                            a.cbz_x_local(4, oob_lbl);
                            // Bail on duplicate keys (rare).
                            a.ldrb(4, 2, l.arr_has_dup_off);
                            a.cbnz_w_local(4, slow);
                            // x8 = slots_ptr, w9 = slots_len - 1 (mask), w10 = hash32 & mask
                            a.ldr_x(8, 2, l.arr_hash_slots_ptr_off);
                            // LDR W9, [X2, #arr_hash_slots_len_off]
                            a.emit(
                                0xB940_0000
                                    | (((l.arr_hash_slots_len_off as u32) / 4) << 10)
                                    | (2 << 5)
                                    | 9,
                            );
                            // SUB W9, W9, #1
                            a.emit(0x5100_0400 | (9 << 5) | 9);
                            // AND W10, W7, W9
                            a.emit(0x0A00_0000 | (9 << 16) | (7 << 5) | 10);
                            // Max 4 linear probes (w11 = 4)
                            a.mov_u64(11, 4);
                            let lbl_probe = a.new_local();
                            let lbl_next = a.new_local();
                            a.bind_local(lbl_probe);
                            // LDR X12, [X8, X10, LSL #3]
                            a.emit(0xF860_7800 | (10 << 16) | (8 << 5) | 12);
                            // MOV W13, W12 (also zero-extends X13)
                            a.emit(0x2A00_03E0 | (12 << 16) | 13);
                            // CMN W13, #1 (pos == u32::MAX => EMPTY)
                            a.emit(0x3100_041F | (13 << 5));
                            a.b_cond_local(COND_EQ, oob_lbl);
                            // CMN W13, #2 (pos == u32::MAX - 1 => TOMBSTONE)
                            a.emit(0x3100_081F | (13 << 5));
                            a.b_cond_local(COND_EQ, lbl_next);
                            // LSR X14, X12, #32 (entry hash32)
                            a.emit(0xD360_FC00 | (12 << 5) | 14);
                            // CMP W14, W7
                            a.emit(0x6B00_001F | (7 << 16) | (14 << 5));
                            a.b_cond_local(COND_NE, lbl_next);
                            // x15 = buckets_ptr; x5 = buckets_ptr + (pos << 5) (32B bucket)
                            a.ldr_x(15, 2, l.arr_hash_buckets_ptr_off);
                            a.emit(0x8B00_0000 | (5 << 10) | (13 << 16) | (15 << 5) | 5);
                            // Check bucket.key is inline Key::Str (tag <= 0x0F).
                            // Bail to `slow` (never `lbl_next`!) if promoted to `ArraySlot::Read`
                            // or colliding with an int key.
                            a.ldrb(0, 5, l.arr_bucket_key_off);
                            a.cmp_w_imm(0, 0x0F);
                            a.b_cond_local(COND_HI, slow);
                            // x14 = bucket key PhpStringHeader ptr
                            a.ldr_x(14, 5, l.arr_bucket_key_off + 8);
                            a.cmp_x_reg(14, 6);
                            let lbl_hit = a.new_local();
                            a.b_cond_local(COND_EQ, lbl_hit);
                            // Cross-file / dynamic byte-equality fast path for const keys <= 16B
                            if let Some(kb) = const_bytes
                                && kb.len() <= 16
                            {
                                // LDR W0, [X14, #16] (PhpStringHeader.len)
                                a.emit(0xB940_1000 | (14 << 5));
                                a.cmp_w_imm(0, kb.len() as u32);
                                a.b_cond_local(COND_NE, lbl_next);
                                if kb.is_empty() {
                                    a.b_local(lbl_hit);
                                } else if kb.len() <= 8 {
                                    let mut buf = [0u8; 8];
                                    buf[..kb.len()].copy_from_slice(kb);
                                    let w0 = u64::from_le_bytes(buf);
                                    a.ldr_x(0, 14, 32);
                                    if kb.len() < 8 {
                                        let mask = (1u64 << (kb.len() * 8)) - 1;
                                        a.mov_u64(1, mask);
                                        a.emit(0x8A00_0000 | (1 << 16));
                                    }
                                    a.mov_u64(1, w0);
                                    a.cmp_x_reg(0, 1);
                                    a.b_cond_local(COND_EQ, lbl_hit);
                                } else {
                                    let w0 = u64::from_le_bytes(kb[0..8].try_into().unwrap());
                                    let mut buf1 = [0u8; 8];
                                    let rem = kb.len() - 8;
                                    buf1[..rem].copy_from_slice(&kb[8..]);
                                    let w1 = u64::from_le_bytes(buf1);
                                    a.ldr_x(0, 14, 32);
                                    a.mov_u64(1, w0);
                                    a.cmp_x_reg(0, 1);
                                    a.b_cond_local(COND_NE, lbl_next);
                                    a.ldr_x(0, 14, 40);
                                    if rem < 8 {
                                        let mask = (1u64 << (rem * 8)) - 1;
                                        a.mov_u64(1, mask);
                                        a.emit(0x8A00_0000 | (1 << 16));
                                    }
                                    a.mov_u64(1, w1);
                                    a.cmp_x_reg(0, 1);
                                    a.b_cond_local(COND_EQ, lbl_hit);
                                }
                            } else {
                                // Dynamic key ptr mismatch (or >16B const key): bail to helper.
                                a.b_local(slow);
                            }
                            a.bind_local(lbl_next);
                            // SUBS W11, W11, #1; B.EQ slow
                            a.emit(0x7100_0400 | (11 << 5) | 11);
                            a.b_cond_local(COND_EQ, slow);
                            // ADD W10, W10, #1; AND W10, W10, W9; B lbl_probe
                            a.emit(0x1100_0400 | (10 << 5) | 10);
                            a.emit(0x0A00_0000 | (9 << 16) | (10 << 5) | 10);
                            a.b_local(lbl_probe);
                            a.bind_local(lbl_hit);
                            if l.arr_bucket_val_off != 0 {
                                a.add_imm(5, 5, l.arr_bucket_val_off as u32);
                            }
                            a.b_local(found_val);
                        };

                        if let Some((const_tag, const_ptr, const_bytes)) = const_str_key {
                            a.mov_u64(6, const_ptr);
                            a.mov_u64(7, const_tag as u64);
                            emit_hash_probe(&mut a, Some(const_bytes));
                        } else {
                            // Packed int-index path (and for Cv key, also dispatch Str -> Hash).
                            let try_hash_cv = if cv_idx.is_some() && l.hash_arr_ok {
                                Some(a.new_local())
                            } else {
                                None
                            };
                            if let Some(k) = const_idx {
                                a.mov_u64(3, k);
                            } else if let Some(idx_cv) = cv_idx {
                                a.ldrb(0, X_SLOTS, idx_cv as usize * 16 + l.tag_off);
                                if let Some(hash_lbl) = try_hash_cv {
                                    a.cmp_w_imm(0, 0x0F);
                                    a.b_cond_local(COND_LS, hash_lbl);
                                }
                                a.cmp_w_imm(0, l.long_tag as u32);
                                a.b_cond_local(COND_NE, slow);
                                a.ldr_x(3, X_SLOTS, idx_cv as usize * 16 + l.long_off);
                            }
                            // Packed check (disc == 0) + unsigned bounds check.
                            a.ldr_x(4, 2, l.arr_disc_off);
                            a.cbnz_x_local(4, slow);
                            a.ldr_x(4, 2, l.arr_packed_len_off);
                            a.cmp_x_reg(3, 4);
                            a.b_cond_local(COND_HS, oob_lbl);
                            // x5 = packed_ptr + (idx << 4)
                            a.ldr_x(5, 2, l.arr_packed_ptr_off);
                            a.emit(0x8B00_0000 | (4 << 10) | (3 << 16) | (5 << 5) | 5);
                            a.b_local(found_val);

                            if let (Some(idx_cv), Some(hash_lbl)) = (cv_idx, try_hash_cv) {
                                a.bind_local(hash_lbl);
                                // x6 = key PhpStringHeader ptr
                                a.ldr_x(6, X_SLOTS, idx_cv as usize * 16 + 8);
                                // LDR W0, [X6, #16] (len); CBZ W0, slow
                                a.emit(0xB940_1000 | (6 << 5));
                                a.cbz_w_local(0, slow);
                                // Check first byte >= b'A' (0x41) to guarantee non-numeric key.
                                a.ldrb(0, 6, 32);
                                a.cmp_w_imm(0, b'A' as u32);
                                a.b_cond_local(COND_LO, slow);
                                // Load cached hash at [X6, #8]; bail if 0 (uncached).
                                a.ldr_x(7, 6, 8);
                                a.cbz_x_local(7, slow);
                                emit_hash_probe(&mut a, None);
                            }
                        }

                        // Common element readout / isset / OOB handling with x5 = *const Zval.
                        a.bind_local(found_val);
                        a.ldrb(0, 5, l.tag_off);
                        a.cmp_w_imm(0, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        if is_isset_dim {
                            // `isset($arr[$k])`: Null -> false; live non-Null scalar/Str/Arr/Obj -> true; else slow.
                            a.cmp_w_imm(0, l.null_tag as u32);
                            a.b_cond_local(COND_EQ, oob_lbl);
                            let ret_true = a.new_local();
                            a.sub_imm(1, 0, l.scalar_min as u32);
                            a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                            a.b_cond_local(COND_LS, ret_true);
                            a.cmp_w_imm(0, 0x0F);
                            a.b_cond_local(COND_LS, ret_true);
                            a.cmp_w_imm(0, l.arr_tag as u32);
                            a.b_cond_local(COND_EQ, ret_true);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.bind_local(ret_true);
                            if is_isset_fused {
                                a.b_op(isset_true_target);
                            } else {
                                let b_true = zval_bytes(&Zval::Bool(true));
                                a.mov_u64(0, u64::from_ne_bytes(b_true[0..8].try_into().unwrap()));
                                a.mov_u64(1, u64::from_ne_bytes(b_true[8..16].try_into().unwrap()));
                                a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                                a.b_local(done);
                            }
                            a.bind_local(oob_lbl);
                            if is_isset_fused {
                                a.b_op(isset_false_target);
                            } else {
                                let b_false = zval_bytes(&Zval::Bool(false));
                                a.mov_u64(0, u64::from_ne_bytes(b_false[0..8].try_into().unwrap()));
                                a.mov_u64(
                                    1,
                                    u64::from_ne_bytes(b_false[8..16].try_into().unwrap()),
                                );
                                a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                                a.b_local(done);
                            }
                        } else {
                            // Scalar check: (tag - scalar_min) <= (scalar_max - scalar_min)
                            let non_scalar = a.new_local();
                            a.sub_imm(1, 0, l.scalar_min as u32);
                            a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                            a.b_cond_local(COND_HI, non_scalar);
                            a.ldp_x(0, 1, 5, 0);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.b_local(done);
                            // Non-scalar: allow inline Rc bump for Str (<= 0x0F), Arr, Obj;
                            // bail on Hole, Read, Vacant, Ref, Resource!
                            a.bind_local(non_scalar);
                            let do_rc = a.new_local();
                            a.cmp_w_imm(0, 0x0F);
                            a.b_cond_local(COND_LS, do_rc);
                            a.cmp_w_imm(0, l.arr_tag as u32);
                            a.b_cond_local(COND_EQ, do_rc);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.bind_local(do_rc);
                            a.ldp_x(0, 1, 5, 0);
                            a.ldr_x(4, 1, 0);
                            a.add_imm(4, 4, 1);
                            a.str_x(4, 1, 0);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.b_local(done);
                            if is_fetch_is {
                                a.bind_local(oob_lbl);
                                let b_null = zval_bytes(&Zval::Null);
                                a.mov_u64(0, u64::from_ne_bytes(b_null[0..8].try_into().unwrap()));
                                a.mov_u64(1, u64::from_ne_bytes(b_null[8..16].try_into().unwrap()));
                                a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                                a.b_local(done);
                            }
                        }
                        a.bind_local(slow);
                        done_inline = Some(done);
                    }
                }
                a.str_x(
                    X_TIMEOUT,
                    X_CTX,
                    std::mem::offset_of!(JitCtx, timeout_countdown),
                );
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, fetch_dim));
                a.ldr_x(
                    X_TIMEOUT,
                    X_CTX,
                    std::mem::offset_of!(JitCtx, timeout_countdown),
                );
                a.mov_u64(1, u64::MAX);
                a.cmp_x_reg(0, 1);
                a.b_cond_local(COND_EQ, lbl_ret_done);
                if op.code == Opcode::IssetIsEmptyDimObj && op.ext & FUSE_NEXT_BRANCH != 0 {
                    a.b_local(lbl_dispatch_ip);
                } else {
                    let next_ok = a.new_local();
                    a.cmp_x_imm(0, (ip + 1) as u32);
                    a.b_cond_local(COND_EQ, next_ok);
                    a.b_local(lbl_dispatch_ip);
                    a.bind_local(next_ok);
                }
                if let Some(done) = done_inline {
                    a.bind_local(done);
                }
                ip += 1;
                continue;
            }

            Opcode::SendVal | Opcode::SendVarEx | Opcode::SendVar => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, send_val),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::AssignObj => {
                let mut cached_write = if op.result.is_unused()
                    && op.ext != 1
                    && op.jmp != 0
                    && (op.jmp & crate::opcode::INTEGER_PROPERTY_UPDATE == 0)
                    && ip + 1 < nops
                    && ops[ip + 1].code == Opcode::OpData
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                    && matches!(
                        ops[ip + 1].op1,
                        Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                    ) {
                    oa.property_cache
                        .peek_recent_write(op.jmp)
                        .filter(|(_, sc, _, _)| *sc == caller_scope)
                        .map(|(cid, _, slot, mask)| (cid, slot, mask))
                } else {
                    None
                };
                if cached_write.is_none()
                    && op.result.is_unused()
                    && op.ext == 0
                    && op.jmp != 0
                    && (op.jmp & crate::opcode::INTEGER_PROPERTY_UPDATE == 0)
                    && op.op1 == Operand::Unused
                    && ip + 1 < nops
                    && ops[ip + 1].code == Opcode::OpData
                    && matches!(
                        ops[ip + 1].op1,
                        Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                    )
                    && let Some(sid) = caller_scope
                    && let Operand::Const(ci) = op.op2
                    && let Zval::Str(prop_name) = &oa.literals[ci as usize]
                {
                    let ce = crate::class::class_by_id(sid);
                    if let Some(info) = ce.props.get(prop_name)
                        && info.flags
                            & (crate::func::acc::STATIC
                                | crate::func::acc::READONLY
                                | crate::func::acc::PRIVATE_SET
                                | crate::func::acc::PROTECTED_SET)
                            == 0
                        && info.hooks[1].is_none()
                        && (info.flags & crate::func::acc::PRIVATE == 0 || info.ce == sid)
                    {
                        let mask = match &info.ty {
                            None => crate::types::mask::MIXED,
                            Some(t) if t.classes.is_empty() => t.mask,
                            Some(_) => 0,
                        };
                        if mask != 0 {
                            cached_write = Some((sid, info.slot, mask));
                        }
                    }
                }
                if let Some((expected_ce_id, prop_slot, write_mask)) = cached_write
                    && (write_mask & crate::types::mask::MIXED != 0
                        || simple_type_tag(l, write_mask).is_some())
                {
                    let slow = a.new_local();
                    let done = a.new_local();
                    emit_inline_assign_obj(
                        &mut a,
                        l,
                        oa,
                        op.op1,
                        ops[ip + 1].op1,
                        expected_ce_id,
                        prop_slot,
                        write_mask,
                        slow,
                    );
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_branching_helper_call(
                        &mut a,
                        ip as u32,
                        ip + 2,
                        std::mem::offset_of!(HelperTable, assign_obj),
                        lbl_ret_done,
                        lbl_dispatch_ip,
                    );
                    a.bind_local(done);
                    op_offsets[ip + 1] = a.pos();
                    ip += 2;
                    continue;
                }
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 2,
                    std::mem::offset_of!(HelperTable, assign_obj),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::AssignObjOp
                if op.result.is_unused()
                    && (op.ext == Opcode::Add as u32 || op.ext == Opcode::Sub as u32)
                    && op.op1 == Operand::Unused
                    && ip + 1 < nops
                    && ops[ip + 1].code == Opcode::OpData
                    && matches!(
                        ops[ip + 1].op1,
                        Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                    ) =>
            {
                let mut resolved = None;
                if let Some(sid) = caller_scope
                    && let Operand::Const(ci) = op.op2
                    && let Zval::Str(prop_name) = &oa.literals[ci as usize]
                {
                    let ce = crate::class::class_by_id(sid);
                    if let Some(info) = ce.props.get(prop_name)
                        && info.flags
                            & (crate::func::acc::STATIC
                                | crate::func::acc::READONLY
                                | crate::func::acc::PRIVATE_SET
                                | crate::func::acc::PROTECTED_SET)
                            == 0
                        && info.hooks[0].is_none()
                        && info.hooks[1].is_none()
                        && (info.flags & crate::func::acc::PRIVATE == 0 || info.ce == sid)
                    {
                        let accepts_long = match &info.ty {
                            None => true,
                            Some(t) => {
                                t.mask & (crate::types::mask::LONG | crate::types::mask::MIXED) != 0
                            }
                        };
                        if accepts_long {
                            resolved = Some((sid, info.slot));
                        }
                    }
                }
                if let Some((expected_ce_id, prop_slot)) = resolved {
                    let is_sub = op.ext == Opcode::Sub as u32;
                    let slow = a.new_local();
                    let done = a.new_local();
                    a.cbz_x_local(X_THIS, slow);
                    a.ldr_x(3, X_THIS, l.zobj_ce_off);
                    a.ldr_w(4, 3, l.ce_id_off);
                    a.cmp_w_imm(4, expected_ce_id);
                    a.b_cond_local(COND_NE, slow);
                    a.ldr_w(4, X_THIS, l.zobj_flags_off);
                    a.mov_u64(5, l.prop_blocked_flags as u64);
                    a.tst_w_reg(4, 5);
                    a.b_cond_local(COND_NE, slow);
                    a.ldr_x(4, X_THIS, l.zobj_props_borrow_off);
                    a.cbnz_x_local(4, slow);
                    a.ldr_x(3, X_THIS, l.zobj_props_ptr_off);
                    let prop_off = prop_slot as usize * 16;
                    a.ldrb(4, 3, prop_off + l.tag_off);
                    a.cmp_w_imm(4, l.long_tag as u32);
                    a.b_cond_local(COND_NE, slow);
                    let (rb, ro) = match ops[ip + 1].op1 {
                        Operand::Const(ci) => (X_LITS, ci as usize * 16),
                        Operand::Cv(si) | Operand::Tmp(si) => (X_SLOTS, si as usize * 16),
                        _ => unreachable!(),
                    };
                    a.ldrb(5, rb, ro + l.tag_off);
                    a.cmp_w_imm(5, l.long_tag as u32);
                    a.b_cond_local(COND_NE, slow);
                    a.ldr_x(0, 3, prop_off + l.long_off);
                    a.ldr_x(1, rb, ro + l.long_off);
                    if is_sub {
                        a.subs_reg(0, 0, 1);
                    } else {
                        a.adds_reg(0, 0, 1);
                    }
                    a.b_cond_local(COND_VS, slow);
                    a.str_x(0, 3, prop_off + l.long_off);
                    a.b_local(done);
                    a.bind_local(slow);
                    emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                    a.bind_local(done);
                    op_offsets[ip + 1] = a.pos();
                    ip += 2;
                    continue;
                }
                emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                ip += 1;
                continue;
            }

            Opcode::New => {
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, op_new),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::FetchThis if l.inline_rc_ok && matches!(op.result, Operand::Tmp(_)) => {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                a.cbz_x_local(X_THIS, slow);
                if l.rc_box_bias != 0 {
                    a.sub_imm(1, X_THIS, l.rc_box_bias as u32);
                } else {
                    a.mov_reg(1, X_THIS);
                }
                a.ldr_x(2, 1, 0);
                a.add_imm(2, 2, 1);
                a.str_x(2, 1, 0);
                a.mov_u64(0, l.obj_tag as u64);
                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                a.str_x(1, X_SLOTS, dst as usize * 16 + l.obj_ptr_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::DeclareLambdaFunction => {
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, declare_lambda));
                ip += 1;
                continue;
            }

            Opcode::PostInc if op.result.is_unused() && matches!(op.op1, Operand::Cv(_)) => {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, slow);
                a.ldr_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.mov_u64(2, 1);
                a.adds_reg(1, 1, 2);
                a.b_cond_local(COND_VS, slow);
                a.str_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::JmpZEx | Opcode::JmpNzEx
                if (op.jmp as usize) > ip
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let is_jmpz = op.code == Opcode::JmpZEx;
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let target = op.jmp as usize;
                let next = ip + 1;
                let (base, off, tmp_slot) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16, None),
                    Operand::Tmp(i) => (X_SLOTS, i as usize * 16, Some(i)),
                    Operand::Const(i) => (X_LITS, i as usize * 16, None),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let is_true = a.new_local();
                let is_false = a.new_local();
                if tmp_slot != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                emit_truthy_branch(&mut a, l, base, off, is_true, is_false, slow);
                a.bind_local(is_true);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_op(if is_jmpz { next } else { target });
                a.bind_local(is_false);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_op(if is_jmpz { target } else { next });
                a.bind_local(slow);
                emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                ip += 1;
                continue;
            }

            Opcode::Bool
                if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (base, off, tmp_slot) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16, None),
                    Operand::Tmp(i) => (X_SLOTS, i as usize * 16, Some(i)),
                    Operand::Const(i) => (X_LITS, i as usize * 16, None),
                    _ => unreachable!(),
                };
                let slow = a.new_local();
                let is_true = a.new_local();
                let is_false = a.new_local();
                let done = a.new_local();
                if tmp_slot != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                }
                emit_truthy_branch(&mut a, l, base, off, is_true, is_false, slow);
                a.bind_local(is_true);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(is_false);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::ArrayKeyExists
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let slow = a.new_local();
                let done = a.new_local();
                emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                // ArrayKeyExists: op2 = array, op1 = key!
                a.add_imm(0, b2, o2 as u32);
                a.add_imm(1, b1, o1 as u32);
                a.add_imm(2, X_SLOTS, dst * 16);
                a.mov_u64(3, 3);
                a.call_helper(std::mem::offset_of!(HelperTable, dim_raw));
                a.cbnz_x_local(0, slow);
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.b_local(done);
                a.bind_local(slow);
                emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::PathBegin
                if ip + 2 < nops
                    && matches!(
                        op.ext & 0xff,
                        crate::opcode::path_base::THIS | crate::opcode::path_base::VAR
                    )
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 1].op2, Operand::Const(_))
                    && ops[ip + 2].code == Opcode::SendVarEx
                    && ops[ip + 2].op1 == Operand::Path
                    && ops[ip + 2].op2 == Operand::Unused =>
            {
                let (exp_ce, cached_slot) = if (op.ext & 0xff) == crate::opcode::path_base::THIS
                    && let Some(sid) = caller_scope
                    && let Operand::Const(ci) = ops[ip + 1].op2
                    && let Zval::Str(prop_name) = &oa.literals[ci as usize]
                {
                    let ce = crate::class::class_by_id(sid);
                    if let Some(info) = ce.props.get(prop_name)
                        && info.flags & crate::func::acc::STATIC == 0
                        && info.hooks[0].is_none()
                        && (info.flags & crate::func::acc::PRIVATE == 0 || info.ce == sid)
                    {
                        (sid, info.slot)
                    } else {
                        (0, u32::MAX)
                    }
                } else {
                    (0, u32::MAX)
                };
                let slow = a.new_local();
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.mov_u64(2, exp_ce as u64);
                a.mov_u64(3, cached_slot as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, send_prop));
                a.cbz_x_local(0, slow);
                a.b_op(ip + 3);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                ip += 1;
                continue;
            }

            Opcode::PathBegin
                if ip + 3 < nops
                    && matches!(
                        op.ext & 0xff,
                        crate::opcode::path_base::THIS | crate::opcode::path_base::VAR
                    )
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 1].op2, Operand::Const(_))
                    && ops[ip + 2].code == Opcode::AssignDim
                    && ops[ip + 2].op1 == Operand::Path
                    && ops[ip + 2].result.is_unused()
                    && ops[ip + 3].code == Opcode::OpData =>
            {
                let slow = a.new_local();
                let done = a.new_local();
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, assign_prop_dim));
                a.cbz_x_local(0, slow);
                a.b_op(ip + 4);
                a.bind_local(slow);
                emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
                a.bind_local(done);
                ip += 1;
                continue;
            }

            Opcode::InitArray | Opcode::AddArrayElement => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, add_array_elem),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::FetchListR => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fetch_list),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::FetchConstant => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fetch_const),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::FeFree => {
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, fe_free));
                ip += 1;
                continue;
            }

            Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp == 0 => {
                if let Some(callee_func) = oa.cached_function(ip)
                    && matches!(&callee_func.body, crate::func::FuncBody::Builtin(_))
                    && is_fast_pure_builtin_name(callee_func.name.as_bytes())
                {
                    // Scan 1..=5 args (direct sends or `PathBegin(THIS|VAR) + PathObj(Const) + SendVarEx(Path)`)
                    // terminated by `DoFcall`.
                    let mut k = ip + 1;
                    let mut nargs = 0usize;
                    let mut span_ok = true;
                    let mut packed_slots: u64 = 0x0FFF_FFFF_FFFF_FFFF;
                    let expected_ce_id = caller_scope.unwrap_or(0);
                    let scope_ce = caller_scope.map(crate::class::class_by_id);
                    let is_preg_match = callee_func.name.as_bytes() == b"preg_match";
                    while k < nops && ops[k].code != Opcode::DoFcall {
                        if nargs >= 5 {
                            span_ok = false;
                            break;
                        }
                        match ops[k].code {
                            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                                if matches!(
                                    ops[k].op1,
                                    Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                                ) =>
                            {
                                nargs += 1;
                                k += 1;
                            }
                            Opcode::SendRef
                                if is_preg_match
                                    && nargs == 2
                                    && matches!(ops[k].op1, Operand::Cv(_)) =>
                            {
                                nargs += 1;
                                k += 1;
                            }
                            Opcode::PathBegin
                                if k + 2 < nops
                                    && matches!(
                                        ops[k].ext & 0xff,
                                        crate::opcode::path_base::THIS
                                            | crate::opcode::path_base::VAR
                                    )
                                    && (ops[k].ext & 0xff == crate::opcode::path_base::THIS
                                        || matches!(ops[k].op1, Operand::Cv(_)))
                                    && ops[k + 1].code == Opcode::PathObj
                                    && matches!(ops[k + 1].op2, Operand::Const(_))
                                    && ops[k + 2].code == Opcode::SendVarEx
                                    && ops[k + 2].op1 == Operand::Path =>
                            {
                                if ops[k].ext & 0xff == crate::opcode::path_base::THIS
                                    && let Some(ref ce) = scope_ce
                                    && let Operand::Const(ci) = ops[k + 1].op2
                                    && let Zval::Str(prop_name) = &oa.literals[ci as usize]
                                    && let Some(info) = ce.props.get(prop_name)
                                    && info.flags & crate::func::acc::STATIC == 0
                                    && info.hooks[0].is_none()
                                    && (info.flags & crate::func::acc::PRIVATE == 0
                                        || info.ce == expected_ce_id)
                                    && info.slot < 0xFFF
                                {
                                    let shift = nargs * 12;
                                    packed_slots = (packed_slots & !(0xFFFu64 << shift))
                                        | ((info.slot as u64) << shift);
                                }
                                nargs += 1;
                                k += 3;
                            }
                            _ => {
                                span_ok = false;
                                break;
                            }
                        }
                    }
                    if span_ok
                        && nargs >= 1
                        && k < nops
                        && ops[k].code == Opcode::DoFcall
                        && (ops[k].ext & crate::compile::stmt::RESULT_UNUSED != 0
                            || ops[k].result.is_unused()
                            || matches!(ops[k].result, Operand::Tmp(_) | Operand::Cv(_)))
                    {
                        let slow_call = a.new_local();
                        a.mov_reg(0, X_CTX);
                        a.mov_u64(1, ip as u64);
                        a.mov_u64(2, k as u64);
                        a.mov_u64(3, expected_ce_id as u64);
                        a.mov_u64(4, packed_slots);
                        a.call_helper(std::mem::offset_of!(HelperTable, fast_builtin_span));
                        a.cbnz_x_local(0, slow_call);
                        a.b_op(k + 1);
                        a.bind_local(slow_call);
                    }
                }
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, init_fcall_unfused),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::FeResetR => {
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, fe_reset),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::FeFetchR => {
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, fe_fetch),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::AssignDim => {
                // Inline ARM64 fast path for in-place packed ZArray scalar overwrite: `$arr[$i] = $val`.
                if l.packed_arr_ok
                    && l.inline_rc_ok
                    && op.result.is_unused()
                    && ip + 1 < nops
                    && ops[ip + 1].code == Opcode::OpData
                    && let Operand::Cv(arr_cv) = op.op1
                {
                    let const_idx = match op.op2 {
                        Operand::Const(ci) => match oa.literals[ci as usize] {
                            Zval::Long(k) if k >= 0 => Some(k as u64),
                            _ => None,
                        },
                        _ => None,
                    };
                    let cv_idx = match op.op2 {
                        Operand::Cv(si) => Some(si),
                        _ => None,
                    };
                    let val_op = ops[ip + 1].op1;
                    let val_ok = match val_op {
                        Operand::Const(ci) => matches!(
                            oa.literals[ci as usize],
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ),
                        Operand::Cv(si) => si != arr_cv,
                        Operand::Tmp(_) => true,
                        _ => false,
                    };
                    if (const_idx.is_some() || cv_idx.is_some()) && val_ok {
                        let slow = a.new_local();
                        let done = a.new_local();
                        // Guard 1: arr_cv is Zval::Arr with strong == 1 && weak == 1 (unique, no COW).
                        a.ldrb(0, X_SLOTS, arr_cv as usize * 16 + l.tag_off);
                        a.cmp_w_imm(0, l.arr_tag as u32);
                        a.b_cond_local(COND_NE, slow);
                        a.ldr_x(2, X_SLOTS, arr_cv as usize * 16 + 8);
                        a.ldr_x(4, 2, 0); // strong
                        a.cmp_x_imm(4, 1);
                        a.b_cond_local(COND_NE, slow);
                        a.ldr_x(4, 2, 8); // weak (1 = no WeakArray handles)
                        a.cmp_x_imm(4, 1);
                        a.b_cond_local(COND_NE, slow);
                        // Guard 2: load index into x3.
                        if let Some(k) = const_idx {
                            a.mov_u64(3, k);
                        } else if let Some(idx_cv) = cv_idx {
                            a.ldrb(0, X_SLOTS, idx_cv as usize * 16 + l.tag_off);
                            a.cmp_w_imm(0, l.long_tag as u32);
                            a.b_cond_local(COND_NE, slow);
                            a.ldr_x(3, X_SLOTS, idx_cv as usize * 16 + l.long_off);
                        }
                        // Guard 3: ZArray inline (shared == 0), unborrowed (borrow == 0), !hash_reset, Packed.
                        if l.rc_box_bias != 0 {
                            a.add_imm(2, 2, l.rc_box_bias as u32);
                        }
                        a.ldr_x(4, 2, l.arr_shared_off);
                        a.cbnz_x_local(4, slow);
                        a.ldr_x(4, 2, l.arr_borrow_off);
                        a.cbnz_x_local(4, slow);
                        a.ldrb(4, 2, l.arr_flags_off);
                        a.emit(0x7200_001F | (4 << 5));
                        a.b_cond_local(COND_NE, slow);
                        a.ldr_x(4, 2, l.arr_disc_off);
                        a.cbnz_x_local(4, slow);
                        // Guard 4: 0 <= idx < len.
                        a.ldr_x(4, 2, l.arr_packed_len_off);
                        a.cmp_x_reg(3, 4);
                        a.b_cond_local(COND_HS, slow);
                        // x5 = packed_ptr + (idx << 4)
                        a.ldr_x(5, 2, l.arr_packed_ptr_off);
                        a.emit(0x8B00_0000 | (4 << 10) | (3 << 16) | (5 << 5) | 5);
                        // Guard 5: existing slot must be a live scalar (no Hole, no Read, no Ref, no Drop).
                        a.ldrb(0, 5, l.tag_off);
                        a.cmp_w_imm(0, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, slow);
                        a.sub_imm(1, 0, l.scalar_min as u32);
                        a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, slow);
                        // Guard 6 + store RHS.
                        match val_op {
                            Operand::Const(ci) => {
                                a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                                a.stp_x(0, 1, 5, 0);
                            }
                            Operand::Tmp(ti) => {
                                a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                                a.cmp_w_imm(0, l.undef_tag as u32);
                                a.b_cond_local(COND_EQ, slow);
                                a.cmp_w_imm(0, l.ref_tag as u32);
                                a.b_cond_local(COND_EQ, slow);
                                a.ldp_x(0, 1, X_SLOTS, ti as usize * 16);
                                a.stp_x(0, 1, 5, 0);
                                a.mov_u64(0, l.undef_tag as u64);
                                a.strb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                            }
                            Operand::Cv(si) => {
                                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                                a.cmp_w_imm(0, l.undef_tag as u32);
                                a.b_cond_local(COND_EQ, slow);
                                let non_sc = a.new_local();
                                a.sub_imm(1, 0, l.scalar_min as u32);
                                a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                                a.b_cond_local(COND_HI, non_sc);
                                a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                                a.stp_x(0, 1, 5, 0);
                                a.b_local(done);
                                a.bind_local(non_sc);
                                let do_rc = a.new_local();
                                a.cmp_w_imm(0, 0x0F);
                                a.b_cond_local(COND_LS, do_rc);
                                a.cmp_w_imm(0, l.arr_tag as u32);
                                a.b_cond_local(COND_EQ, do_rc);
                                a.cmp_w_imm(0, l.obj_tag as u32);
                                a.b_cond_local(COND_NE, slow);
                                a.bind_local(do_rc);
                                a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                                a.ldr_x(4, 1, 0);
                                a.add_imm(4, 4, 1);
                                a.str_x(4, 1, 0);
                                a.stp_x(0, 1, 5, 0);
                            }
                            _ => unreachable!(),
                        }
                        a.b_local(done);
                        a.bind_local(slow);
                        emit_branching_helper_call(
                            &mut a,
                            ip as u32,
                            ip + 2,
                            std::mem::offset_of!(HelperTable, assign_dim),
                            lbl_ret_done,
                            lbl_dispatch_ip,
                        );
                        a.bind_local(done);
                        op_offsets[ip + 1] = a.pos();
                        ip += 2;
                        continue;
                    }
                }
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 2,
                    std::mem::offset_of!(HelperTable, assign_dim),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::FetchClassConstant
                if op.op1.is_unused()
                    && op.ext == crate::opcode::fetch_class::SELF
                    && matches!(op.result, Operand::Tmp(_))
                    && let Some(sid) = caller_scope
                    && let Operand::Const(ci) = op.op2
                    && let Zval::Str(cname) = &oa.literals[ci as usize] =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let ce = crate::class::class_by_id(sid);
                let resolved = ce.consts.get_full(cname).and_then(|(idx, _, cc)| {
                    if cc.flags & crate::func::acc::DEPRECATED == 0
                        && cc.expr.is_none()
                        && (cc.flags & crate::func::acc::PRIVATE == 0 || cc.ce == sid)
                    {
                        let v = cc.value.borrow();
                        match &*v {
                            Zval::Undef => None,
                            Zval::Null => Some((idx, Some(Zval::Null), None)),
                            Zval::Bool(b) => Some((idx, Some(Zval::Bool(*b)), None)),
                            Zval::Long(n) => Some((idx, Some(Zval::Long(*n)), None)),
                            Zval::Str(_) if l.inline_rc_ok => {
                                // Safety: `ClassEntry` outlives every execution of its methods (`frame.scope`
                                // retains `Rc<ClassEntry>`) and evaluated class constants are immutable.
                                let words = unsafe {
                                    std::ptr::read((&*v as *const Zval) as *const [u64; 2])
                                };
                                Some((idx, None, Some(words)))
                            }
                            _ => Some((idx, None, None)),
                        }
                    } else {
                        None
                    }
                });
                if let Some((idx, scalar_opt, str_words_opt)) = resolved {
                    if let Some(scalar_val) = scalar_opt {
                        let slow = a.new_local();
                        let done = a.new_local();
                        emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                        match scalar_val {
                            Zval::Null => {
                                a.mov_u64(0, l.null_tag as u64);
                                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                            }
                            Zval::Bool(b) => {
                                a.mov_u64(1, b as u64);
                                emit_store_bool(&mut a, l, dst, 1);
                            }
                            Zval::Long(n) => {
                                a.mov_u64(0, l.long_tag as u64);
                                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                                a.mov_u64(1, n as u64);
                                a.str_x(1, X_SLOTS, dst as usize * 16 + l.long_off);
                            }
                            _ => unreachable!(),
                        }
                        a.b_local(done);
                        a.bind_local(slow);
                        a.mov_reg(0, X_CTX);
                        a.mov_u64(1, ip as u64);
                        a.mov_u64(2, sid as u64);
                        a.mov_u64(3, idx as u64);
                        a.call_helper(std::mem::offset_of!(HelperTable, fetch_class_const_idx));
                        a.cmp_x_imm(0, 1);
                        a.b_cond_local(COND_EQ, lbl_ret_done);
                        a.cbnz_x_local(0, lbl_ret_deopt);
                        a.bind_local(done);
                        ip += 1;
                        continue;
                    }
                    if let Some(words) = str_words_opt {
                        let slow = a.new_local();
                        let done = a.new_local();
                        let dst_ok = a.new_local();
                        let check_dst_rc = a.new_local();
                        let dec_dst_rc = a.new_local();
                        a.ldrb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                        a.sub_imm(5, 0, l.scalar_min as u32);
                        a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, check_dst_rc);
                        a.b_local(dst_ok);
                        a.bind_local(check_dst_rc);
                        a.cmp_w_imm(0, 0x0F);
                        a.b_cond_local(COND_LO, dec_dst_rc);
                        a.b_cond_local(COND_EQ, dec_dst_rc);
                        a.cmp_w_imm(0, l.arr_tag as u32);
                        a.b_cond_local(COND_EQ, dec_dst_rc);
                        a.cmp_w_imm(0, l.obj_tag as u32);
                        a.b_cond_local(COND_NE, slow);
                        a.bind_local(dec_dst_rc);
                        a.ldr_x(5, X_SLOTS, dst as usize * 16 + 8);
                        a.ldr_x(6, 5, 0);
                        a.cmp_x_imm(6, 1);
                        a.b_cond_local(COND_EQ, slow);
                        a.sub_imm(6, 6, 1);
                        a.str_x(6, 5, 0);
                        a.bind_local(dst_ok);
                        a.mov_u64(0, words[0]);
                        a.mov_u64(1, words[1]);
                        a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        a.ldr_x(2, 1, 0);
                        a.add_imm(2, 2, 1);
                        a.str_x(2, 1, 0);
                        a.b_local(done);
                        a.bind_local(slow);
                        a.mov_reg(0, X_CTX);
                        a.mov_u64(1, ip as u64);
                        a.mov_u64(2, sid as u64);
                        a.mov_u64(3, idx as u64);
                        a.call_helper(std::mem::offset_of!(HelperTable, fetch_class_const_idx));
                        a.cmp_x_imm(0, 1);
                        a.b_cond_local(COND_EQ, lbl_ret_done);
                        a.cbnz_x_local(0, lbl_ret_deopt);
                        a.bind_local(done);
                        ip += 1;
                        continue;
                    }
                    a.mov_reg(0, X_CTX);
                    a.mov_u64(1, ip as u64);
                    a.mov_u64(2, sid as u64);
                    a.mov_u64(3, idx as u64);
                    a.call_helper(std::mem::offset_of!(HelperTable, fetch_class_const_idx));
                    a.cmp_x_imm(0, 1);
                    a.b_cond_local(COND_EQ, lbl_ret_done);
                    a.cbnz_x_local(0, lbl_ret_deopt);
                    ip += 1;
                    continue;
                }
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fetch_class_const),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::FetchClassConstant if op.jmp != 0 => {
                // Inline ARM64 fast path for cached `ClassName::CONST` scalar/string constants.
                if matches!(op.result, Operand::Tmp(_))
                    && let Some((cid, idx)) = oa.class_constant_cache.get_named(op.jmp)
                {
                    let Operand::Tmp(dst) = op.result else {
                        unreachable!()
                    };
                    let ce = crate::class::class_by_id(cid);
                    let resolved = ce.consts.get_index(idx).and_then(|(_, cc)| {
                        let vis_ok = cc.flags & crate::func::acc::PUBLIC != 0
                            || caller_scope.is_some_and(|sid| {
                                if cc.flags & crate::func::acc::PRIVATE != 0 {
                                    cc.ce == sid
                                } else {
                                    let sc = crate::class::class_by_id(sid);
                                    ce.instance_of(&sc) || sc.instance_of(&ce)
                                }
                            });
                        if vis_ok
                            && cc.flags & crate::func::acc::DEPRECATED == 0
                            && cc.expr.is_none()
                        {
                            let v = cc.value.borrow();
                            match &*v {
                                Zval::Null => Some((Some(Zval::Null), None)),
                                Zval::Bool(b) => Some((Some(Zval::Bool(*b)), None)),
                                Zval::Long(n) => Some((Some(Zval::Long(*n)), None)),
                                Zval::Double(d) => Some((Some(Zval::Double(*d)), None)),
                                Zval::Str(_) if l.inline_rc_ok => {
                                    let words = unsafe {
                                        std::ptr::read((&*v as *const Zval) as *const [u64; 2])
                                    };
                                    Some((None, Some(words)))
                                }
                                _ => None,
                            }
                        } else {
                            None
                        }
                    });
                    if let Some((scalar_opt, str_words_opt)) = resolved {
                        let slow = a.new_local();
                        let done = a.new_local();
                        emit_check_slot_scalar(&mut a, l, dst, 0, slow);
                        if let Some(scalar_val) = scalar_opt {
                            let bytes = zval_bytes(&scalar_val);
                            let w0 = u64::from_ne_bytes(bytes[0..8].try_into().unwrap());
                            let w1 = u64::from_ne_bytes(bytes[8..16].try_into().unwrap());
                            a.mov_u64(0, w0);
                            a.mov_u64(1, w1);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.b_local(done);
                        } else if let Some([w0, w1]) = str_words_opt {
                            a.mov_u64(0, w0);
                            a.mov_u64(1, w1);
                            a.ldr_x(2, 1, 0);
                            a.add_imm(2, 2, 1);
                            a.str_x(2, 1, 0);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                            a.b_local(done);
                        }
                        a.bind_local(slow);
                        emit_fast_seq_helper(
                            &mut a,
                            ip as u32,
                            std::mem::offset_of!(HelperTable, fetch_class_const),
                            lbl_ret_done,
                            lbl_ret_deopt,
                        );
                        a.bind_local(done);
                        ip += 1;
                        continue;
                    }
                }
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, fetch_class_const),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::Concat => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, concat),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::InitMethodCall if op.jmp == 0 && op.ext != 0 => {
                emit_fast_seq_helper(
                    &mut a,
                    ip as u32,
                    std::mem::offset_of!(HelperTable, init_method_unfused),
                    lbl_ret_done,
                    lbl_ret_deopt,
                );
                ip += 1;
                continue;
            }

            Opcode::InitStaticMethodCall
                if op.jmp != 0 && op.ext & crate::opcode::PARENT_HOOK == 0 =>
            {
                let mut emitted_direct = false;
                if let Some((cid, midx)) = oa.static_method_cache.get_named(op.jmp) {
                    let ce = crate::class::class_by_id(cid);
                    if let Some((_, callee_func)) = ce.methods.get_index(midx)
                        && callee_func.is_static()
                        && let crate::func::FuncBody::User(callee_oa) = &callee_func.body
                    {
                        // Scan up to 4 positional Send* ops followed by DoFcall
                        let mut end = 0usize;
                        let max_k = 5usize.min(nops.saturating_sub(ip + 1));
                        for k in 1..=max_k {
                            let o2 = &ops[ip + k];
                            if o2.code == Opcode::DoFcall {
                                end = ip + k;
                                break;
                            }
                            if !matches!(o2.code, Opcode::SendVal | Opcode::SendVarEx) {
                                break;
                            }
                        }
                        if end > ip {
                            let nargs = end - ip - 1;
                            if nargs <= callee_func.num_params() {
                                let fast_entry =
                                    get_or_compile_fast_abi(callee_oa, callee_func, Some(cid));
                                if fast_entry > 1 {
                                    let slow_call = a.new_local();
                                    emit_direct_fast_abi_call(
                                        &mut a,
                                        l,
                                        ops,
                                        ip,
                                        end,
                                        None,
                                        fast_entry,
                                        callee_oa.num_slots as usize,
                                        slow_call,
                                    );
                                    a.bind_local(slow_call);
                                    emitted_direct = true;
                                }
                            }
                        }
                    }
                }
                let _ = emitted_direct;
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, init_static_method),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::InitDynamicCall => {
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, init_dynamic_call),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::InitMethodCall if op.jmp != 0 && op.ext != 0 => {
                let end = ip + op.jmp as usize;
                let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                let mut known_not_fast_abi = false;
                if end < nops
                    && ops[end].code == Opcode::DoFcall
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_) | Operand::Tmp(_))
                    && let Some((cid, midx)) = oa.method_cache.get_named(cache_slot)
                {
                    let ce = crate::class::class_by_id(cid);
                    if !ce.has_internal_handlers
                        && let Some((_, callee_func)) = ce.methods.get_index(midx)
                        && !callee_func.is_static()
                        && let crate::func::FuncBody::User(callee_oa) = &callee_func.body
                    {
                        let nargs = end - ip - 1;
                        let mut inlined_leaf = false;
                        // Inline 0-arg constant_return() methods directly (8 instructions, ~2ns!)
                        if nargs == 0
                            && !callee_func.returns_ref()
                            && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                            && let Some(const_val) = callee_oa.constant_return()
                            && matches!(
                                const_val,
                                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                            )
                        {
                            let call_op = &ops[end];
                            let unused = call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0
                                || call_op.result.is_unused();
                            if unused || matches!(call_op.result, Operand::Tmp(_) | Operand::Cv(_))
                            {
                                let slow_call = a.new_local();
                                if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                    && !unused
                                {
                                    emit_check_slot_scalar(&mut a, l, dst, 0, slow_call);
                                }
                                match op.op1 {
                                    Operand::Unused => {
                                        a.cbz_x_local(X_THIS, slow_call);
                                        a.mov_reg(2, X_THIS);
                                    }
                                    Operand::Cv(si) => {
                                        a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                                        a.cmp_w_imm(0, l.obj_tag as u32);
                                        a.b_cond_local(COND_NE, slow_call);
                                        a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                                        if l.rc_box_bias != 0 {
                                            a.add_imm(2, 2, l.rc_box_bias as u32);
                                        }
                                    }
                                    _ => unreachable!(),
                                }
                                a.ldr_x(3, 2, l.zobj_ce_off);
                                a.ldr_w(4, 3, l.ce_id_off);
                                a.cmp_w_imm(4, cid);
                                a.b_cond_local(COND_NE, slow_call);
                                if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                    && !unused
                                {
                                    let raw = zval_bytes(const_val);
                                    let lo = u64::from_ne_bytes(raw[0..8].try_into().unwrap());
                                    let hi = u64::from_ne_bytes(raw[8..16].try_into().unwrap());
                                    a.mov_u64(0, lo);
                                    a.mov_u64(1, hi);
                                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                                }
                                a.b_op(end + 1);
                                a.bind_local(slow_call);
                                inlined_leaf = true;
                            }
                        }
                        // Inline 0-arg LeafPlan::GetThisProp getters (untyped OR simple return type!)
                        if !inlined_leaf
                            && nargs == 0
                            && !callee_func.returns_ref()
                            && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                            && let crate::opcode::LeafPlan::GetThisProp {
                                cache_slot: prop_cache_slot,
                                verify_ret,
                            } = callee_oa.leaf_plan()
                            && let Some(prop_slot) = callee_oa.property_cache.get(
                                prop_cache_slot,
                                cid,
                                callee_func.scope,
                            )
                        {
                            let ret_ty_ok = !verify_ret
                                || callee_func.ret_type.as_ref().is_none_or(|ty| {
                                    ty.mask & crate::types::mask::MIXED != 0
                                        || (ty.classes.is_empty()
                                            && simple_type_tag(l, ty.mask).is_some())
                                });
                            let call_op = &ops[end];
                            let unused = call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0
                                || call_op.result.is_unused();
                            if ret_ty_ok
                                && (unused
                                    || matches!(call_op.result, Operand::Tmp(_) | Operand::Cv(_)))
                            {
                                let slow_call = a.new_local();
                                if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                    && !unused
                                {
                                    emit_check_slot_scalar(&mut a, l, dst, 0, slow_call);
                                }
                                match op.op1 {
                                    Operand::Unused => {
                                        a.cbz_x_local(X_THIS, slow_call);
                                        a.mov_reg(2, X_THIS);
                                    }
                                    Operand::Cv(si) => {
                                        a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                                        a.cmp_w_imm(0, l.obj_tag as u32);
                                        a.b_cond_local(COND_NE, slow_call);
                                        a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                                        if l.rc_box_bias != 0 {
                                            a.add_imm(2, 2, l.rc_box_bias as u32);
                                        }
                                    }
                                    _ => unreachable!(),
                                }
                                a.ldr_x(3, 2, l.zobj_ce_off);
                                a.ldr_w(4, 3, l.ce_id_off);
                                a.cmp_w_imm(4, cid);
                                a.b_cond_local(COND_NE, slow_call);
                                a.ldr_w(4, 2, l.zobj_flags_off);
                                a.mov_u64(5, l.prop_blocked_flags as u64);
                                a.tst_w_reg(4, 5);
                                a.b_cond_local(COND_NE, slow_call);
                                a.ldr_x(4, 2, l.zobj_props_borrow_off);
                                a.cbnz_x_local(4, slow_call);
                                a.ldr_x(3, 2, l.zobj_props_ptr_off);
                                let prop_off = prop_slot * 16;
                                a.ldrb(4, 3, prop_off + l.tag_off);
                                a.cmp_w_imm(4, l.undef_tag as u32);
                                a.b_cond_local(COND_EQ, slow_call);
                                a.cmp_w_imm(4, l.ref_tag as u32);
                                a.b_cond_local(COND_EQ, slow_call);
                                if verify_ret
                                    && let Some(ty) = callee_func.ret_type.as_ref()
                                    && ty.mask & crate::types::mask::MIXED == 0
                                    && let Some((tmin, tmax, allow_null)) =
                                        simple_type_tag(l, ty.mask)
                                {
                                    let ty_ok = a.new_local();
                                    if allow_null {
                                        a.cmp_w_imm(4, l.null_tag as u32);
                                        a.b_cond_local(COND_EQ, ty_ok);
                                    }
                                    if tmin == tmax {
                                        a.cmp_w_imm(4, tmin as u32);
                                        a.b_cond_local(COND_NE, slow_call);
                                    } else {
                                        a.cmp_w_imm(4, tmax as u32);
                                        a.b_cond_local(COND_HI, slow_call);
                                    }
                                    a.bind_local(ty_ok);
                                }
                                if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                    && !unused
                                {
                                    let non_scalar = a.new_local();
                                    a.sub_imm(5, 4, l.scalar_min as u32);
                                    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                                    a.b_cond_local(COND_HI, non_scalar);
                                    a.ldp_x(0, 1, 3, prop_off);
                                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                                    a.b_op(end + 1);
                                    a.bind_local(non_scalar);
                                    emit_clone_non_scalar(
                                        &mut a,
                                        l,
                                        X_SLOTS,
                                        dst as usize * 16,
                                        3,
                                        prop_off,
                                        4,
                                    );
                                }
                                a.b_op(end + 1);
                                a.bind_local(slow_call);
                                inlined_leaf = true;
                            }
                        }
                        if !inlined_leaf
                            && nargs <= 4
                            && nargs <= callee_func.num_params()
                            && ops[ip + 1..end].iter().all(|s| {
                                matches!(
                                    s.code,
                                    Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                                ) && matches!(
                                    s.op1,
                                    Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                                )
                            })
                        {
                            let callee_scope = callee_func.scope.or(Some(cid));
                            let fast_entry =
                                get_or_compile_fast_abi(callee_oa, callee_func, callee_scope);
                            if fast_entry > 1 {
                                let slow_call = a.new_local();
                                emit_direct_fast_abi_call(
                                    &mut a,
                                    l,
                                    ops,
                                    ip,
                                    end,
                                    Some((op.op1, cid)),
                                    fast_entry,
                                    callee_oa.num_slots as usize,
                                    slow_call,
                                );
                                a.bind_local(slow_call);
                            } else if fast_entry == 1 {
                                known_not_fast_abi = true;
                            }
                        } else if !inlined_leaf && callee_oa.fast_abi_code.get() == 1 {
                            known_not_fast_abi = true;
                        }
                    }
                }
                let helper_off = if known_not_fast_abi {
                    std::mem::offset_of!(HelperTable, fused_method_call_frame)
                } else {
                    std::mem::offset_of!(HelperTable, fused_method_call)
                };
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    end + 1,
                    helper_off,
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
                let end = ip + op.jmp as usize;
                if end < nops
                    && ops[end].code == Opcode::DoFcall
                    && let Some(callee_func) = oa.cached_function(ip)
                {
                    let nargs = end - ip - 1;
                    let sends_ok = nargs <= 5
                        && ops[ip + 1..end].iter().all(|s| {
                            matches!(
                                s.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            ) && matches!(
                                s.op1,
                                Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                            )
                        });
                    if sends_ok {
                        match &callee_func.body {
                            crate::func::FuncBody::User(callee_oa)
                                if nargs <= 4 && nargs <= callee_func.num_params() =>
                            {
                                let fast_entry =
                                    get_or_compile_fast_abi(callee_oa, &callee_func, None);
                                if fast_entry > 1 {
                                    let slow_call = a.new_local();
                                    emit_direct_fast_abi_call(
                                        &mut a,
                                        l,
                                        ops,
                                        ip,
                                        end,
                                        None,
                                        fast_entry,
                                        callee_oa.num_slots as usize,
                                        slow_call,
                                    );
                                    a.bind_local(slow_call);
                                }
                            }
                            crate::func::FuncBody::Builtin(_)
                                if is_fast_pure_builtin_name(callee_func.name.as_bytes())
                                    && !(callee_func.name.as_bytes() == b"preg_match"
                                        && nargs >= 3) =>
                            {
                                let slow_call = a.new_local();
                                let name_bytes = callee_func.name.as_bytes();
                                let call_op = &ops[end];
                                let result_unused =
                                    call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0
                                        || call_op.result.is_unused();
                                let ret_dst_slot = if result_unused {
                                    None
                                } else if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                {
                                    Some(dst)
                                } else {
                                    None
                                };
                                if nargs == 1
                                    && (result_unused || ret_dst_slot.is_some())
                                    && emit_inline_pure_builtin_1(
                                        &mut a,
                                        l,
                                        name_bytes,
                                        ops[ip + 1].op1,
                                        ret_dst_slot,
                                        end + 1,
                                        slow_call,
                                    )
                                {
                                    a.bind_local(slow_call);
                                } else {
                                    a.ldr_x(26, X_CTX, std::mem::offset_of!(JitCtx, fast_sp));
                                    a.ldr_x(7, X_CTX, std::mem::offset_of!(JitCtx, fast_sp_end));
                                    a.add_imm(8, 26, (nargs * 16) as u32);
                                    a.cmp_x_reg(8, 7);
                                    a.b_cond_local(COND_HI, slow_call);
                                    if result_unused || ret_dst_slot.is_some() {
                                        if let Some(dst) = ret_dst_slot {
                                            emit_check_slot_scalar(&mut a, l, dst, 0, slow_call);
                                        }
                                        for (k, send) in ops[ip + 1..end].iter().enumerate() {
                                            let (b, o) = match send.op1 {
                                                Operand::Const(ci) => (X_LITS, ci as usize * 16),
                                                Operand::Cv(si) | Operand::Tmp(si) => {
                                                    (X_SLOTS, si as usize * 16)
                                                }
                                                _ => unreachable!(),
                                            };
                                            a.ldp_x(2, 3, b, o);
                                            a.stp_x(2, 3, 26, k * 16);
                                        }
                                        a.mov_reg(0, X_CTX);
                                        a.mov_u64(1, name_bytes.as_ptr() as u64);
                                        a.mov_u64(2, name_bytes.len() as u64);
                                        a.mov_reg(3, 26);
                                        a.mov_u64(4, nargs as u64);
                                        match ret_dst_slot {
                                            Some(dst) => a.add_imm(5, X_SLOTS, dst * 16),
                                            None => a.mov_u64(5, 0),
                                        }
                                        a.call_helper(std::mem::offset_of!(
                                            HelperTable,
                                            fast_builtin_raw
                                        ));
                                        a.mov_u64(14, l.undef_tag as u64);
                                        for k in 0..nargs {
                                            a.strb(14, 26, k * 16 + l.tag_off);
                                        }
                                        a.cbnz_x_local(0, slow_call);
                                        for send in &ops[ip + 1..end] {
                                            if let Operand::Tmp(ti) = send.op1 {
                                                emit_clear_tmp(&mut a, l, ti);
                                            }
                                        }
                                        a.b_op(end + 1);
                                    }
                                    a.bind_local(slow_call);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    end + 1,
                    std::mem::offset_of!(HelperTable, fused_fcall),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::DoFcall => {
                emit_branching_helper_call(
                    &mut a,
                    ip as u32,
                    ip + 1,
                    std::mem::offset_of!(HelperTable, fast_do_fcall),
                    lbl_ret_done,
                    lbl_dispatch_ip,
                );
                ip += 1;
                continue;
            }

            Opcode::Return => {
                a.str_x(
                    X_TIMEOUT,
                    X_CTX,
                    std::mem::offset_of!(JitCtx, timeout_countdown),
                );
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, ip as u64);
                a.mov_u64(2, prefix_slots[ip] as u64);
                a.call_helper(std::mem::offset_of!(HelperTable, fast_return));
                a.cbnz_x_local(0, lbl_real_deopt);
                a.b_local(lbl_ret_done);
                ip += 1;
                continue;
            }

            _ => {}
        }

        // General fallback: branching ops vs sequential ops
        if can_change_ip(op.code) {
            emit_fallback_branching(&mut a, ip as u32, lbl_ret_done, lbl_dispatch_ip);
        } else {
            emit_fallback_seq(&mut a, ip as u32, lbl_ret_done, lbl_ret_deopt);
        }
        ip += 1;
    }

    // End of op array -> RET_DONE
    op_offsets[nops] = a.pos();
    a.b_local(lbl_ret_done);

    // --- Shared dispatch table for dynamic next_ip (in w0) ---
    a.bind_local(lbl_dispatch_ip);
    a.cmp_w_imm(0, nops as u32);
    a.b_cond_local(COND_HS, lbl_ret_done);
    let tbl_adr_pos = a.pos();
    a.emit(0); // ADR x1, table (patched below)
    // LDR w2, [x1, x0, LSL #2]
    a.emit(0xB860_7800 | (1 << 5) | 2);
    // ADD x1, x1, w2, SXTW
    a.emit(0x8B20_C000 | (2 << 16) | (1 << 5) | 1);
    a.br(1);

    // --- Shared Epilogues ---
    a.bind_local(lbl_ret_done);
    a.str_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.mov_u64(0, RET_DONE);
    emit_epilogue(&mut a);

    // When a sequential helper advances ip by != 1 (e.g. fused branch/op in dispatch_cold),
    // stay inside ARM64 JIT by jumping through `lbl_dispatch_ip` instead of deopting to `run_ops_fast`!
    a.bind_local(lbl_ret_deopt);
    a.ldr_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.ldr_w(0, X_CTX, std::mem::offset_of!(JitCtx, resume_ip));
    a.b_local(lbl_dispatch_ip);

    // Fallback target for mid-fusion `op_offsets[ip] == usize::MAX` or `helper_fast_return` deopt.
    let real_deopt_pos = a.pos();
    a.bind_local(lbl_real_deopt);
    a.str_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.mov_u64(0, RET_DEOPT);
    emit_epilogue(&mut a);

    // --- PC-relative jump table (32-bit signed byte offsets from table_start) ---
    let table_start = a.pos();
    let rel_bytes = ((table_start - tbl_adr_pos) * 4) as i32;
    let immlo = (rel_bytes as u32) & 3;
    let immhi = ((rel_bytes >> 2) as u32) & 0x7_FFFF;
    a.code[tbl_adr_pos] = 0x1000_0000 | (immlo << 29) | (immhi << 5) | 1;
    for &off in &op_offsets[..nops] {
        let target = if off == usize::MAX {
            real_deopt_pos
        } else {
            off
        };
        let delta = (target as isize - table_start as isize) * 4;
        a.emit(delta as i32 as u32);
    }

    if !a.resolve_all(&op_offsets) {
        return 1;
    }
    alloc_code(&a.code).unwrap_or(1)
}

fn emit_epilogue(a: &mut Asm) {
    a.ldp_x(25, 26, 31, 64);
    a.ldp_x(23, 24, 31, 48);
    a.ldp_x(21, 22, 31, 32);
    a.ldp_x(19, 20, 31, 16);
    a.ldp_post_sp(29, 30, 80);
    a.ret();
}

fn emit_fast_seq_helper(
    a: &mut Asm,
    op_idx: u32,
    helper_off: usize,
    lbl_done: usize,
    lbl_deopt: usize,
) {
    a.mov_reg(0, X_CTX);
    a.mov_u64(1, op_idx as u64);
    a.call_helper(helper_off);
    a.cmp_x_imm(0, 1);
    a.b_cond_local(COND_EQ, lbl_done);
    a.cmp_x_imm(0, 2);
    a.b_cond_local(COND_EQ, lbl_deopt);
}

fn emit_fallback_seq(a: &mut Asm, op_idx: u32, lbl_done: usize, lbl_deopt: usize) {
    a.str_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.mov_reg(0, X_CTX);
    a.mov_u64(1, op_idx as u64);
    a.call_helper(std::mem::offset_of!(HelperTable, exec_op_seq));
    a.ldr_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.cmp_x_imm(0, 1);
    a.b_cond_local(COND_EQ, lbl_done);
    a.cmp_x_imm(0, 2);
    a.b_cond_local(COND_EQ, lbl_deopt);
}

fn emit_branching_helper_call(
    a: &mut Asm,
    op_idx: u32,
    expected_next_ip: usize,
    helper_off: usize,
    lbl_done: usize,
    lbl_dispatch: usize,
) {
    a.str_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.mov_reg(0, X_CTX);
    a.mov_u64(1, op_idx as u64);
    a.call_helper(helper_off);
    a.ldr_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.cmn_x_imm1(0);
    a.b_cond_local(COND_EQ, lbl_done);
    a.cmp_w_imm(0, expected_next_ip as u32);
    a.b_cond_op(COND_EQ, expected_next_ip);
    a.b_local(lbl_dispatch);
}

fn emit_fallback_branching(a: &mut Asm, op_idx: u32, lbl_done: usize, lbl_dispatch: usize) {
    a.str_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.mov_reg(0, X_CTX);
    a.mov_u64(1, op_idx as u64);
    a.call_helper(std::mem::offset_of!(HelperTable, exec_op));
    a.ldr_x(
        X_TIMEOUT,
        X_CTX,
        std::mem::offset_of!(JitCtx, timeout_countdown),
    );
    a.cmn_x_imm1(0);
    a.b_cond_local(COND_EQ, lbl_done);
    a.b_local(lbl_dispatch);
}

pub(crate) fn can_change_ip(code: Opcode) -> bool {
    matches!(
        code,
        Opcode::Jmp
            | Opcode::JmpZ
            | Opcode::JmpNz
            | Opcode::JmpZEx
            | Opcode::JmpNzEx
            | Opcode::Coalesce
            | Opcode::JmpNull
            | Opcode::FeResetR
            | Opcode::FeResetRw
            | Opcode::FeFetchR
            | Opcode::FeFetchRw
            | Opcode::FastCall
            | Opcode::FastRet
            | Opcode::Throw
            | Opcode::Return
            | Opcode::ReturnByRef
            | Opcode::InitMethodCall
            | Opcode::InitFcallByName
            | Opcode::InitNsFcallByName
            | Opcode::InitDynamicCall
            | Opcode::InitStaticMethodCall
            | Opcode::New
            | Opcode::DoFcall
            | Opcode::AssignDim
            | Opcode::AssignDimOp
            | Opcode::AssignObj
            | Opcode::AssignObjOp
            | Opcode::AssignStaticProp
            | Opcode::AssignStaticPropOp
            | Opcode::IncludeOrEval
            | Opcode::GeneratorCreate
            | Opcode::Yield
            | Opcode::YieldFrom
            | Opcode::GeneratorReturn
    )
}

// ---------------------------------------------------------------------------
// Direct-call Fast-ABI Compiler (zero Frame, zero ValueBuffer, zero Call!)
// ---------------------------------------------------------------------------

fn get_or_compile_fast_abi(oa: &OpArray, func: &crate::func::Func, scope: Option<u32>) -> usize {
    let cur = oa.fast_abi_code.get();
    if cur != 0 {
        return cur;
    }
    // Mark in-progress as 1 to prevent infinite recursion on self-recursive functions.
    oa.fast_abi_code.set(1);
    let code = compile_fast_abi(oa, func, scope);
    oa.fast_abi_code.set(code);
    code
}

fn emit_direct_fast_abi_call(
    a: &mut Asm,
    l: &Layout,
    ops: &[crate::opcode::Op],
    ip: usize,
    end: usize,
    recv: Option<(Operand, u32)>,
    fast_entry: usize,
    callee_num_slots: usize,
    slow_call: usize,
) {
    let call_op = &ops[end];
    let result_unused =
        call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || call_op.result.is_unused();
    let ret_dst_slot = if result_unused {
        None
    } else if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result {
        Some(dst)
    } else {
        a.b_local(slow_call);
        return;
    };

    // Guard 1: return destination slot must be scalar (no dtor on overwrite).
    let tmp_recv = match recv {
        Some((Operand::Tmp(ti), _)) => Some(ti),
        _ => None,
    };
    if let Some(dst) = ret_dst_slot {
        if tmp_recv == Some(dst) {
            a.b_local(slow_call);
            return;
        }
        emit_check_slot_scalar(a, l, dst, 0, slow_call);
    }

    // Guard 2: receiver object check for instance method calls.
    if let Some((recv_op, expected_ce_id)) = recv {
        match recv_op {
            Operand::Unused => {
                a.cbz_x_local(X_THIS, slow_call);
                a.ldr_x(3, X_THIS, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, slow_call);
            }
            Operand::Cv(si) => {
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.obj_tag as u32);
                a.b_cond_local(COND_NE, slow_call);
                a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                if l.rc_box_bias != 0 {
                    a.add_imm(2, 2, l.rc_box_bias as u32);
                }
                a.ldr_x(3, 2, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, slow_call);
            }
            Operand::Tmp(ti) => {
                if !l.inline_rc_ok {
                    a.b_local(slow_call);
                    return;
                }
                a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.obj_tag as u32);
                a.b_cond_local(COND_NE, slow_call);
                a.ldr_x(2, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
                // Require strong > 1 so releasing Tmp receiver cannot trigger a dtor!
                a.ldr_x(3, 2, 0);
                a.cmp_x_imm(3, 1);
                a.b_cond_local(COND_EQ, slow_call);
                if l.rc_box_bias != 0 {
                    a.add_imm(2, 2, l.rc_box_bias as u32);
                }
                a.ldr_x(3, 2, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, slow_call);
            }
            _ => {
                a.b_local(slow_call);
                return;
            }
        }
    }

    // Guard 3: check all Send* arg operands are plain (not Undef/Ref).
    let nargs = end - ip - 1;
    for send in &ops[ip + 1..end] {
        match send.op1 {
            Operand::Const(_) => {}
            Operand::Cv(si) | Operand::Tmp(si) => {
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, slow_call);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, slow_call);
            }
            _ => {
                a.b_local(slow_call);
                return;
            }
        }
    }

    // Guard 4: check flat fast_stack has enough room for callee_num_slots.
    a.ldr_x(26, X_CTX, std::mem::offset_of!(JitCtx, fast_sp));
    a.ldr_x(7, X_CTX, std::mem::offset_of!(JitCtx, fast_sp_end));
    a.add_imm(8, 26, (callee_num_slots * 16) as u32);
    a.cmp_x_reg(8, 7);
    a.b_cond_local(COND_HI, slow_call);

    // Copy args into fast_sp[0..nargs] (leaving caller Tmp args intact in case of deopt).
    for (k, send) in ops[ip + 1..end].iter().enumerate() {
        let dst_off = k * 16;
        match send.op1 {
            Operand::Const(ci) => {
                a.add_imm(0, 26, dst_off as u32);
                a.add_imm(1, X_LITS, ci * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
            }
            Operand::Cv(si) | Operand::Tmp(si) => {
                let non_scalar = a.new_local();
                let arg_done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.sub_imm(1, 0, l.scalar_min as u32);
                a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                a.b_cond_local(COND_HI, non_scalar);
                a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                a.stp_x(2, 3, 26, dst_off);
                a.b_local(arg_done);
                a.bind_local(non_scalar);
                emit_clone_non_scalar(a, l, 26, dst_off, X_SLOTS, si as usize * 16, 0);
                a.bind_local(arg_done);
            }
            _ => unreachable!(),
        }
    }

    // Prepare Fast-ABI arguments:
    // x0 = callee_slots (x26), x1 = callee_this, x2 = nargs, x3 = ret_dst,
    // x4 = helpers, x5 = fast_sp_end, x6 = ctx
    a.mov_reg(0, 26);
    match recv {
        None => a.mov_u64(1, 0),
        Some((Operand::Unused, _)) => a.mov_reg(1, X_THIS),
        Some((Operand::Cv(si) | Operand::Tmp(si), _)) => {
            a.ldr_x(1, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
            if l.rc_box_bias != 0 {
                a.add_imm(1, 1, l.rc_box_bias as u32);
            }
        }
        _ => unreachable!(),
    }
    a.mov_u64(2, nargs as u64);
    match ret_dst_slot {
        Some(dst) => a.add_imm(3, X_SLOTS, dst * 16),
        None => a.mov_u64(3, 0),
    }
    a.mov_reg(4, X_HELPERS);
    a.ldr_x(5, X_CTX, std::mem::offset_of!(JitCtx, fast_sp_end));
    a.mov_reg(6, X_CTX);
    a.mov_u64(16, fast_entry as u64);
    a.blr(16);

    // If callee returned DEOPT (x0 != 0), fall back to normal fused call!
    a.cbnz_x_local(0, slow_call);

    // Success! Release Tmp receiver (strong was > 1, cannot trigger dtor!).
    if let Some(ti) = tmp_recv {
        a.ldr_x(1, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
        a.ldr_x(2, 1, 0);
        a.sub_imm(2, 2, 1);
        a.str_x(2, 1, 0);
        emit_store_undef(a, l, ti);
    }
    // Drop any consumed Tmp arguments from caller slots.
    for send in &ops[ip + 1..end] {
        if let Operand::Tmp(ti) = send.op1 {
            emit_clear_tmp(a, l, ti);
        }
    }
    a.b_op(end + 1);
}

fn emit_type_check(
    a: &mut Asm,
    l: &Layout,
    ty: &crate::types::TypeDecl,
    base: u32,
    off: usize,
    ok_lbl: usize,
    fail_lbl: usize,
    allow_raw_ty_ptr: bool,
    cached_ce_id: u32,
) -> bool {
    // `mixed` accepts any defined non-ref value.
    if ty.mask & crate::types::mask::MIXED != 0 {
        a.ldrb(0, base, off + l.tag_off);
        a.cmp_w_imm(0, l.ref_tag as u32);
        a.b_cond_local(COND_EQ, fail_lbl);
        a.b_local(ok_lbl);
        return true;
    }
    if ty.classes.is_empty()
        && let Some((tmin, tmax, allow_null)) = simple_type_tag(l, ty.mask)
    {
        a.ldrb(0, base, off + l.tag_off);
        if allow_null {
            a.cmp_w_imm(0, l.null_tag as u32);
            a.b_cond_local(COND_EQ, ok_lbl);
        }
        if tmin == tmax {
            a.cmp_w_imm(0, tmin as u32);
            a.b_cond_local(COND_NE, fail_lbl);
        } else {
            a.cmp_w_imm(0, tmax as u32);
            a.b_cond_local(COND_HI, fail_lbl);
        }
        a.b_local(ok_lbl);
        return true;
    }
    if !ty.classes.is_empty() && cached_ce_id != 0 && l.ce_id_off.is_multiple_of(4) {
        let miss_lbl = if allow_raw_ty_ptr {
            a.new_local()
        } else {
            fail_lbl
        };
        a.ldrb(0, base, off + l.tag_off);
        if ty.allows_null() {
            a.cmp_w_imm(0, l.null_tag as u32);
            a.b_cond_local(COND_EQ, ok_lbl);
        }
        a.cmp_w_imm(0, l.obj_tag as u32);
        a.b_cond_local(COND_NE, miss_lbl);
        if ty.mask & crate::types::mask::OBJECT != 0 {
            a.b_local(ok_lbl);
        } else {
            a.ldr_x(1, base, off + l.obj_ptr_off);
            if l.rc_box_bias != 0 {
                a.add_imm(1, 1, l.rc_box_bias as u32);
            }
            a.ldr_x(1, 1, l.zobj_ce_off);
            // LDR W1, [X1, #ce_id_off]
            a.emit(0xB940_0000 | (((l.ce_id_off as u32) / 4) << 10) | (1 << 5) | 1);
            a.mov_u64(2, cached_ce_id as u64);
            // CMP W1, W2
            a.emit(0x6B00_001F | (2 << 16) | (1 << 5));
            a.b_cond_local(COND_EQ, ok_lbl);
        }
        if !allow_raw_ty_ptr {
            a.b_local(fail_lbl);
            return true;
        }
        a.bind_local(miss_lbl);
    }
    if !allow_raw_ty_ptr {
        return false;
    }
    // Permanent class/function method only: check via frame-free `helper_accepts_plain`.
    a.mov_u64(0, ty as *const crate::types::TypeDecl as u64);
    a.add_imm(1, base, off as u32);
    a.call_helper(std::mem::offset_of!(HelperTable, accepts_plain));
    a.cbz_x_local(0, fail_lbl);
    a.b_local(ok_lbl);
    true
}

fn compile_fast_abi(oa: &OpArray, func: &crate::func::Func, scope: Option<u32>) -> usize {
    let l = layout();
    if !l.valid
        || oa.ops.is_empty()
        || oa.ops.len() > 256
        || oa.num_slots > 64
        || oa.is_generator
        || !oa.auto_globals.is_empty()
        || !oa.try_catch.is_empty()
        || func.is_variadic()
        || func.returns_ref()
        || func.params.iter().any(|p| p.by_ref)
        || func.flags
            & (crate::func::acc::ABSTRACT
                | crate::func::acc::DEPRECATED
                | crate::func::acc::NODISCARD)
            != 0
    {
        return 1;
    }

    let ops = &oa.ops;
    let nops = ops.len();
    let num_slots = oa.num_slots as usize;

    let mut a = Asm::new();
    let mut op_offsets = vec![usize::MAX; nops + 1];
    let mut fast_edges: Vec<(usize, usize)> = Vec::new();
    let mut used_mask: u64 = if func.num_params() >= 64 {
        u64::MAX
    } else {
        (1u64 << func.num_params()) - 1
    };
    let mut has_assign_obj = false;
    let mut has_unsupported = false;
    let lbl_ok = a.new_local();
    let lbl_deopt = a.new_local();

    // Fast-ABI Prologue: save x29, x30, x19..x27 (96 bytes)
    a.stp_pre_sp(29, 30, -96);
    a.stp_x(19, 20, 31, 16);
    a.stp_x(21, 22, 31, 32);
    a.stp_x(23, 24, 31, 48);
    a.stp_x(25, 26, 31, 64);
    a.str_x(27, 31, 80);

    // x0=slots, x1=this, x2=nargs, x3=ret_dst, x4=helpers, x5=fast_sp_end, x6=ctx
    a.mov_reg(X_CTX, 6);
    a.mov_reg(X_SLOTS, 0);
    a.mov_reg(X_THIS, 1);
    a.mov_u64(X_LITS, oa.literals.as_ptr() as u64);
    a.mov_reg(X_NARGS, 2);
    a.mov_reg(X_HELPERS, 4);
    a.mov_reg(25, 3); // x25 = ret_dst
    a.add_imm(26, 0, (num_slots * 16) as u32); // x26 = child_fast_sp
    a.mov_reg(27, 5); // x27 = fast_sp_end

    let mut ip = 0usize;
    while ip < nops {
        op_offsets[ip] = a.pos();
        let op = &ops[ip];
        let get_mat = |_asm: &mut Asm| -> usize { lbl_deopt };
        let mut handled = true;
        match op.code {
            Opcode::Nop | Opcode::Ticks => {}
            Opcode::Recv | Opcode::RecvInit => {
                if let Operand::Const(li) = op.op1
                    && let Zval::Long(argno) = oa.literals[li as usize]
                    && argno >= 1
                    && let Some(p) = func.params.get((argno - 1) as usize)
                    && !p.by_ref
                {
                    let idx = (argno - 1) as usize;
                    let mat_lbl = get_mat(&mut a);
                    let done = a.new_local();
                    let missing = a.new_local();
                    a.cmp_x_imm(X_NARGS, idx as u32);
                    a.b_cond_local(COND_LE, missing);
                    a.ldrb(0, X_SLOTS, idx * 16 + l.tag_off);
                    a.cmp_w_imm(0, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, mat_lbl);
                    if let Some(ty) = p.ty.as_ref() {
                        let cached_cid = oa.param_ce_cache.get(idx).map_or(0, |c| c.get());
                        if !emit_type_check(
                            &mut a,
                            l,
                            ty,
                            X_SLOTS,
                            idx * 16,
                            done,
                            mat_lbl,
                            true,
                            cached_cid,
                        ) {
                            a.b_local(mat_lbl);
                        }
                    } else {
                        a.b_local(done);
                    }
                    a.bind_local(missing);
                    if op.code == Opcode::RecvInit
                        && let Operand::Const(di) = op.op2
                    {
                        let def = &oa.literals[di as usize];
                        if matches!(
                            def,
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, di as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, idx * 16);
                        } else {
                            a.add_imm(0, X_SLOTS, (idx * 16) as u32);
                            a.add_imm(1, X_LITS, di * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    } else {
                        a.b_local(mat_lbl);
                    }
                    a.bind_local(done);
                } else {
                    handled = false;
                }
            }
            Opcode::BindStatic
                if op.ext
                    & (crate::compile::stmt::STATIC_BIND_REF
                        | crate::compile::stmt::STATIC_INIT_OR_JMP)
                    == 0
                    && matches!(op.op1, Operand::Cv(_)) =>
            {
                let Operand::Cv(cv) = op.op1 else {
                    unreachable!()
                };
                if (cv as usize) < 64 {
                    used_mask |= 1u64 << (cv as usize);
                }
                a.ldrb(0, X_SLOTS, cv as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, lbl_deopt);
            }
            Opcode::VerifyReturnType => {
                if let Some(ty) = func.ret_type.as_ref()
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && (op.result.is_unused() || matches!(op.result, Operand::Tmp(_)))
                {
                    let (base, off) = match op.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                        Operand::Const(i) => (X_LITS, i as usize * 16),
                        _ => unreachable!(),
                    };
                    let mat_lbl = get_mat(&mut a);
                    let verified = a.new_local();
                    if let Operand::Tmp(dst) = op.result
                        && op.result != op.op1
                    {
                        emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                    }
                    let cached_cid = oa.ret_ce_cache.get();
                    if !emit_type_check(
                        &mut a, l, ty, base, off, verified, mat_lbl, true, cached_cid,
                    ) {
                        a.b_local(mat_lbl);
                    }
                    a.bind_local(verified);
                    if let Operand::Tmp(dst) = op.result
                        && op.result != op.op1
                    {
                        match op.op1 {
                            Operand::Tmp(ti) => {
                                a.ldp_x(1, 2, X_SLOTS, ti as usize * 16);
                                a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                                emit_store_undef(&mut a, l, ti);
                            }
                            Operand::Cv(si) => {
                                a.add_imm(0, X_SLOTS, dst * 16);
                                a.add_imm(1, X_SLOTS, si * 16);
                                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                            }
                            Operand::Const(ci) => {
                                a.add_imm(0, X_SLOTS, dst * 16);
                                a.add_imm(1, X_LITS, ci * 16);
                                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                            }
                            _ => unreachable!(),
                        }
                    }
                } else {
                    handled = false;
                }
            }
            Opcode::Jmp if (op.jmp as usize) > ip => {
                a.b_op(op.jmp as usize);
            }
            Opcode::JmpZ | Opcode::JmpNz
                if (op.jmp as usize) > ip
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let is_jmpz = op.code == Opcode::JmpZ;
                let target = op.jmp as usize;
                let next = ip + 1;
                let mat_lbl = get_mat(&mut a);
                let taken = a.new_local();
                let not_taken = a.new_local();
                let (base, off, tmp_slot) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16, None),
                    Operand::Tmp(i) => (X_SLOTS, i as usize * 16, Some(i)),
                    Operand::Const(i) => (X_LITS, i as usize * 16, None),
                    _ => unreachable!(),
                };
                if is_jmpz {
                    emit_truthy_branch(&mut a, l, base, off, not_taken, taken, mat_lbl);
                } else {
                    emit_truthy_branch(&mut a, l, base, off, taken, not_taken, mat_lbl);
                }
                a.bind_local(taken);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.b_op(target);
                a.bind_local(not_taken);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.b_op(next);
            }
            Opcode::Assign
                if op.result.is_unused()
                    && op.op2 != Operand::Path
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.op2, Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)) =>
            {
                let Operand::Cv(dst) = op.op1 else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                match op.op2 {
                    Operand::Const(ci) => {
                        if matches!(
                            oa.literals[ci as usize],
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        } else {
                            a.add_imm(0, X_SLOTS, dst * 16);
                            a.add_imm(1, X_LITS, ci * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    }
                    Operand::Tmp(ti) => {
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.ldp_x(2, 3, X_SLOTS, ti as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, ti);
                    }
                    Operand::Cv(si) => {
                        a.ldrb(1, X_SLOTS, si as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        let non_scalar = a.new_local();
                        let adone = a.new_local();
                        a.sub_imm(2, 1, l.scalar_min as u32);
                        a.cmp_w_imm(2, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, non_scalar);
                        a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        a.b_local(adone);
                        a.bind_local(non_scalar);
                        emit_clone_non_scalar(
                            &mut a,
                            l,
                            X_SLOTS,
                            dst as usize * 16,
                            X_SLOTS,
                            si as usize * 16,
                            1,
                        );
                        a.bind_local(adone);
                    }
                    _ => unreachable!(),
                }
            }
            Opcode::QmAssign
                if matches!(op.result, Operand::Tmp(_) | Operand::Cv(_))
                    && matches!(op.op1, Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)) =>
            {
                let (Operand::Tmp(dst) | Operand::Cv(dst)) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                match op.op1 {
                    Operand::Const(ci) => {
                        if matches!(
                            oa.literals[ci as usize],
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                        } else {
                            a.add_imm(0, X_SLOTS, dst * 16);
                            a.add_imm(1, X_LITS, ci * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    }
                    Operand::Tmp(ti) => {
                        a.ldrb(1, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.ldp_x(2, 3, X_SLOTS, ti as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, ti);
                    }
                    Operand::Cv(si) => {
                        a.ldrb(1, X_SLOTS, si as usize * 16 + l.tag_off);
                        a.cmp_w_imm(1, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(1, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        let non_scalar = a.new_local();
                        let adone = a.new_local();
                        a.sub_imm(2, 1, l.scalar_min as u32);
                        a.cmp_w_imm(2, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, non_scalar);
                        a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                        a.stp_x(2, 3, X_SLOTS, dst as usize * 16);
                        a.b_local(adone);
                        a.bind_local(non_scalar);
                        emit_clone_non_scalar(
                            &mut a,
                            l,
                            X_SLOTS,
                            dst as usize * 16,
                            X_SLOTS,
                            si as usize * 16,
                            1,
                        );
                        a.bind_local(adone);
                    }
                    _ => unreachable!(),
                }
            }
            Opcode::Free if matches!(op.op1, Operand::Tmp(_)) => {
                if let Operand::Tmp(ti) = op.op1 {
                    emit_clear_tmp(&mut a, l, ti);
                }
            }
            Opcode::FetchObjR | Opcode::FetchObjIs
                if op.ext != 0
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                if let Some((expected_ce_id, sc, prop_slot)) = oa.property_cache.peek_recent(op.ext)
                    && sc == scope
                {
                    let Operand::Tmp(dst) = op.result else {
                        unreachable!()
                    };
                    let mat_lbl = get_mat(&mut a);
                    emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                    match op.op1 {
                        Operand::Unused => {
                            a.cbz_x_local(X_THIS, mat_lbl);
                            a.mov_reg(2, X_THIS);
                        }
                        Operand::Cv(si) => {
                            a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                            a.cmp_w_imm(0, l.obj_tag as u32);
                            a.b_cond_local(COND_NE, mat_lbl);
                            a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                            if l.rc_box_bias != 0 {
                                a.add_imm(2, 2, l.rc_box_bias as u32);
                            }
                        }
                        _ => unreachable!(),
                    }
                    a.ldr_x(3, 2, l.zobj_ce_off);
                    a.ldr_w(4, 3, l.ce_id_off);
                    a.cmp_w_imm(4, expected_ce_id);
                    a.b_cond_local(COND_NE, mat_lbl);
                    a.ldr_w(4, 2, l.zobj_flags_off);
                    a.mov_u64(5, l.prop_blocked_flags as u64);
                    a.tst_w_reg(4, 5);
                    a.b_cond_local(COND_NE, mat_lbl);
                    a.ldr_x(4, 2, l.zobj_props_borrow_off);
                    a.cbnz_x_local(4, mat_lbl);
                    a.ldr_x(3, 2, l.zobj_props_ptr_off);
                    let prop_off = prop_slot as usize * 16;
                    a.ldrb(4, 3, prop_off + l.tag_off);
                    a.cmp_w_imm(4, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, mat_lbl);
                    a.cmp_w_imm(4, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, mat_lbl);
                    let non_scalar = a.new_local();
                    let done = a.new_local();
                    a.sub_imm(5, 4, l.scalar_min as u32);
                    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, non_scalar);
                    a.ldp_x(0, 1, 3, prop_off);
                    a.stp_x(0, 1, X_SLOTS, dst as usize * 16);
                    a.b_local(done);
                    a.bind_local(non_scalar);
                    emit_clone_non_scalar(&mut a, l, X_SLOTS, dst as usize * 16, 3, prop_off, 4);
                    a.bind_local(done);
                } else {
                    handled = false;
                }
            }
            Opcode::FetchDimR | Opcode::FetchDimIs | Opcode::IssetIsEmptyDimObj
                if (op.code != Opcode::IssetIsEmptyDimObj || op.ext & 1 == 0)
                    && matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mode = match op.code {
                    Opcode::IssetIsEmptyDimObj => 2u64,
                    Opcode::FetchDimIs => 1u64,
                    _ => 0u64,
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.add_imm(0, b1, o1 as u32);
                a.add_imm(1, b2, o2 as u32);
                a.add_imm(2, X_SLOTS, dst * 16);
                a.mov_u64(3, mode);
                a.call_helper(std::mem::offset_of!(HelperTable, dim_raw));
                a.cbnz_x_local(0, mat_lbl);
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
            }
            Opcode::IssetIsEmptyCv
                if (op.ext & 1 == 0)
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let is_false = a.new_local();
                let done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, mat_lbl);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, is_false);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_false);
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(done);
                a.bind_local(is_false);
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.bind_local(done);
            }
            Opcode::TypeCheck
                if matches!(op.op1, Operand::Cv(_)) && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mask = op.ext & !FUSE_NEXT_BRANCH;
                if let Some((tmin, tmax, false)) = simple_type_tag(l, mask) {
                    let mat_lbl = get_mat(&mut a);
                    emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                    let is_true = a.new_local();
                    let done = a.new_local();
                    a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                    a.cmp_w_imm(0, l.undef_tag as u32);
                    a.b_cond_local(COND_EQ, mat_lbl);
                    a.cmp_w_imm(0, l.ref_tag as u32);
                    a.b_cond_local(COND_EQ, mat_lbl);
                    if tmin == tmax {
                        a.cmp_w_imm(0, tmin as u32);
                        a.b_cond_local(COND_EQ, is_true);
                    } else {
                        a.cmp_w_imm(0, tmax as u32);
                        a.b_cond_local(COND_LO, is_true);
                        a.cmp_w_imm(0, tmax as u32);
                        a.b_cond_local(COND_EQ, is_true);
                    }
                    a.mov_u64(1, 0);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.b_local(done);
                    a.bind_local(is_true);
                    a.mov_u64(1, 1);
                    emit_store_bool(&mut a, l, dst, 1);
                    a.bind_local(done);
                } else {
                    handled = false;
                }
            }
            Opcode::IsIdentical | Opcode::IsNotIdentical
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_) | Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let invert = op.code == Opcode::IsNotIdentical;
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.add_imm(0, b1, o1 as u32);
                a.add_imm(1, b2, o2 as u32);
                a.call_helper(std::mem::offset_of!(HelperTable, identical_ptrs));
                a.cmp_x_imm(0, 2);
                a.b_cond_local(COND_EQ, mat_lbl);
                if invert {
                    a.eor_w_1(0, 0);
                }
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    a.mov_reg(15, 0);
                    emit_clear_tmp(&mut a, l, ti);
                    a.mov_reg(0, 15);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                {
                    a.mov_reg(15, 0);
                    emit_clear_tmp(&mut a, l, ti);
                    a.mov_reg(0, 15);
                }
                emit_store_bool(&mut a, l, dst, 0);
            }
            Opcode::JmpZEx | Opcode::JmpNzEx
                if (op.jmp as usize) > ip
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let is_jmpz = op.code == Opcode::JmpZEx;
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let target = op.jmp as usize;
                let next = ip + 1;
                let mat_lbl = get_mat(&mut a);
                let is_true = a.new_local();
                let is_false = a.new_local();
                let (base, off, tmp_slot) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16, None),
                    Operand::Tmp(i) => (X_SLOTS, i as usize * 16, Some(i)),
                    Operand::Const(i) => (X_LITS, i as usize * 16, None),
                    _ => unreachable!(),
                };
                if tmp_slot != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                }
                emit_truthy_branch(&mut a, l, base, off, is_true, is_false, mat_lbl);
                a.bind_local(is_true);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_op(if is_jmpz { next } else { target });
                a.bind_local(is_false);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_op(if is_jmpz { target } else { next });
            }
            Opcode::Bool
                if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                let is_true = a.new_local();
                let is_false = a.new_local();
                let bdone = a.new_local();
                let (base, off, tmp_slot) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16, None),
                    Operand::Tmp(i) => (X_SLOTS, i as usize * 16, Some(i)),
                    Operand::Const(i) => (X_LITS, i as usize * 16, None),
                    _ => unreachable!(),
                };
                if tmp_slot != Some(dst) {
                    emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                }
                emit_truthy_branch(&mut a, l, base, off, is_true, is_false, mat_lbl);
                a.bind_local(is_true);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(bdone);
                a.bind_local(is_false);
                if let Some(ti) = tmp_slot {
                    emit_clear_tmp(&mut a, l, ti);
                }
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.bind_local(bdone);
            }
            Opcode::ArrayKeyExists
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                // ArrayKeyExists: op2 = array, op1 = key!
                a.add_imm(0, b2, o2 as u32);
                a.add_imm(1, b1, o1 as u32);
                a.add_imm(2, X_SLOTS, dst * 16);
                a.mov_u64(3, 3);
                a.call_helper(std::mem::offset_of!(HelperTable, dim_raw));
                a.cbnz_x_local(0, mat_lbl);
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
            }
            Opcode::BoolNot
                if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.bool_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldrb(1, X_SLOTS, si as usize * 16 + l.bool_val_off);
                a.eor_w_1(1, 1);
                if is_tmp {
                    emit_store_undef(&mut a, l, si);
                }
                emit_store_bool(&mut a, l, dst, 1);
            }
            Opcode::Concat
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Tmp(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) | Operand::Tmp(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.add_imm(0, b1, o1 as u32);
                a.add_imm(1, b2, o2 as u32);
                a.add_imm(2, X_SLOTS, dst * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, concat_raw));
                a.cbnz_x_local(0, mat_lbl);
                if let Operand::Tmp(ti) = op.op1
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
                if let Operand::Tmp(ti) = op.op2
                    && ti != dst
                {
                    emit_clear_tmp(&mut a, l, ti);
                }
            }
            Opcode::Coalesce
                if (op.jmp as usize) > ip
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let mat_lbl = get_mat(&mut a);
                if !is_tmp || si != dst {
                    emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                }
                let is_null_or_undef = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, mat_lbl);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, is_null_or_undef);
                a.cmp_w_imm(0, l.null_tag as u32);
                a.b_cond_local(COND_EQ, is_null_or_undef);
                if is_tmp {
                    if si != dst {
                        a.ldp_x(1, 2, X_SLOTS, si as usize * 16);
                        a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                        emit_store_undef(&mut a, l, si);
                    }
                } else {
                    let non_scalar = a.new_local();
                    let copied = a.new_local();
                    a.sub_imm(1, 0, l.scalar_min as u32);
                    a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                    a.b_cond_local(COND_HI, non_scalar);
                    a.ldp_x(1, 2, X_SLOTS, si as usize * 16);
                    a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                    a.b_local(copied);
                    a.bind_local(non_scalar);
                    emit_clone_non_scalar(
                        &mut a,
                        l,
                        X_SLOTS,
                        dst as usize * 16,
                        X_SLOTS,
                        si as usize * 16,
                        0,
                    );
                    a.bind_local(copied);
                }
                a.b_op(op.jmp as usize);
                a.bind_local(is_null_or_undef);
                if is_tmp {
                    emit_store_undef(&mut a, l, si);
                }
            }
            Opcode::Cast
                if matches!(op.ext, CAST_STRING | CAST_LONG | CAST_BOOL)
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                match op.ext {
                    CAST_LONG => {
                        a.cmp_w_imm(0, l.long_tag as u32);
                        a.b_cond_local(COND_NE, mat_lbl);
                        a.ldp_x(1, 2, X_SLOTS, si as usize * 16);
                        a.stp_x(1, 2, X_SLOTS, dst as usize * 16);
                    }
                    CAST_STRING => {
                        a.cmp_w_imm(0, 0x0F);
                        a.b_cond_local(COND_HI, mat_lbl);
                        emit_clone_non_scalar(
                            &mut a,
                            l,
                            X_SLOTS,
                            dst as usize * 16,
                            X_SLOTS,
                            si as usize * 16,
                            0,
                        );
                    }
                    CAST_BOOL => {
                        let is_t = a.new_local();
                        let is_f = a.new_local();
                        let cdone = a.new_local();
                        emit_truthy_branch(
                            &mut a,
                            l,
                            X_SLOTS,
                            si as usize * 16,
                            is_t,
                            is_f,
                            mat_lbl,
                        );
                        a.bind_local(is_t);
                        a.mov_u64(1, 1);
                        emit_store_bool(&mut a, l, dst, 1);
                        a.b_local(cdone);
                        a.bind_local(is_f);
                        a.mov_u64(1, 0);
                        emit_store_bool(&mut a, l, dst, 1);
                        a.bind_local(cdone);
                    }
                    _ => unreachable!(),
                }
            }
            Opcode::InstanceOf
                if matches!(op.op2, Operand::Const(_))
                    && matches!(op.op1, Operand::Cv(_))
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let is_false = a.new_local();
                let idone = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.undef_tag as u32);
                a.b_cond_local(COND_EQ, mat_lbl);
                a.cmp_w_imm(0, l.ref_tag as u32);
                a.b_cond_local(COND_EQ, mat_lbl);
                a.cmp_w_imm(0, l.obj_tag as u32);
                a.b_cond_local(COND_NE, is_false);
                a.mov_reg(0, X_CTX);
                a.mov_u64(1, oa as *const OpArray as u64);
                a.mov_u64(2, ip as u64);
                a.add_imm(3, X_SLOTS, si * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, instanceof_raw));
                emit_store_bool(&mut a, l, dst, 0);
                a.b_local(idone);
                a.bind_local(is_false);
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.bind_local(idone);
            }
            Opcode::Add | Opcode::Sub
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                a.ldrb(0, b1, o1 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldr_x(1, b1, o1 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                if op.code == Opcode::Add {
                    a.adds_reg(1, 1, 2);
                } else {
                    a.subs_reg(1, 1, 2);
                }
                a.b_cond_local(COND_VS, mat_lbl);
                a.mov_u64(0, l.long_tag as u64);
                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                a.str_x(1, X_SLOTS, dst as usize * 16 + l.long_off);
            }
            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                if matches!(op.result, Operand::Tmp(_))
                    && matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
                    && matches!(op.op2, Operand::Cv(_) | Operand::Const(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let cond = if op.code == Opcode::IsSmaller {
                    COND_LT
                } else {
                    COND_LE
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                let (b1, o1) = match op.op1 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let (b2, o2) = match op.op2 {
                    Operand::Cv(i) => (X_SLOTS, i as usize * 16),
                    Operand::Const(i) => (X_LITS, i as usize * 16),
                    _ => unreachable!(),
                };
                let is_t = a.new_local();
                let sdone = a.new_local();
                a.ldrb(0, b1, o1 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldrb(0, b2, o2 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldr_x(1, b1, o1 + l.long_off);
                a.ldr_x(2, b2, o2 + l.long_off);
                a.cmp_x_reg(1, 2);
                a.b_cond_local(cond, is_t);
                a.mov_u64(1, 0);
                emit_store_bool(&mut a, l, dst, 1);
                a.b_local(sdone);
                a.bind_local(is_t);
                a.mov_u64(1, 1);
                emit_store_bool(&mut a, l, dst, 1);
                a.bind_local(sdone);
            }
            Opcode::PreInc if op.result.is_unused() && matches!(op.op1, Operand::Cv(_)) => {
                let Operand::Cv(si) = op.op1 else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.long_tag as u32);
                a.b_cond_local(COND_NE, mat_lbl);
                a.ldr_x(1, X_SLOTS, si as usize * 16 + l.long_off);
                a.mov_u64(2, 1);
                a.adds_reg(1, 1, 2);
                a.b_cond_local(COND_VS, mat_lbl);
                a.str_x(1, X_SLOTS, si as usize * 16 + l.long_off);
            }
            Opcode::InitStaticMethodCall
                if op.jmp != 0 && op.ext & crate::opcode::PARENT_HOOK == 0 =>
            {
                let mut emitted = false;
                if let Some((cid, midx)) = oa.static_method_cache.get_named(op.jmp) {
                    let ce = crate::class::class_by_id(cid);
                    if let Some((_, callee_func)) = ce.methods.get_index(midx)
                        && callee_func.is_static()
                        && let crate::func::FuncBody::User(callee_oa) = &callee_func.body
                    {
                        let mut end = 0usize;
                        let max_k = 5usize.min(nops.saturating_sub(ip + 1));
                        for k in 1..=max_k {
                            let o2 = &ops[ip + k];
                            if o2.code == Opcode::DoFcall {
                                end = ip + k;
                                break;
                            }
                            if !matches!(
                                o2.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            ) || !matches!(
                                o2.op1,
                                Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                            ) {
                                break;
                            }
                        }
                        if end > ip && (end - ip - 1) <= callee_func.num_params() {
                            let fast_entry =
                                get_or_compile_fast_abi(callee_oa, callee_func, Some(cid));
                            if fast_entry > 1 {
                                let mat_lbl = get_mat(&mut a);
                                emit_nested_fast_abi_call(
                                    &mut a,
                                    l,
                                    ops,
                                    ip,
                                    end,
                                    None,
                                    fast_entry,
                                    callee_oa.num_slots as usize,
                                    mat_lbl,
                                );
                                op_offsets[ip + 1..=end].fill(a.pos());
                                fast_edges.push((ip, end + 1));
                                if let Operand::Tmp(d) | Operand::Cv(d) = ops[end].result
                                    && d < 64
                                {
                                    used_mask |= 1u64 << d;
                                }
                                ip = end + 1;
                                emitted = true;
                            }
                        }
                    }
                }
                if emitted {
                    continue;
                }
                handled = false;
            }
            Opcode::InitMethodCall if op.jmp != 0 && op.ext != 0 => {
                let mut emitted = false;
                let end = ip + op.jmp as usize;
                let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                if end < nops
                    && ops[end].code == Opcode::DoFcall
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_) | Operand::Tmp(_))
                    && let Some((cid, midx)) = oa.method_cache.get_named(cache_slot)
                {
                    let ce = crate::class::class_by_id(cid);
                    if !ce.has_internal_handlers
                        && let Some((_, callee_func)) = ce.methods.get_index(midx)
                        && !callee_func.is_static()
                        && let crate::func::FuncBody::User(callee_oa) = &callee_func.body
                    {
                        let nargs = end - ip - 1;
                        if nargs <= 4
                            && nargs <= callee_func.num_params()
                            && ops[ip + 1..end].iter().all(|s| {
                                matches!(s.code, Opcode::SendVal | Opcode::SendVarEx)
                                    && matches!(
                                        s.op1,
                                        Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                                    )
                            })
                        {
                            let callee_scope = callee_func.scope.or(Some(cid));
                            let is_self_rec = std::ptr::eq(&**callee_oa, oa);
                            let fast_entry = if is_self_rec {
                                0
                            } else {
                                get_or_compile_fast_abi(callee_oa, callee_func, callee_scope)
                            };
                            if is_self_rec {
                                let mat_lbl = get_mat(&mut a);
                                a.b_local(mat_lbl);
                                op_offsets[ip + 1..=end].fill(a.pos());
                                fast_edges.push((ip, end + 1));
                                if let Operand::Tmp(d) | Operand::Cv(d) = ops[end].result
                                    && d < 64
                                {
                                    used_mask |= 1u64 << d;
                                }
                                ip = end + 1;
                                emitted = true;
                            } else if fast_entry > 1 {
                                let mat_lbl = get_mat(&mut a);
                                emit_nested_fast_abi_call(
                                    &mut a,
                                    l,
                                    ops,
                                    ip,
                                    end,
                                    Some((op.op1, cid)),
                                    fast_entry,
                                    callee_oa.num_slots as usize,
                                    mat_lbl,
                                );
                                op_offsets[ip + 1..=end].fill(a.pos());
                                fast_edges.push((ip, end + 1));
                                if let Operand::Tmp(d) | Operand::Cv(d) = ops[end].result
                                    && d < 64
                                {
                                    used_mask |= 1u64 << d;
                                }
                                ip = end + 1;
                                emitted = true;
                            }
                        }
                    }
                }
                if emitted {
                    continue;
                }
                handled = false;
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
                let mut emitted = false;
                let end = ip + op.jmp as usize;
                if end < nops
                    && ops[end].code == Opcode::DoFcall
                    && let Some(callee_func) = oa.cached_function(ip)
                {
                    let nargs = end - ip - 1;
                    let sends_ok = nargs <= 5
                        && ops[ip + 1..end].iter().all(|s| {
                            matches!(
                                s.code,
                                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                            ) && matches!(
                                s.op1,
                                Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                            )
                        });
                    if sends_ok {
                        match &callee_func.body {
                            crate::func::FuncBody::User(callee_oa)
                                if nargs <= 4 && nargs <= callee_func.num_params() =>
                            {
                                let fast_entry =
                                    get_or_compile_fast_abi(callee_oa, &callee_func, None);
                                if fast_entry > 1 {
                                    let mat_lbl = get_mat(&mut a);
                                    emit_nested_fast_abi_call(
                                        &mut a,
                                        l,
                                        ops,
                                        ip,
                                        end,
                                        None,
                                        fast_entry,
                                        callee_oa.num_slots as usize,
                                        mat_lbl,
                                    );
                                    op_offsets[ip + 1..=end].fill(a.pos());
                                    fast_edges.push((ip, end + 1));
                                    if let Operand::Tmp(d) | Operand::Cv(d) = ops[end].result
                                        && d < 64
                                    {
                                        used_mask |= 1u64 << d;
                                    }
                                    ip = end + 1;
                                    emitted = true;
                                }
                            }
                            crate::func::FuncBody::Builtin(_)
                                if is_fast_pure_builtin_name(callee_func.name.as_bytes())
                                    && !(callee_func.name.as_bytes() == b"preg_match"
                                        && nargs >= 3) =>
                            {
                                let name_bytes = callee_func.name.as_bytes();
                                let mat_lbl = get_mat(&mut a);
                                let call_op = &ops[end];
                                let result_unused =
                                    call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0
                                        || call_op.result.is_unused();
                                let ret_dst_slot = if result_unused {
                                    None
                                } else if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result
                                {
                                    Some(dst)
                                } else {
                                    None
                                };
                                let inlined = nargs == 1
                                    && (result_unused || ret_dst_slot.is_some())
                                    && emit_inline_pure_builtin_1(
                                        &mut a,
                                        l,
                                        name_bytes,
                                        ops[ip + 1].op1,
                                        ret_dst_slot,
                                        end + 1,
                                        mat_lbl,
                                    );
                                if !inlined {
                                    emit_nested_fast_builtin_call(
                                        &mut a,
                                        l,
                                        ops,
                                        ip,
                                        end,
                                        name_bytes.as_ptr(),
                                        name_bytes.len(),
                                        mat_lbl,
                                    );
                                }
                                op_offsets[ip + 1..=end].fill(a.pos());
                                fast_edges.push((ip, end + 1));
                                if let Operand::Tmp(d) | Operand::Cv(d) = ops[end].result
                                    && d < 64
                                {
                                    used_mask |= 1u64 << d;
                                }
                                ip = end + 1;
                                emitted = true;
                            }
                            _ => {}
                        }
                    }
                }
                if emitted {
                    continue;
                }
                handled = false;
            }
            Opcode::FeResetR
                if (op.jmp as usize) > ip && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_)) =>
            {
                let (si, is_tmp) = match op.op1 {
                    Operand::Cv(i) => (i, false),
                    Operand::Tmp(i) => (i, true),
                    _ => unreachable!(),
                };
                let mat_lbl = get_mat(&mut a);
                a.add_imm(0, X_SLOTS, si * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, arr_is_empty));
                a.cbz_x_local(0, mat_lbl);
                if is_tmp {
                    emit_clear_tmp(&mut a, l, si);
                }
                let target = op.jmp as usize;
                fast_edges.push((ip, target));
                a.b_op(target);
            }
            Opcode::InitArray
                if op.op1.is_unused()
                    && op.op2.is_unused()
                    && matches!(op.result, Operand::Tmp(_)) =>
            {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                a.add_imm(0, X_SLOTS, dst * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, new_empty_array));
            }
            Opcode::FetchThis if l.inline_rc_ok && matches!(op.result, Operand::Tmp(_)) => {
                let Operand::Tmp(dst) = op.result else {
                    unreachable!()
                };
                let mat_lbl = get_mat(&mut a);
                emit_check_slot_scalar(&mut a, l, dst, 0, mat_lbl);
                a.cbz_x_local(X_THIS, mat_lbl);
                if l.rc_box_bias != 0 {
                    a.sub_imm(1, X_THIS, l.rc_box_bias as u32);
                } else {
                    a.mov_reg(1, X_THIS);
                }
                a.ldr_x(2, 1, 0);
                a.add_imm(2, 2, 1);
                a.str_x(2, 1, 0);
                a.mov_u64(0, l.obj_tag as u64);
                a.strb(0, X_SLOTS, dst as usize * 16 + l.tag_off);
                a.str_x(1, X_SLOTS, dst as usize * 16 + l.obj_ptr_off);
            }
            Opcode::AssignObj
                if op.result.is_unused()
                    && op.ext != 1
                    && op.jmp != 0
                    && (op.jmp & crate::opcode::INTEGER_PROPERTY_UPDATE == 0)
                    && ip + 1 < nops
                    && ops[ip + 1].code == Opcode::OpData
                    && matches!(op.op1, Operand::Unused | Operand::Cv(_))
                    && matches!(
                        ops[ip + 1].op1,
                        Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                    )
                    // Only allow mutation in Fast-ABI when no fallible op follows!
                    && ops[ip + 2..].iter().all(|o| {
                        matches!(o.code, Opcode::Nop | Opcode::Ticks)
                            || (o.code == Opcode::FetchThis && op.op1 == Operand::Unused)
                            || (o.code == Opcode::Return
                                && matches!(
                                    o.op1,
                                    Operand::Unused | Operand::Const(_) | Operand::Tmp(_)
                                ))
                    }) =>
            {
                if let Some((expected_ce_id, sc, prop_slot, write_mask)) =
                    oa.property_cache.peek_recent_write(op.jmp)
                    && sc == scope
                    && (write_mask & crate::types::mask::MIXED != 0
                        || simple_type_tag(l, write_mask).is_some())
                {
                    let mat_lbl = get_mat(&mut a);
                    emit_inline_assign_obj(
                        &mut a,
                        l,
                        oa,
                        op.op1,
                        ops[ip + 1].op1,
                        expected_ce_id,
                        prop_slot,
                        write_mask,
                        mat_lbl,
                    );
                    has_assign_obj = true;
                    op_offsets[ip + 1] = a.pos();
                    fast_edges.push((ip, ip + 2));
                    ip += 2;
                    continue;
                } else {
                    handled = false;
                }
            }
            Opcode::Return
                if matches!(
                    op.op1,
                    Operand::Unused | Operand::Const(_) | Operand::Cv(_) | Operand::Tmp(_)
                ) =>
            {
                let mat_lbl = get_mat(&mut a);
                let skip_write = a.new_local();
                a.cbz_x_local(25, skip_write);
                match op.op1 {
                    Operand::Unused => {
                        a.mov_u64(0, l.null_tag as u64);
                        a.strb(0, 25, l.tag_off);
                    }
                    Operand::Const(ci) => {
                        if matches!(
                            oa.literals[ci as usize],
                            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                        ) {
                            a.ldp_x(0, 1, X_LITS, ci as usize * 16);
                            a.stp_x(0, 1, 25, 0);
                        } else {
                            a.mov_reg(0, 25);
                            a.add_imm(1, X_LITS, ci * 16);
                            a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
                        }
                    }
                    Operand::Cv(si) => {
                        a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                        a.cmp_w_imm(0, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(0, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        let non_scalar = a.new_local();
                        a.sub_imm(1, 0, l.scalar_min as u32);
                        a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                        a.b_cond_local(COND_HI, non_scalar);
                        a.ldp_x(0, 1, X_SLOTS, si as usize * 16);
                        a.stp_x(0, 1, 25, 0);
                        a.b_local(skip_write);
                        a.bind_local(non_scalar);
                        emit_clone_non_scalar(&mut a, l, 25, 0, X_SLOTS, si as usize * 16, 0);
                    }
                    Operand::Tmp(ti) => {
                        a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                        a.cmp_w_imm(0, l.undef_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        a.cmp_w_imm(0, l.ref_tag as u32);
                        a.b_cond_local(COND_EQ, mat_lbl);
                        // Move 16 bytes directly into caller's ret_dst, zero refcount!
                        a.ldp_x(0, 1, X_SLOTS, ti as usize * 16);
                        a.stp_x(0, 1, 25, 0);
                        emit_store_undef(&mut a, l, ti);
                    }
                    _ => unreachable!(),
                }
                a.bind_local(skip_write);
                a.b_local(lbl_ok);
            }
            _ => {
                handled = false;
            }
        }
        if !handled {
            if has_assign_obj || nops > 64 || num_slots > 28 {
                return 1;
            }
            has_unsupported = true;
            a.b_local(lbl_deopt);
        } else {
            if let Operand::Tmp(d) | Operand::Cv(d) = op.result
                && d < 64
            {
                used_mask |= 1u64 << d;
            }
            if op.code == Opcode::Assign
                && let Operand::Cv(d) = op.op1
                && d < 64
            {
                used_mask |= 1u64 << d;
            }
            // Record fast-path CFG edges for reachability verification.
            match op.code {
                Opcode::Return => fast_edges.push((ip, nops)),
                Opcode::Jmp => fast_edges.push((ip, op.jmp as usize)),
                Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::Coalesce => {
                    fast_edges.push((ip, ip + 1));
                    fast_edges.push((ip, op.jmp as usize));
                }
                Opcode::FeResetR => {} // already pushed (ip, op.jmp)
                _ => fast_edges.push((ip, ip + 1)),
            }
        }
        ip += 1;
    }

    if has_unsupported {
        if has_assign_obj || nops > 96 || num_slots > 36 {
            return 1;
        }
        // Verify at least one side-effect-free path from ip=0 reaches Return/end!
        let mut adj = vec![Vec::new(); nops + 1];
        for &(u, v) in &fast_edges {
            if u <= nops && v <= nops {
                adj[u].push(v);
            }
        }
        let mut seen = vec![false; nops + 1];
        let mut stack = vec![0usize];
        seen[0] = true;
        while let Some(u) = stack.pop() {
            if u == nops {
                break;
            }
            for &v in &adj[u] {
                if !seen[v] {
                    seen[v] = true;
                    stack.push(v);
                }
            }
        }
        if !seen[nops] {
            return 1;
        }
    }

    op_offsets[nops] = a.pos();
    // Fallthrough end -> write Null if ret_dst != 0
    a.cbz_x_local(25, lbl_ok);
    a.mov_u64(0, l.null_tag as u64);
    a.strb(0, 25, l.tag_off);

    // --- Shared cleanup + return OK (x0 = 0) ---
    a.bind_local(lbl_ok);
    emit_clean_fast_slots(&mut a, l, num_slots, used_mask);
    a.mov_u64(0, 0);
    emit_fast_abi_epilogue(&mut a);

    // --- Shared cleanup + return DEOPT (x0 = 1) ---
    a.bind_local(lbl_deopt);
    emit_clean_fast_slots(&mut a, l, num_slots, used_mask);
    a.mov_u64(0, 1);
    emit_fast_abi_epilogue(&mut a);

    if !a.resolve_all(&op_offsets) {
        return 1;
    }
    alloc_code(&a.code).unwrap_or(1)
}

fn emit_inline_assign_obj(
    a: &mut Asm,
    l: &Layout,
    oa: &OpArray,
    recv_op: Operand,
    rhs_op: Operand,
    expected_ce_id: u32,
    prop_slot: u32,
    write_mask: u32,
    slow: usize,
) {
    // 1. Load receiver *const ZObject into x2
    match recv_op {
        Operand::Unused => {
            a.cbz_x_local(X_THIS, slow);
            a.mov_reg(2, X_THIS);
        }
        Operand::Cv(si) => {
            a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
            a.cmp_w_imm(0, l.obj_tag as u32);
            a.b_cond_local(COND_NE, slow);
            a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
            if l.rc_box_bias != 0 {
                a.add_imm(2, 2, l.rc_box_bias as u32);
            }
        }
        _ => {
            a.b_local(slow);
            return;
        }
    }
    // 2. Check ce.id, blocked flags (including HAS_UNSET_PROP so Undef is safe to overwrite),
    //    and props RefCell borrow == 0
    a.ldr_x(3, 2, l.zobj_ce_off);
    a.ldr_w(4, 3, l.ce_id_off);
    a.cmp_w_imm(4, expected_ce_id);
    a.b_cond_local(COND_NE, slow);
    a.ldr_w(4, 2, l.zobj_flags_off);
    a.mov_u64(
        5,
        (l.prop_blocked_flags | crate::object::oflags::HAS_UNSET_PROP) as u64,
    );
    a.tst_w_reg(4, 5);
    a.b_cond_local(COND_NE, slow);
    a.ldr_x(4, 2, l.zobj_props_borrow_off);
    a.cbnz_x_local(4, slow);
    // 3. Load &props[prop_slot] into x3; allow existing scalar (including Undef in constructors
    //    since HAS_UNSET_PROP == 0 and READONLY == 0!) OR shared Zval::Str/Arr (strong > 1).
    a.ldr_x(3, 2, l.zobj_props_ptr_off);
    let prop_off = prop_slot as usize * 16;
    a.ldrb(4, 3, prop_off + l.tag_off);
    let old_ok = a.new_local();
    let check_old_rc = a.new_local();
    a.sub_imm(5, 4, l.scalar_min as u32);
    a.cmp_w_imm(5, (l.scalar_max - l.scalar_min) as u32);
    a.b_cond_local(COND_HI, check_old_rc);
    a.b_local(old_ok);
    a.bind_local(check_old_rc);
    if l.inline_rc_ok {
        let old_is_rc = a.new_local();
        a.cmp_w_imm(4, 0x0F);
        a.b_cond_local(COND_LS, old_is_rc);
        a.cmp_w_imm(4, l.arr_tag as u32);
        a.b_cond_local(COND_NE, slow);
        a.bind_local(old_is_rc);
        a.ldr_x(5, 3, prop_off + 8);
        a.ldr_x(6, 5, 0);
        a.cmp_x_imm(6, 1);
        a.b_cond_local(COND_EQ, slow);
    } else {
        a.b_local(slow);
    }
    a.bind_local(old_ok);
    // NOTE: if old was shared Zval::Str (strong > 1), we only decrement strong AFTER
    // RHS validation succeeds (so slow fallback leaves old property untouched!).
    // 4. Validate RHS tag (not Undef/Ref + satisfies write_mask)
    let (rhs_base, rhs_off) = match rhs_op {
        Operand::Const(ci) => (X_LITS, ci as usize * 16),
        Operand::Cv(si) | Operand::Tmp(si) => (X_SLOTS, si as usize * 16),
        _ => {
            a.b_local(slow);
            return;
        }
    };
    a.ldrb(0, rhs_base, rhs_off + l.tag_off);
    if !matches!(rhs_op, Operand::Const(_)) {
        a.cmp_w_imm(0, l.undef_tag as u32);
        a.b_cond_local(COND_EQ, slow);
        a.cmp_w_imm(0, l.ref_tag as u32);
        a.b_cond_local(COND_EQ, slow);
    }
    if write_mask & crate::types::mask::MIXED == 0
        && let Some((tmin, tmax, allow_null)) = simple_type_tag(l, write_mask)
    {
        let type_ok = a.new_local();
        if allow_null {
            a.cmp_w_imm(0, l.null_tag as u32);
            a.b_cond_local(COND_EQ, type_ok);
        }
        if tmin == tmax {
            a.cmp_w_imm(0, tmin as u32);
            a.b_cond_local(COND_NE, slow);
        } else {
            a.cmp_w_imm(0, tmax as u32);
            a.b_cond_local(COND_HI, slow);
        }
        a.bind_local(type_ok);
    }
    // 4b. If old property value was a shared Zval::Str/Arr (strong > 1), release its ref inline!
    if l.inline_rc_ok {
        let old_not_rc = a.new_local();
        let old_dec = a.new_local();
        a.cmp_w_imm(4, 0x0F);
        a.b_cond_local(COND_LS, old_dec);
        a.cmp_w_imm(4, l.arr_tag as u32);
        a.b_cond_local(COND_NE, old_not_rc);
        a.bind_local(old_dec);
        a.sub_imm(6, 6, 1);
        a.str_x(6, 5, 0);
        a.bind_local(old_not_rc);
    }
    // 5. Write RHS into props[prop_slot]!
    match rhs_op {
        Operand::Const(ci) => {
            if matches!(
                oa.literals[ci as usize],
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
            ) {
                a.ldp_x(1, 2, X_LITS, rhs_off);
                a.stp_x(1, 2, 3, prop_off);
            } else {
                a.add_imm(0, 3, prop_off as u32);
                a.add_imm(1, X_LITS, rhs_off as u32);
                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
            }
        }
        Operand::Tmp(ti) => {
            a.ldp_x(1, 2, X_SLOTS, rhs_off);
            a.stp_x(1, 2, 3, prop_off);
            emit_store_undef(a, l, ti);
        }
        Operand::Cv(_) => {
            let non_scalar = a.new_local();
            let done = a.new_local();
            a.sub_imm(1, 0, l.scalar_min as u32);
            a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
            a.b_cond_local(COND_HI, non_scalar);
            a.ldp_x(1, 2, X_SLOTS, rhs_off);
            a.stp_x(1, 2, 3, prop_off);
            a.b_local(done);
            a.bind_local(non_scalar);
            emit_clone_non_scalar(a, l, 3, prop_off, X_SLOTS, rhs_off, 0);
            a.bind_local(done);
        }
        _ => unreachable!(),
    }
}

fn simple_type_tag(l: &Layout, m: u32) -> Option<(u8, u8, bool)> {
    if m == crate::types::mask::NULL {
        Some((l.null_tag, l.null_tag, false))
    } else if m == crate::types::mask::LONG {
        Some((l.long_tag, l.long_tag, false))
    } else if m == crate::types::mask::BOOL {
        Some((l.bool_tag, l.bool_tag, false))
    } else if m == crate::types::mask::DOUBLE {
        Some((l.double_tag, l.double_tag, false))
    } else if m == crate::types::mask::ARRAY {
        Some((l.arr_tag, l.arr_tag, false))
    } else if m == crate::types::mask::OBJECT {
        Some((l.obj_tag, l.obj_tag, false))
    } else if m == crate::types::mask::STRING {
        Some((0x00, 0x0F, false))
    } else if m == (crate::types::mask::STRING | crate::types::mask::NULL) {
        Some((0x00, 0x0F, true))
    } else if m == (crate::types::mask::ARRAY | crate::types::mask::NULL) {
        Some((l.arr_tag, l.arr_tag, true))
    } else if m == (crate::types::mask::LONG | crate::types::mask::NULL) {
        Some((l.long_tag, l.long_tag, true))
    } else if m == (crate::types::mask::BOOL | crate::types::mask::NULL) {
        Some((l.bool_tag, l.bool_tag, true))
    } else {
        None
    }
}

fn emit_clear_tmp(a: &mut Asm, l: &Layout, ti: u32) {
    let need_drop = a.new_local();
    let slow_drop = a.new_local();
    let done = a.new_local();
    let off = ti as usize * 16;
    a.ldrb(0, X_SLOTS, off + l.tag_off);
    a.sub_imm(1, 0, l.scalar_min as u32);
    a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
    a.b_cond_local(COND_HI, need_drop);
    emit_store_undef(a, l, ti);
    a.b_local(done);
    a.bind_local(need_drop);
    if l.inline_rc_ok {
        // Inline fast drop for shared Zval::Str (tag <= 0x0f) and Zval::Arr
        // (strong > 1): neither has destructors or GC root hooks on Drop.
        let do_rc_dec = a.new_local();
        a.cmp_w_imm(0, 0x0F);
        a.b_cond_local(COND_LS, do_rc_dec);
        a.cmp_w_imm(0, l.arr_tag as u32);
        a.b_cond_local(COND_NE, slow_drop);
        a.bind_local(do_rc_dec);
        a.ldr_x(1, X_SLOTS, off + 8);
        a.ldr_x(2, 1, 0);
        a.cmp_x_imm(2, 1);
        a.b_cond_local(COND_EQ, slow_drop);
        a.sub_imm(2, 2, 1);
        a.str_x(2, 1, 0);
        emit_store_undef(a, l, ti);
        a.b_local(done);
    }
    a.bind_local(slow_drop);
    a.add_imm(0, X_SLOTS, ti * 16);
    a.call_helper(std::mem::offset_of!(HelperTable, drop_slot));
    a.bind_local(done);
}

fn emit_clean_fast_slots(a: &mut Asm, l: &Layout, num_slots: usize, used_mask: u64) {
    for i in 0..num_slots {
        if i < 64 && (used_mask & (1u64 << i)) == 0 {
            continue;
        }
        let need_drop = a.new_local();
        let slow_drop = a.new_local();
        let next = a.new_local();
        let off = i * 16;
        a.ldrb(0, X_SLOTS, off + l.tag_off);
        a.cmp_w_imm(0, l.undef_tag as u32);
        a.b_cond_local(COND_EQ, next);
        a.sub_imm(1, 0, l.scalar_min as u32);
        a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
        a.b_cond_local(COND_HI, need_drop);
        emit_store_undef(a, l, i as u32);
        a.b_local(next);
        a.bind_local(need_drop);
        if l.inline_rc_ok {
            let do_rc_dec = a.new_local();
            a.cmp_w_imm(0, 0x0F);
            a.b_cond_local(COND_LS, do_rc_dec);
            a.cmp_w_imm(0, l.arr_tag as u32);
            a.b_cond_local(COND_NE, slow_drop);
            a.bind_local(do_rc_dec);
            a.ldr_x(1, X_SLOTS, off + 8);
            a.ldr_x(2, 1, 0);
            a.cmp_x_imm(2, 1);
            a.b_cond_local(COND_EQ, slow_drop);
            a.sub_imm(2, 2, 1);
            a.str_x(2, 1, 0);
            emit_store_undef(a, l, i as u32);
            a.b_local(next);
        }
        a.bind_local(slow_drop);
        a.add_imm(0, X_SLOTS, off as u32);
        a.call_helper(std::mem::offset_of!(HelperTable, drop_slot));
        a.bind_local(next);
    }
}

#[inline]
fn emit_store_long(a: &mut Asm, l: &Layout, dst: u32, val_reg: u32) {
    let off = dst as usize * 16;
    let tmp = if val_reg == 1 { 2 } else { 1 };
    a.mov_u64(tmp, l.long_tag as u64);
    a.strb(tmp, X_SLOTS, off + l.tag_off);
    a.str_x(val_reg, X_SLOTS, off + l.long_off);
}

/// Zero-FFI ARM64 inline emitter for 1-arg `strlen`, `count`/`sizeof`, and `ord`.
/// Returns `true` if emitted (branches to `next_op` on success or `slow_lbl` on bailout).
fn emit_inline_pure_builtin_1(
    a: &mut Asm,
    l: &Layout,
    name: &[u8],
    arg: Operand,
    ret_dst: Option<u32>,
    next_op: usize,
    slow_lbl: usize,
) -> bool {
    let (arg_base, arg_off, tmp_arg) = match arg {
        Operand::Const(ci) => (X_LITS, ci as usize * 16, None),
        Operand::Cv(si) => (X_SLOTS, si as usize * 16, None),
        Operand::Tmp(si) if ret_dst != Some(si) => (X_SLOTS, si as usize * 16, Some(si)),
        _ => return false,
    };
    match name {
        b"strlen" => {
            if let Some(dst) = ret_dst {
                emit_check_slot_scalar(a, l, dst, 0, slow_lbl);
            }
            a.ldrb(0, arg_base, arg_off + l.tag_off);
            a.cmp_w_imm(0, 0x0F);
            a.b_cond_local(COND_HI, slow_lbl);
            a.ldr_x(1, arg_base, arg_off + 8);
            // LDR W0, [X1, #16] (PhpStringHeader.len, zero-extends X0)
            a.emit(0xB940_1000 | (1 << 5));
            if let Some(dst) = ret_dst {
                emit_store_long(a, l, dst, 0);
            }
            if let Some(ti) = tmp_arg {
                emit_clear_tmp(a, l, ti);
            }
            a.b_op(next_op);
            true
        }
        b"ord" => {
            if let Some(dst) = ret_dst {
                emit_check_slot_scalar(a, l, dst, 0, slow_lbl);
            }
            a.ldrb(0, arg_base, arg_off + l.tag_off);
            a.cmp_w_imm(0, 0x0F);
            a.b_cond_local(COND_HI, slow_lbl);
            a.ldr_x(1, arg_base, arg_off + 8);
            // LDR W0, [X1, #16] (PhpStringHeader.len); PHP 8.5 deprecates len != 1.
            a.emit(0xB940_1000 | (1 << 5));
            a.cmp_w_imm(0, 1);
            a.b_cond_local(COND_NE, slow_lbl);
            a.ldrb(0, 1, 32);
            if let Some(dst) = ret_dst {
                emit_store_long(a, l, dst, 0);
            }
            if let Some(ti) = tmp_arg {
                emit_clear_tmp(a, l, ti);
            }
            a.b_op(next_op);
            true
        }
        b"count" | b"sizeof" if l.packed_arr_ok => {
            if let Some(dst) = ret_dst {
                emit_check_slot_scalar(a, l, dst, 0, slow_lbl);
            }
            a.ldrb(0, arg_base, arg_off + l.tag_off);
            a.cmp_w_imm(0, l.arr_tag as u32);
            a.b_cond_local(COND_NE, slow_lbl);
            a.ldr_x(1, arg_base, arg_off + 8);
            if l.rc_box_bias != 0 {
                a.add_imm(1, 1, l.rc_box_bias as u32);
            }
            a.ldr_x(2, 1, l.arr_shared_off);
            a.cbnz_x_local(2, slow_lbl);
            a.ldr_x(2, 1, l.arr_borrow_off);
            a.cmp_x_imm(2, 0);
            a.b_cond_local(COND_LT, slow_lbl);
            // LDR W0, [X1, #arr_n_live_off] (zero-extends X0)
            a.emit(0xB940_0000 | (((l.arr_n_live_off as u32) / 4) << 10) | (1 << 5));
            if let Some(dst) = ret_dst {
                emit_store_long(a, l, dst, 0);
            }
            if let Some(ti) = tmp_arg {
                emit_clear_tmp(a, l, ti);
            }
            a.b_op(next_op);
            true
        }
        _ => false,
    }
}

fn is_fast_pure_builtin_name(name: &[u8]) -> bool {
    matches!(
        name,
        b"strlen"
            | b"str_contains"
            | b"str_starts_with"
            | b"str_ends_with"
            | b"strpos"
            | b"strrpos"
            | b"strspn"
            | b"strcspn"
            | b"substr_compare"
            | b"ord"
            | b"substr"
            | b"strtolower"
            | b"strtoupper"
            | b"trim"
            | b"ltrim"
            | b"rtrim"
            | b"count"
            | b"sizeof"
            | b"array_key_exists"
            | b"key_exists"
            | b"array_values"
            | b"array_keys"
            | b"array_merge"
            | b"array_key_first"
            | b"array_key_last"
            | b"in_array"
            | b"explode"
            | b"implode"
            | b"join"
            | b"str_replace"
            | b"strtr"
            | b"array_pad"
            | b"mb_strtolower"
            | b"is_scalar"
            | b"is_numeric"
            | b"function_exists"
            | b"is_callable"
            | b"get_class"
            | b"class_exists"
            | b"interface_exists"
            | b"method_exists"
            | b"rawurlencode"
            | b"urlencode"
            | b"array_search"
            | b"preg_match"
    )
}

fn emit_nested_fast_abi_call(
    a: &mut Asm,
    l: &Layout,
    ops: &[crate::opcode::Op],
    ip: usize,
    end: usize,
    recv: Option<(Operand, u32)>,
    fast_entry: usize,
    callee_num_slots: usize,
    lbl_deopt: usize,
) {
    let call_op = &ops[end];
    let result_unused =
        call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || call_op.result.is_unused();
    let ret_dst_slot = if result_unused {
        None
    } else if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result {
        Some(dst)
    } else {
        a.b_local(lbl_deopt);
        return;
    };
    let tmp_recv = match recv {
        Some((Operand::Tmp(ti), _)) => Some(ti),
        _ => None,
    };
    if let Some(dst) = ret_dst_slot {
        if tmp_recv == Some(dst) {
            a.b_local(lbl_deopt);
            return;
        }
        emit_check_slot_scalar(a, l, dst, 0, lbl_deopt);
    }
    if let Some((recv_op, expected_ce_id)) = recv {
        match recv_op {
            Operand::Unused => {
                a.cbz_x_local(X_THIS, lbl_deopt);
                a.ldr_x(3, X_THIS, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, lbl_deopt);
            }
            Operand::Cv(si) => {
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.obj_tag as u32);
                a.b_cond_local(COND_NE, lbl_deopt);
                a.ldr_x(2, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
                if l.rc_box_bias != 0 {
                    a.add_imm(2, 2, l.rc_box_bias as u32);
                }
                a.ldr_x(3, 2, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, lbl_deopt);
            }
            Operand::Tmp(ti) => {
                if !l.inline_rc_ok {
                    a.b_local(lbl_deopt);
                    return;
                }
                a.ldrb(0, X_SLOTS, ti as usize * 16 + l.tag_off);
                a.cmp_w_imm(0, l.obj_tag as u32);
                a.b_cond_local(COND_NE, lbl_deopt);
                a.ldr_x(2, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
                a.ldr_x(3, 2, 0);
                a.cmp_x_imm(3, 1);
                a.b_cond_local(COND_EQ, lbl_deopt);
                if l.rc_box_bias != 0 {
                    a.add_imm(2, 2, l.rc_box_bias as u32);
                }
                a.ldr_x(3, 2, l.zobj_ce_off);
                a.ldr_w(4, 3, l.ce_id_off);
                a.cmp_w_imm(4, expected_ce_id);
                a.b_cond_local(COND_NE, lbl_deopt);
            }
            _ => {
                a.b_local(lbl_deopt);
                return;
            }
        }
    }
    let nargs = end - ip - 1;
    for send in &ops[ip + 1..end] {
        if let Operand::Cv(si) | Operand::Tmp(si) = send.op1 {
            a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
            a.cmp_w_imm(0, l.undef_tag as u32);
            a.b_cond_local(COND_EQ, lbl_deopt);
            a.cmp_w_imm(0, l.ref_tag as u32);
            a.b_cond_local(COND_EQ, lbl_deopt);
        }
    }
    // Check x26 + callee_num_slots * 16 <= x27 (fast_sp_end)
    a.add_imm(8, 26, (callee_num_slots * 16) as u32);
    a.cmp_x_reg(8, 27);
    a.b_cond_local(COND_HI, lbl_deopt);

    for (k, send) in ops[ip + 1..end].iter().enumerate() {
        let dst_off = k * 16;
        match send.op1 {
            Operand::Const(ci) => {
                a.add_imm(0, 26, dst_off as u32);
                a.add_imm(1, X_LITS, ci * 16);
                a.call_helper(std::mem::offset_of!(HelperTable, clone_to_slot));
            }
            Operand::Cv(si) | Operand::Tmp(si) => {
                let non_scalar = a.new_local();
                let arg_done = a.new_local();
                a.ldrb(0, X_SLOTS, si as usize * 16 + l.tag_off);
                a.sub_imm(1, 0, l.scalar_min as u32);
                a.cmp_w_imm(1, (l.scalar_max - l.scalar_min) as u32);
                a.b_cond_local(COND_HI, non_scalar);
                a.ldp_x(2, 3, X_SLOTS, si as usize * 16);
                a.stp_x(2, 3, 26, dst_off);
                a.b_local(arg_done);
                a.bind_local(non_scalar);
                emit_clone_non_scalar(a, l, 26, dst_off, X_SLOTS, si as usize * 16, 0);
                a.bind_local(arg_done);
            }
            _ => unreachable!(),
        }
    }
    a.mov_reg(0, 26);
    match recv {
        None => a.mov_u64(1, 0),
        Some((Operand::Unused, _)) => a.mov_reg(1, X_THIS),
        Some((Operand::Cv(si) | Operand::Tmp(si), _)) => {
            a.ldr_x(1, X_SLOTS, si as usize * 16 + l.obj_ptr_off);
            if l.rc_box_bias != 0 {
                a.add_imm(1, 1, l.rc_box_bias as u32);
            }
        }
        _ => unreachable!(),
    }
    a.mov_u64(2, nargs as u64);
    match ret_dst_slot {
        Some(dst) => a.add_imm(3, X_SLOTS, dst * 16),
        None => a.mov_u64(3, 0),
    }
    a.mov_reg(4, X_HELPERS);
    a.mov_reg(5, 27);
    a.mov_reg(6, X_CTX);
    a.mov_u64(16, fast_entry as u64);
    a.blr(16);
    a.cbnz_x_local(0, lbl_deopt);
    if let Some(ti) = tmp_recv {
        a.ldr_x(1, X_SLOTS, ti as usize * 16 + l.obj_ptr_off);
        a.ldr_x(2, 1, 0);
        a.sub_imm(2, 2, 1);
        a.str_x(2, 1, 0);
        emit_store_undef(a, l, ti);
    }
    for send in &ops[ip + 1..end] {
        if let Operand::Tmp(ti) = send.op1 {
            emit_clear_tmp(a, l, ti);
        }
    }
}

fn emit_nested_fast_builtin_call(
    a: &mut Asm,
    l: &Layout,
    ops: &[crate::opcode::Op],
    ip: usize,
    end: usize,
    name_ptr: *const u8,
    name_len: usize,
    lbl_deopt: usize,
) {
    let call_op = &ops[end];
    let result_unused =
        call_op.ext & crate::compile::stmt::RESULT_UNUSED != 0 || call_op.result.is_unused();
    let ret_dst_slot = if result_unused {
        None
    } else if let Operand::Tmp(dst) | Operand::Cv(dst) = call_op.result {
        Some(dst)
    } else {
        a.b_local(lbl_deopt);
        return;
    };
    if let Some(dst) = ret_dst_slot {
        emit_check_slot_scalar(a, l, dst, 0, lbl_deopt);
    }
    let nargs = end - ip - 1;
    a.add_imm(8, 26, (nargs * 16) as u32);
    a.cmp_x_reg(8, 27);
    a.b_cond_local(COND_HI, lbl_deopt);
    // Copy raw 16-byte arg views into x26[0..nargs] (helper_fast_builtin_raw only reads them!)
    for (k, send) in ops[ip + 1..end].iter().enumerate() {
        let (b, o) = match send.op1 {
            Operand::Const(ci) => (X_LITS, ci as usize * 16),
            Operand::Cv(si) | Operand::Tmp(si) => (X_SLOTS, si as usize * 16),
            _ => unreachable!(),
        };
        a.ldp_x(2, 3, b, o);
        a.stp_x(2, 3, 26, k * 16);
    }
    a.mov_reg(0, X_CTX);
    a.mov_u64(1, name_ptr as u64);
    a.mov_u64(2, name_len as u64);
    a.mov_reg(3, 26);
    a.mov_u64(4, nargs as u64);
    match ret_dst_slot {
        Some(dst) => a.add_imm(5, X_SLOTS, dst * 16),
        None => a.mov_u64(5, 0),
    }
    a.call_helper(std::mem::offset_of!(HelperTable, fast_builtin_raw));
    // Reset temporary borrowed copies in x26[0..nargs] back to Undef (without dropping!)
    a.mov_u64(14, l.undef_tag as u64);
    for k in 0..nargs {
        a.strb(14, 26, k * 16 + l.tag_off);
    }
    a.cbnz_x_local(0, lbl_deopt);
    for send in &ops[ip + 1..end] {
        if let Operand::Tmp(ti) = send.op1 {
            emit_clear_tmp(a, l, ti);
        }
    }
}

fn emit_fast_abi_epilogue(a: &mut Asm) {
    a.ldr_x(27, 31, 80);
    a.ldp_x(25, 26, 31, 64);
    a.ldp_x(23, 24, 31, 48);
    a.ldp_x(21, 22, 31, 32);
    a.ldp_x(19, 20, 31, 16);
    a.ldp_post_sp(29, 30, 96);
    a.ret();
}

// ---------------------------------------------------------------------------
// Execution entry point called from `Vm::run_ops_fast`
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn execute_compiled(
    vm: &mut Vm<'_>,
    fi_out: &mut usize,
    base: usize,
    oa_out: &mut OpArrayRef,
    mut code_ptr: usize,
    timeout_countdown: &mut u32,
) -> u64 {
    if vm.fast_stack.is_empty() {
        vm.fast_stack = vec![Zval::Undef; 4096];
    }
    let prev_wm = vm.fast_stack_wm;
    let end_wm = (prev_wm + 256).min(vm.fast_stack.len());
    vm.fast_stack_wm = end_wm;
    let fs_base = vm.fast_stack.as_mut_ptr();
    let (fast_sp, fast_sp_end) = unsafe { (fs_base.add(prev_wm), fs_base.add(end_wm)) };

    let mut fi = *fi_out;
    let start_oa_ptr: *const OpArray = (&**oa_out) as *const OpArray;
    let mut cur_oa_ptr: *const OpArray = start_oa_ptr;
    let mut countdown = (*timeout_countdown).max(1) as i64;

    loop {
        let depth = fi + 1;
        let frame = &mut vm.frames[fi];
        let resume_ip = frame.ip;
        let slots = frame.slots.as_mut_ptr();
        let this_ptr = frame.this.as_ref().map_or(ptr::null(), |o| o.as_ptr());
        let num_args = frame.num_args as u64;
        let lits_ptr = unsafe { (*cur_oa_ptr).literals.as_ptr() };
        let mut ctx = JitCtx {
            vm: (vm as *mut Vm<'_>).cast::<Vm<'static>>(),
            oa: cur_oa_ptr,
            slots,
            this_ptr,
            literals: lits_ptr,
            helpers: &HELPERS as *const HelperTable,
            fast_sp,
            fast_sp_end,
            fi,
            base,
            depth,
            num_args,
            timeout_countdown: countdown,
            resume_ip,
        };
        let entry: JitEntryFn = unsafe { std::mem::transmute(code_ptr) };
        let ret = unsafe { entry(&mut ctx) };
        countdown = ctx.timeout_countdown.max(1);
        if ret == RET_DONE
            && vm.exception.is_none()
            && !vm.exiting
            && !vm.bailout
            && !vm.abandoning
            && vm.frames.len() > base
        {
            let next_fi = vm.frames.len() - 1;
            let next_frame = &vm.frames[next_fi];
            if next_fi != fi
                && next_frame.flags & fflags::MAIN == 0
                && let Some(next_oa) = next_frame.oa.as_deref()
            {
                let next_code = next_oa.fast_jit_code.get();
                if next_code > 1 {
                    fi = next_fi;
                    cur_oa_ptr = next_oa as *const OpArray;
                    code_ptr = next_code;
                    continue;
                }
            }
        }
        vm.fast_stack_wm = prev_wm;
        *timeout_countdown = countdown as u32;
        if ret == RET_DEOPT && (fi != *fi_out || cur_oa_ptr != start_oa_ptr) {
            *fi_out = fi;
            if let Some(cur_oa) = vm.frames[fi].oa.clone() {
                *oa_out = cur_oa;
            }
        }
        return ret;
    }
}

/// Zero-frame Fast-ABI invocation from Rust (used by `invoke_call_args` for
/// `call_user_func`, `call_user_func_array`, `array_map`, `array_filter`, etc.).
/// Returns `Some(result)` on success, `None` to fall back to `do_call`.
#[inline]
pub(crate) fn try_invoke_fast_abi(
    vm: &mut Vm<'_>,
    func: &crate::func::Func,
    callee_oa: &OpArray,
    callee_this: *const ZObject,
    closure: Option<&crate::object::ZObj>,
    args: &[Zval],
) -> Option<Zval> {
    let mut fast_entry = callee_oa.fast_abi_code.get();
    if fast_entry == 0 {
        let h = callee_oa.fast_jit_hits.get().saturating_add(1);
        callee_oa.fast_jit_hits.set(h);
        if h >= 2 {
            fast_entry = get_or_compile_fast_abi(callee_oa, func, func.scope);
        }
    }
    if fast_entry <= 1 {
        return None;
    }
    let num_slots = callee_oa.num_slots as usize;
    if vm.fast_stack.is_empty() {
        vm.fast_stack = vec![Zval::Undef; 4096];
    }
    let prev_wm = vm.fast_stack_wm;
    let end_wm = (prev_wm + 256).min(vm.fast_stack.len());
    if prev_wm + num_slots > end_wm {
        return None;
    }
    vm.fast_stack_wm = end_wm;
    let fs_base = vm.fast_stack.as_mut_ptr();
    let fi = vm.frames.len().saturating_sub(1);
    let oa_ptr: *const OpArray = vm
        .frames
        .get(fi)
        .and_then(|f| f.oa.as_deref())
        .map_or(callee_oa as *const OpArray, |o| o as *const OpArray);
    let ret = unsafe {
        let fast_sp = fs_base.add(prev_wm);
        let fast_sp_end = fs_base.add(end_wm);
        // Pre-populate by-value BindStatic slots when invoking a closure.
        let mut bound_cvs: smallvec::SmallVec<[usize; 8]> = smallvec::SmallVec::new();
        if let Some(cobj) = closure {
            let extra = cobj.extra.borrow();
            let crate::object::Extra::Closure(cl) = &*extra else {
                vm.fast_stack_wm = prev_wm;
                return None;
            };
            let st = cl.statics.borrow();
            let mut ok = true;
            for cop in &callee_oa.ops {
                match cop.code {
                    Opcode::Recv | Opcode::RecvInit | Opcode::Nop | Opcode::Ticks => {}
                    Opcode::BindStatic => {
                        if cop.ext
                            & (crate::compile::stmt::STATIC_BIND_REF
                                | crate::compile::stmt::STATIC_INIT_OR_JMP)
                            == 0
                            && let Operand::Cv(cv) = cop.op1
                        {
                            let idx = (cop.ext & crate::compile::stmt::STATIC_IDX_MASK) as usize;
                            if let Some(sv) = st.get(idx)
                                && !matches!(sv, Zval::Undef | Zval::Ref(_))
                                && (cv as usize) < num_slots
                            {
                                ptr::write(fast_sp.add(cv as usize), sv.clone());
                                bound_cvs.push(cv as usize);
                            } else {
                                ok = false;
                                break;
                            }
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    _ => break,
                }
            }
            if !ok {
                for cv in bound_cvs {
                    ptr::drop_in_place(fast_sp.add(cv));
                    ptr::write(fast_sp.add(cv), Zval::Undef);
                }
                vm.fast_stack_wm = prev_wm;
                return None;
            }
        }
        for (k, v) in args.iter().enumerate() {
            ptr::write(fast_sp.add(k), v.clone());
        }
        let mut ret_val = Zval::Undef;
        let mut ctx = JitCtx {
            vm: (vm as *mut Vm<'_>).cast::<Vm<'static>>(),
            oa: oa_ptr,
            slots: fast_sp,
            this_ptr: callee_this,
            literals: callee_oa.literals.as_ptr(),
            helpers: &HELPERS as *const HelperTable,
            fast_sp,
            fast_sp_end,
            fi,
            base: vm.frames.len(),
            depth: vm.frames.len(),
            num_args: args.len() as u64,
            timeout_countdown: 1024,
            resume_ip: 0,
        };
        let entry: FastAbiEntryFn = std::mem::transmute(fast_entry);
        let rc = entry(
            fast_sp,
            callee_this,
            args.len() as u64,
            &mut ret_val as *mut Zval,
            &HELPERS as *const HelperTable,
            fast_sp_end,
            &mut ctx as *mut JitCtx,
        );
        if rc == 0 { Some(ret_val) } else { None }
    };
    vm.fast_stack_wm = prev_wm;
    ret
}

struct FastAbiBatch {
    fast_entry: usize,
    num_slots: usize,
    callee_this: *const ZObject,
    bound: smallvec::SmallVec<[(usize, Zval); 4]>,
}

/// Prepare `Fast-ABI` metadata (entry pointer + closure by-value `BindStatic`
/// slots) once for a batched array callback (`array_map` / `array_filter`).
fn prepare_fast_abi_batch(
    vm: &mut Vm<'_>,
    call: &crate::vm::Call,
    nargs: usize,
    min_len: usize,
) -> Option<FastAbiBatch> {
    if !vm.is_jit_enabled()
        || crate::mem::overflow_pending()
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
        || vm.exception.is_some()
        || call.magic_name.is_some()
        || call.func.is_variadic()
        || call.func.flags
            & (crate::func::acc::ABSTRACT
                | crate::func::acc::DEPRECATED
                | crate::func::acc::NODISCARD)
            != 0
    {
        return None;
    }
    for i in 0..nargs {
        if call.func.arg_by_ref(i) {
            return None;
        }
    }
    let crate::func::FuncBody::User(callee_oa) = &call.func.body else {
        return None;
    };
    let mut fast_entry = callee_oa.fast_abi_code.get();
    if fast_entry == 0 && min_len >= 2 {
        fast_entry = get_or_compile_fast_abi(callee_oa, &call.func, call.func.scope);
    }
    if fast_entry <= 1 {
        return None;
    }
    let num_slots = callee_oa.num_slots as usize;
    let mut bound: smallvec::SmallVec<[(usize, Zval); 4]> = smallvec::SmallVec::new();
    if let Some(cobj) = call.closure.as_ref() {
        let extra = cobj.extra.borrow();
        let crate::object::Extra::Closure(cl) = &*extra else {
            return None;
        };
        let st = cl.statics.borrow();
        for cop in &callee_oa.ops {
            match cop.code {
                Opcode::Recv | Opcode::RecvInit | Opcode::Nop | Opcode::Ticks => {}
                Opcode::BindStatic => {
                    if cop.ext
                        & (crate::compile::stmt::STATIC_BIND_REF
                            | crate::compile::stmt::STATIC_INIT_OR_JMP)
                        == 0
                        && let Operand::Cv(cv) = cop.op1
                    {
                        let idx = (cop.ext & crate::compile::stmt::STATIC_IDX_MASK) as usize;
                        if let Some(sv) = st.get(idx)
                            && !matches!(sv, Zval::Undef | Zval::Ref(_))
                            && (cv as usize) < num_slots
                        {
                            bound.push((cv as usize, sv.clone()));
                        } else {
                            return None;
                        }
                    } else {
                        return None;
                    }
                }
                _ => break,
            }
        }
    }
    let callee_this: *const ZObject = call.this.as_ref().map_or(ptr::null(), |t| t.as_ptr());
    Some(FastAbiBatch {
        fast_entry,
        num_slots,
        callee_this,
        bound,
    })
}

/// Batched zero-alloc `Fast-ABI` loop for 1-array `array_map($cb, $arr)`.
pub(crate) fn try_array_map_fast(
    vm: &mut Vm<'_>,
    call: &crate::vm::Call,
    a: &crate::array::ArrayHandle,
) -> Option<crate::array::ZArray> {
    let FastAbiBatch {
        fast_entry,
        num_slots,
        callee_this,
        bound,
    } = prepare_fast_abi_batch(vm, call, 1, a.len())?;
    let crate::func::FuncBody::User(callee_oa) = &call.func.body else {
        return None;
    };
    if vm.fast_stack.is_empty() {
        vm.fast_stack = vec![Zval::Undef; 4096];
    }
    let prev_wm = vm.fast_stack_wm;
    let end_wm = (prev_wm + 256).min(vm.fast_stack.len());
    if prev_wm + num_slots > end_wm {
        return None;
    }
    vm.fast_stack_wm = end_wm;
    let fs_base = vm.fast_stack.as_mut_ptr();
    let fi = vm.frames.len().saturating_sub(1);
    let oa_ptr: *const OpArray = vm
        .frames
        .get(fi)
        .and_then(|f| f.oa.as_deref())
        .map_or(&**callee_oa as *const OpArray, |o| o as *const OpArray);
    let mut out = crate::array::ZArray::with_capacity(a.len());
    let used = a.used();
    let entry: FastAbiEntryFn = unsafe { std::mem::transmute(fast_entry) };
    let mut fallback_from: Option<usize> = None;
    unsafe {
        let fast_sp = fs_base.add(prev_wm);
        let fast_sp_end = fs_base.add(end_wm);
        let mut ctx = JitCtx {
            vm: (vm as *mut Vm<'_>).cast::<Vm<'static>>(),
            oa: oa_ptr,
            slots: fast_sp,
            this_ptr: callee_this,
            literals: callee_oa.literals.as_ptr(),
            helpers: &HELPERS as *const HelperTable,
            fast_sp,
            fast_sp_end,
            fi,
            base: vm.frames.len(),
            depth: vm.frames.len(),
            num_args: 1,
            timeout_countdown: 1024,
            resume_ip: 0,
        };
        for pos in 0..used {
            let Some((key, val)) = a.query_entry_at(pos, |k, v| (k.clone(), v.deref())) else {
                continue;
            };
            for &(cv, ref sv) in &bound {
                ptr::write(fast_sp.add(cv), sv.clone());
            }
            ptr::write(fast_sp, val);
            let mut ret_val = Zval::Undef;
            let rc = entry(
                fast_sp,
                callee_this,
                1,
                &mut ret_val as *mut Zval,
                &HELPERS as *const HelperTable,
                fast_sp_end,
                &mut ctx as *mut JitCtx,
            );
            if rc == 0 {
                out.set(key, ret_val);
            } else {
                fallback_from = Some(pos);
                break;
            }
        }
    }
    vm.fast_stack_wm = prev_wm;
    if let Some(start_pos) = fallback_from {
        for pos in start_pos..used {
            let Some((key, val)) = a.query_entry_at(pos, |k, v| (k.clone(), v.deref())) else {
                continue;
            };
            let c = crate::builtins::array::clone_call(call);
            let Some(r) = vm.invoke_call_values(c, crate::args::ArgumentValues::from([val])) else {
                return Some(crate::array::ZArray::new());
            };
            out.set(key, r);
        }
    }
    Some(out)
}

/// Batched zero-alloc `Fast-ABI` loop for `array_filter($arr, $cb, $mode)`.
pub(crate) fn try_array_filter_fast(
    vm: &mut Vm<'_>,
    call: &crate::vm::Call,
    a: &crate::array::ArrayHandle,
    mode: i64,
) -> Option<crate::array::ZArray> {
    let nargs = if mode == 1 { 2 } else { 1 };
    let FastAbiBatch {
        fast_entry,
        num_slots,
        callee_this,
        bound,
    } = prepare_fast_abi_batch(vm, call, nargs, a.len())?;
    let crate::func::FuncBody::User(callee_oa) = &call.func.body else {
        return None;
    };
    if vm.fast_stack.is_empty() {
        vm.fast_stack = vec![Zval::Undef; 4096];
    }
    let prev_wm = vm.fast_stack_wm;
    let end_wm = (prev_wm + 256).min(vm.fast_stack.len());
    if prev_wm + num_slots > end_wm {
        return None;
    }
    vm.fast_stack_wm = end_wm;
    let fs_base = vm.fast_stack.as_mut_ptr();
    let fi = vm.frames.len().saturating_sub(1);
    let oa_ptr: *const OpArray = vm
        .frames
        .get(fi)
        .and_then(|f| f.oa.as_deref())
        .map_or(&**callee_oa as *const OpArray, |o| o as *const OpArray);
    let mut out = crate::array::ZArray::new();
    let used = a.used();
    let entry: FastAbiEntryFn = unsafe { std::mem::transmute(fast_entry) };
    let mut fallback_from: Option<usize> = None;
    unsafe {
        let fast_sp = fs_base.add(prev_wm);
        let fast_sp_end = fs_base.add(end_wm);
        let mut ctx = JitCtx {
            vm: (vm as *mut Vm<'_>).cast::<Vm<'static>>(),
            oa: oa_ptr,
            slots: fast_sp,
            this_ptr: callee_this,
            literals: callee_oa.literals.as_ptr(),
            helpers: &HELPERS as *const HelperTable,
            fast_sp,
            fast_sp_end,
            fi,
            base: vm.frames.len(),
            depth: vm.frames.len(),
            num_args: nargs as u64,
            timeout_countdown: 1024,
            resume_ip: 0,
        };
        for pos in 0..used {
            let Some((key, val)) = a.query_entry_at(pos, |k, v| (k.clone(), v.deref())) else {
                continue;
            };
            for &(cv, ref sv) in &bound {
                ptr::write(fast_sp.add(cv), sv.clone());
            }
            match mode {
                2 => ptr::write(fast_sp, key.to_zval()),
                1 => {
                    ptr::write(fast_sp, val);
                    ptr::write(fast_sp.add(1), key.to_zval());
                }
                _ => ptr::write(fast_sp, val),
            }
            let mut ret_val = Zval::Undef;
            let rc = entry(
                fast_sp,
                callee_this,
                nargs as u64,
                &mut ret_val as *mut Zval,
                &HELPERS as *const HelperTable,
                fast_sp_end,
                &mut ctx as *mut JitCtx,
            );
            if rc == 0 {
                if crate::vm::ops::truthy(&ret_val)
                    && let Some(orig_val) = a.query_entry_at(pos, |_, v| v.clone())
                {
                    out.set(key, orig_val);
                }
            } else {
                fallback_from = Some(pos);
                break;
            }
        }
    }
    vm.fast_stack_wm = prev_wm;
    if let Some(start_pos) = fallback_from {
        for pos in start_pos..used {
            let Some((key, cargs)) = a.query_entry_at(pos, |k, v| {
                let k_clone = k.clone();
                let args = match mode {
                    2 => crate::args::ArgumentValues::from([k_clone.to_zval()]),
                    1 => crate::args::ArgumentValues::from([v.deref(), k_clone.to_zval()]),
                    _ => crate::args::ArgumentValues::from([v.deref()]),
                };
                (k_clone, args)
            }) else {
                continue;
            };
            let c = crate::builtins::array::clone_call(call);
            let Some(r) = vm.invoke_call_values(c, cargs) else {
                return Some(crate::array::ZArray::new());
            };
            if crate::vm::ops::truthy(&r)
                && let Some(orig_val) = a.query_entry_at(pos, |_, v| v.clone())
            {
                out.set(key, orig_val);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_layout_succeeds() {
        let l = probe_layout();
        eprintln!(
            "valid={} packed_arr_ok={} hash_arr_ok={} tag_off={} undef={:#x} null={:#x} bool={:#x} long={:#x} double={:#x} arr={:#x} obj={:#x} ref={:#x} bptr={} sptr={} slen={} bkey={} bval={}",
            l.valid,
            l.packed_arr_ok,
            l.hash_arr_ok,
            l.tag_off,
            l.undef_tag,
            l.null_tag,
            l.bool_tag,
            l.long_tag,
            l.double_tag,
            l.arr_tag,
            l.obj_tag,
            l.ref_tag,
            l.arr_hash_buckets_ptr_off,
            l.arr_hash_slots_ptr_off,
            l.arr_hash_slots_len_off,
            l.arr_bucket_key_off,
            l.arr_bucket_val_off,
        );
        assert!(l.valid, "FastJit layout probe must succeed on ARM64 macOS");
        assert!(l.packed_arr_ok, "FastJit packed_arr_ok must succeed");
        assert!(l.hash_arr_ok, "FastJit hash_arr_ok must succeed");
    }
}
