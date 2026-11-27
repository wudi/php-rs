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
    builder.symbol("phprs_jit_str_len", phprs_jit_str_len as *const u8);
    builder.symbol("phprs_jit_str_ord", phprs_jit_str_ord as *const u8);
    builder.symbol("phprs_jit_fmod", phprs_jit_fmod as *const u8);
    builder.symbol("phprs_jit_sin", phprs_jit_sin as *const u8);
    builder.symbol("phprs_jit_cos", phprs_jit_cos as *const u8);
    builder.symbol("phprs_jit_exp", phprs_jit_exp as *const u8);
    builder.symbol("phprs_jit_log", phprs_jit_log as *const u8);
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

/// `strlen($s)` for a pinned read-only `ZStr` buffer.
pub unsafe extern "C" fn phprs_jit_str_len(s: *const Vec<u8>) -> i64 {
    // SAFETY: caller guarantees `s` points to a live `ZStr` `Vec<u8>` pinned in a VM frame slot.
    unsafe { (*s).len() as i64 }
}

/// `ord($s)` for a pinned read-only `ZStr` buffer.
/// PHP 8.5 emits a deprecation warning whenever `strlen($s) != 1`, so only
/// single-byte strings take the fast path; all other lengths deopt cleanly.
pub unsafe extern "C" fn phprs_jit_str_ord(s: *const Vec<u8>, ctx: *mut JitCtx) -> i64 {
    // SAFETY: caller guarantees `s` points to a live `ZStr` `Vec<u8>` pinned in a VM frame slot.
    let bytes = unsafe { &*s };
    if bytes.len() == 1 {
        return bytes[0] as i64;
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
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

/// Read packed `$arr[$idx]` expecting `Zval::Long`. On miss, sets `ctx.status = STATUS_DEOPT`.
pub unsafe extern "C" fn phprs_jit_arr_get_int(
    arr: *const ZArray,
    idx: i64,
    ctx: *mut JitCtx,
) -> i64 {
    if idx >= 0 {
        // SAFETY: `arr` is pinned for the duration of the JIT call.
        if let Some(Zval::Long(n)) = unsafe { (*arr).jit_packed_get(idx as usize) } {
            return *n;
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
            return *d;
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
            return *b as u8;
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
    if idx >= 0 {
        // SAFETY: caller separated the `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
        if let Some(slot) = unsafe { (*arr).jit_packed_get_mut(idx as usize) }
            && is_plain_overwritable(slot)
        {
            *slot = Zval::Long(val);
            return 0;
        }
    }
    1
}

/// Overwrite packed `$arr[$idx] = Double(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_set_float(arr: *mut ZArray, idx: i64, val: f64) -> u32 {
    if idx >= 0 {
        // SAFETY: caller separated the `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
        if let Some(slot) = unsafe { (*arr).jit_packed_get_mut(idx as usize) }
            && is_plain_overwritable(slot)
        {
            *slot = Zval::Double(val);
            return 0;
        }
    }
    1
}

/// Overwrite packed `$arr[$idx] = Bool(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_set_bool(arr: *mut ZArray, idx: i64, val: u8) -> u32 {
    if idx >= 0 {
        // SAFETY: caller separated the `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
        if let Some(slot) = unsafe { (*arr).jit_packed_get_mut(idx as usize) }
            && is_plain_overwritable(slot)
        {
            *slot = Zval::Bool(val != 0);
            return 0;
        }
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
