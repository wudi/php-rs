//! Builtin dispatch, string operations and scalar bridges.

use super::{leaf_context_available, overwrite_scalar_slot};
use crate::array::{ArrayHandle, ZArray};
use crate::object::oflags;
use crate::opcode::OpArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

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

/// Normalize offsets once for both span bridges. A type miss must leave
/// the original arguments available for diagnostics.
#[inline(always)]
fn span_slice<'a>(
    subj: &'a Zval,
    offset: Option<&Zval>,
    length: Option<&Zval>,
) -> Option<&'a [u8]> {
    let Zval::Str(text) = subj else { return None };
    let off = match offset {
        None => 0,
        Some(Zval::Long(off)) => *off,
        _ => return None,
    };
    let bytes = text.as_bytes();
    // An omitted length and an in-range offset need only a suffix.
    // The unsigned comparison also excludes negative offsets.
    if length.is_none() && (off as u64) <= bytes.len() as u64 {
        return Some(&bytes[off as usize..]);
    }
    let len = bytes.len() as i64;
    let start = if off < 0 {
        (len + off).max(0)
    } else {
        off.min(len)
    };
    let end = match length {
        Some(Zval::Long(n)) if *n < 0 => (len + n).max(start),
        Some(Zval::Long(n)) => start + (*n).min(len - start),
        None | Some(Zval::Null) => len,
        _ => return None,
    };
    Some(&bytes[start as usize..end as usize])
}

#[inline]
fn stop_span(bytes: &[u8], stops: &[u8]) -> usize {
    match *stops {
        [a] => memchr::memchr(a, bytes),
        [a, b] => memchr::memchr2(a, b, bytes),
        [a, b, c] => memchr::memchr3(a, b, c, bytes),
        _ => unreachable!(),
    }
    .unwrap_or(bytes.len())
}

#[inline]
fn repeated_span(bytes: &[u8], byte: u8) -> usize {
    let broadcast = u64::from_le_bytes([byte; 8]);
    let (chunks, tail) = bytes.as_chunks::<8>();
    for (i, chunk) in chunks.iter().enumerate() {
        // Little endian puts the first mismatch in the lowest nonzero byte.
        let diff = u64::from_le_bytes(*chunk) ^ broadcast;
        if diff != 0 {
            return i * 8 + diff.trailing_zeros() as usize / 8;
        }
    }
    chunks.len() * 8 + tail.iter().take_while(|&&b| b == byte).count()
}

#[inline(always)]
fn mask_span(bytes: &[u8], mask: &[u64; 4], accept: bool) -> usize {
    let bit = |b: u8| (mask[usize::from(b >> 6)] >> (b & 63)) & 1;
    // Short spans commonly stop on the very first byte.
    let Some((&first, rest)) = bytes.split_first() else {
        return 0;
    };
    if bit(first) != u64::from(accept) {
        return 0;
    }
    // Avoid mask population counts until a span extends past the first chunk.
    let expected = if accept { 0b1111 } else { 0 };
    let Some((&[b, c, d], rest)) = rest.split_first_chunk::<3>() else {
        return 1 + rest
            .iter()
            .take_while(|&&b| bit(b) == u64::from(accept))
            .count();
    };
    // The first byte already matched. Test only the other three lanes.
    let diff = (bit(b) | (bit(c) << 1) | (bit(d) << 2)) ^ (expected >> 1);
    if diff != 0 {
        return 1 + diff.trailing_zeros() as usize;
    }
    4 + mask_span_tail(rest, mask, accept)
}

