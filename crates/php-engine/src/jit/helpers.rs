//! Fast C-ABI runtime helpers invoked from Cranelift Tier-2 JIT code for
//! packed `ZArray` indexing and typed `ZObject` property access.
//!
//! Every helper performs strict safety & semantic guards (packed flag, bounds,
//! `ClassId`, lazy/frozen/unset flags, scalar type tag, signed overflow) and
//! signals `STATUS_DEOPT` (or returns `1`) on any mismatch so the VM seamlessly
//! falls back to the exact interpreter opcode.

use cranelift_jit::JITBuilder;

use crate::array::ZArray;
use crate::object::{ZObject, oflags};
use crate::zval::Zval;

use super::{JitCtx, STATUS_DEOPT};

const OBJ_UNSAFE_FLAGS: u32 =
    oflags::LAZY_UNINIT | oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::PROPS_FROZEN;

/// Register all Tier-2 JIT helper symbols on a `JITBuilder`.
pub fn register_symbols(builder: &mut JITBuilder) {
    builder.symbol("phprs_jit_arr_len", phprs_jit_arr_len as *const u8);
    builder.symbol("phprs_jit_arr_get_int", phprs_jit_arr_get_int as *const u8);
    builder.symbol(
        "phprs_jit_arr_get_float",
        phprs_jit_arr_get_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_get_bool",
        phprs_jit_arr_get_bool as *const u8,
    );
    builder.symbol("phprs_jit_arr_set_int", phprs_jit_arr_set_int as *const u8);
    builder.symbol(
        "phprs_jit_arr_set_float",
        phprs_jit_arr_set_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_set_bool",
        phprs_jit_arr_set_bool as *const u8,
    );
    builder.symbol("phprs_jit_obj_get_int", phprs_jit_obj_get_int as *const u8);
    builder.symbol(
        "phprs_jit_obj_get_float",
        phprs_jit_obj_get_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_obj_get_bool",
        phprs_jit_obj_get_bool as *const u8,
    );
    builder.symbol("phprs_jit_obj_set_int", phprs_jit_obj_set_int as *const u8);
    builder.symbol(
        "phprs_jit_obj_set_float",
        phprs_jit_obj_set_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_obj_set_bool",
        phprs_jit_obj_set_bool as *const u8,
    );
    builder.symbol("phprs_jit_obj_add_int", phprs_jit_obj_add_int as *const u8);
    // Tier-4 native builtin intrinsic helpers
    builder.symbol("phprs_jit_fmod", phprs_jit_fmod as *const u8);
    builder.symbol("phprs_jit_sin", phprs_jit_sin as *const u8);
    builder.symbol("phprs_jit_cos", phprs_jit_cos as *const u8);
    builder.symbol("phprs_jit_exp", phprs_jit_exp as *const u8);
    builder.symbol("phprs_jit_log", phprs_jit_log as *const u8);
    // Tier-5 string & associative array literal-key helpers
    builder.symbol(
        "phprs_jit_lit_str_word",
        phprs_jit_lit_str_word as *const u8,
    );
    builder.symbol("phprs_jit_str_eq", phprs_jit_str_eq as *const u8);
    builder.symbol("phprs_jit_str_cmp", phprs_jit_str_cmp as *const u8);
    builder.symbol(
        "phprs_jit_str_starts_with",
        phprs_jit_str_starts_with as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_ends_with",
        phprs_jit_str_ends_with as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_contains",
        phprs_jit_str_contains as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_get_int",
        phprs_jit_assoc_get_int as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_get_float",
        phprs_jit_assoc_get_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_get_bool",
        phprs_jit_assoc_get_bool as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_get_str",
        phprs_jit_assoc_get_str as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_set_int",
        phprs_jit_assoc_set_int as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_set_float",
        phprs_jit_assoc_set_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_assoc_set_bool",
        phprs_jit_assoc_set_bool as *const u8,
    );
    builder.symbol("phprs_jit_assoc_isset", phprs_jit_assoc_isset as *const u8);
    builder.symbol(
        "phprs_jit_literal_table",
        phprs_jit_literal_table as *const u8,
    );
    builder.symbol("phprs_jit_str_length", phprs_jit_str_length as *const u8);
    builder.symbol("phprs_jit_str_first", phprs_jit_str_first as *const u8);
    builder.symbol("phprs_jit_str_truthy", phprs_jit_str_truthy as *const u8);
    builder.symbol("phprs_jit_str_assign", phprs_jit_str_assign as *const u8);
    // Tier-7 mutable string buffer, Concat, Rope, and (string) cast helpers
    builder.symbol(
        "phprs_jit_str_buf_word",
        phprs_jit_str_buf_word as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_reset_str",
        phprs_jit_str_reset_str as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_reset_int",
        phprs_jit_str_reset_int as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_reset_float",
        phprs_jit_str_reset_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_reset_bool",
        phprs_jit_str_reset_bool as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_append_str",
        phprs_jit_str_append_str as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_append_int",
        phprs_jit_str_append_int as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_append_float",
        phprs_jit_str_append_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_str_append_bool",
        phprs_jit_str_append_bool as *const u8,
    );
}

