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
    // Tier-5 string & associative array literal-key helpers
    builder.symbol("phprs_jit_lit_str_ptr", phprs_jit_lit_str_ptr as *const u8);
    builder.symbol("phprs_jit_str_eq", phprs_jit_str_eq as *const u8);
    builder.symbol("phprs_jit_str_truthy", phprs_jit_str_truthy as *const u8);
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
    // Tier-7 mutable string buffer, Concat, Rope, and (string) cast helpers
    builder.symbol("phprs_jit_str_buf_ptr", phprs_jit_str_buf_ptr as *const u8);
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
    // Tier-9 packed-array push, array_key_exists, and array_sum helpers
    builder.symbol(
        "phprs_jit_arr_push_int",
        phprs_jit_arr_push_int as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_push_float",
        phprs_jit_arr_push_float as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_push_bool",
        phprs_jit_arr_push_bool as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_key_exists_str",
        phprs_jit_arr_key_exists_str as *const u8,
    );
    builder.symbol(
        "phprs_jit_arr_key_exists_int",
        phprs_jit_arr_key_exists_int as *const u8,
    );
    builder.symbol("phprs_jit_arr_sum_int", phprs_jit_arr_sum_int as *const u8);
    builder.symbol(
        "phprs_jit_arr_sum_float",
        phprs_jit_arr_sum_float as *const u8,
    );
    // Tier-10 string object properties and framework-hot string intrinsics
    builder.symbol("phprs_jit_obj_get_str", phprs_jit_obj_get_str as *const u8);
    builder.symbol("phprs_jit_strspn", phprs_jit_strspn as *const u8);
    builder.symbol("phprs_jit_strcspn", phprs_jit_strcspn as *const u8);
    builder.symbol(
        "phprs_jit_substr_count",
        phprs_jit_substr_count as *const u8,
    );
    // Tier-11 Hybrid JIT VM callouts
    super::hybrid::register_symbols(builder);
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

/// Resolve a compile-time `Zval::Str` literal from `ctx.literals[lit_idx]` to its
/// pinned `*const Vec<u8>` buffer (safe across process-wide `PROCESS_JIT` caches).
pub unsafe extern "C" fn phprs_jit_lit_str_ptr(lit_idx: u32, ctx: *const JitCtx) -> *const Vec<u8> {
    // SAFETY: `ctx.literals` points to the active `OpArray::literals` slice and
    // the analyzer verified `literals[lit_idx]` is `Zval::Str`.
    let lit = unsafe { &*(*ctx).literals.add(lit_idx as usize) };
    match lit {
        Zval::Str(s) => s.as_vec_ptr(),
        _ => std::ptr::null(),
    }
}

/// Exact byte equality (`$a === $b`) for two pinned `ZStr` buffers.
pub unsafe extern "C" fn phprs_jit_str_eq(a: *const Vec<u8>, b: *const Vec<u8>) -> u8 {
    if std::ptr::eq(a, b) {
        return 1;
    }
    // SAFETY: both pointers come from live `ZStr` buffers pinned across the JIT call.
    let (sa, sb) = unsafe { (&*a, &*b) };
    (sa.as_slice() == sb.as_slice()) as u8
}

/// PHP string truthiness (`(bool)$s` / `if ($s)`): falsy iff `""` or `"0"`.
pub unsafe extern "C" fn phprs_jit_str_truthy(s: *const Vec<u8>) -> u8 {
    // SAFETY: `s` points to a live `ZStr` buffer pinned across the JIT call.
    let bytes = unsafe { (*s).as_slice() };
    (!bytes.is_empty() && bytes != b"0") as u8
}

/// `strcmp($a, $b)` matching Zend's `zend_binary_strcmp` (`memcmp` + three-way length).
pub unsafe extern "C" fn phprs_jit_str_cmp(a: *const Vec<u8>, b: *const Vec<u8>) -> i64 {
    if std::ptr::eq(a, b) {
        return 0;
    }
    // SAFETY: both pointers come from live `ZStr` buffers pinned across the JIT call.
    let (sa, sb) = unsafe { ((*a).as_slice(), (*b).as_slice()) };
    let common = sa.len().min(sb.len());
    let ret = unsafe {
        libc::memcmp(
            sa.as_ptr() as *const libc::c_void,
            sb.as_ptr() as *const libc::c_void,
            common,
        )
    };
    if ret != 0 {
        return ret as i64;
    }
    (sa.len() > sb.len()) as i64 - (sa.len() < sb.len()) as i64
}