// Keep mask classification and the long scan off the short-span path.
#[inline(never)]
fn mask_span_tail(rest: &[u8], mask: &[u64; 4], accept: bool) -> usize {
    let bit = |b: u8| (mask[usize::from(b >> 6)] >> (b & 63)) & 1;
    let expected = if accept { 0b1111 } else { 0 };
    if rest.len() >= 8 {
        let count = mask.iter().map(|word| word.count_ones()).sum::<u32>();
        if count == 0 || count == 256 {
            return rest.len();
        }
        if count == 1 || (!accept && count <= 3) {
            let mut small = [0; 3];
            let mut n = 0;
            for (i, &word) in mask.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    small[n] = (i * 64) as u8 + bits.trailing_zeros() as u8;
                    n += 1;
                    bits &= bits - 1;
                }
            }
            return if accept {
                repeated_span(rest, small[0])
            } else {
                stop_span(rest, &small[..n])
            };
        }
    }

    // Pack four independent membership tests into one mismatch bitmap.
    let (groups, tail) = rest.as_chunks::<4>();
    for (i, &[a, b, c, d]) in groups.iter().enumerate() {
        let bits = bit(a) | (bit(b) << 1) | (bit(c) << 2) | (bit(d) << 3);
        let diff = bits ^ expected;
        if diff != 0 {
            return i * 4 + diff.trailing_zeros() as usize;
        }
    }
    groups.len() * 4
        + tail
            .iter()
            .take_while(|&&b| bit(b) == u64::from(accept))
            .count()
}