#[inline]
fn is_plain_overwritable(v: &Zval) -> bool {
    matches!(
        v,
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
    )
}

/// `count($arr)` for a packed `ZArray`.
pub unsafe extern "C" fn phprs_jit_arr_len(arr: *const ZArray) -> i64 {
    // SAFETY: caller guarantees `arr` points to a live `ZArray` pinned in a VM frame slot.
    unsafe { (*arr).len() as i64 }
}

/// `fmod($a, $b)`.
pub extern "C" fn phprs_jit_fmod(a: f64, b: f64) -> f64 {
    a % b
}

/// `sin($x)`.
pub extern "C" fn phprs_jit_sin(x: f64) -> f64 {
    x.sin()
}

/// `cos($x)`.
pub extern "C" fn phprs_jit_cos(x: f64) -> f64 {
    x.cos()
}

/// `exp($x)`.
pub extern "C" fn phprs_jit_exp(x: f64) -> f64 {
    x.exp()
}

/// `log($x)` (natural logarithm, 1-arg form).
pub extern "C" fn phprs_jit_log(x: f64) -> f64 {
    x.ln()
}

/// Resolve an admitted literal in the current execution's owned string table.
pub extern "C" fn phprs_jit_literal_table(table: u32) -> u32 {
    super::string_owner::switch_literals(table).is_none() as u32
}
pub extern "C" fn phprs_jit_lit_str_word(lit_idx: u32) -> i64 {
    super::string_owner::literal(lit_idx).unwrap_or(0)
}
pub extern "C" fn phprs_jit_str_eq(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| (a == b) as u8).unwrap_or(2)
}
pub extern "C" fn phprs_jit_str_cmp(a: i64, b: i64) -> i64 {
    super::string_owner::with_pair(a, b, |a, b| {
        crate::builtins::string::bin_ncmp(a, b, usize::MAX)
    })
    .unwrap_or(i64::MIN)
}
pub extern "C" fn phprs_jit_str_starts_with(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| a.starts_with(b) as u8).unwrap_or(2)
}
pub extern "C" fn phprs_jit_str_ends_with(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| a.ends_with(b) as u8).unwrap_or(2)
}
pub extern "C" fn phprs_jit_str_contains(a: i64, b: i64) -> u8 {
    super::string_owner::with_pair(a, b, |a, b| memchr::memmem::find(a, b).is_some() as u8)
        .unwrap_or(2)
}

// Array/context pointers retain their existing native ABI contract. Keys and
// returned strings now use checked owners; no Rust container pointer escapes.
pub unsafe extern "C" fn phprs_jit_assoc_get_int(
    arr: *const ZArray,
    lit: u32,
    hash: u64,
    ctx: *mut JitCtx,
) -> i64 {
    let value = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_get_str_hashed(key, hash)
    })
    .flatten();
    if let Some(Zval::Long(n)) = value {
        return n;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}