/// `str_starts_with($haystack, $needle)`.
pub unsafe extern "C" fn phprs_jit_str_starts_with(h: *const Vec<u8>, n: *const Vec<u8>) -> u8 {
    // SAFETY: both pointers come from live `ZStr` buffers pinned across the JIT call.
    let (hs, ns) = unsafe { ((*h).as_slice(), (*n).as_slice()) };
    hs.starts_with(ns) as u8
}

/// `str_ends_with($haystack, $needle)`.
pub unsafe extern "C" fn phprs_jit_str_ends_with(h: *const Vec<u8>, n: *const Vec<u8>) -> u8 {
    // SAFETY: both pointers come from live `ZStr` buffers pinned across the JIT call.
    let (hs, ns) = unsafe { ((*h).as_slice(), (*n).as_slice()) };
    hs.ends_with(ns) as u8
}

/// `str_contains($haystack, $needle)` (SIMD-accelerated via `memchr::memmem`).
pub unsafe extern "C" fn phprs_jit_str_contains(h: *const Vec<u8>, n: *const Vec<u8>) -> u8 {
    // SAFETY: both pointers come from live `ZStr` buffers pinned across the JIT call.
    let (hs, ns) = unsafe { ((*h).as_slice(), (*n).as_slice()) };
    (ns.is_empty() || memchr::memmem::find(hs, ns).is_some()) as u8
}

#[inline]
unsafe fn lit_key_bytes<'a>(ctx: *const JitCtx, lit_idx: u32) -> &'a [u8] {
    // SAFETY: `ctx.literals` points to the active `OpArray::literals` slice and
    // the analyzer verified `literals[lit_idx]` is a non-numeric `Zval::Str`.
    match unsafe { &*(*ctx).literals.add(lit_idx as usize) } {
        Zval::Str(s) => s.as_bytes(),
        _ => &[],
    }
}

/// Read associative `$arr['key']` expecting `Zval::Long`.
pub unsafe extern "C" fn phprs_jit_assoc_get_int(
    arr: *const ZArray,
    lit_idx: u32,
    key_hash: u64,
    ctx: *mut JitCtx,
) -> i64 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(Zval::Long(n)) = unsafe { (*arr).jit_get_str_hashed(key, key_hash) } {
        return *n;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Read associative `$arr['key']` expecting `Zval::Double`.
pub unsafe extern "C" fn phprs_jit_assoc_get_float(
    arr: *const ZArray,
    lit_idx: u32,
    key_hash: u64,
    ctx: *mut JitCtx,
) -> f64 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(Zval::Double(d)) = unsafe { (*arr).jit_get_str_hashed(key, key_hash) } {
        return *d;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0.0
}

/// Read associative `$arr['key']` expecting `Zval::Bool`.
pub unsafe extern "C" fn phprs_jit_assoc_get_bool(
    arr: *const ZArray,
    lit_idx: u32,
    key_hash: u64,
    ctx: *mut JitCtx,
) -> u8 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(Zval::Bool(b)) = unsafe { (*arr).jit_get_str_hashed(key, key_hash) } {
        return *b as u8;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// Read associative `$arr['key']` expecting `Zval::Str` (returns pinned `*const Vec<u8>`).
pub unsafe extern "C" fn phprs_jit_assoc_get_str(
    arr: *const ZArray,
    lit_idx: u32,
    key_hash: u64,
    ctx: *mut JitCtx,
) -> *const Vec<u8> {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(Zval::Str(s)) = unsafe { (*arr).jit_get_str_hashed(key, key_hash) } {
        return s.as_vec_ptr();
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    std::ptr::null()
}

/// Overwrite existing associative `$arr['key'] = Long(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_assoc_set_int(
    arr: *mut ZArray,
    lit_idx: u32,
    key_hash: u64,
    val: i64,
    ctx: *const JitCtx,
) -> u32 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(slot) = unsafe { (*arr).jit_get_str_hashed_mut(key, key_hash) }
        && is_plain_overwritable(slot)
    {
        *slot = Zval::Long(val);
        return 0;
    }
    1
}

/// Overwrite existing associative `$arr['key'] = Double(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_assoc_set_float(
    arr: *mut ZArray,
    lit_idx: u32,
    key_hash: u64,
    val: f64,
    ctx: *const JitCtx,
) -> u32 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(slot) = unsafe { (*arr).jit_get_str_hashed_mut(key, key_hash) }
        && is_plain_overwritable(slot)
    {
        *slot = Zval::Double(val);
        return 0;
    }
    1
}