/// Scan a slice with a precomputed 256-bit strspn or strcspn mask.
pub(crate) unsafe extern "C" fn jit_strspn_mask256(
    subj: *const Zval,
    mask: *const [u64; 4],
    off_or_null: *const Zval,
    len_or_null: *const Zval,
    accept: usize,
    out: *mut Zval,
) -> usize {
    let Some(seg) = (unsafe { span_slice(&*subj, off_or_null.as_ref(), len_or_null.as_ref()) })
    else {
        return 0;
    };
    let n = mask_span(seg, unsafe { &*mask }, accept != 0);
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
    let Some(seg) = (unsafe { span_slice(&*subj, off_or_null.as_ref(), len_or_null.as_ref()) })
    else {
        return 0;
    };
    let [a, b, c, count, ..] = packed.to_le_bytes();
    if !(1..=3).contains(&count) {
        return 0;
    }
    let n = stop_span(seg, &[a, b, c][..usize::from(count)]);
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

// Share the vectorized scan across the multi-byte candidate probes.
#[inline(never)]
fn find_byte(byte: u8, hay: &[u8]) -> Option<usize> {
    memchr::memchr(byte, hay)
}

/// Alternate ends after a mismatch so a common first byte doesn't force
/// a probe at every position. Both windows index the same candidate starts.
#[inline]
fn find_short<const N: usize>(hay: &[u8], needle: &[u8; N]) -> Option<usize> {
    let end = hay.len().checked_sub(N - 1)?;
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
    let start = match unsafe { off_or_null.as_ref() } {
        None => 0,
        Some(Zval::Long(off)) if *off >= 0 => *off as usize,
        Some(Zval::Long(off)) => {
            let Some(start) = hb.len().checked_add_signed(*off as isize) else {
                return 0;
            };
            start
        }
        _ => return 0,
    };
    let Some(hay) = hb.get(start..) else {
        return 0;
    };
    let pos = match n.as_bytes() {
        [byte] => memchr::memchr(*byte, hay),
        [] => Some(0),
        needle if needle.len() > hay.len() => None,
        [a, b] => find_short(hay, &[*a, *b]),
        [a, b, c] => find_short(hay, &[*a, *b, *c]),
        [a, b, c, d] => find_short(hay, &[*a, *b, *c, *d]),
        needle => memchr::memmem::find(hay, needle),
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
    call_args.retire_builtin(&mut vm.args_pool);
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
pub(in crate::jit) unsafe extern "C" fn jit_builtin_with_offset(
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
        pub(in crate::jit) extern "C" fn $bridge(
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
    if args.len() >= 2 && builtin == crate::func::FastBuiltin::Explode {
        return split_builtin(vm, args, out);
    }
    if args.iter().any(|v| matches!(v, Zval::Undef | Zval::Ref(_))) {
        return 0;
    }
    let Some(val) = vm.eval_fast_fused_builtin(builtin, args) else {
        return 0;
    };
    // Test the return tag before chasing vm.safepoint so LLVM folds the
    // overflow check out of every scalar-returning builtin arm.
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

/// An unsplit nonempty input keeps its string owner. Empty fields use
/// the same interned value as the ordinary string handler.
#[inline(always)]
fn unsplit_piece(text: &ZStr) -> ZStr {
    if text.is_empty() {
        ZStr::interned_empty()
    } else {
        text.clone()
    }
}

/// The register bridges can publish a full array, including the common
/// two-field limit. Bound any repeat scan before using the general splitter.
fn split_builtin(vm: &Vm<'_>, args: &[&Zval], out: &mut std::mem::MaybeUninit<Zval>) -> usize {
    let [Zval::Str(sep), Zval::Str(text), rest @ ..] = args else {
        return 0;
    };
    let limit = match rest {
        [] => i64::MAX,
        [Zval::Long(n)] => *n,
        _ => return 0,
    };
    if sep.is_empty() {
        return 0;
    }
    let general = || crate::builtins::string::explode_value(sep, text, limit);
    let result = if let [byte] = sep.as_bytes()
        && limit >= 2
        && (limit == 2 || text.len() <= 128)
    {
        match memchr::memchr(*byte, text) {
            None => Zval::arr(ZArray::from_exact_values(std::iter::once(Zval::Str(
                unsplit_piece(text),
            )))),
            Some(i)
                if (limit == 2 || memchr::memchr(*byte, &text[i + 1..]).is_none())
                    && !crate::mem::overflow_pending()
                    && crate::mem::has_string_result_headroom(text.len()) =>
            {
                let parts = [&text[..i], &text[i + 1..]];
                Zval::arr(ZArray::from_exact_values(
                    parts
                        .into_iter()
                        .map(|part| Zval::Str(ZStr::from_slice_fast(part))),
                ))
            }
            _ => general(),
        }
    } else {
        general()
    };
    if vm.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
        return 0;
    }
    out.write(result);
    1
}

/// Two in-bounds loads cover short strings. Overlap is harmless because
/// the singleton guard only needs to know whether any byte matches.
#[inline(always)]
fn contains_delimiter(bytes: &[u8], delimiter: u8) -> bool {
    let contains = |word: u64| {
        let x = word ^ u64::from_ne_bytes([delimiter; 8]);
        x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080 != 0
    };
    match bytes.len() {
        0..4 => bytes.contains(&delimiter),
        4..=8 => {
            let head = u32::from_ne_bytes(*bytes.first_chunk().unwrap());
            let tail = u32::from_ne_bytes(*bytes.last_chunk().unwrap());
            contains(u64::from(head) | (u64::from(tail) << 32))
        }
        9..=16 => {
            contains(u64::from_ne_bytes(*bytes.first_chunk().unwrap()))
                | contains(u64::from_ne_bytes(*bytes.last_chunk().unwrap()))
        }
        _ => find_byte(delimiter, bytes).is_some(),
    }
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
    // The emitter installs an exhausted cursor on success. Any delimiter
    // needs a real packed array so subsequent iterations remain observable.
    let bytes = s.as_bytes();
    if bytes.len() > 128 || contains_delimiter(bytes, delimiter) {
        return 0;
    }
    // The fused fetch crosses opcode boundaries. No PHP frame or charged
    // array is needed, but the skipped call can still hit a stack limit or
    // sandbox check. Poll once before splitting the two ownership paths.
    #[cfg(feature = "ext-parallel")]
    if vm.parallel_interrupt.is_some() {
        return 0;
    }
    if !super::can_fuse_opcodes(vm) || vm.sandbox.is_some() || !vm.jit_frame_context_available() {
        return 0;
    }
    // SAFETY: value and any non-null remainder are live emitter slots.
    if !crate::vm::execute::slot_is_safe_overwrite(unsafe { &*value })
        || (!remaining.is_null()
            && !crate::vm::execute::slot_is_safe_overwrite(unsafe { &*remaining }))
    {
        return 0;
    }
    let keep_value = std::ptr::eq(input, value) && !bytes.is_empty();
    // A consumed temporary needs only the two string owners. In particular
    // it never looks up the thread-local empty array.
    let piece = if remaining.is_null() {
        unsplit_piece(s)
    } else {
        let rest = Zval::Arr(ArrayHandle::empty_next_free_1());
        if std::ptr::eq(input, remaining) && !bytes.is_empty() {
            // SAFETY: input has had its last read. Transfer its owner to
            // the snapshot before publishing the distinct value destination.
            let Zval::Str(piece) = std::mem::replace(unsafe { &mut *remaining }, rest) else {
                unreachable!()
            };
            piece
        } else {
            let piece = unsplit_piece(s);
            // SAFETY: the non-null remainder passed the scalar guard above.
            overwrite_scalar_slot(unsafe { &mut *remaining }, rest);
            piece
        }
    };
    // SAFETY: input is no longer borrowed and the outputs are distinct.
    unsafe {
        if !keep_value {
            overwrite_scalar_slot(&mut *value, Zval::Str(piece.clone()));
        }
        // The emitter guards the iterator TMP as a non-owning scalar.
        snapshot.write(Zval::Str(piece));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    fn mask(bytes: &[u8]) -> [u64; 4] {
        let mut words = [0; 4];
        for &byte in bytes {
            words[usize::from(byte >> 6)] |= 1 << (byte & 63);
        }
        words
    }

    #[test]
    fn spans_match_scalar_scans_at_every_byte_and_chunk_boundary() {
        for members in [
            &[][..],
            &[0xff],
            &[0, 255],
            &[1, 2, 3],
            &[0, 9, 10, 13, 32, 63],
            &[0, 9, 63, 64, 65, 127],
            &[63, 128, 193],
            &[0, 63, 64, 127, 128, 191, 192, 255],
            b"abcdefghijklmnopqrstuvwxyz",
        ] {
            let words = mask(members);
            for accept in [false, true] {
                let fill = if accept {
                    members.first().copied().unwrap_or(0)
                } else {
                    42
                };
                let mut bytes = [fill; 67];
                for n in 0..bytes.len() {
                    bytes[n] = if accept {
                        42
                    } else {
                        members.first().copied().unwrap_or(42)
                    };
                    for slice in [&bytes[..n], &bytes[..=n], &bytes[..]] {
                        let expected = slice
                            .iter()
                            .take_while(|b| members.contains(b) == accept)
                            .count();
                        assert_eq!(mask_span(slice, &words, accept), expected);
                    }
                    bytes[n] = fill;
                }
            }
        }
        for byte in 0..=u8::MAX {
            let bytes = [byte; 17];
            let words = mask(&[byte]);
            assert_eq!(mask_span(&bytes, &words, true), 17);
            assert_eq!(mask_span(&[byte.wrapping_add(1), byte], &words, false), 1);
            assert_eq!(mask_span(&bytes, &[u64::MAX; 4], true), 17);
            assert_eq!(mask_span(&bytes, &[u64::MAX; 4], false), 0);
        }
    }

    #[test]
    fn ascii_masks_do_not_fold_high_bytes_into_low_words() {
        for members in [&[0, 1, 32, 63][..], &[0, 1, 32, 63, 64, 96, 127]] {
            let words = mask(members);
            for accept in [false, true] {
                for n in [4, 5, 7, 8, 15, 34, 35, 36, 63] {
                    let mut bytes = [if accept { 32 } else { 160 }; 68];
                    for byte in 0..=u8::MAX {
                        bytes[n] = byte;
                        let expected = if members.contains(&byte) == accept {
                            bytes.len()
                        } else {
                            n
                        };
                        assert_eq!(mask_span(&bytes, &words, accept), expected);
                        assert_eq!(mask_span(&bytes[..=n], &words, accept), expected.min(n + 1));
                    }
                }
            }
        }
    }

    #[test]
    fn span_bridge_clamps_offsets_and_preserves_output_on_miss() {
        let text = Zval::Str(ZStr::from_slice(b"!aaaab"));
        let words = mask(b"a");
        let mut out = Zval::Undef;
        for (start, len, expected) in [
            (-5, -1, 4),
            (2, i64::MAX, 3),
            (1, 2, 2),
            (1, i64::MIN, 0),
            (i64::MIN, 3, 0),
            (i64::MAX, 2, 0),
        ] {
            assert_eq!(
                unsafe {
                    jit_strspn_mask256(
                        &text,
                        &words,
                        &Zval::Long(start),
                        &Zval::Long(len),
                        1,
                        &mut out,
                    )
                },
                1
            );
            assert!(matches!(out, Zval::Long(n) if n == expected));
        }
        for (start, expected) in [
            (0, 0),
            (1, 4),
            (4, 1),
            (6, 0),
            (7, 0),
            (-5, 4),
            (i64::MIN, 0),
        ] {
            // SAFETY: the length is omitted and all other operands are live.
            let status = unsafe {
                jit_strspn_mask256(&text, &words, &Zval::Long(start), ptr::null(), 1, &mut out)
            };
            assert_eq!(status, 1);
            assert!(matches!(out, Zval::Long(n) if n == expected));
        }
        out = Zval::Long(99);
        assert_eq!(
            unsafe {
                jit_strspn_mask256(&text, &words, ptr::null(), &Zval::Bool(false), 0, &mut out)
            },
            0
        );
        assert!(matches!(out, Zval::Long(99)));
    }

    #[test]
    fn strpos_preserves_binary_offsets_and_leaves_invalid_calls_untouched() {
        let _request = crate::RequestGuard::begin();
        let hay = Zval::Str(ZStr::from_slice(b"a\0b\xffa\0b"));
        for (needle, offset, expected) in [
            (&b"\0"[..], None, Some(1)),
            (b"\0", Some(2), Some(5)),
            (b"\xff", Some(-4), Some(3)),
            (b"a", Some(-7), Some(0)),
            (b"a", Some(7), None),
            (b"", Some(7), Some(7)),
            (b"b", Some(-1), Some(6)),
            (b"a\0", Some(-3), Some(4)),
            (b"\0b\xff", Some(0), Some(1)),
            (b"\xffa\0b", Some(3), Some(3)),
            (b"\xffa\0b", Some(4), None),
            (b"b\xffa\0b", Some(1), Some(2)),
        ] {
            let needle = Zval::Str(ZStr::from_slice(needle));
            let offset = offset.map(Zval::Long);
            let mut out = Zval::Undef;
            assert_eq!(
                unsafe {
                    jit_strpos(
                        &hay,
                        &needle,
                        offset.as_ref().map_or(ptr::null(), ptr::from_ref),
                        &mut out,
                    )
                },
                1
            );
            match expected {
                Some(n) => assert!(matches!(out, Zval::Long(pos) if pos == n)),
                None => assert!(matches!(out, Zval::Bool(false))),
            }
        }
        for offset in [
            Zval::Long(-8),
            Zval::Long(8),
            Zval::Long(i64::MIN),
            Zval::Null,
        ] {
            let mut out = Zval::Long(91);
            assert_eq!(unsafe { jit_strpos(&hay, &hay, &offset, &mut out) }, 0);
            assert!(matches!(out, Zval::Long(91)));
        }
    }

    #[test]
    fn short_search_resumes_at_overlapping_and_final_candidates() {
        let search = |hay: &[u8], needle: &[u8]| match needle {
            [a, b] => find_short(hay, &[*a, *b]),
            [a, b, c] => find_short(hay, &[*a, *b, *c]),
            [a, b, c, d] => find_short(hay, &[*a, *b, *c, *d]),
            _ => unreachable!(),
        };
        for needle in [&b"ab"[..], b"aab", b"aaab", b"\0\0\xff"] {
            let mut hay = vec![needle[0]; 65];
            for len in 0..=hay.len() {
                assert_eq!(search(&hay[..len], needle), None);
            }
            hay.extend_from_slice(needle);
            for start in 0..=hay.len() {
                let expected = hay[start..].windows(needle.len()).position(|v| v == needle);
                assert_eq!(search(&hay[start..], needle), expected);
            }
        }
    }

    #[test]
    fn singleton_scan_covers_overlapping_words_and_binary_delimiters() {
        for delimiter in 0..=u8::MAX {
            for len in (0..=17).chain([31, 32, 63, 64, 127, 128]) {
                let mut bytes = [delimiter.wrapping_add(1); 128];
                assert!(!contains_delimiter(&bytes[..len], delimiter));
                for i in 0..len {
                    bytes[i] = delimiter;
                    assert!(contains_delimiter(&bytes[..len], delimiter));
                    bytes[i] = delimiter.wrapping_add(1);
                }
            }
        }
    }

    #[test]
    fn singleton_split_replays_pending_events_before_transferring_input() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let text = ZStr::from_slice(&[b'x'; 128]);
        let replay = |vm: &Vm<'_>| {
            let mut input = Zval::Str(text.clone());
            let mut value = Zval::Long(11);
            let mut snapshot = Zval::Long(12);
            let src = &raw mut input;
            // SAFETY: only the remainder aliases the live input.
            assert_eq!(
                unsafe { jit_explode_singleton(vm, 0, src, src, &mut value, &mut snapshot) },
                0
            );
            assert!(matches!(&input, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
            assert!(matches!(value, Zval::Long(11)));
            assert!(matches!(snapshot, Zval::Long(12)));
        };
        for flag in [crate::safepoint::OVERFLOW, crate::safepoint::DTORS] {
            vm.safepoint.set(flag);
            replay(&vm);
            vm.safepoint.set(0);
        }
        vm.delayed_oom = Some(crate::mem::DelayedOom {
            tried: 1,
            limit: 1,
            file: ZStr::empty(),
            line: 1,
        });
        replay(&vm);
        vm.delayed_oom = None;
        vm.sandbox = Some(Default::default());
        replay(&vm);
        vm.sandbox = None;
        vm.stack_limit = usize::MAX;
        replay(&vm);
        vm.stack_limit = 0;
        vm.timer.set_timeout(60);
        replay(&vm);
        vm.timer.set_timeout(0);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn singleton_temporary_keeps_independent_snapshot_and_value_owners() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let text = ZStr::from_slice(b"abcdefghijk");
        let input = Zval::Str(text.clone());
        let mut value = Zval::Str(ZStr::from_slice(b"old"));
        let mut snapshot = Zval::Undef;
        // SAFETY: the inputs and outputs are distinct, with a scalar snapshot.
        let result = unsafe {
            jit_explode_singleton(&vm, 0, &input, ptr::null_mut(), &mut value, &mut snapshot)
        };
        assert_eq!(result, 1);
        assert_eq!(text.rc_count(), 4);
        drop(input);
        drop(value);
        assert!(matches!(&snapshot, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
        drop(snapshot);
        assert_eq!(text.rc_count(), 1);
    }

    #[test]
    fn singleton_and_packed_splits_agree_on_binary_fields_and_limits() {
        use std::mem::MaybeUninit;
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let builtin = crate::func::FastBuiltin::Explode as usize;
        let sep = Zval::Str(ZStr::one_byte(0));
        for bytes in [
            &b""[..],
            b"\xffabc",
            b"\0",
            b"a\0\xff",
            b"\0b\0",
            b"abcdef\0",
            b"abcdefg",
            b"abcdefg\0",
            b"abcdefgh",
            b"\xff\0\0a\0b\0c\0d\0e\0f\0g\0",
        ] {
            let input = Zval::Str(ZStr::from_slice(bytes));
            let mut remaining = Zval::Long(11);
            let mut value = Zval::Long(12);
            let mut snapshot = Zval::Long(13);
            let status = unsafe {
                jit_explode_singleton(&vm, 0, &input, &mut remaining, &mut value, &mut snapshot)
            };
            if bytes.contains(&0) {
                assert_eq!(status, 0);
                assert!(matches!(remaining, Zval::Long(11)));
                assert!(matches!(value, Zval::Long(12)));
                assert!(matches!(snapshot, Zval::Long(13)));
            } else {
                assert_eq!(status, 1);
                assert!(
                    matches!(remaining, Zval::Arr(ref a) if a.is_empty() && a.next_index() == 1)
                );
                for slot in [value, snapshot] {
                    assert!(matches!(slot, Zval::Str(s) if s.as_bytes() == bytes));
                }
            }
            for limit in [usize::MAX, 2] {
                let mut out = MaybeUninit::uninit();
                let status = if limit == 2 {
                    jit_builtin_three(&vm, builtin, &mut out, &sep, &input, &Zval::Long(2))
                } else {
                    jit_builtin_two(&vm, builtin, &mut out, &sep, &input)
                };
                assert_eq!(status, 1);
                let Zval::Arr(parts) = (unsafe { out.assume_init() }) else {
                    panic!("expected a packed result");
                };
                let expected: Vec<_> = bytes.splitn(limit, |&b| b == 0).collect();
                assert_eq!(parts.len(), expected.len());
                for (i, field) in expected.iter().enumerate() {
                    assert_eq!(
                        parts.query_int(
                            i as i64,
                            |v| matches!(v, Zval::Str(s) if s.as_bytes() == *field)
                        ),
                        Some(true)
                    );
                }
            }
        }
    }

    #[test]
    fn singleton_split_preserves_aliases_snapshot_and_next_index() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        for alias_value in [false, true] {
            let text = ZStr::from_slice(b"field");
            let mut input = Zval::Str(text.clone());
            let mut value = Zval::Str(ZStr::from_slice(b"old"));
            let mut snapshot = Zval::Long(0);
            let src = ptr::from_mut(&mut input);
            let (remaining, dst) = if alias_value {
                (ptr::null_mut(), src)
            } else {
                (src, &raw mut value)
            };
            assert_eq!(
                unsafe { jit_explode_singleton(&vm, b',', src, remaining, dst, &mut snapshot) },
                1
            );
            assert_eq!(text.rc_count(), 3);
            assert!(matches!(unsafe { &*dst }, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
            if !alias_value {
                let Zval::Arr(a) = &mut input else {
                    panic!("missing remaining array")
                };
                assert!(a.is_empty());
                ArrayHandle::make_mut(a).push(Zval::Null).unwrap();
                assert!(a.contains_int(1));
            }
            unsafe { *dst = Zval::Null };
            assert!(matches!(&snapshot, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
            drop(snapshot);
            assert_eq!(text.rc_count(), 1);
        }
    }

    #[test]
    fn singleton_split_checks_every_guard_before_writing() {
        let _request = crate::RequestGuard::begin();
        let vm = Vm::new();
        let mut remaining = Zval::Long(8);
        let mut value = Zval::Bool(true);
        let mut snapshot = Zval::Undef;
        for input in [
            Zval::Null,
            Zval::Str(ZStr::from_slice(b"a,b")),
            Zval::Str(ZStr::from_slice(&[b'x'; 129])),
        ] {
            assert_eq!(
                unsafe {
                    jit_explode_singleton(
                        &vm,
                        b',',
                        &input,
                        &mut remaining,
                        &mut value,
                        &mut snapshot,
                    )
                },
                0
            );
            assert!(matches!(remaining, Zval::Long(8)));
            assert!(matches!(value, Zval::Bool(true)));
            assert!(snapshot.is_undef());
        }
        let empty = Zval::Str(ZStr::empty());
        value = Zval::arr(ZArray::new());
        assert_eq!(
            unsafe {
                jit_explode_singleton(&vm, b',', &empty, &mut remaining, &mut value, &mut snapshot)
            },
            0
        );
        assert!(matches!(remaining, Zval::Long(8)));
        value = Zval::Undef;
        assert_eq!(
            unsafe {
                jit_explode_singleton(
                    &vm,
                    b',',
                    &empty,
                    ptr::null_mut(),
                    &mut value,
                    &mut snapshot,
                )
            },
            1
        );
        for slot in [value, snapshot] {
            assert!(matches!(slot, Zval::Str(s) if ZStr::ptr_eq(&s, &ZStr::interned_empty())));
        }
    }
}