pub unsafe extern "C" fn phprs_jit_assoc_get_float(
    arr: *const ZArray,
    lit: u32,
    hash: u64,
    ctx: *mut JitCtx,
) -> f64 {
    let value = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_get_str_hashed(key, hash)
    })
    .flatten();
    if let Some(Zval::Double(n)) = value {
        return n;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0.0
}
pub unsafe extern "C" fn phprs_jit_assoc_get_bool(
    arr: *const ZArray,
    lit: u32,
    hash: u64,
    ctx: *mut JitCtx,
) -> u8 {
    let value = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_get_str_hashed(key, hash)
    })
    .flatten();
    if let Some(Zval::Bool(n)) = value {
        return n as u8;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}
pub unsafe extern "C" fn phprs_jit_assoc_get_str(
    arr: *const ZArray,
    lit: u32,
    hash: u64,
    ctx: *mut JitCtx,
) -> i64 {
    let value = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_get_str_hashed(key, hash)
    })
    .flatten();
    if let Some(Zval::Str(s)) = value
        && let Some(word) = super::string_owner::pin(s)
    {
        return word;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}
pub unsafe extern "C" fn phprs_jit_assoc_set_int(
    arr: *mut ZArray,
    lit: u32,
    hash: u64,
    val: i64,
    _ctx: *const JitCtx,
) -> u32 {
    let ok = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_assoc_set_scalar(key, hash, Zval::Long(val))
    });
    u32::from(ok != Some(true))
}
pub unsafe extern "C" fn phprs_jit_assoc_set_float(
    arr: *mut ZArray,
    lit: u32,
    hash: u64,
    val: f64,
    _ctx: *const JitCtx,
) -> u32 {
    let ok = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_assoc_set_scalar(key, hash, Zval::Double(val))
    });
    u32::from(ok != Some(true))
}
pub unsafe extern "C" fn phprs_jit_assoc_set_bool(
    arr: *mut ZArray,
    lit: u32,
    hash: u64,
    val: u8,
    _ctx: *const JitCtx,
) -> u32 {
    let ok = super::string_owner::with_literal(lit, |key| unsafe {
        (*arr).jit_assoc_set_scalar(key, hash, Zval::Bool(val != 0))
    });
    u32::from(ok != Some(true))
}
pub unsafe extern "C" fn phprs_jit_assoc_isset(
    arr: *const ZArray,
    lit: u32,
    hash: u64,
    _ctx: *const JitCtx,
) -> u8 {
    super::string_owner::with_literal(lit, |key| unsafe { (*arr).jit_assoc_isset(key, hash) })
        .unwrap_or(false) as u8
}