/// Overwrite existing associative `$arr['key'] = Bool(val)` in place (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_assoc_set_bool(
    arr: *mut ZArray,
    lit_idx: u32,
    key_hash: u64,
    val: u8,
    ctx: *const JitCtx,
) -> u32 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    if let Some(slot) = unsafe { (*arr).jit_get_str_hashed_mut(key, key_hash) }
        && is_plain_overwritable(slot)
    {
        *slot = Zval::Bool(val != 0);
        return 0;
    }
    1
}

/// `isset($arr['key'])` for associative arrays with compile-time precomputed key hash.
pub unsafe extern "C" fn phprs_jit_assoc_isset(
    arr: *const ZArray,
    lit_idx: u32,
    key_hash: u64,
    ctx: *const JitCtx,
) -> u8 {
    let key = unsafe { lit_key_bytes(ctx, lit_idx) };
    match unsafe { (*arr).jit_get_str_hashed(key, key_hash) } {
        Some(v) => !matches!(v.deref(), Zval::Null | Zval::Undef) as u8,
        None => 0,
    }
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

/// Append `$arr[] = Long(val)` onto a dense packed `ZArray` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_push_int(arr: *mut ZArray, val: i64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: caller separated `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
    if unsafe { (*arr).jit_packed_push(Zval::Long(val)) } {
        0
    } else {
        1
    }
}

/// Append `$arr[] = Double(val)` onto a dense packed `ZArray` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_push_float(arr: *mut ZArray, val: f64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: caller separated `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
    if unsafe { (*arr).jit_packed_push(Zval::Double(val)) } {
        0
    } else {
        1
    }
}

/// Append `$arr[] = Bool(val)` onto a dense packed `ZArray` (0 = ok, 1 = deopt).
pub unsafe extern "C" fn phprs_jit_arr_push_bool(arr: *mut ZArray, val: u8) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: caller separated `Rc<ZArray>` via `Rc::make_mut` before entering JIT.
    if unsafe { (*arr).jit_packed_push(Zval::Bool(val != 0)) } {
        0
    } else {
        1
    }
}

/// `array_key_exists(string $key, array $arr)` (handles canonical numeric strings).
pub unsafe extern "C" fn phprs_jit_arr_key_exists_str(
    key: *const Vec<u8>,
    arr: *const ZArray,
) -> u8 {
    // SAFETY: `key` and `arr` are live pinned buffers across the JIT call.
    let (bytes, a) = unsafe { ((*key).as_slice(), &*arr) };
    if let Some(n) = crate::array::numeric_key(bytes) {
        a.get_int(n).is_some() as u8
    } else {
        a.get_str(bytes).is_some() as u8
    }
}

/// `array_key_exists(int $key, array $arr)` for a packed `ZArray`.
pub unsafe extern "C" fn phprs_jit_arr_key_exists_int(idx: i64, arr: *const ZArray) -> u8 {
    if idx >= 0 {
        // SAFETY: `arr` is pinned across the JIT call.
        if let Some(v) = unsafe { (*arr).jit_packed_get(idx as usize) } {
            return (!v.is_undef()) as u8;
        }
    }
    0
}

/// `array_sum($arr)` over a packed `int[]` (deopts on non-int element or overflow).
pub unsafe extern "C" fn phprs_jit_arr_sum_int(arr: *const ZArray, ctx: *mut JitCtx) -> i64 {
    // SAFETY: `arr` is pinned across the JIT call.
    if let Some(sum) = unsafe { (*arr).jit_packed_sum_int() } {
        return sum;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0
}

/// `array_sum($arr)` over a non-empty packed `float[]` (deopts on empty/non-float).
pub unsafe extern "C" fn phprs_jit_arr_sum_float(arr: *const ZArray, ctx: *mut JitCtx) -> f64 {
    // SAFETY: `arr` is pinned across the JIT call.
    if let Some(sum) = unsafe { (*arr).jit_packed_sum_float() } {
        return sum;
    }
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    0.0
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

/// Read declared `ZObject` property slot expecting `Zval::Str`, returning its pinned buffer ptr.
pub unsafe extern "C" fn phprs_jit_obj_get_str(
    obj: *const ZObject,
    class_id: u32,
    slot: u32,
    ctx: *mut JitCtx,
) -> *const Vec<u8> {
    // SAFETY: `obj` points to a live `ZObject` pinned in a VM frame slot.
    let o = unsafe { &*obj };
    if obj_slot_safe(o, class_id, slot)
        && let Ok(props) = o.props.try_borrow()
        && let Some(Zval::Str(s)) = props.get(slot as usize)
    {
        return s.as_vec_ptr();
    }
    // SAFETY: `ctx` is a valid stack-allocated `JitCtx`.
    unsafe {
        (*ctx).status = STATUS_DEOPT;
    }
    std::ptr::null()
}

/// `strspn(string $s, string $mask, int $offset = 0)` — Tier-10 native helper.
pub unsafe extern "C" fn phprs_jit_strspn(
    s: *const Vec<u8>,
    mask: *const Vec<u8>,
    offset: i64,
) -> i64 {
    // SAFETY: `s` and `mask` point to live pinned `ZStr` buffers.
    let (bytes, mask_bytes) = unsafe { ((*s).as_slice(), (*mask).as_slice()) };
    let len = bytes.len();
    let start = if offset < 0 {
        (len as i64).saturating_add(offset).max(0) as usize
    } else if (offset as usize) >= len {
        return 0;
    } else {
        offset as usize
    };
    let mut table = [false; 256];
    for &b in mask_bytes {
        table[b as usize] = true;
    }
    let mut n = 0usize;
    for &b in &bytes[start..] {
        if !table[b as usize] {
            break;
        }
        n += 1;
    }
    n as i64
}

/// `strcspn(string $s, string $mask, int $offset = 0)` — Tier-10 native helper.
pub unsafe extern "C" fn phprs_jit_strcspn(
    s: *const Vec<u8>,
    mask: *const Vec<u8>,
    offset: i64,
) -> i64 {
    // SAFETY: `s` and `mask` point to live pinned `ZStr` buffers.
    let (bytes, mask_bytes) = unsafe { ((*s).as_slice(), (*mask).as_slice()) };
    let len = bytes.len();
    let start = if offset < 0 {
        (len as i64).saturating_add(offset).max(0) as usize
    } else if (offset as usize) >= len {
        return 0;
    } else {
        offset as usize
    };
    let mut table = [false; 256];
    for &b in mask_bytes {
        table[b as usize] = true;
    }
    let mut n = 0usize;
    for &b in &bytes[start..] {
        if table[b as usize] {
            break;
        }
        n += 1;
    }
    n as i64
}

/// `substr_count(string $haystack, string $needle)` (deopts on empty needle for ValueError).
pub unsafe extern "C" fn phprs_jit_substr_count(
    hay: *const Vec<u8>,
    needle: *const Vec<u8>,
    ctx: *mut JitCtx,
) -> i64 {
    // SAFETY: `hay` and `needle` point to live pinned `ZStr` buffers.
    let (h, n) = unsafe { ((*hay).as_slice(), (*needle).as_slice()) };
    if n.is_empty() {
        unsafe {
            (*ctx).status = STATUS_DEOPT;
        }
        return 0;
    }
    if n.len() > h.len() {
        return 0;
    }
    if n.len() == 1 {
        let target = n[0];
        return h.iter().filter(|&&b| b == target).count() as i64;
    }
    let mut count = 0i64;
    let mut pos = 0usize;
    let first = n[0];
    let limit = h.len() - n.len();
    while pos <= limit {
        if h[pos] == first && h[pos..pos + n.len()] == *n {
            count += 1;
            pos += n.len();
        } else {
            pos += 1;
        }
    }
    count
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

// ---- Tier-7 mutable string buffer / Concat / Rope / (string) cast helpers ----------------------

#[inline]
fn append_i64_decimal(dst: &mut Vec<u8>, val: i64) {
    let mut tmp = [0u8; 24];
    let mut pos = tmp.len();
    let neg = val < 0;
    let mut u = val.unsigned_abs();
    loop {
        pos -= 1;
        tmp[pos] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if neg {
        pos -= 1;
        tmp[pos] = b'-';
    }
    dst.extend_from_slice(&tmp[pos..]);
}

/// Fetch the stable `*mut Vec<u8>` pointer for owned buffer slot `buf_id` in `ctx.str_pool`.
pub unsafe extern "C" fn phprs_jit_str_buf_ptr(buf_id: u32, ctx: *mut JitCtx) -> *mut Vec<u8> {
    // SAFETY: `ctx.str_pool` points to a live `ScopedStrPool` with `buf_id < init_len`.
    unsafe { super::JitStrPool::buf_ptr_raw((*ctx).str_pool, buf_id as usize) }
}

/// Overwrite `dst` with a copy of `src` (handles aliasing `dst == src`; returns 1 on OOM pending).
pub unsafe extern "C" fn phprs_jit_str_reset_str(dst: *mut Vec<u8>, src: *const Vec<u8>) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    if std::ptr::eq(dst, src) {
        return 0;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer and `src` is a live pinned string buffer.
    let (d, s) = unsafe { (&mut *dst, &*src) };
    d.clear();
    d.extend_from_slice(s.as_slice());
    0
}

/// Overwrite `dst` with decimal ASCII representation of `val` (zero allocation).
pub unsafe extern "C" fn phprs_jit_str_reset_int(dst: *mut Vec<u8>, val: i64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer.
    let d = unsafe { &mut *dst };
    d.clear();
    append_i64_decimal(d, val);
    0
}

/// Overwrite `dst` with PHP `format_double_prec(val, ctx.precision)` (deopts on NaN before mutating).
pub unsafe extern "C" fn phprs_jit_str_reset_float(
    dst: *mut Vec<u8>,
    val: f64,
    ctx: *mut JitCtx,
) -> u32 {
    if val.is_nan() || crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer and `ctx` is valid.
    let (d, prec) = unsafe { (&mut *dst, (*ctx).precision) };
    d.clear();
    let formatted = crate::vm::fmt::format_double_prec(val, prec);
    d.extend_from_slice(formatted.as_bytes());
    0
}

/// Overwrite `dst` with PHP bool-to-string (`""` or `"1"`).
pub unsafe extern "C" fn phprs_jit_str_reset_bool(dst: *mut Vec<u8>, val: u8) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer.
    let d = unsafe { &mut *dst };
    d.clear();
    if val != 0 {
        d.push(b'1');
    }
    0
}

/// Append `src` bytes onto `dst` (handles self-append `$s .= $s` safely).
pub unsafe extern "C" fn phprs_jit_str_append_str(dst: *mut Vec<u8>, src: *const Vec<u8>) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    if std::ptr::eq(dst, src) {
        // SAFETY: `dst` is an exclusive `JitStrPool` buffer.
        let d = unsafe { &mut *dst };
        let n = d.len();
        d.extend_from_within(..n);
        return 0;
    }
    // SAFETY: `dst` and `src` do not alias; `src` is pinned across the call.
    let (d, s) = unsafe { (&mut *dst, &*src) };
    d.extend_from_slice(s.as_slice());
    0
}

/// Append decimal ASCII integer onto `dst` (zero allocation).
pub unsafe extern "C" fn phprs_jit_str_append_int(dst: *mut Vec<u8>, val: i64) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer.
    let d = unsafe { &mut *dst };
    append_i64_decimal(d, val);
    0
}

/// Append PHP float-to-string onto `dst` (deopts on NaN before mutating).
pub unsafe extern "C" fn phprs_jit_str_append_float(
    dst: *mut Vec<u8>,
    val: f64,
    ctx: *mut JitCtx,
) -> u32 {
    if val.is_nan() || crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer and `ctx` is valid.
    let (d, prec) = unsafe { (&mut *dst, (*ctx).precision) };
    let formatted = crate::vm::fmt::format_double_prec(val, prec);
    d.extend_from_slice(formatted.as_bytes());
    0
}

/// Append PHP bool-to-string (`""` or `"1"`) onto `dst`.
pub unsafe extern "C" fn phprs_jit_str_append_bool(dst: *mut Vec<u8>, val: u8) -> u32 {
    if crate::mem::overflow_pending() {
        return 1;
    }
    // SAFETY: `dst` is an exclusive `JitStrPool` buffer.
    let d = unsafe { &mut *dst };
    if val != 0 {
        d.push(b'1');
    }
    0
}