/// Read packed `$arr[$idx]` expecting `Zval::Long`. On miss, sets `ctx.status = STATUS_DEOPT`.
pub unsafe extern "C" fn phprs_jit_arr_get_int(
    arr: *const ZArray,
    idx: i64,
    ctx: *mut JitCtx,
) -> i64 {
    if idx >= 0 {
        // SAFETY: `arr` is pinned for the duration of the JIT call.
        if let Some(Zval::Long(n)) = unsafe { (*arr).jit_packed_get(idx as usize) } {
            return n;
        }
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Read packed `$arr[$idx]` expecting `Zval::Double`. On miss, sets `ctx.status = STATUS_DEOPT`.
pub unsafe extern "C" fn phprs_jit_arr_get_float(
    arr: *const ZArray,
    idx: i64,
    ctx: *mut JitCtx,
) -> f64 {
    if idx >= 0 {
        // SAFETY: `arr` is pinned for the duration of the JIT call.
        if let Some(Zval::Double(d)) = unsafe { (*arr).jit_packed_get(idx as usize) } {
            return d;
        }
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0.0
}

/// Read packed `$arr[$idx]` expecting `Zval::Bool`. On miss, sets `ctx.status = STATUS_DEOPT`.
pub unsafe extern "C" fn phprs_jit_arr_get_bool(
    arr: *const ZArray,
    idx: i64,
    ctx: *mut JitCtx,
) -> u8 {
    if idx >= 0 {
        // SAFETY: `arr` is pinned for the duration of the JIT call.
        if let Some(Zval::Bool(b)) = unsafe { (*arr).jit_packed_get(idx as usize) } {
            return b as u8;
        }
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Overwrite packed `$arr[$idx] = Long(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_set_int(arr: *mut ZArray, idx: i64, val: i64) -> u32 {
    // SAFETY: the live array owner was COW-separated before native entry.
    if idx >= 0 && unsafe { (*arr).jit_packed_set_scalar(idx as usize, Zval::Long(val)) } {
        return 0;
    }
    1
}

/// Overwrite packed `$arr[$idx] = Double(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_set_float(arr: *mut ZArray, idx: i64, val: f64) -> u32 {
    // SAFETY: the live array owner was COW-separated before native entry.
    if idx >= 0 && unsafe { (*arr).jit_packed_set_scalar(idx as usize, Zval::Double(val)) } {
        return 0;
    }
    1
}

/// Overwrite packed `$arr[$idx] = Bool(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_set_bool(arr: *mut ZArray, idx: i64, val: u8) -> u32 {
    // SAFETY: the live array owner was COW-separated before native entry.
    if idx >= 0 && unsafe { (*arr).jit_packed_set_scalar(idx as usize, Zval::Bool(val != 0)) } {
        return 0;
    }
    1
}

#[inline]
fn obj_slot_safe(obj: &ZObject, class_id: u32, slot: u32) -> bool {
    if obj.ce.id != class_id || (obj.flags.get() & OBJ_UNSAFE_FLAGS) != 0 {
        return false;
    }
    let Ok(sflags) = obj.slot_flags.try_borrow() else {
        return false;
    };
    sflags.get(slot as usize).copied().unwrap_or(0) == 0
}

/// Read declared `ZObject` property slot expecting `Zval::Long`.
pub unsafe extern "C" fn phprs_jit_obj_get_int(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    ctx: *mut JitCtx,
) -> i64 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(props) = o.props.try_borrow()
        && let Some(Zval::Long(n)) = props.get(slot as usize)
    {
        return *n;
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Read declared `ZObject` property slot expecting `Zval::Double`.
pub unsafe extern "C" fn phprs_jit_obj_get_float(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    ctx: *mut JitCtx,
) -> f64 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(props) = o.props.try_borrow()
        && let Some(Zval::Double(d)) = props.get(slot as usize)
    {
        return *d;
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0.0
}

/// Read declared `ZObject` property slot expecting `Zval::Bool`.
pub unsafe extern "C" fn phprs_jit_obj_get_bool(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    ctx: *mut JitCtx,
) -> u8 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(props) = o.props.try_borrow()
        && let Some(Zval::Bool(b)) = props.get(slot as usize)
    {
        return *b as u8;
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Write declared `ZObject` property slot with `Zval::Long(val)` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_obj_set_int(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    val: i64,
) -> u32 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(mut props) = o.props.try_borrow_mut()
        && let Some(cell) = props.get_mut(slot as usize)
        && is_plain_overwritable(cell)
    {
        *cell = Zval::Long(val);
        return 0;
    }
    1
}

/// Write declared `ZObject` property slot with `Zval::Double(val)` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_obj_set_float(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    val: f64,
) -> u32 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(mut props) = o.props.try_borrow_mut()
        && let Some(cell) = props.get_mut(slot as usize)
        && is_plain_overwritable(cell)
    {
        *cell = Zval::Double(val);
        return 0;
    }
    1
}

/// Write declared `ZObject` property slot with `Zval::Bool(val)` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_obj_set_bool(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    val: u8,
) -> u32 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(mut props) = o.props.try_borrow_mut()
        && let Some(cell) = props.get_mut(slot as usize)
        && is_plain_overwritable(cell)
    {
        *cell = Zval::Bool(val != 0);
        return 0;
    }
    1
}

/// Atomic-like checked `obj->prop += delta` on an `int` property (0 = ok, 1 = deopt).
/// Never mutates on overflow or type mismatch, making deopt before the op 100% exact.
pub unsafe extern "C" fn phprs_jit_obj_add_int(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    delta: i64,
) -> u32 {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(mut props) = o.props.try_borrow_mut()
        && let Some(Zval::Long(cur)) = props.get_mut(slot as usize)
        && let Some(next) = cur.checked_add(delta)
    {
        *cur = next;
        return 0;
    }
    1
}

// ---- Checked execution-local mutable string words ----------------------------

pub extern "C" fn phprs_jit_str_buf_word(id: u32) -> i64 {
    super::string_owner::buffer_word(id as usize).unwrap_or(0)
}
pub extern "C" fn phprs_jit_str_length(word: i64) -> i64 {
    super::string_owner::with_bytes(word, |bytes| bytes.len() as i64).unwrap_or(-1)
}
pub extern "C" fn phprs_jit_str_first(word: i64) -> i64 {
    super::string_owner::with_bytes(word, |bytes| {
        bytes.first().copied().map(i64::from).unwrap_or(0)
    })
    .unwrap_or(-1)
}
pub extern "C" fn phprs_jit_str_truthy(word: i64) -> u8 {
    super::string_owner::with_bytes(word, |bytes| (!bytes.is_empty() && bytes != b"0") as u8)
        .unwrap_or(2)
}
fn update_bytes(dst: i64, bytes: &[u8], reset: bool) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::write_bytes(dst, bytes, reset).is_none() as u32
}
fn update_string(dst: i64, src: i64, reset: bool) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::write_string(dst, src, reset).is_none() as u32
}
fn update_float(dst: i64, val: f64, reset: bool) -> u32 {
    if val.is_nan() || crate::mem::overflow_pending() {
        return 1;
    }
    let Some(precision) = super::string_owner::precision() else {
        return 1;
    };
    let formatted = crate::vm::fmt::format_double_prec(val, precision);
    update_bytes(dst, formatted.as_bytes(), reset)
}
pub extern "C" fn phprs_jit_str_assign(dst: i64, src: i64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    super::string_owner::assign(dst, src).is_none() as u32
}
pub extern "C" fn phprs_jit_str_reset_str(dst: i64, src: i64) -> u32 {
    update_string(dst, src, true)
}
pub extern "C" fn phprs_jit_str_append_str(dst: i64, src: i64) -> u32 {
    update_string(dst, src, false)
}
pub extern "C" fn phprs_jit_str_reset_int(dst: i64, val: i64) -> u32 {
    update_bytes(dst, itoa::Buffer::new().format(val).as_bytes(), true)
}
pub extern "C" fn phprs_jit_str_append_int(dst: i64, val: i64) -> u32 {
    update_bytes(dst, itoa::Buffer::new().format(val).as_bytes(), false)
}
pub extern "C" fn phprs_jit_str_reset_float(dst: i64, val: f64) -> u32 {
    update_float(dst, val, true)
}
pub extern "C" fn phprs_jit_str_append_float(dst: i64, val: f64) -> u32 {
    update_float(dst, val, false)
}
pub extern "C" fn phprs_jit_str_reset_bool(dst: i64, val: u8) -> u32 {
    update_bytes(dst, if val != 0 { b"1" } else { b"" }, true)
}
pub extern "C" fn phprs_jit_str_append_bool(dst: i64, val: u8) -> u32 {
    update_bytes(dst, if val != 0 { b"1" } else { b"" }, false)
}
