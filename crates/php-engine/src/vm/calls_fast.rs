//! Fast-path and fused direct call dispatch (`try_direct_fused_*`,
//! `eval_fast_fused_builtin`, `prepared_builtin_result`).

#![forbid(unsafe_code)]

#[cfg(not(target_os = "wasi"))]
mod filter;
pub(crate) mod split;

use std::rc::Rc;

use super::calls::{MAX_FRAMES, accepts_plain_object, accepts_plain_value_cached};
use super::{Call, Frame, Vm, fflags};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::string::{explode_value, substr_value};
use crate::class::ClassEntry;
use crate::func::{FastBuiltin, FuncBody, FuncRef, ReferencePlan, acc};
use crate::object::ZObj;
use crate::opcode::{METHOD_NAME_LOWERCASE, Op, OpArray, Opcode, Operand};
use crate::zval::{ZStr, Zval};

impl super::execute::DispatchCursor<'_> {
    /// Only commit the call and its sends once the handler succeeds.
    /// A miss resumes at INIT with all operands and the timer intact.
    #[inline(always)]
    pub(super) fn try_adjacent_call(
        &mut self,
        span: u32,
        run: impl FnOnce(usize, &[Op]) -> bool,
    ) -> bool {
        if !self.can_fuse || span == 0 || self.timeout_countdown <= span {
            return false;
        }
        let end = self.ip + span as usize;
        if !run(self.ip, &self.ops[self.ip..=end]) {
            return false;
        }
        self.timeout_countdown -= span;
        self.ip = end;
        self.op = &self.ops[end];
        true
    }
}

/// NEW can see adjacent sends directly or the arguments already evaluated
/// by a pending call. Only the latter owns the argument values.
pub(super) enum ConstructorArgs<'a> {
    Sends(&'a [Op]),
    Prepared(&'a [Zval]),
}

#[inline(always)]
fn send_value<'a>(send: &Op, slots: &'a [Zval], literals: &'a [Zval]) -> Option<&'a Zval> {
    match send.op1 {
        Operand::Cv(i) => Some(&slots[i as usize]),
        Operand::Const(i) => Some(&literals[i as usize]),
        _ => None,
    }
}

/// Adjacent and prepared queries borrow the same exact argument shapes.
/// Reject references and holes while collecting addresses, before calling
/// an evaluator. Short calls need no general-purpose argument buffer.
#[inline(always)]
fn with_query_args<'a, T: 'a>(
    inputs: &'a [T],
    read: impl Fn(&'a T) -> Option<&'a Zval>,
    eval: impl FnOnce(&[&Zval]) -> Option<Zval>,
) -> Option<Zval> {
    let plain = |input| match read(input)? {
        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => None,
        value => Some(value),
    };
    let args: &[&Zval] = match inputs {
        [] => &[],
        [a] => &[plain(a)?],
        [a, b] => &[plain(a)?, plain(b)?],
        [a, b, c] => &[plain(a)?, plain(b)?, plain(c)?],
        [a, b, c, d] => &[plain(a)?, plain(b)?, plain(c)?, plain(d)?],
        [a, b, c, d, e] => &[plain(a)?, plain(b)?, plain(c)?, plain(d)?, plain(e)?],
        _ => return None,
    };
    eval(args)
}

/// The adjacent-send pass proved that these are positional CVs or
/// literals. The request-local call cache, including a previously resolved
/// namespace fallback, remains the sole authority for the callee.
#[inline]
pub(super) fn resolved_query(
    func: &FuncRef,
    sends: &[Op],
    slots: &[Zval],
    literals: &[Zval],
) -> Option<Zval> {
    let builtin = func.fast_builtin()?;
    if func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
        || !func.accepts_positional_values(sends.len())
    {
        return None;
    }
    with_query_args(
        sends,
        |send| send_value(send, slots, literals),
        |args| pure_query(builtin, args),
    )
}

/// The registered string handlers take a contiguous slice. Stage only
/// scalar inputs here so a rejected query cannot release an object or
/// change GC roots before the ordinary SENDs run.
#[inline(never)]
pub(crate) fn borrowed_string_query<'a>(
    func: &FuncRef,
    inputs: impl ExactSizeIterator<Item = &'a Zval>,
) -> Option<Zval> {
    debug_assert_ne!(func.flags & acc::FAST_STRING_QUERY, 0);
    let mut values = [const { Zval::Undef }; 4];
    let args = values.get_mut(..inputs.len())?;
    for (slot, value) in args.iter_mut().zip(inputs) {
        *slot = match value {
            Zval::Str(s) => Zval::Str(s.clone()),
            Zval::Long(n) => Zval::Long(*n),
            Zval::Null => Zval::Null,
            _ => return None,
        };
    }
    crate::builtins::string::fast_string_query(func.name.as_bytes(), args)
}

/// Pure queries return scalars and never consume a borrowed argument.
#[inline(always)]
fn pure_query(builtin: FastBuiltin, args: &[&Zval]) -> Option<Zval> {
    match (builtin, args) {
        (FastBuiltin::Strlen, [Zval::Str(s)]) => Some(Zval::Long(s.len() as i64)),
        (FastBuiltin::Count | FastBuiltin::Sizeof, [Zval::Arr(a)]) => {
            Some(Zval::Long(a.len() as i64))
        }
        (FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists, [key, subject]) => {
            if !matches!(key, Zval::Long(_) | Zval::Str(_)) {
                return None;
            }
            super::execute::array_key_exists_fast(subject, key).map(Zval::Bool)
        }
        (
            FastBuiltin::InArray | FastBuiltin::ArraySearch,
            [needle, Zval::Arr(a), Zval::Bool(true)],
        ) => strict_search(builtin, needle, a),
        (FastBuiltin::Strpos | FastBuiltin::Strrpos, [Zval::Str(h), Zval::Str(n), rest @ ..]) => {
            let offset = match rest {
                [] => 0,
                [Zval::Long(offset)] => *offset,
                _ => return None,
            };
            string_position(h, n, offset, builtin == FastBuiltin::Strrpos)
        }
        (FastBuiltin::StrContains, [Zval::Str(h), Zval::Str(n)]) => {
            let nb = n.as_bytes();
            let found = match nb {
                [] => true,
                [b0] => memchr::memchr(*b0, h.as_bytes()).is_some(),
                _ => memchr::memmem::find(h.as_bytes(), nb).is_some(),
            };
            Some(Zval::Bool(found))
        }
        (FastBuiltin::StrStartsWith, [Zval::Str(h), Zval::Str(n)]) => {
            Some(Zval::Bool(h.as_bytes().starts_with(n.as_bytes())))
        }
        (FastBuiltin::StrEndsWith, [Zval::Str(h), Zval::Str(n)]) => {
            Some(Zval::Bool(h.as_bytes().ends_with(n.as_bytes())))
        }
        (_, [value]) => builtin
            .typecheck_mask()
            .map(|mask| Zval::Bool(super::typecheck::plain_type_mask(value) & mask != 0)),
        _ => None,
    }
}

/// Search only the allowed byte range. A negative reverse offset limits
/// the start of the match, so the needle may extend beyond that position.
/// Invalid offsets still need the framed argument diagnostic.
#[inline]
fn string_position(haystack: &[u8], needle: &[u8], offset: i64, reverse: bool) -> Option<Zval> {
    let distance = usize::try_from(offset.unsigned_abs()).ok()?;
    let len = haystack.len();
    if distance > len {
        return None;
    }
    let (start, end) = if offset >= 0 {
        (distance, len)
    } else if reverse {
        (0, len - distance.saturating_sub(needle.len()))
    } else {
        (len - distance, len)
    };
    let bytes = &haystack[start..end];
    let found = match (reverse, needle) {
        (false, []) => Some(0),
        (true, []) => Some(bytes.len()),
        (false, [byte]) => memchr::memchr(*byte, bytes),
        (true, [byte]) => memchr::memrchr(*byte, bytes),
        (false, _) => memchr::memmem::find(bytes, needle),
        (true, _) => memchr::memmem::rfind(bytes, needle),
    };
    Some(found.map_or(Zval::Bool(false), |i| Zval::Long((start + i) as i64)))
}

/// Keep the reference borrow and its cleanup out of the per-bucket
/// comparison. Only a matching array_search entry needs an owned key.
fn strict_search(builtin: FastBuiltin, needle: &Zval, array: &ZArray) -> Option<Zval> {
    #[cold]
    #[inline(never)]
    fn matches_reference(r: &crate::zval::ZRef, matches: &impl Fn(&Zval) -> bool) -> bool {
        matches(&r.borrow())
    }

    // Keep key conversion and the owned result off the membership path.
    #[inline(never)]
    fn find_key(array: &ZArray, found: impl Fn(&Zval) -> bool) -> Zval {
        array
            .try_for_each_entry(|key, value| {
                if found(value) {
                    Err(key.to_zval())
                } else {
                    Ok(())
                }
            })
            .err()
            .unwrap_or(Zval::Bool(false))
    }

    // Keep each membership loop independent of the other needle types and
    // the owned key result. In particular, a string miss needs only a bool.
    #[inline(never)]
    fn contains(array: &ZArray, found: impl Fn(&Zval) -> bool) -> bool {
        array
            .try_for_each_entry(|_, value| if found(value) { Err(()) } else { Ok(()) })
            .is_err()
    }

    #[inline]
    fn scan(array: &ZArray, builtin: FastBuiltin, matches: impl Fn(&Zval) -> bool) -> Zval {
        let found = |value: &Zval| match value {
            Zval::Ref(r) => matches_reference(r, &matches),
            value => matches(value),
        };
        if builtin == FastBuiltin::ArraySearch {
            return find_key(array, found);
        }
        Zval::Bool(contains(array, found))
    }

    match needle {
        Zval::Str(text) => {
            // Compare short strings with overlapping fixed-width loads.
            // For longer strings check both ends before comparing the middle.
            #[inline(never)]
            fn equal_bytes(a: &[u8], b: &[u8]) -> bool {
                match b.len() {
                    0 => true,
                    1 => a[0] == b[0],
                    2..=3 => (a[..2] == b[..2]) & (a.last() == b.last()),
                    4..=8 => (a[..4] == b[..4]) & (a.last_chunk::<4>() == b.last_chunk::<4>()),
                    len => {
                        let ends =
                            (a[..8] == b[..8]) & (a.last_chunk::<8>() == b.last_chunk::<8>());
                        ends && (len <= 16 || a[8..len - 8] == b[8..len - 8])
                    }
                }
            }
            // The array iterator borrows the packed slots once. Reject
            // unequal cached hashes without hashing unindexed values or
            // fetching their byte buffers. A hash hit still compares bytes.
            let bytes = text.as_bytes();
            let hash = text.cached_array_hash();
            let equal = move |s: &ZStr| {
                if s.len() != bytes.len() {
                    return false;
                }
                if ZStr::ptr_eq(s, text) {
                    return true;
                }
                if hash != 0 {
                    let candidate = s.cached_array_hash();
                    if candidate != 0 && candidate != hash {
                        return false;
                    }
                }
                equal_bytes(s.as_bytes(), bytes)
            };
            Some(scan(
                array,
                builtin,
                move |v| matches!(v, Zval::Str(s) if equal(s)),
            ))
        }
        Zval::Long(n) => {
            let n = *n;
            Some(scan(
                array,
                builtin,
                move |v| matches!(v, Zval::Long(i) if *i == n),
            ))
        }
        Zval::Null | Zval::Bool(_) | Zval::Double(_) | Zval::Obj(_) => {
            Some(scan(array, builtin, |value| match (needle, value) {
                (Zval::Null, Zval::Null) => true,
                (Zval::Bool(x), Zval::Bool(y)) => x == y,
                (Zval::Double(x), Zval::Double(y)) => x == y,
                (Zval::Obj(x), Zval::Obj(y)) => ZObj::ptr_eq(x, y),
                _ => false,
            }))
        }
        _ => None,
    }
}

/// Dense lists have implicit integer keys. For sparse and mixed arrays,
/// project live keys into the reserved result without growing it per entry.
fn array_keys(array: &ZArray) -> Zval {
    let len = array.len();
    if array.is_packed() && array.used() == len {
        return Zval::arr(ZArray::from_exact_values(
            (0..len).map(|i| Zval::Long(i as i64)),
        ));
    }
    let mut out = ZArray::with_capacity(len);
    array.for_each_entry(|key, _| {
        assert!(out.push_reserved(|| key.to_zval()));
    });
    Zval::arr(out)
}

/// Short masks are common and need no table or range parser. Leave ranges
/// and malformed masks to the framed handler for diagnostics.
#[inline(never)]
fn trim_string(builtin: FastBuiltin, s: &ZStr, rest: &[&Zval]) -> Option<Zval> {
    let mask = match rest {
        [] => None,
        [Zval::Str(chars)] if !chars.contains(&b'.') => Some(chars.as_bytes()),
        _ => return None,
    };
    let trim = |&byte: &u8| match mask {
        None => matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0),
        Some([a]) => byte == *a,
        Some([a, b]) => byte == *a || byte == *b,
        Some(bytes) => bytes.contains(&byte),
    };
    let mut bytes = s.as_bytes();
    if builtin != FastBuiltin::Rtrim {
        while bytes.first().is_some_and(trim) {
            bytes = &bytes[1..];
        }
    }
    if builtin != FastBuiltin::Ltrim {
        while bytes.last().is_some_and(trim) {
            bytes = &bytes[..bytes.len() - 1];
        }
    }
    Some(Zval::Str(if bytes.len() == s.len() {
        s.clone()
    } else {
        ZStr::from_slice(bytes)
    }))
}

/// Only exact, side-effect-free unary operations may borrow a bucket.
/// The bound includes the encoder's initial reservation before truncation.
pub(crate) fn unary_scalar_bound(builtin: FastBuiltin, len: usize) -> Option<usize> {
    match builtin {
        FastBuiltin::Rawurlencode | FastBuiltin::Urlencode => Some(len.saturating_mul(3)),
        FastBuiltin::Rawurldecode
        | FastBuiltin::Urldecode
        | FastBuiltin::Strtolower
        | FastBuiltin::Strtoupper
        | FastBuiltin::Trim
        | FastBuiltin::Ltrim
        | FastBuiltin::Rtrim => Some(len),
        FastBuiltin::Strlen => Some(0),
        _ => builtin.typecheck_mask().map(|_| 0),
    }
}

/// Flat captures and offset pairs can be released without entering PHP.
/// Stop at the first non-scalar child of a pair, including references.
pub(crate) fn can_replace_matches(value: &Zval) -> bool {
    use super::execute::{can_release_slot, slot_is_safe_overwrite};

    let Zval::Arr(array) = value else {
        return can_release_slot(value);
    };
    ArrayHandle::strong_count(array) > 1
        || array
            .try_for_each_entry(|_, entry| match entry {
                Zval::Arr(pair) => pair.try_for_each_entry(|_, item| {
                    slot_is_safe_overwrite(item).then_some(()).ok_or(())
                }),
                _ => slot_is_safe_overwrite(entry).then_some(()).ok_or(()),
            })
            .is_ok()
}

/// A validated user call whose adjacent SENDs can fill the callee's
/// parameter slots directly. No pending Call owns these operands.
struct FusedCallee {
    func: FuncRef,
    oa: super::OpArrayRef,
    scope: Option<Rc<ClassEntry>>,
    called_scope: Option<Rc<ClassEntry>>,
    this: Option<ZObj>,
    closure: Option<ZObj>,
}

/// `adjacent_call_end` has proved the send kinds, positions and absence
/// of argument expressions. Only the resolved signature and live locals
/// can still require ordinary SEND processing.
#[inline(always)]
pub(super) fn plain_arguments(frame: &Frame, func: &FuncRef, sends: &[Op]) -> bool {
    func.accepts_positional_values(sends.len()) && plain_operands(frame, sends)
}

#[inline(always)]
fn plain_operands(frame: &Frame, sends: &[Op]) -> bool {
    for send in sends {
        match send.op1 {
            Operand::Cv(i) if !matches!(frame.slots[i as usize], Zval::Undef | Zval::Ref(_)) => {}
            Operand::Const(_) => {}
            _ => return false,
        }
    }
    true
}

/// Whether the call has one surplus positional scalar that belongs in the
/// frame tail rather than a CV/local slot.
#[inline(always)]
pub(crate) fn has_extra_scalar(frame: &Frame, sends: &[Op]) -> bool {
    match sends.last().map(|s| s.op1) {
        Some(Operand::Const(i)) => matches!(
            &frame.oa.as_ref().unwrap().literals[i as usize],
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ),
        Some(Operand::Cv(i)) => matches!(
            &frame.slots[i as usize],
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ),
        _ => false,
    }
}

/// The caller has checked that the signature accepts positional values.
/// Returns whether the final send is the one scalar kept in the frame tail.
#[inline(always)]
fn fused_operands(
    frame: &Frame,
    num_params: usize,
    sends: &[Op],
    num_slots: usize,
) -> Option<bool> {
    let nargs = sends.len();
    if nargs <= num_params {
        (nargs <= num_slots && plain_operands(frame, sends)).then_some(false)
    } else if nargs == num_params + 1 {
        if !has_extra_scalar(frame, sends) {
            return None;
        }
        let prefix = &sends[..num_params];
        (num_params <= num_slots && plain_operands(frame, prefix)).then_some(true)
    } else {
        None
    }
}

#[inline(always)]
pub(super) fn positional_slots(
    caller: &Frame,
    sends: &[Op],
    count: usize,
) -> crate::value_buffer::ValueBuffer {
    let mut slots = crate::value_buffer::ValueBuffer::undef(count);
    if sends.is_empty() {
        return slots;
    }
    fill_positional_slots(
        &mut slots,
        &caller.oa.as_ref().unwrap().literals,
        sends,
        |_, cv| caller.slots[cv].clone(),
    );
    slots
}

impl Frame {
    #[inline]
    fn method_receiver(&self, operand: Operand) -> Option<&ZObj> {
        match operand {
            Operand::Unused => self.this.as_ref(),
            Operand::Cv(i) | Operand::Tmp(i) => match &self.slots[i as usize] {
                Zval::Obj(o) => Some(o),
                _ => None,
            },
            _ => None,
        }
    }

    /// Check the complete SEND sequence before publishing any aliases.
    /// A later diagnostic must still see the original caller on fallback.
    pub(super) fn can_bind_sends(&self, sends: &[Op], mask: u8) -> bool {
        let mut bind = false;
        for (i, send) in sends.iter().enumerate() {
            let by_ref = mask & (1 << i) != 0;
            match send.op1 {
                Operand::Const(_) if !by_ref => {}
                Operand::Cv(cv) => match &self.slots[cv as usize] {
                    Zval::Ref(r) if send.code == Opcode::SendVarEx && send.ext == i as u32 + 1 => {
                        if !by_ref && r.borrow().is_undef() {
                            return false;
                        }
                    }
                    Zval::Ref(_) | Zval::Indirect(_) => return false,
                    _ if by_ref && send.code == Opcode::SendVarEx && send.ext == i as u32 + 1 => {
                        bind = true;
                    }
                    Zval::Undef => return false,
                    _ if !by_ref => {}
                    _ => return false,
                },
                _ => return false,
            }
        }

        !bind || crate::mem::has_reference_headroom()
    }

    /// Bind in source order. A later value read of the same CV must take
    /// a snapshot even if an earlier SEND just made it a reference.
    pub(super) fn bind_sends(&mut self, sends: &[Op], mask: u8, slots: &mut [Zval]) {
        fill_positional_slots(
            slots,
            &self.oa.as_ref().unwrap().literals,
            sends,
            |arg, cv| {
                let slot = &mut self.slots[cv];
                if mask & (1 << arg) != 0 {
                    Zval::Ref(super::make_ref(slot))
                } else {
                    slot.deref()
                }
            },
        );
    }
}

/// A frame is fresh and each destination is visited exactly once. Discard
/// only the initial Undef, never a previously installed PHP value.
#[inline(always)]
fn fill_positional_slots(
    slots: &mut [Zval],
    literals: &[Zval],
    sends: &[Op],
    mut read_cv: impl FnMut(usize, usize) -> Zval,
) {
    for (arg, (dst, send)) in slots[..sends.len()].iter_mut().zip(sends).enumerate() {
        let value = match send.op1 {
            Operand::Cv(i) => read_cv(arg, i as usize),
            Operand::Const(i) => literals[i as usize].clone(),
            _ => unreachable!(),
        };
        debug_assert!(dst.is_undef());
        std::mem::forget(std::mem::replace(dst, value));
    }
}

#[inline]
pub(crate) fn fast_substr_compare(
    main: &[u8],
    str2: &[u8],
    offset: i64,
    length: Option<i64>,
    case_insensitive: bool,
) -> Option<Zval> {
    let main_len = main.len();
    let start = if offset < 0 {
        main_len.saturating_add_signed(offset as isize)
    } else {
        let s = offset as usize;
        if s > main_len {
            return None; // ValueError in PHP 8
        }
        s
    };
    let rem = main_len - start;
    let cmp_len = match length {
        None => rem.max(str2.len()),
        Some(l) if l < 0 => return None, // ValueError in PHP 8
        Some(l) => l as usize,
    };
    let a = &main[start..start + rem.min(cmp_len)];
    let b = &str2[..str2.len().min(cmp_len)];
    let v = if case_insensitive {
        let mut diff = 0i64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = (x.to_ascii_lowercase() as i64) - (y.to_ascii_lowercase() as i64);
            if d != 0 {
                diff = d;
                break;
            }
        }
        if diff == 0 {
            match a.len().cmp(&b.len()) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        } else {
            diff
        }
    } else {
        let mut diff = 0i64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            if x != y {
                diff = (x as i64) - (y as i64);
                break;
            }
        }
        if diff == 0 {
            match a.len().cmp(&b.len()) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        } else {
            diff
        }
    };
    Some(Zval::Long(v))
}

impl Vm<'_> {
    #[inline]
    fn finish_direct_result(&mut self, fi: usize, end: usize, call: &Op, value: Zval) {
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0
            && matches!(
                value,
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
            )
            && let Operand::Tmp(temp) = call.result
            && let Some(next) = self.frames[fi]
                .oa
                .as_ref()
                .and_then(|oa| oa.ops.get(end + 1))
            && next.code == Opcode::Assign
            && next.op2 == Operand::Tmp(temp)
            && next.result.is_unused()
            && let Operand::Cv(destination) = next.op1
            && !matches!(self.frames[fi].slots[destination as usize], Zval::Ref(_))
        {
            self.frames[fi].slots[temp as usize] = Zval::Undef;
            self.frames[fi].slots[destination as usize] = value;
            self.frames[fi].ip = (end + 2) as u32;
            return;
        }
        self.frames[fi].ip = end as u32 + 1;
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 {
            self.set(fi, call.result, value);
        }
    }

    #[inline(always)]
    pub(super) fn direct_call_context(&self) -> bool {
        !self.exc_handler_call && !self.error_handler_call && self.frames.len() < MAX_FRAMES
    }

    #[inline(always)]
    fn direct_call_ready(&self) -> bool {
        self.delayed_oom.is_none() && self.exception.is_none() && self.safepoint.get() == 0
    }

    #[inline(always)]
    pub(super) fn direct_call_events_clear(&self) -> bool {
        self.direct_call_ready() && !crate::builtins::pcntl::interrupt_requested()
    }

    #[inline(always)]
    pub(crate) fn can_enter_direct_call(&self) -> bool {
        self.direct_call_context() && self.direct_call_events_clear()
    }

    /// Omitting a frame already checks for pending interrupts as part of
    /// rejecting asynchronous delivery. Check the native stack only once.
    #[inline]
    pub(super) fn can_omit_direct_call(&self) -> bool {
        self.direct_call_context()
            && self.direct_call_ready()
            && !self.exiting
            && !self.bailout
            && !self.abandoning
            && self.can_omit_prefix_frame()
    }

    /// Observers, timeouts and stack-limit diagnostics need a real entry.
    pub(crate) fn can_omit_prefix_frame(&self) -> bool {
        #[cfg(feature = "ext-parallel")]
        if self.parallel_interrupt.is_some() {
            return false;
        }
        self.sandbox.is_none()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && !self.timer.armed()
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
    }

    /// The caller has checked target flags, ownership and direct-call guards.
    fn can_omit_literal_result(&self, fi: usize, func: &FuncRef, result: Operand) -> bool {
        func.scope.is_none()
            && func.params.is_empty()
            && func.flags & (acc::CTOR | acc::FAKE_CLOSURE | acc::RETURN_REFERENCE) == 0
            && func.hook.is_none()
            && self.frames.len() < self.frames.capacity()
            && self.can_omit_prefix_frame()
            && match result {
                Operand::Unused => true,
                Operand::Cv(i) | Operand::Tmp(i) => {
                    super::execute::slot_is_safe_overwrite(&self.frames[fi].slots[i as usize])
                }
                _ => false,
            }
    }

    /// Preserve the frame and heap limits even on an omitted call.
    #[inline]
    fn check_leaf_frame(&self, fi: usize, func: &FuncRef, result: Operand) -> Option<()> {
        let frame = &self.frames[fi];
        if func.returns_ref()
            || func.hook.is_some()
            || self.frames.len() == self.frames.capacity()
            || !self.can_omit_prefix_frame()
        {
            return None;
        }
        match result {
            Operand::Unused => {}
            Operand::Tmp(i) if super::execute::slot_is_safe_overwrite(&frame.slots[i as usize]) => {
            }
            _ => return None,
        }
        // Even an untaken OR tail can reserve enough locals to require
        // the request heap. Never elide an allocation or its limit check.
        // The leaf only reads plain values and cannot reenter the VM.
        // It never uses the slots, so checking the contiguous tail suffices.
        let count = func.op_array()?.num_slots as usize;
        (count == 0 || crate::kernel::stack::frame_slots_available(count)).then_some(())
    }

    #[inline(always)]
    fn unary_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        code: Opcode,
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let value = super::ops::plain_numeric_result(code, value, value)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn conditional_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        plan: crate::opcode::LeafPlan,
        literals: &[Zval],
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ConditionalNumeric {
            compare,
            compare_literal,
            then_code,
            then_literal,
            else_code,
            else_literal,
        } = plan
        else {
            return None;
        };
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let Zval::Long(input) = value else {
            return None;
        };
        let Zval::Long(bound) = literals.get(compare_literal as usize)? else {
            return None;
        };
        let take_then = match compare {
            Opcode::IsSmaller => input < bound,
            Opcode::IsSmallerOrEqual => input <= bound,
            _ => return None,
        };
        let (code, literal) = if take_then {
            (then_code, then_literal)
        } else {
            (else_code, else_literal)
        };
        let rhs = literals.get(literal as usize)?;
        let value = super::ops::plain_numeric_result(code, value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn composed_unary_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        outer_oa: &crate::opcode::OpArrayRef,
        plan: crate::opcode::LeafPlan,
        value: &Zval,
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ComposedUnaryNumeric {
            call_ip,
            code,
            literal,
        } = plan
        else {
            return None;
        };
        let param = func.params.first()?;
        if func.params.len() != 1
            || param.by_ref
            || param.default.is_some()
            || param.variadic
            || !matches!(value, Zval::Long(_))
            || param
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let inner = outer_oa.cached_function(call_ip as usize)?;
        if inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return None;
        }
        let FuncBody::User(inner_oa) = &inner.body else {
            return None;
        };
        if !inner_oa.auto_globals.is_empty() || inner.is_variadic() {
            return None;
        }
        let crate::opcode::LeafPlan::UnaryNumeric { code: inner_code } = inner_oa.leaf_plan()
        else {
            return None;
        };
        let value =
            self.unary_numeric_leaf_value(fi, &inner, inner_code, value, Operand::Unused)?;
        let rhs = outer_oa.literals.get(literal as usize)?;
        let value = super::ops::plain_numeric_result(code, &value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    #[inline(always)]
    fn composed_chain_numeric_leaf_value(
        &self,
        fi: usize,
        func: &FuncRef,
        outer_oa: &crate::opcode::OpArrayRef,
        plan: crate::opcode::LeafPlan,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        let crate::opcode::LeafPlan::ComposedChainNumeric {
            call_ip,
            inner_literal,
            code,
            literal,
        } = plan
        else {
            return None;
        };
        if sends.len() != 2
            || func.params.len() != 2
            || func.params.iter().any(|param| {
                param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
            })
        {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let frame = &self.frames[fi];
        let value = |send: &Op| -> Option<&Zval> {
            match send.op1 {
                Operand::Cv(i) => Some(&frame.slots[i as usize]),
                Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                _ => None,
            }
        };
        let left = value(&sends[0])?;
        let right = value(&sends[1])?;
        if !matches!(left, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
            || !matches!(right, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_))
        {
            return None;
        }
        let inner = outer_oa.cached_function(call_ip as usize)?;
        if inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return None;
        }
        let FuncBody::User(inner_oa) = &inner.body else {
            return None;
        };
        if !inner_oa.auto_globals.is_empty() || inner.is_variadic() {
            return None;
        }
        let crate::opcode::LeafPlan::LocalChainNumeric { first, second } = inner_oa.leaf_plan()
        else {
            return None;
        };
        if inner.params.len() != 3
            || inner.params.iter().any(|param| {
                param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
            })
        {
            return None;
        }
        self.check_leaf_frame(fi, &inner, Operand::Unused)?;
        let third = outer_oa.literals.get(inner_literal as usize)?;
        if !matches!(third, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
            return None;
        }
        let mut value = super::ops::plain_numeric_result(first, left, right)?;
        value = super::ops::plain_numeric_result(second, &value, third)?;
        if inner
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        let rhs = outer_oa.literals.get(literal as usize)?;
        let value = super::ops::plain_numeric_result(code, &value, rhs)?;
        if func
            .ret_type
            .as_ref()
            .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.binary_numeric_returns);
        Some(value)
    }

    /// Validate the wrapper and the live namespace resolution before borrowing
    /// any input. The transform's INIT immediately follows its single RECV.
    fn check_string_transform(
        &self,
        fi: usize,
        func: &FuncRef,
        result: Operand,
        builtin: FastBuiltin,
        input: crate::zval::Ty,
    ) -> Option<()> {
        if !Self::accepts_transform_input(func, input) {
            return None;
        }
        self.check_leaf_frame(fi, func, result)?;
        let inner = func.op_array()?.cached_function(1)?;
        (inner.fast_builtin() == Some(builtin)
            && inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
            && self.bundled_function_semantics(&inner)
            && inner.accepts_positional_values(1))
        .then_some(())
    }

    fn transform_string(&self, builtin: FastBuiltin, value: &Zval) -> Option<Zval> {
        let Zval::Str(s) = value else { return None };
        if !crate::mem::has_string_result_headroom(unary_scalar_bound(builtin, s.len())?) {
            return None;
        }
        let value = self.eval_fast_fused_builtin(builtin, &[value])?;
        self.guard_builtin_oom(value)
    }

    /// A missing key, reference or non-string must execute the original
    /// read and SEND so diagnostics and conversions retain their frames.
    pub(super) fn string_transform_leaf(
        &self,
        fi: usize,
        func: &FuncRef,
        result: Operand,
        key: Option<u32>,
        builtin: FastBuiltin,
        value: &Zval,
    ) -> Option<Zval> {
        match (key, value) {
            (None, Zval::Str(_)) => {
                self.check_string_transform(fi, func, result, builtin, value.ty())?;
                self.transform_string(builtin, value)
            }
            // Leave shared rows to the frameless JIT. For a temporary with
            // just the selected string there are no other owners to retire.
            (Some(key), Zval::Arr(array))
                if ArrayHandle::strong_count(array) == 1 && array.len() == 1 =>
            {
                self.check_string_transform(fi, func, result, builtin, value.ty())?;
                let key = func.op_array()?.literals.get(key as usize)?;
                super::execute::query_plain_dimension(array, key, |v| {
                    self.transform_string(builtin, v)
                })??
            }
            _ => None,
        }
    }

    /// Process only the non-reentrant prefix of a dense map. The callback
    /// cannot change resolution or observe borrowed strings in this loop.
    /// Resume at the first unprocessed row after releasing the table borrow.
    pub(crate) fn map_string_prefix(&self, call: &Call, input: &ZArray, out: &mut ZArray) -> usize {
        let func = &call.func;
        let Some(oa) = func.op_array() else { return 0 };
        let crate::opcode::LeafPlan::StringUnaryTransform { key: None, builtin } = oa.leaf_plan()
        else {
            return 0;
        };
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return 0;
        }
        if call.this.is_some()
            || call.magic_name.is_some()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::FAKE_CLOSURE)
                != 0
            || !oa.statics.is_empty()
            || self.exiting
            || self.bailout
            || self.abandoning
            || self
                .check_string_transform(
                    self.frames.len() - 1,
                    func,
                    Operand::Unused,
                    builtin,
                    crate::zval::Ty::String,
                )
                .is_none()
        {
            return 0;
        }
        debug_assert!(out.is_empty());
        let _ = input.try_for_each_entry(|_, v| {
            if !self.can_enter_direct_call() || crate::mem::overflow_pending() {
                return Err(());
            }
            out.push(self.transform_string(builtin, v).ok_or(())?);
            Ok(())
        });
        out.len()
    }

    /// Both callers validated the positional sends and the plan's arity.
    #[inline(always)]
    fn try_value_leaf(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        use crate::types::mask;

        if func.params.len() != sends.len() {
            return None;
        }
        let plan = func.op_array()?.leaf_plan();
        if matches!(plan, crate::opcode::LeafPlan::ComposedChainNumeric { .. }) {
            return self.composed_chain_numeric_leaf_value(
                fi,
                func,
                func.op_array()?,
                plan,
                sends,
                result,
            );
        }
        if plan == crate::opcode::LeafPlan::StringLength {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Str(string) = value else {
                return None;
            };
            if func.params[0]
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                || func
                    .ret_type
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::Long))
            {
                return None;
            }
            return Some(Zval::Long(string.len() as i64));
        }
        if let crate::opcode::LeafPlan::StringOrd { call_ip } = plan {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if inner.fast_builtin() != Some(crate::func::FastBuiltin::Ord)
                || inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
                || !self.bundled_function_semantics(&inner)
                || !inner.accepts_positional_values(1)
            {
                return None;
            }
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Str(string) = value else {
                return None;
            };
            if string.len() != 1
                || func.params[0]
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            let value = Zval::Long(string.as_bytes()[0] as i64);
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if let crate::opcode::LeafPlan::StringUnaryTransform { key, builtin } = plan {
            let [send] = sends else { return None };
            let frame = &self.frames[fi];
            let value = match send.op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            return self.string_transform_leaf(fi, func, result, key, builtin, value);
        }
        if let crate::opcode::LeafPlan::StringSubstring { call_ip, args } = plan {
            let count = args as usize;
            if sends.len() != count
                || func.params.len() != count
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if inner.fast_builtin() != Some(crate::func::FastBuiltin::Substr)
                || inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
                || !self.bundled_function_semantics(&inner)
                || !inner.accepts_positional_values(count)
            {
                return None;
            }
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                    _ => None,
                }
            };
            let first = value(&sends[0])?;
            let second = value(&sends[1])?;
            let third = (count == 3).then(|| value(&sends[2])).flatten();
            if !matches!(first, Zval::Str(_))
                || !matches!(second, Zval::Long(_))
                || (count == 3 && !matches!(third, Some(Zval::Long(_) | Zval::Null)))
            {
                return None;
            }
            let null = Zval::Null;
            let values = [first, second, third.unwrap_or(&null)];
            if func
                .params
                .iter()
                .zip(&values[..count])
                .any(|(param, value)| {
                    param
                        .ty
                        .as_ref()
                        .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                })
            {
                return None;
            }
            let value =
                self.eval_fast_fused_builtin(crate::func::FastBuiltin::Substr, &values[..count])?;
            let value = self.guard_builtin_oom(value)?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if let crate::opcode::LeafPlan::StringBinaryQuery { call_ip, builtin } = plan {
            if sends.len() != 2
                || func.params.len() != 2
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let oa = func.op_array()?;
            let inner = oa.cached_function(call_ip as usize)?;
            if inner.fast_builtin() != Some(builtin)
                || inner.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
                || !self.bundled_function_semantics(&inner)
                || !inner.accepts_positional_values(2)
            {
                return None;
            }
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                    _ => None,
                }
            };
            let left = value(&sends[0])?;
            let right = value(&sends[1])?;
            if !matches!(left, Zval::Str(_)) || !matches!(right, Zval::Str(_)) {
                return None;
            }
            if func.params.iter().zip([left, right]).any(|(param, value)| {
                param
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            }) {
                return None;
            }
            let value = self.eval_fast_fused_builtin(builtin, &[left, right])?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            return Some(value);
        }
        if matches!(plan, crate::opcode::LeafPlan::CountReturn { .. }) {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            let Zval::Arr(array) = value else {
                return None;
            };
            if func.params[0]
                .ty
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
                || func
                    .ret_type
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::Long))
            {
                return None;
            }
            return Some(Zval::Long(array.len() as i64));
        }
        if let crate::opcode::LeafPlan::TypePredicate { mask } = plan {
            if sends.len() != 1
                || func.params.len() != 1
                || func.params[0].by_ref
                || func.params[0].default.is_some()
                || func.params[0].variadic
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            if value.is_undef()
                || value.is_ref()
                || func.params[0]
                    .ty
                    .as_ref()
                    .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            let accepted = super::typecheck::plain_type_mask(value) & mask != 0;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(crate::zval::Ty::True))
            {
                return None;
            }
            return Some(Zval::Bool(accepted));
        }
        if let crate::opcode::LeafPlan::NumericChain { code, args } = plan {
            if sends.len() != args as usize
                || func.params.iter().any(|param| {
                    param.by_ref || param.default.is_some() || param.variadic || param.ty.is_some()
                })
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                    _ => None,
                }
            };
            let first = value(&sends[0])?;
            if !matches!(first, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
                return None;
            }
            let mut accumulated = first.clone();
            for send in &sends[1..] {
                let rhs = value(send)?;
                if !matches!(rhs, Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)) {
                    return None;
                }
                accumulated = super::ops::plain_numeric_result(code, &accumulated, rhs)?;
            }
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(accumulated.ty()))
            {
                return None;
            }
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(accumulated);
        }
        if let crate::opcode::LeafPlan::LocalChainNumeric { first, second } = plan {
            if sends.len() != 3
                || func
                    .params
                    .iter()
                    .any(|param| param.by_ref || param.default.is_some() || param.variadic)
            {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                    _ => None,
                }
            };
            let (left, middle, right) = (value(&sends[0])?, value(&sends[1])?, value(&sends[2])?);
            if !matches!(
                (left, middle, right),
                (
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                    Zval::Long(_) | Zval::Double(_) | Zval::Bool(_)
                )
            ) {
                return None;
            }
            let value = super::ops::plain_numeric_result(first, left, middle)?;
            let value = super::ops::plain_numeric_result(second, &value, right)?;
            if func
                .ret_type
                .as_ref()
                .is_some_and(|ty| !ty.accepts_scalar(value.ty()))
            {
                return None;
            }
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(value);
        }
        if let crate::opcode::LeafPlan::BinaryNumeric { code }
        | crate::opcode::LeafPlan::LocalBinaryNumeric { code } = plan
        {
            if sends.len() != 2 || !func.accepts_plain_binary_leaf() {
                return None;
            }
            self.check_leaf_frame(fi, func, result)?;
            let frame = &self.frames[fi];
            let value = |send: &Op| -> Option<&Zval> {
                match send.op1 {
                    Operand::Cv(i) => Some(&frame.slots[i as usize]),
                    Operand::Const(i) => Some(&frame.oa.as_ref()?.literals[i as usize]),
                    _ => None,
                }
            };
            let (left, right) = (value(&sends[0])?, value(&sends[1])?);
            let (
                Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
                Zval::Long(_) | Zval::Double(_) | Zval::Bool(_),
            ) = (left, right)
            else {
                return None;
            };
            let value = super::ops::plain_numeric_result(code, left, right)?;
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.binary_numeric_returns);
            return Some(value);
        }
        if let crate::opcode::LeafPlan::UnaryNumeric { code } = plan {
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            return self.unary_numeric_leaf_value(fi, func, code, value, result);
        }
        if matches!(plan, crate::opcode::LeafPlan::ConditionalNumeric { .. }) {
            let frame = &self.frames[fi];
            let value = match sends[0].op1 {
                Operand::Cv(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref()?.literals[i as usize],
                _ => return None,
            };
            return self.conditional_numeric_leaf_value(
                fi,
                func,
                plan,
                &frame.oa.as_ref()?.literals,
                value,
                result,
            );
        }
        if plan != crate::opcode::LeafPlan::ReturnArgument {
            return self.array_predicate(fi, func, sends, result);
        }

        let frame = &self.frames[fi];
        let value = match sends[0].op1 {
            Operand::Cv(n) => &frame.slots[n as usize],
            Operand::Const(n) => &frame.oa.as_ref()?.literals[n as usize],
            _ => return None,
        };
        let kind = super::typecheck::plain_type_mask(value);
        let plain =
            mask::NULL | mask::BOOL | mask::LONG | mask::DOUBLE | mask::STRING | mask::ARRAY;
        if value.is_undef() || kind & plain == 0 {
            return None;
        }
        let input = func.params[0].ty.as_ref().map_or(plain, |ty| ty.mask);
        let output = func.ret_type.as_ref().map_or(plain, |ty| ty.mask);
        if input & output & kind == 0 {
            match value {
                // RECV and VERIFY_RETURN_TYPE can each widen an integer,
                // even in strict mode. A widened argument stays a float.
                Zval::Long(n)
                    if input & (mask::LONG | mask::DOUBLE) != 0 && output & mask::DOUBLE != 0 =>
                {
                    self.check_leaf_frame(fi, func, result)?;
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.widened_returns);
                    return Some(Zval::Double(*n as f64));
                }
                Zval::Str(s) => {
                    // The caller controls RECV strictness. The callee controls
                    // RETURN strictness. Never speculate on a callable check
                    // or on a floating conversion that could issue a warning.
                    let accepts = if input & mask::STRING == 0 {
                        input & !mask::NULL == mask::LONG
                            && output & mask::LONG != 0
                            && !frame.oa.as_ref()?.strict_types
                    } else {
                        output & !mask::NULL == mask::LONG && !func.op_array()?.strict_types
                    };
                    if !accepts {
                        return None;
                    }
                    // Match parse_arg_long_weak's integer range and precision
                    // tests. In particular i64::MAX rounds up when cast to f64.
                    use super::ops::{Num, fits_long, is_numeric_str};
                    let n = match is_numeric_str(s, false)?.num {
                        Num::Long(n) => n,
                        Num::Double(d) if fits_long(d) && (d as i64) as f64 == d => d as i64,
                        Num::Double(_) => return None,
                    };
                    self.check_leaf_frame(fi, func, result)?;
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.integer_string_returns);
                    return Some(Zval::Long(n));
                }
                _ => return None,
            }
        }
        self.check_leaf_frame(fi, func, result)?;
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.argument_returns);
        Some(value.clone())
    }

    fn array_predicate(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        result: Operand,
    ) -> Option<Zval> {
        self.check_leaf_frame(fi, func, result)?;
        let oa = func.op_array()?;
        if let crate::opcode::LeafPlan::ArrayPredicate {
            namespace_fallback: true,
        } = oa.leaf_plan()
        {
            // The first invocation must resolve the call normally. A shadow,
            // expired binding or custom implementation needs the real frame.
            let predicate = oa.cached_function(1)?;
            if self.frames.len() + 1 >= MAX_FRAMES
                || predicate.fast_builtin() != Some(FastBuiltin::IsArray)
                || !self.bundled_function_semantics(&predicate)
                || predicate.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
                || !predicate.accepts_positional_values(1)
            {
                return None;
            }
        }
        let frame = &self.frames[fi];
        let arg = |i: usize| {
            let value = match sends[i].op1 {
                Operand::Cv(n) => &frame.slots[n as usize],
                Operand::Const(n) => &frame.oa.as_ref()?.literals[n as usize],
                _ => return None,
            };
            if !matches!(
                value,
                Zval::Arr(_) | Zval::Long(_) | Zval::Str(_) | Zval::Bool(_)
            ) {
                return None;
            }
            func.params[i]
                .ty
                .as_ref()
                .is_none_or(|ty| accepts_plain_value_cached(ty, value, None))
                .then_some(value)
        };
        let array @ Zval::Arr(_) = arg(0)? else {
            return None;
        };
        let found = match sends.len() {
            1 => true,
            2 => super::execute::array_key_exists_fast(array, arg(1)?)?,
            _ => return None,
        };
        let value = Zval::Bool(found);
        if let Some(ty) = &func.ret_type
            && !accepts_plain_value_cached(ty, &value, None)
        {
            return None;
        }
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count_select(
            sends.len() == 1,
            |c| &c.array_predicates,
            |c| &c.array_key_predicates,
        );
        Some(value)
    }

    /// As for try_value_leaf, both callers have validated the sends.
    fn array_key_prefix(
        &self,
        fi: usize,
        func: &FuncRef,
        sends: &[Op],
        missing: Option<&Zval>,
    ) -> Option<Zval> {
        let [array, key] = sends else { return None };
        let frame = &self.frames[fi];
        if func.params.len() != 2
            || func.returns_ref()
            || func.ret_type.is_some()
            || func.params.iter().any(|p| p.ty.is_some())
            || !self.can_omit_prefix_frame()
        {
            return None;
        }
        let value = |send: &Op| match send.op1 {
            Operand::Cv(i) => &frame.slots[i as usize],
            Operand::Const(i) => &frame.oa.as_ref().unwrap().literals[i as usize],
            _ => unreachable!(),
        };
        let Zval::Arr(container) = value(array) else {
            return None;
        };
        // Keep conversion, reference reads and complex owners on the
        // original path. A present null is a hit, unlike isset().
        match super::execute::query_plain_dimension(container, value(key), |v| {
            super::execute::slot_is_safe_overwrite(v).then(|| v.clone())
        })? {
            Some(hit) => {
                #[cfg(feature = "vm-profile")]
                if hit.is_some() {
                    crate::vm_profile::count(|c| &c.array_prefix_hits);
                }
                hit
            }
            None => {
                #[cfg(feature = "vm-profile")]
                if missing.is_some() {
                    crate::vm_profile::count(|c| &c.array_prefix_defaults);
                }
                missing.cloned()
            }
        }
    }

    /// Promoted and explicit assignments share the same bytecode. Prove
    /// the whole body before writing anything, including the source CV of
    /// each assignment. A cold property cache runs the original handlers.
    pub(super) fn init_constructor_properties(
        &self,
        fi: usize,
        ctor: &FuncRef,
        oa: &OpArray,
        receiver: &ZObj,
        args: ConstructorArgs<'_>,
    ) -> Option<()> {
        let n = match args {
            ConstructorArgs::Sends(sends) => sends.len(),
            ConstructorArgs::Prepared(values) => values.len(),
        };
        let (ret, body) = oa.ops.split_last()?;
        let (receives, assignments) = body.split_at_checked(n)?;
        let (assignments, remainder) = assignments.as_chunks::<2>();
        if n != ctor.params.len()
            || n > crate::opcode::MAX_ADJACENT_ARGS as usize
            || assignments.len() > n
            || !remainder.is_empty()
            || ret.code != Opcode::Return
            || ret.ext & crate::opcode::IMPLICIT_RETURN == 0
            || ctor.is_variadic()
            || ctor.ret_type.is_some()
            || oa.is_generator
            || receiver.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0
        {
            return None;
        }
        self.check_leaf_frame(fi, ctor, Operand::Unused)?;
        if n == 0 {
            return Some(());
        }
        let caller = &self.frames[fi];
        let mut values = [&Zval::Undef; crate::opcode::MAX_ADJACENT_ARGS as usize];
        let values = &mut values[..n];
        for (i, param) in ctor.params.iter().enumerate() {
            let recv = &receives[i];
            if param.by_ref || recv.code != Opcode::Recv || recv.result != Operand::Cv(i as u32) {
                return None;
            }
            let value = match args {
                ConstructorArgs::Prepared(args) => &args[i],
                ConstructorArgs::Sends(sends) => match sends[i].op1 {
                    Operand::Cv(cv) => &caller.slots[cv as usize],
                    Operand::Const(index) => &caller.oa.as_ref()?.literals[index as usize],
                    _ => return None,
                },
            };
            if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
                || param.ty.as_ref().is_some_and(|ty| {
                    !accepts_plain_value_cached(ty, value, oa.param_ce_cache.get(i))
                })
            {
                return None;
            }
            values[i] = value;
        }
        let mut writes = [(0, &Zval::Undef); crate::opcode::MAX_ADJACENT_ARGS as usize];
        let writes = &mut writes[..assignments.len()];
        let mut props = receiver.props.borrow_mut();
        for (i, [assign, data]) in assignments.iter().enumerate() {
            let Operand::Cv(cv) = data.op1 else {
                return None;
            };
            let value = *values.get(cv as usize)?;
            if assign.code != Opcode::AssignObj
                || !assign.op1.is_unused()
                || !matches!(assign.op2, Operand::Const(_))
                || !assign.result.is_unused()
                || assign.ext != 0
                || assign.jmp == 0
                || data.code != Opcode::OpData
            {
                return None;
            }
            // Only the ordinary writer can populate this class/scope pair.
            // It excludes readonly, hooked and inaccessible destinations.
            let (slot, accepted) =
                oa.property_cache
                    .get_write(assign.jmp, receiver.ce().id, ctor.scope)?;
            if receiver.slot_flag(slot) != 0
                || !accepted.accepts(value)
                || !super::execute::can_release_slot(&props[slot])
                || writes[..i].iter().any(|&(prev, _)| prev == slot)
            {
                return None;
            }
            writes[i] = (slot, value);
        }
        for &(slot, value) in writes.iter() {
            props[slot] = value.clone();
        }
        drop(props);
        // Prepared arguments retire normally. Adjacent sends borrowed their
        // CVs, so mirror the missing argument releases in parameter order.
        if matches!(args, ConstructorArgs::Sends(_)) {
            for &value in values.iter() {
                if let Zval::Obj(o) = value
                    && o.gc_idx.get() == 0
                {
                    o.note_possible_root();
                }
            }
        }
        Some(())
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_method_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_method_at(fi, ip, site))
    }

    fn try_method_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        if !self.can_enter_direct_call() {
            return false;
        }
        let nargs = sends.len();
        let frame = &self.frames[fi];
        let Some(recv_ref) = frame.method_receiver(op.op1) else {
            return false;
        };
        let ce = recv_ref.ce();
        if ce.has_internal_handlers {
            return self.try_reflection_method(fi, end, site);
        }
        let cache_slot = op.ext & !METHOD_NAME_LOWERCASE;
        let caller_oa = frame.oa.as_ref().unwrap();
        let caller_scope = frame.scope.as_ref().map(|s| s.id);
        let Some(index) = caller_oa
            .method_cache
            .get_scoped(cache_slot, ce.id, caller_scope)
        else {
            return false;
        };
        let Some((_, func)) = ce.methods.get_index(index) else {
            return false;
        };
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD | acc::VARIADIC) != 0
            || !callee_oa.auto_globals.is_empty()
            || nargs > func.params.len()
        {
            return false;
        }
        let mut nonempty_ip = 0;
        let result = 'leaf: {
            if let Some(const_val) = callee_oa.constant_return() {
                if nargs != 0
                    || matches!(op.op1, Operand::Tmp(_))
                    || !self.can_omit_prefix_frame()
                    || func.returns_ref()
                    || func.hook.is_some()
                    || func.flags & acc::CTOR != 0
                {
                    // A temporary receiver must retire at a real RETURN.
                    break 'leaf None;
                }
                break 'leaf Some(const_val.clone());
            }
            // Ordinary methods do not need the temporary receiver checks or
            // the argument and return guards of a frameless leaf.
            let plan = callee_oa.leaf_plan();
            if matches!(plan, crate::opcode::LeafPlan::None) {
                break 'leaf None;
            }
            let recv_is_safe_tmp = match op.op1 {
                Operand::Tmp(_) => {
                    ce.magic.dtor.is_none()
                        && recv_ref.flags() & crate::object::oflags::NATIVE_DTOR == 0
                }
                _ => true,
            };
            if !recv_is_safe_tmp || func.returns_ref() {
                break 'leaf None;
            }
            if plan.accepts_value_args(nargs)
                && (ce.is_final() || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
                && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
            {
                break 'leaf Some(value);
            }
            // Use the same type checks as RECV and VERIFY_RETURN_TYPE.
            // A failed check leaves every operand available for normal dispatch.
            // adjacent_call_end admits only ordered positional sends from
            // literals and locals. Read a single argument once, before any
            // property mutation or retirement of a temporary receiver.
            let argument = || {
                let param = func.params.first()?;
                if param.by_ref {
                    return None;
                }
                let value = match sends[0].op1 {
                    Operand::Const(i) => &caller_oa.literals[i as usize],
                    Operand::Cv(i) => match &frame.slots[i as usize] {
                        Zval::Undef | Zval::Ref(_) => return None,
                        v => v,
                    },
                    _ => return None,
                };
                param
                    .ty
                    .as_ref()
                    .is_none_or(|ty| {
                        accepts_plain_value_cached(ty, value, callee_oa.param_ce_cache.first())
                    })
                    .then_some(value)
            };
            let accepts_return = |value: &Zval| {
                func.ret_type.as_ref().is_none_or(|ty| {
                    accepts_plain_value_cached(ty, value, Some(&callee_oa.ret_ce_cache))
                })
            };
            let returns_receiver = || {
                func.ret_type.as_ref().is_none_or(|ty| {
                    // A cached instance call sets called_scope to the actual
                    // receiver. Keep scope-dependent answers out of the cache.
                    if ty.mask & crate::types::mask::STATIC != 0 {
                        return true;
                    }
                    if let [crate::types::TypeClass::Name(name)] = ty.classes.as_slice()
                        && name.eq_ignore_ascii_case(b"self")
                        && let Some(scope) = func.scope
                    {
                        return ce.id == scope || ce.instance_of_id(scope);
                    }
                    accepts_plain_object(ty, ce, Some(&callee_oa.ret_ce_cache))
                })
            };
            match plan {
                crate::opcode::LeafPlan::EmptyPropertyReturn {
                    cache_slot,
                    literal,
                    nonempty_entry,
                } if nargs == 0
                    && !matches!(op.op1, Operand::Tmp(_))
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(cache_slot, ce.id, func.scope)
                        && let Zval::Arr(array) = &recv_ref.props.borrow()[slot]
                        && func.params.is_empty()
                        && !func.is_static()
                        && func.flags & acc::CTOR == 0
                        && (ce.is_final() || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
                        && func.ret_type.as_ref().is_none_or(|ty| {
                            ty.is_void()
                                && matches!(callee_oa.literals[literal as usize], Zval::Null)
                        })
                        && self.check_leaf_frame(fi, func, call.result).is_some()
                    {
                        if array.is_empty() {
                            #[cfg(feature = "vm-profile")]
                            crate::vm_profile::count(|c| &c.empty_property_returns);
                            break 'leaf Some(callee_oa.literals[literal as usize].clone());
                        }
                        // The count and comparison have no live result past
                        // the branch. Preserve the real frame for the tail.
                        nonempty_ip = u32::from(nonempty_entry);
                    }
                }
                crate::opcode::LeafPlan::GetThisProp {
                    cache_slot: prop_slot,
                    verify_ret,
                } if nargs == 0
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope)
                        && let Some(val) = super::objects::defined_property(recv_ref, slot)
                        && !val.is_ref()
                        && (!verify_ret || accepts_return(&val))
                    {
                        break 'leaf Some(val);
                    }
                }
                crate::opcode::LeafPlan::GetThisPropIsConst {
                    cache_slot: prop_slot,
                    const_idx,
                    identical,
                    verify_ret,
                } if nargs == 0
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(slot) = callee_oa.property_cache.get(prop_slot, ce.id, func.scope) {
                        let cmp_val = &callee_oa.literals[const_idx as usize];
                        if let Some(same) =
                            super::objects::strict_property_identity(recv_ref, slot, cmp_val)
                        {
                            let val = Zval::Bool(same == identical);
                            if !verify_ret || accepts_return(&val) {
                                break 'leaf Some(val);
                            }
                        }
                    }
                }
                plan @ (crate::opcode::LeafPlan::IssetThisPropDim {
                    cache_slot: prop_slot,
                    verify_ret,
                }
                | crate::opcode::LeafPlan::GetThisPropDimCoalesce {
                    cache_slot: prop_slot,
                    verify_ret,
                    ..
                }) if nargs == 1
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(key) = argument()
                        && let Some(slot) =
                            callee_oa.property_cache.get(prop_slot, ce.id, func.scope)
                    {
                        let value = {
                            let props = recv_ref.props.borrow();
                            match (&props[slot], plan) {
                                (
                                    Zval::Arr(arr),
                                    crate::opcode::LeafPlan::IssetThisPropDim { .. },
                                ) => super::execute::query_plain_dimension_isset(arr, key)
                                    .map(Zval::Bool),
                                (
                                    Zval::Arr(arr),
                                    crate::opcode::LeafPlan::GetThisPropDimCoalesce {
                                        default_const_idx,
                                        ..
                                    },
                                ) => super::execute::query_plain_dimension_get(arr, key).map(
                                    |found| match found {
                                        Some(v) if !v.is_null() => v,
                                        _ => callee_oa.literals[default_const_idx as usize].clone(),
                                    },
                                ),
                                _ => None,
                            }
                        };
                        if let Some(val) = value
                            && (!verify_ret || accepts_return(&val))
                        {
                            break 'leaf Some(val);
                        }
                    }
                }
                crate::opcode::LeafPlan::ReturnThis { verify_ret } if nargs == 0 => {
                    if !verify_ret || returns_receiver() {
                        let val = Zval::Obj(recv_ref.clone());
                        break 'leaf Some(val);
                    }
                }
                crate::opcode::LeafPlan::SetThisProp {
                    write_slot,
                    return_this,
                    verify_ret,
                } if nargs == 1
                    && !matches!(op.op1, Operand::Tmp(_))
                    && recv_ref.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS == 0 =>
                {
                    if let Some(rhs) = argument()
                        && let Some((slot, accepted)) = callee_oa
                            .property_cache
                            .get_write(write_slot, ce.id, func.scope)
                        && recv_ref.slot_flag(slot) == 0
                        && accepted.accepts(rhs)
                        && (!return_this || !verify_ret || returns_receiver())
                    {
                        let mut props = recv_ref.props.borrow_mut();
                        if super::execute::can_release_slot(&props[slot]) {
                            props[slot] = rhs.clone();
                            drop(props);
                            // A normal return releases the argument CV before
                            // the receiver. The new property keeps it alive.
                            if let Zval::Obj(value) = rhs
                                && value.gc_idx.get() == 0
                            {
                                value.note_possible_root();
                            }
                            let used = call.ext & crate::compile::stmt::RESULT_UNUSED == 0;
                            let result = if return_this && used {
                                Zval::Obj(recv_ref.clone())
                            } else {
                                Zval::Null
                            };
                            break 'leaf Some(result);
                        }
                    }
                }
                _ => {}
            }
            None
        };
        if let Some(value) = result {
            // Only a local would release an extra receiver handle on return.
            // An implicit $this is borrowed. A temporary owns the actual value.
            match op.op1 {
                Operand::Cv(_) if recv_ref.gc_idx.get() == 0 => recv_ref.note_possible_root(),
                Operand::Tmp(i) => self.frames[fi].slots[i as usize] = Zval::Undef,
                _ => {}
            }
            self.finish_direct_result(fi, end, call, value);
            return true;
        }
        // Omitted arguments are handled by RECV in the callee. An empty
        // SEND list needs no parameter plan, even for reference defaults.
        if nargs != 0 {
            if let Some(plan) = func.adjacent_references(nargs) {
                return self.try_reference_frame(
                    fi,
                    ip,
                    site,
                    func.clone(),
                    Some(ce.clone()),
                    plan,
                );
            }
            if !plain_operands(frame, sends) {
                return false;
            }
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if nonempty_ip == 0
            && let Some(ret) =
                callee_oa
                    .jit()
                    .try_call_sends(self, fi, func, callee_oa, Some(recv_ref), sends)
        {
            match op.op1 {
                Operand::Cv(_) if recv_ref.gc_idx.get() == 0 => recv_ref.note_possible_root(),
                Operand::Tmp(i) => self.frames[fi].slots[i as usize] = Zval::Undef,
                _ => {}
            }
            self.finish_direct_result(fi, end, call, ret);
            return true;
        }

        // Everything validated: try frameless JIT, else execute zero-Call direct user frame push.
        let func = func.clone();
        let callee_oa = callee_oa.clone();
        let scope = func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, Some(ce)));
        let this = Some(if let Operand::Tmp(i) = op.op1 {
            let slot = &mut self.frames[fi].slots[i as usize];
            let Zval::Obj(object) = std::mem::take(slot) else {
                unreachable!()
            };
            object
        } else {
            recv_ref.clone()
        });

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let this = if nonempty_ip == 0 {
            match callee_oa.jit().try_call_frameless_sends(
                self,
                fi,
                ip + site.len(),
                &func,
                &callee_oa,
                scope.clone(),
                this,
                op.op1.is_unused(),
                0,
                sends,
            ) {
                crate::jit::FramelessCallOutcome::Returned(ret) => {
                    self.finish_direct_result(fi, end, call, ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    self.frames[fi].ip = (end + 1) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(receiver) => receiver,
            }
        } else {
            this
        };
        self.push_fused_frame::<false>(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                oa: callee_oa,
                scope,
                // Only a materialized frame needs a separate class owner.
                called_scope: this.as_ref().map(|o| o.ce().clone()),
                this,
                closure: None,
            },
        );
        if nonempty_ip != 0 {
            self.frames[fi + 1].ip = nonempty_ip;
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.nonempty_property_resumes);
        }
        true
    }

    /// Only internal reflection queries need argument staging. Keep their
    /// native-data checks and scratch values out of ordinary method calls.
    #[cold]
    #[inline(never)]
    fn try_reflection_method(&mut self, fi: usize, end: usize, site: &[Op]) -> bool {
        let [op, sends @ .., call] = site else {
            unreachable!()
        };
        if sends.len() > 2 || !self.can_omit_prefix_frame() {
            return false;
        }
        let frame = &self.frames[fi];
        let Some(receiver) = frame.method_receiver(op.op1) else {
            return false;
        };
        // Internal handlers never populate the ordinary method cache.
        // Resolve the literal against the native class, leaving overrides
        // and any receiver without reflection data to normal lookup.
        if !receiver.ce().is_internal() || !crate::builtins::reflection::is_reflection(receiver) {
            return false;
        }
        let Operand::Const(id) = op.op2 else {
            return false;
        };
        let Zval::Str(literal) = &frame.oa.as_ref().unwrap().literals[id as usize] else {
            return false;
        };
        let mut buffer = [0; 64];
        let lower = super::lowercase_lookup_name(literal, &mut buffer);
        let ce = receiver.ce().clone();
        let Some((name, func)) = ce.methods.get_key_value(lower.as_ref()) else {
            return false;
        };
        if !matches!(func.body, FuncBody::Builtin(_))
            || func.flags
                & (acc::PPP_MASK | acc::STATIC | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD)
                != acc::PUBLIC
            || !func.accepts_positional_values(sends.len())
            || !self.bundled_function_semantics(func)
        {
            return false;
        }
        let mut values = [Zval::Undef, Zval::Undef];
        for (dst, send) in values.iter_mut().zip(sends) {
            if !matches!(
                send.code,
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
            ) || !send.op2.is_unused()
            {
                return false;
            }
            let value = match send.op1 {
                Operand::Cv(i) | Operand::Tmp(i) => &frame.slots[i as usize],
                Operand::Const(i) => &frame.oa.as_ref().unwrap().literals[i as usize],
                _ => return false,
            };
            // The supported queries only take a string, null or flags.
            // A failed probe must not release a temporary object or array.
            if !matches!(value, Zval::Str(_) | Zval::Long(_) | Zval::Null) {
                return false;
            }
            *dst = value.clone();
        }
        // A nonzero attribute filter can autoload its class even when
        // there are no attributes. Its handler must run in a real frame.
        if sends.len() == 2 && !matches!(values[1], Zval::Long(0)) {
            return false;
        }
        let receiver = receiver.clone();
        let refs = [&values[0], &values[1]];
        let result = crate::builtins::reflection::fast_method(
            self,
            &receiver,
            ce.lcname.as_bytes(),
            name.as_bytes(),
            &refs[..sends.len()],
        );
        let Some(value) = result else {
            receiver.drop_borrow();
            return false;
        };
        if matches!(op.op1, Operand::Cv(_)) {
            drop(receiver);
        } else {
            receiver.drop_borrow();
        }
        for operand in std::iter::once(op).chain(sends) {
            if let Operand::Tmp(i) = operand.op1 {
                self.frames[fi].slots[i as usize] = Zval::Undef;
            }
        }
        self.finish_direct_result(fi, end, call, value);
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_static_method_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
        ce: &Rc<ClassEntry>,
        func: &FuncRef,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.class_call_span(), |ip, site| {
            self.try_static_method_at(fi, ip, site, ce, func)
        })
    }

    fn try_static_method_at(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        ce: &Rc<ClassEntry>,
        func: &FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call()
            || !func.is_static()
            || ce.is_trait()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
        {
            return false;
        }
        let nargs = sends.len();
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if !callee_oa.auto_globals.is_empty() {
            return false;
        }
        if nargs > func.params.len() {
            return false;
        }
        if let Some(const_val) = callee_oa.constant_return()
            && nargs == 0
            && self.can_omit_prefix_frame()
            && !func.returns_ref()
            && func.hook.is_none()
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, const_val.clone());
            return true;
        }
        let frame = &self.frames[fi];
        if let Some(plan) = func.adjacent_references(nargs) {
            return self.try_reference_frame(fi, ip, site, func.clone(), Some(ce.clone()), plan);
        }
        if !plain_operands(frame, sends) {
            return false;
        }
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        // The named static cache selected this exact method. Its successful
        // array test neither consults late static binding nor calls the OR tail.
        let plan = callee_oa.leaf_plan();
        if plan.accepts_value_args(sends.len())
            && (ce.is_final()
                || func.flags & (acc::FINAL | acc::PRIVATE) != 0
                || (func.scope == Some(ce.id)
                    && matches!(plan, crate::opcode::LeafPlan::ArrayPredicate { .. })))
            && let Some(value) = self.try_value_leaf(fi, func, sends, call.result)
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, value);
            return true;
        }
        if let crate::opcode::LeafPlan::ArrayKeyLookup { missing } = callee_oa.leaf_plan()
            && (ce.is_final() || func.flags & (acc::FINAL | acc::PRIVATE) != 0)
            && let Some(value) = self.array_key_prefix(
                fi,
                func,
                sends,
                missing.map(|i| &callee_oa.literals[i as usize]),
            )
        {
            self.finish_direct_result(fi, ip + site.len() - 1, call, value);
            return true;
        }

        let func = func.clone();
        let callee_oa = callee_oa.clone();
        let ce_rc = ce.clone();
        let scope = func
            .scope
            .map(|sid| self.resolve_scope_ce(fi, sid, Some(&ce_rc)));

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if func.scope == Some(ce_rc.id) {
            match callee_oa.jit().try_call_frameless_sends(
                self,
                fi,
                ip + site.len(),
                &func,
                &callee_oa,
                scope.clone(),
                None,
                false,
                0,
                sends,
            ) {
                crate::jit::FramelessCallOutcome::Returned(ret) => {
                    self.finish_direct_result(fi, ip + site.len() - 1, call, ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    self.frames[fi].ip = (ip + site.len()) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(_) => {}
            }
        }

        self.push_fused_frame::<false>(
            fi,
            ip,
            site,
            FusedCallee {
                func,
                oa: callee_oa,
                scope,
                called_scope: Some(ce_rc),
                this: None,
                closure: None,
            },
        );
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_dynamic_call(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        if cursor.op.jmp == 0 {
            return cursor.try_adjacent_call(cursor.op.ext, |ip, site| {
                self.try_closure_with_receiver(fi, ip, site)
            });
        }
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| {
            self.try_dynamic_call_at(fi, ip, site)
        })
    }

    /// The compiler proved each FETCH_THIS is immediately consumed by a
    /// positional SEND. For a trailing receiver we can copy it directly to
    /// the callee, keeping owning surplus arguments in normal frame storage.
    fn try_closure_with_receiver(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [init, prefix @ .., fetch, send, call] = site else {
            return false;
        };
        let (Operand::Cv(index), Opcode::FetchThis, Operand::Tmp(tmp)) =
            (init.op2, fetch.code, fetch.result)
        else {
            return false;
        };
        let caller = &self.frames[fi];
        let (Zval::Obj(obj), Some(receiver)) = (&caller.slots[index as usize], &caller.this) else {
            return false;
        };
        if send.op1 != fetch.result
            || !caller.slots[tmp as usize].is_undef()
            || !self.can_enter_direct_call()
            || !self.can_omit_prefix_frame()
        {
            return false;
        }
        let data = obj.extra.borrow();
        let crate::object::Extra::Closure(c) = &*data else {
            return false;
        };
        let func = &c.func;
        let FuncBody::User(oa) = &func.body else {
            return false;
        };
        let nargs = prefix.len() + 1;
        let fixed = func.num_params().min(nargs);
        if c.fake
            || c.extra_named
            || c.magic_name.is_some()
            || !func.is_closure()
            || func.is_variadic()
            || oa.is_generator
            || !oa.auto_globals.is_empty()
            || func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || fixed > oa.num_slots as usize
            || !func.accepts_positional_values(nargs)
            || !plain_arguments(caller, func, prefix)
        {
            return false;
        }
        let mut frame = Frame::with_slots_and_scope(
            func.clone(),
            Some(oa.clone()),
            positional_slots(
                caller,
                &prefix[..fixed.min(prefix.len())],
                oa.num_slots as usize,
            ),
            c.scope.clone(),
        );
        frame.called_scope = c.called_scope.clone().or_else(|| c.scope.clone());
        frame.this = c.this.clone();
        frame.closure = Some(obj.clone());
        frame.ip = func.positional_entry(nargs as u32);
        drop(data);
        if fixed == nargs {
            frame.slots[fixed - 1] = Zval::Obj(receiver.clone());
        } else {
            for arg in &prefix[fixed..] {
                let value = match arg.op1 {
                    Operand::Cv(i) => &caller.slots[i as usize],
                    Operand::Const(i) => &caller.oa.as_ref().unwrap().literals[i as usize],
                    _ => unreachable!(),
                };
                frame.args.push(value.clone());
            }
            frame.args.push(Zval::Obj(receiver.clone()));
        }
        frame.num_args = nargs as u32;
        frame.flags |= fflags::DYNAMIC;
        if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
            frame.flags |= fflags::RESULT_UNUSED;
        }
        frame.ret_op = call.result;
        frame.call_line = call.line;
        self.frames[fi].ip = (ip + site.len()) as u32;
        self.frames.push(frame);
        true
    }

    fn try_dynamic_call_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [op, sends @ .., _] = site else {
            unreachable!()
        };
        let frame = &self.frames[fi];
        if !self.can_enter_direct_call() {
            return false;
        }
        let (Operand::Cv(i) | Operand::Tmp(i)) = op.op2 else {
            return false;
        };
        let (func, scope, this, called_scope) = match &frame.slots[i as usize] {
            Zval::Str(name) if matches!(op.op2, Operand::Cv(_)) => {
                let Some(oa) = &frame.oa else { return false };
                let Some(func) = oa.cached_dynamic_function(ip, name) else {
                    return false;
                };
                (func, None, None, None)
            }
            Zval::Obj(obj) => {
                let extra = obj.extra.borrow();
                let crate::object::Extra::Closure(c) = &*extra else {
                    return false;
                };
                if c.magic_name.is_some() {
                    return false;
                }
                // A real frame retains the closure and releases it on return.
                // Keep that first release after each collection, since it can
                // register a GC root. A temporary may also be the last owner.
                if let [_, call] = site
                    && matches!(op.op2, Operand::Cv(_))
                    && obj.gc_idx.get() != 0
                    && !c.fake
                    && !c.extra_named
                    && c.this.is_none()
                    && c.scope.is_none()
                    && c.called_scope.is_none()
                    && c.func.is_closure()
                    && !c.func.is_variadic()
                    && c.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) == 0
                    && let Some(oa) = c.func.op_array()
                    && oa.num_slots == 0
                    && oa.auto_globals.is_empty()
                    && let Some(value) = oa.constant_return()
                    && self.can_omit_literal_result(fi, &c.func, call.result)
                {
                    let value = value.clone();
                    drop(extra);
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.literal_closure_hits);
                    self.finish_direct_result(fi, ip + 1, call, value);
                    return true;
                }
                (
                    c.func.clone(),
                    c.scope.clone(),
                    c.this.clone(),
                    c.called_scope.clone(),
                )
            }
            _ => return false,
        };
        let FuncBody::User(callee_oa) = &func.body else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || func.is_variadic()
            || !callee_oa.auto_globals.is_empty()
        {
            return false;
        }
        if let [_, call] = site
            && matches!(frame.slots[i as usize], Zval::Str(_))
            && let Some(value) = callee_oa.constant_return()
            && !func.is_closure()
            && self.can_omit_literal_result(fi, &func, call.result)
        {
            self.finish_direct_result(fi, ip + 1, call, value.clone());
            return true;
        }
        if !func.accepts_positional_values(sends.len()) {
            return false;
        }
        let Some(extra_scalar) = fused_operands(
            frame,
            func.num_params(),
            sends,
            callee_oa.num_slots as usize,
        ) else {
            return false;
        };
        if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
            return false;
        }

        let callee_oa = callee_oa.clone();
        let called_scope = called_scope.or_else(|| scope.clone());
        let caller = &mut self.frames[fi];
        let closure = match &caller.slots[i as usize] {
            Zval::Str(_) => None,
            Zval::Obj(o) if matches!(op.op2, Operand::Cv(_)) => Some(o.clone()),
            Zval::Obj(_) => {
                let Zval::Obj(o) = std::mem::take(&mut caller.slots[i as usize]) else {
                    unreachable!()
                };
                Some(o)
            }
            _ => unreachable!(),
        };

        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let this = if this.is_some()
            || called_scope.is_none()
            || called_scope.as_ref().map(|c| c.id) == scope.as_ref().map(|s| s.id)
        {
            let closure_ptr = closure.as_ref().map_or(0, |c| c.as_ptr() as usize);
            match callee_oa.jit().try_call_frameless_sends(
                self,
                fi,
                ip + site.len(),
                &func,
                &callee_oa,
                scope.clone(),
                this,
                false,
                closure_ptr,
                sends,
            ) {
                crate::jit::FramelessCallOutcome::Returned(ret) => {
                    drop(closure);
                    let end = ip + site.len() - 1;
                    self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                    return true;
                }
                crate::jit::FramelessCallOutcome::Unwound => {
                    drop(closure);
                    self.frames[fi].ip = (ip + site.len()) as u32;
                    return true;
                }
                crate::jit::FramelessCallOutcome::Skipped(receiver) => receiver,
            }
        } else {
            this
        };
        let callee = FusedCallee {
            func,
            oa: callee_oa,
            scope,
            called_scope,
            this,
            closure,
        };
        if extra_scalar {
            self.push_fused_frame::<true>(fi, ip, site, callee);
        } else {
            self.push_fused_frame::<false>(fi, ip, site, callee);
        }
        if extra_scalar {
            #[cfg(feature = "vm-profile")]
            crate::vm_profile::count(|c| &c.fused_extra_arg_calls);
        }
        true
    }

    #[inline(always)]
    pub(crate) fn try_direct_fused_fcall(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        if cursor.op.ext == 4 && cursor.try_adjacent_call(4, |ip, _| self.try_split_first(fi, ip)) {
            return true;
        }
        cursor.try_adjacent_call(cursor.op.jmp, |ip, site| self.try_function_at(fi, ip, site))
    }

    /// A pure scalar expression has already filled a pending positional
    /// argument. Omit only the user frame, keeping the ordinary expression
    /// and SEND side effects intact.
    pub(super) fn try_pending_pure_numeric_leaf(&mut self, fi: usize, op: &Op) -> bool {
        let Some(call_ip) = self.frames[fi].ip.checked_sub(1).map(|ip| ip as usize) else {
            return false;
        };
        let Some(oa) = self.frames[fi].oa.as_ref() else {
            return false;
        };
        if call_ip < 3 || oa.ops[call_ip - 3].ext != crate::opcode::FUSE_PURE_NUMERIC_CALL {
            return false;
        }
        let Some(call) = self.frames[fi].calls.last() else {
            return false;
        };
        if call.has_named
            || call.named.is_some()
            || call.magic_name.is_some()
            || call.this.is_some()
            || call.closure.is_some()
            || call.is_ctor
            || call.dynamic
            || call.extra_named
            || call.args.len() != 1
            || call.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
        {
            return false;
        }
        let FuncBody::User(callee_oa) = &call.func.body else {
            return false;
        };
        if !callee_oa.auto_globals.is_empty() || call.func.is_variadic() {
            return false;
        }
        let plan = callee_oa.leaf_plan();
        if !matches!(
            plan,
            crate::opcode::LeafPlan::UnaryNumeric { .. }
                | crate::opcode::LeafPlan::ConditionalNumeric { .. }
                | crate::opcode::LeafPlan::ComposedUnaryNumeric { .. }
        ) {
            return false;
        }
        let Some(argument) = call.args.first() else {
            return false;
        };
        let value = match plan {
            crate::opcode::LeafPlan::UnaryNumeric { code } => {
                self.unary_numeric_leaf_value(fi, &call.func, code, argument, op.result)
            }
            crate::opcode::LeafPlan::ConditionalNumeric { .. } => self
                .conditional_numeric_leaf_value(
                    fi,
                    &call.func,
                    plan,
                    &callee_oa.literals,
                    argument,
                    op.result,
                ),
            crate::opcode::LeafPlan::ComposedUnaryNumeric { .. } => self
                .composed_unary_numeric_leaf_value(
                    fi, &call.func, callee_oa, plan, argument, op.result,
                ),
            _ => None,
        };
        let Some(value) = value else {
            return false;
        };
        self.frames[fi].calls.pop();
        self.finish_direct_result(fi, call_ip, op, value);
        true
    }

    /// An argument path may be passed by reference or trigger user code.
    /// Only borrow defined scalar values for a confirmed by-value builtin.
    /// On failure the ordinary INIT and all argument reads still run.
    #[inline(never)]
    pub(super) fn try_path_builtin(
        &mut self,
        fi: usize,
        cursor: &mut super::execute::DispatchCursor<'_>,
    ) -> bool {
        cursor.try_adjacent_call(cursor.op.ext, |ip, site| {
            if matches!(
                site[1].code,
                Opcode::InitFcallByName | Opcode::InitNsFcallByName
            ) {
                return self.try_split_first(fi, ip);
            }
            let Some(value) = self.property_builtin_result(fi, ip, site) else {
                return false;
            };
            let end = site.len() - 1;
            self.finish_direct_result(fi, ip + end, &site[end], value);
            true
        })
    }

    fn property_builtin_result(&self, fi: usize, ip: usize, site: &[Op]) -> Option<Zval> {
        if !self.can_enter_direct_call()
            || self.sandbox.is_some()
            || !self.builtin_events_clear()
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return None;
        }
        let frame = &self.frames[fi];
        if let Some(cold) = &frame.cold
            && (!matches!(cold.path.base, super::PathBase::None) || !cold.path.segs.is_empty())
        {
            return None;
        }
        let oa = frame.oa.as_ref()?;
        let func = oa.cached_function(ip)?;
        let builtin = func.fast_builtin()?;
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !self.bundled_function_semantics(&func)
        {
            return None;
        }
        let scope = frame.scope.as_ref().map(|ce| ce.id);
        // property_call_span checked the path shapes and positional sends.
        // Keep each borrow alive only until the builtin returns.
        let mut guards = [const { None }; 5];
        let mut args = [&Zval::Undef; 5];
        let mut pos = 1;
        let mut count = 0;
        for (guard, arg) in guards.iter_mut().zip(&mut args) {
            let op = &site[pos];
            *arg = if op.code == Opcode::PathBegin {
                let object =
                    super::objects::property_receiver(frame.this.as_ref(), &frame.slots, op.op1)?;
                let slot =
                    super::objects::path_property_slot(object, scope, oa, &site[pos + 1], false)?;
                pos += 3;
                &guard.insert(object.props.borrow())[slot]
            } else {
                pos += 1;
                match op.op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &oa.literals[i as usize],
                    _ => return None,
                }
            };
            if arg.is_undef() || !super::execute::slot_is_safe_overwrite(arg) {
                return None;
            }
            count += 1;
            if pos == site.len() - 1 {
                break;
            }
        }
        if !func.accepts_positional_values(count) {
            return None;
        }
        self.eval_fast_fused_builtin(builtin, &args[..count])
    }

    fn try_function_at(&mut self, fi: usize, ip: usize, site: &[Op]) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        if !self.can_enter_direct_call() {
            return false;
        }
        let Some(func) = self.frames[fi]
            .oa
            .as_ref()
            .and_then(|oa| oa.cached_function(ip))
        else {
            return false;
        };
        if func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
            return false;
        }
        match &func.body {
            FuncBody::User(callee_oa) => {
                if !callee_oa.auto_globals.is_empty() || func.is_variadic() {
                    return false;
                }
                if sends.is_empty()
                    && func.ret_type.is_none()
                    && !func.returns_ref()
                    && matches!(
                        callee_oa.leaf_plan(),
                        crate::opcode::LeafPlan::ScalarArrayReturn { .. }
                    )
                    && let [_, call] = site
                    && self.can_omit_literal_result(fi, &func, call.result)
                    && self.elide_scalar_array_dimension_write(fi, ip, call)
                {
                    return true;
                }
                if sends.is_empty()
                    && let Some(value) =
                        self.scalar_array_return_value(fi, &func, callee_oa, call.result)
                {
                    self.finish_direct_result(fi, ip + 1, call, value);
                    return true;
                }
                if let [_, call] = site
                    && let Some(value) = callee_oa.constant_return()
                    && !func.is_closure()
                    && self.can_omit_literal_result(fi, &func, call.result)
                {
                    self.finish_direct_result(fi, ip + 1, call, value.clone());
                    return true;
                }
                let leaf_plan = callee_oa.leaf_plan();
                let numeric_leaf = matches!(
                    leaf_plan,
                    crate::opcode::LeafPlan::BinaryNumeric { .. }
                        | crate::opcode::LeafPlan::LocalBinaryNumeric { .. }
                        | crate::opcode::LeafPlan::LocalChainNumeric { .. }
                        | crate::opcode::LeafPlan::NumericChain { .. }
                        | crate::opcode::LeafPlan::ComposedChainNumeric { .. }
                );
                if numeric_leaf
                    && leaf_plan.accepts_value_args(sends.len())
                    && let Some(value) = self.try_value_leaf(fi, &func, sends, call.result)
                {
                    self.finish_direct_result(fi, ip + site.len() - 1, call, value);
                    return true;
                }
                // Validate sends once for both the leaf and frame paths.
                // An ineligible reference must go back to ordinary SEND.
                // A single surplus scalar is kept in the frame tail. It is
                // an actual argument (and must remain visible to
                // func_get_args/backtrace), but must not occupy a CV/local.
                if let Some(plan) = func.adjacent_references(sends.len()) {
                    return self.try_reference_frame(fi, ip, site, func, None, plan);
                }
                let frame = &self.frames[fi];
                let Some(extra_scalar) = fused_operands(
                    frame,
                    func.num_params(),
                    sends,
                    callee_oa.num_slots as usize,
                ) else {
                    // Ordinary SEND can dereference a CV for a value-only
                    // signature and still enter the callee without a frame.
                    return false;
                };
                if !numeric_leaf
                    && leaf_plan.accepts_value_args(sends.len())
                    && let Some(value) = self.try_value_leaf(fi, &func, sends, call.result)
                {
                    self.finish_direct_result(fi, ip + site.len() - 1, call, value);
                    return true;
                }
                if let crate::opcode::LeafPlan::ArrayKeyLookup { missing } = callee_oa.leaf_plan()
                    && let Some(value) = self.array_key_prefix(
                        fi,
                        &func,
                        sends,
                        missing.map(|i| &callee_oa.literals[i as usize]),
                    )
                {
                    let end = ip + site.len() - 1;
                    self.finish_direct_result(fi, end, &site[site.len() - 1], value);
                    return true;
                }
                if self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit {
                    return false;
                }
                let scope = func.scope.map(|id| self.resolve_scope_ce(fi, id, None));
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if !extra_scalar {
                    if let Some(ret) = callee_oa
                        .jit()
                        .try_call_sends(self, fi, &func, callee_oa, None, sends)
                    {
                        let end = ip + site.len() - 1;
                        self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                        return true;
                    }
                    match callee_oa.jit().try_call_frameless_sends(
                        self,
                        fi,
                        ip + site.len(),
                        &func,
                        callee_oa,
                        scope.clone(),
                        None,
                        false,
                        0,
                        sends,
                    ) {
                        crate::jit::FramelessCallOutcome::Returned(ret) => {
                            let end = ip + site.len() - 1;
                            self.finish_direct_result(fi, end, &site[site.len() - 1], ret);
                            return true;
                        }
                        crate::jit::FramelessCallOutcome::Unwound => {
                            self.frames[fi].ip = (ip + site.len()) as u32;
                            return true;
                        }
                        crate::jit::FramelessCallOutcome::Skipped(_) => {}
                    }
                }
                let callee_oa = callee_oa.clone();
                let called_scope = scope.clone();
                let callee = FusedCallee {
                    func,
                    oa: callee_oa,
                    scope,
                    called_scope,
                    this: None,
                    closure: None,
                };
                if extra_scalar {
                    self.push_fused_frame::<true>(fi, ip, site, callee);
                } else {
                    self.push_fused_frame::<false>(fi, ip, site, callee);
                }
                if extra_scalar {
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count(|c| &c.fused_extra_arg_calls);
                }
                true
            }
            FuncBody::Builtin(_) => self.try_direct_fused_builtin(fi, ip, site, func),
            FuncBody::Native(_) | FuncBody::None => false,
        }
    }

    #[inline]
    fn scalar_array_return_value(
        &self,
        fi: usize,
        func: &FuncRef,
        callee_oa: &OpArray,
        result: Operand,
    ) -> Option<Zval> {
        if func.is_closure()
            || func.returns_ref()
            || !func.params.is_empty()
            || func.ret_type.is_some()
            || callee_oa.num_slots != 0
            || callee_oa.is_generator
            || !self.can_omit_literal_result(fi, func, result)
        {
            return None;
        }
        let Op {
            code: Opcode::Return,
            op1: Operand::Const(index),
            ..
        } = callee_oa.ops.first()?
        else {
            return None;
        };
        let Zval::Arr(array) = callee_oa.literals.get(*index as usize)? else {
            return None;
        };
        if array.len() != 1 {
            return None;
        }
        let value = array.get_int(0)?;
        if !matches!(
            &*value,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
        ) {
            return None;
        }
        Some(Zval::arr(ZArray::from_list(vec![value.to_value()])))
    }

    #[inline]
    fn elide_scalar_array_dimension_write(&mut self, fi: usize, ip: usize, call: &Op) -> bool {
        let caller = self.frames[fi].oa.as_ref().unwrap();
        let Some(dim) = caller.ops.get(ip + 2) else {
            return false;
        };
        let Some(data) = caller.ops.get(ip + 3) else {
            return false;
        };
        let key_zero = matches!(
            dim.op2,
            Operand::Const(index)
                if matches!(caller.literals.get(index as usize), Some(Zval::Long(0)))
        );
        if dim.code != Opcode::AssignDim
            || dim.op1 != call.result
            || !key_zero
            || !dim.result.is_unused()
            || data.code != Opcode::OpData
        {
            return false;
        }
        let value = match data.op1 {
            Operand::Cv(i) => self.frames[fi].slots.get(i as usize),
            Operand::Const(i) => caller.literals.get(i as usize),
            _ => None,
        };
        if !value
            .is_some_and(|value| !value.is_undef() && super::execute::slot_is_safe_overwrite(value))
        {
            return false;
        }
        let Operand::Tmp(result) = call.result else {
            return false;
        };
        self.frames[fi].slots[result as usize] = Zval::Undef;
        self.frames[fi].ip = (ip + 4) as u32;
        true
    }

    /// On a clean PCRE miss no callback runs. Require an ordinary, already
    /// rooted closure so skipping callable resolution cannot omit a GC root
    /// or a diagnostic. Let SEND create the count reference on the first call.
    fn replacement_without_callback(&self, fi: usize, sends: &[Op]) -> Option<Zval> {
        if !self.can_omit_prefix_frame() {
            return None;
        }
        let frame = &self.frames[fi];
        let literals = &frame.oa.as_ref()?.literals;
        let read = |send: &Op| match send.op1 {
            Operand::Cv(i) => Some(&frame.slots[i as usize]),
            Operand::Const(i) => Some(&literals[i as usize]),
            _ => None,
        };
        let (Zval::Str(pattern), Zval::Obj(callback), Zval::Str(subject)) =
            (read(&sends[0])?, read(&sends[1])?, read(&sends[2])?)
        else {
            return None;
        };
        if callback.gc_idx.get() == 0
            || !matches!(&*callback.extra.borrow(), crate::object::Extra::Closure(c)
                if !c.fake && c.this.is_none())
            || sends
                .get(3)
                .is_some_and(|s| !matches!(read(s), Some(Zval::Long(_))))
            || sends
                .get(5)
                .is_some_and(|s| !matches!(read(s), Some(Zval::Long(_))))
        {
            return None;
        }
        let count = if let Some(send) = sends.get(4) {
            let (Opcode::SendVarEx, Operand::Cv(_), Zval::Ref(r)) =
                (send.code, send.op1, read(send)?)
            else {
                return None;
            };
            if r.has_sources() || !super::execute::slot_is_safe_overwrite(&r.borrow()) {
                return None;
            }
            Some(r)
        } else {
            None
        };
        if !crate::builtins::pcre::replacement_misses(self, pattern, subject) {
            return None;
        }
        if let Some(count) = count {
            count.set(Zval::Long(0));
        }
        Some(Zval::Str(subject.clone()))
    }

    // Keep builtin argument scratch space off the user function call path.
    #[inline(never)]
    fn try_direct_fused_builtin(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        func: FuncRef,
    ) -> bool {
        let [_, sends @ .., call] = site else {
            unreachable!()
        };
        let end = ip + site.len() - 1;
        let nargs = sends.len();
        let Some(builtin) = func.fast_builtin() else {
            if (3..=6).contains(&nargs)
                && func.builtin_handler().is_some_and(|handler| {
                    std::ptr::fn_addr_eq(
                        handler,
                        crate::builtins::pcre::preg_replace_callback as crate::func::BuiltinFn,
                    )
                })
                && self.bundled_function_semantics(&func)
                && let Some(value) = self.replacement_without_callback(fi, sends)
            {
                self.finish_direct_result(fi, end, call, value);
                return true;
            }
            return self.try_adjacent_positional_builtin(fi, end, call, func, sends);
        };
        if self.sandbox.is_some()
            || !self.builtin_events_clear()
            || !self.bundled_function_semantics(&func)
        {
            return false;
        }
        // adjacent_call_end checked the argument order and restricted
        // sources to locals and constants. Only SEND_VAR_EX can supply
        // the writable output of this builtin.
        if builtin == FastBuiltin::PregMatch
            && (3..=5).contains(&nargs)
            && sends[2].code == Opcode::SendVarEx
            && let Operand::Cv(matches_cv) = sends[2].op1
        {
            let frame = &self.frames[fi];
            let lits = &frame.oa.as_ref().unwrap().literals;
            let resolve_zstr = |opnd: Operand| -> Option<&ZStr> {
                let v = match opnd {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &lits[i as usize],
                    _ => return None,
                };
                match v {
                    Zval::Str(s) => Some(s),
                    _ => None,
                }
            };
            let resolve_long = |idx: usize, def: i64| -> Option<i64> {
                if nargs < idx {
                    return Some(def);
                }
                let s = &sends[idx - 1];
                let v = match s.op1 {
                    Operand::Cv(i) => &frame.slots[i as usize],
                    Operand::Const(i) => &lits[i as usize],
                    _ => return None,
                };
                match v {
                    Zval::Long(n) => Some(*n),
                    _ => None,
                }
            };
            // A destructor can inspect or change the output before
            // PCRE fills it. Leave that release to the builtin frame.
            let matches_ok = match &frame.slots[matches_cv as usize] {
                Zval::Ref(r) => !r.has_sources() && can_replace_matches(&r.borrow()),
                value => can_replace_matches(value),
            };
            if matches_ok
                && let Some(pat) = resolve_zstr(sends[0].op1)
                && let Some(subj) = resolve_zstr(sends[1].op1)
                && let Some(flags) = resolve_long(4, 0)
                && let Some(offset) = resolve_long(5, 0)
                && let Some((ret_val, matches_arr)) = crate::builtins::pcre::fast_preg_match_matches(
                    self,
                    pat,
                    subj.as_bytes(),
                    flags,
                    offset,
                )
            {
                let old_m = match &mut self.frames[fi].slots[matches_cv as usize] {
                    Zval::Ref(r) => r.set(Zval::arr(matches_arr)),
                    slot => std::mem::replace(slot, Zval::arr(matches_arr)),
                };
                drop(old_m);
                self.finish_direct_result(fi, end, call, ret_val);
                return true;
            }
        }
        let frame = &self.frames[fi];
        if !func.accepts_positional_values(nargs) {
            return false;
        }
        let literals = &frame.oa.as_ref().unwrap().literals;
        let value = with_query_args(
            sends,
            |send| send_value(send, &frame.slots, literals),
            |args| self.eval_fast_fused_builtin(builtin, args),
        );
        let Some(val) = value else { return false };
        if let Some(val) = self.guard_builtin_oom(val) {
            self.finish_direct_result(fi, end, call, val);
        } else {
            self.finish_direct_result(fi, end, call, Zval::Null);
            self.memory_overflow();
            self.report_oom_now();
        }
        true
    }

    /// Unified post-builtin OOM guard shared across fast fused and prepared
    /// builtin return paths so an allocation overflow is never committed.
    #[inline]
    pub(super) fn guard_builtin_oom(&self, val: Zval) -> Option<Zval> {
        if matches!(
            val,
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ) {
            return Some(val);
        }
        if crate::mem::overflow_pending() {
            drop(val);
            None
        } else {
            Some(val)
        }
    }

    /// A callback row or array bucket can supply a scalar directly. Keep
    /// coercions, references and anything that could reenter PHP on the
    /// ordinary call path. Leave room for both argument and result storage.
    pub(crate) fn eval_unary_scalar(&self, builtin: FastBuiltin, value: &Zval) -> Option<Zval> {
        if value.is_undef()
            || !super::execute::slot_is_safe_overwrite(value)
            || !self.can_omit_direct_call()
            || crate::mem::overflow_pending()
        {
            return None;
        }
        let len = match value {
            Zval::Str(s) => s.len(),
            _ => 0,
        };
        if !crate::mem::has_string_result_headroom(unary_scalar_bound(builtin, len)?) {
            return None;
        }
        self.eval_fast_fused_builtin(builtin, &[value])
    }

    /// Resolve short queries without entering the larger builtin evaluator.
    /// All callers have already checked the target and rejected references
    /// and undefined arguments. Keep key conversions that can warn on the
    /// ordinary call path.
    #[inline(always)]
    pub(crate) fn eval_fast_fused_builtin(
        &self,
        builtin: FastBuiltin,
        args: &[&Zval],
    ) -> Option<Zval> {
        // The pattern cache and matcher have their own scratch space.
        // Dispatch the exact pair before probing scalar queries, and keep
        // capture arguments and conversions on their ordinary paths.
        if builtin == FastBuiltin::PregMatch {
            let [Zval::Str(pattern), Zval::Str(subject)] = args else {
                return None;
            };
            return crate::builtins::pcre::fast_preg_match_2(self, pattern, subject.as_bytes());
        }
        if let Some(result) = pure_query(builtin, args) {
            return Some(result);
        }
        self.eval_short_builtin(builtin, args)
    }

    // Keep common exact calls out of the general evaluator's scratch space.
    // The JIT, adjacent sends and prepared calls all use the same guards.
    #[inline(never)]
    fn eval_short_builtin(&self, builtin: FastBuiltin, args: &[&Zval]) -> Option<Zval> {
        match (builtin, args) {
            (FastBuiltin::MbStrlen | FastBuiltin::MbCheckEncoding, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_utf8_query(
                    self,
                    s,
                    None,
                    builtin == FastBuiltin::MbCheckEncoding,
                )
            }
            (
                FastBuiltin::MbStrlen | FastBuiltin::MbCheckEncoding,
                [Zval::Str(s), Zval::Str(enc)],
            ) => crate::builtins::mbstring::fast_utf8_query(
                self,
                s,
                Some(enc),
                builtin == FastBuiltin::MbCheckEncoding,
            ),
            (FastBuiltin::GetClass, [Zval::Obj(o)]) => Some(Zval::Str(o.ce().name.clone())),
            (FastBuiltin::Strtolower, [Zval::Str(s)]) => Some(Zval::Str(s.to_ascii_lowercase())),
            (FastBuiltin::Strtoupper, [Zval::Str(s)]) => Some(Zval::Str(s.ascii_uppercase())),
            (
                FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim,
                [Zval::Str(s), rest @ ..],
            ) => trim_string(builtin, s, rest),
            (
                FastBuiltin::StrReplace,
                [Zval::Str(search), Zval::Str(replace), Zval::Str(subject)],
            ) => crate::builtins::string::fast_str_replace(search, replace, subject),
            (FastBuiltin::ArrayValues, [Zval::Arr(a)]) => {
                Some(crate::builtins::array::array_values_from(a.clone()))
            }
            (FastBuiltin::ArrayKeys, [Zval::Arr(a)]) => Some(array_keys(a)),
            _ => self.eval_other_builtin(builtin, args),
        }
    }

    /// Borrow only an already loaded class. A query that needs to load
    /// code must return to its normal handler before entering PHP.
    fn loaded_query_class(&self, name: &ZStr) -> Option<&ClassEntry> {
        let raw = name
            .as_bytes()
            .strip_prefix(b"\\")
            .unwrap_or(name.as_bytes());
        let mut buffer = [0; 128];
        let key = super::lowercase_lookup_name(raw, &mut buffer);
        self.classes.get(key.as_ref()).map(Rc::as_ref)
    }

    #[inline(never)]
    fn eval_other_builtin(&self, builtin: FastBuiltin, args: &[&Zval]) -> Option<Zval> {
        match (builtin, args) {
            (FastBuiltin::NumberFormat, _) => crate::builtins::string::fast_number_format(args),
            (FastBuiltin::Microtime, [Zval::Bool(true)]) => {
                let d = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                Some(Zval::Double(d.as_secs_f64()))
            }
            (
                FastBuiltin::Strspn | FastBuiltin::Strcspn | FastBuiltin::SubstrCount,
                [Zval::Str(s), Zval::Str(needle), rest @ ..],
            ) => {
                let (offset, length) = match rest {
                    [] => (0, None),
                    [Zval::Long(n)] | [Zval::Long(n), Zval::Null] => (*n, None),
                    [Zval::Long(n), Zval::Long(len)] => (*n, Some(*len)),
                    _ => return None,
                };
                if builtin == FastBuiltin::SubstrCount {
                    return crate::builtins::string::count_substrings(
                        s.as_bytes(),
                        needle.as_bytes(),
                        offset,
                        length,
                    )
                    .ok()
                    .map(Zval::Long);
                }
                let size = crate::builtins::string::byte_span(
                    s.as_bytes(),
                    needle.as_bytes(),
                    offset,
                    length,
                    builtin == FastBuiltin::Strspn,
                );
                Some(Zval::Long(size as i64))
            }
            (FastBuiltin::SubstrCompare, [Zval::Str(h), Zval::Str(n), Zval::Long(off)]) => {
                fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, false)
            }
            (
                FastBuiltin::SubstrCompare,
                [Zval::Str(h), Zval::Str(n), Zval::Long(off), Zval::Long(len)],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), false),
            (
                FastBuiltin::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Null,
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, *ci),
            (
                FastBuiltin::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Long(len),
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), *ci),
            (FastBuiltin::Ord, [Zval::Str(s)]) if s.len() == 1 => {
                Some(Zval::Long(s.as_bytes()[0] as i64))
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off)]) => {
                Some(substr_value(s, *off, None))
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off), Zval::Null]) => {
                Some(substr_value(s, *off, None))
            }
            (FastBuiltin::Substr, [Zval::Str(s), Zval::Long(off), Zval::Long(len)]) => {
                Some(substr_value(s, *off, Some(*len)))
            }
            (FastBuiltin::HtmlSpecialChars, args) => {
                crate::builtins::html::fast_specialchars(self, args)
            }
            (FastBuiltin::ArrayMerge, [Zval::Arr(a), Zval::Arr(b)])
                if !a.is_empty() && !b.is_empty() =>
            {
                let count = a.len() as u64 + b.len() as u64;
                if count >= crate::builtins::array::HT_MAX_SIZE {
                    return None;
                }
                let mut out = ZArray::with_capacity(count as usize);
                crate::builtins::array::merge_into(&mut out, a);
                crate::builtins::array::merge_into(&mut out, b);
                Some(Zval::arr(out))
            }
            (FastBuiltin::ArrayKeyFirst, [Zval::Arr(a)]) => {
                let mut first = Zval::Null;
                let _ = a.try_for_each_entry(|k, _| {
                    first = match k {
                        Key::Int(i) => Zval::Long(*i),
                        Key::Str(s) => Zval::Str(s.clone()),
                    };
                    Err(())
                });
                Some(first)
            }
            (FastBuiltin::ArrayKeyLast, [Zval::Arr(a)]) => match a.iter().next_back() {
                Some((k, _)) => match &*k {
                    Key::Int(i) => Some(Zval::Long(*i)),
                    Key::Str(s) => Some(Zval::Str(s.clone())),
                },
                None => Some(Zval::Null),
            },
            (FastBuiltin::Explode, [Zval::Str(sep), Zval::Str(s)]) if !sep.is_empty() => {
                Some(explode_value(sep, s, i64::MAX))
            }
            (FastBuiltin::Explode, [Zval::Str(sep), Zval::Str(s), Zval::Long(limit)])
                if !sep.is_empty() =>
            {
                Some(explode_value(sep, s, *limit))
            }
            (FastBuiltin::Implode, [Zval::Str(glue), Zval::Arr(a)])
            | (FastBuiltin::Join, [Zval::Str(glue), Zval::Arr(a)]) => {
                if let Some(joined) = crate::builtins::string::implode_strings(glue, a) {
                    return Some(Zval::Str(joined));
                }
                let mut out = Vec::new();
                let gb = glue.as_bytes();
                let mut first = true;
                let ok = a
                    .try_for_each_entry(|_, v| {
                        if !first && !gb.is_empty() {
                            out.extend_from_slice(gb);
                        }
                        first = false;
                        match v.deref() {
                            Zval::Str(s) => out.extend_from_slice(s.as_bytes()),
                            Zval::Long(l) => {
                                let mut buf = itoa::Buffer::new();
                                out.extend_from_slice(buf.format(l).as_bytes());
                            }
                            Zval::Null | Zval::Bool(false) => {}
                            Zval::Bool(true) => out.push(b'1'),
                            _ => return Err(()),
                        }
                        Ok(())
                    })
                    .is_ok();
                if !ok {
                    return None;
                }
                Some(Zval::Str(ZStr::from(out)))
            }
            (FastBuiltin::FunctionExists, [Zval::Str(s)]) => {
                let raw = s.as_bytes().strip_prefix(b"\\").unwrap_or(s.as_bytes());
                let mut buffer = [0; 128];
                let lc = super::lowercase_lookup_name(raw, &mut buffer);
                // A miss can still resolve a host function or load indexed code.
                (self.functions.contains_key(lc.as_ref())
                    || self.builtin_fns.contains_key(lc.as_ref()))
                .then_some(Zval::Bool(true))
            }
            (FastBuiltin::IsCallable, [Zval::Obj(o)]) if o.ce().magic.invoke.is_some() => {
                Some(Zval::Bool(true))
            }
            (
                FastBuiltin::ClassExists | FastBuiltin::InterfaceExists,
                [Zval::Str(name)] | [Zval::Str(name), Zval::Bool(_)],
            ) => {
                use crate::class::cflags;
                let ce = self.loaded_query_class(name)?;
                Some(Zval::Bool(if builtin == FastBuiltin::ClassExists {
                    ce.flags & (cflags::INTERFACE | cflags::TRAIT) == 0
                } else {
                    ce.flags & cflags::INTERFACE != 0
                }))
            }
            (FastBuiltin::MethodExists, [subject, Zval::Str(method)]) => {
                let ce = match subject {
                    Zval::Obj(o) => o.ce().as_ref(),
                    Zval::Str(name) => self.loaded_query_class(name)?,
                    _ => return None,
                };
                if ce.has_internal_handlers || ce.lcname.as_bytes() == b"closure" {
                    return None;
                }
                let mut buffer = [0; 64];
                let key = super::lowercase_lookup_name(method.as_bytes(), &mut buffer);
                // Only a class-name lookup excludes inherited private methods.
                Some(Zval::Bool(ce.methods.get(key.as_ref()).is_some_and(|f| {
                    matches!(subject, Zval::Obj(_))
                        || f.flags & acc::PRIVATE == 0
                        || f.scope == Some(ce.id)
                })))
            }
            (FastBuiltin::Rawurldecode | FastBuiltin::Urldecode, [Zval::Str(s)])
                if crate::mem::has_string_result_headroom(s.len()) =>
            {
                Some(Zval::Str(crate::builtins::string::url_decode_string(
                    s,
                    builtin == FastBuiltin::Urldecode,
                )))
            }
            (FastBuiltin::Rawurlencode | FastBuiltin::Urlencode, [Zval::Str(s)]) => {
                let enc = crate::builtins::string::url_encode(
                    s.as_bytes(),
                    builtin == FastBuiltin::Rawurlencode,
                );
                Some(Zval::Str(ZStr::from_buffer(enc)))
            }
            (FastBuiltin::ArrayFirst, [Zval::Arr(a)]) => {
                Some(a.first().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (FastBuiltin::ArrayLast, [Zval::Arr(a)]) => {
                Some(a.last().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (
                FastBuiltin::IsA | FastBuiltin::IsSubclassOf,
                [subject, Zval::Str(name), rest @ ..],
            ) => {
                let ce = match (subject, rest) {
                    (Zval::Obj(o), [] | [Zval::Bool(_)]) => o.ce().as_ref(),
                    (Zval::Str(class), [Zval::Bool(true)]) => self.loaded_query_class(class)?,
                    _ => return None,
                };
                Some(Zval::Bool(self.loaded_query_class(name).is_some_and(
                    |target| {
                        (builtin == FastBuiltin::IsA || ce.id != target.id)
                            && ce.instance_of(target)
                    },
                )))
            }
            (FastBuiltin::Intdiv, [Zval::Long(a), Zval::Long(b)])
                if *b != 0 && !(*a == i64::MIN && *b == -1) =>
            {
                Some(Zval::Long(a / b))
            }
            (FastBuiltin::Strtr, [Zval::Str(s), Zval::Arr(map)]) => {
                crate::builtins::string::fast_strtr_map(s, map)
            }
            (FastBuiltin::Strtr, [Zval::Str(s), Zval::Str(from), Zval::Str(to)]) => {
                Some(crate::builtins::string::translate_string(s, from, to))
            }
            (FastBuiltin::Strpbrk, [Zval::Str(s), Zval::Str(chars)]) if !chars.is_empty() => {
                let mask = chars.as_bytes();
                Some(match s.iter().position(|b| mask.contains(b)) {
                    Some(i) => Zval::Str(ZStr::from_slice(&s[i..])),
                    None => Zval::Bool(false),
                })
            }
            (FastBuiltin::MbStrtolower | FastBuiltin::MbStrtoupper, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_case(
                    self,
                    s,
                    None,
                    builtin == FastBuiltin::MbStrtoupper,
                )
            }
            (
                FastBuiltin::MbStrtolower | FastBuiltin::MbStrtoupper,
                [Zval::Str(s), Zval::Str(enc)],
            ) => crate::builtins::mbstring::fast_case(
                self,
                s,
                Some(enc),
                builtin == FastBuiltin::MbStrtoupper,
            ),
            (FastBuiltin::ArrayPad, [Zval::Arr(a), Zval::Long(size), val]) => {
                let len = a.len();
                let target = size.unsigned_abs() as usize;
                if target <= len {
                    return Some(Zval::Arr(a.clone()));
                }
                if target > 4096 {
                    return None;
                }
                let pad = target - len;
                let mut out = ZArray::with_capacity(target);
                if *size < 0 {
                    for _ in 0..pad {
                        out.push((*val).clone());
                    }
                    a.for_each_entry(|k, v| match k {
                        Key::Int(_) => {
                            out.push(v.clone());
                        }
                        Key::Str(_) => out.set(k.clone(), v.clone()),
                    });
                } else {
                    a.for_each_entry(|k, v| match k {
                        Key::Int(_) => {
                            out.push(v.clone());
                        }
                        Key::Str(_) => out.set(k.clone(), v.clone()),
                    });
                    for _ in 0..pad {
                        out.push((*val).clone());
                    }
                }
                Some(Zval::arr(out))
            }
            (FastBuiltin::IsNumeric, [v]) => match v {
                Zval::Long(_) | Zval::Double(_) => Some(Zval::Bool(true)),
                Zval::Str(s) => Some(Zval::Bool(super::ops::is_numeric_string(s))),
                Zval::Null | Zval::Bool(_) | Zval::Arr(_) | Zval::Obj(_) => Some(Zval::Bool(false)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Validate the entire call before binding any CV. A later SEND can
    /// still require a diagnostic, and a miss must leave no new aliases.
    fn try_reference_frame(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        func: FuncRef,
        called_scope: Option<Rc<ClassEntry>>,
        plan: ReferencePlan,
    ) -> bool {
        let [init, sends @ .., _] = site else {
            unreachable!()
        };
        let FuncBody::User(oa) = &func.body else {
            return false;
        };
        if sends.len() > crate::opcode::MAX_ADJACENT_ARGS as usize
            || sends.len() > func.params.len()
            || sends.len() > oa.num_slots as usize
            || oa.is_generator
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return false;
        }
        let caller = &mut self.frames[fi];
        if !caller.can_bind_sends(sends, plan.mask) {
            return false;
        }
        // INIT captures the receiver before a SEND can turn its CV into a reference.
        let this = if init.code == Opcode::InitMethodCall && !func.is_static() {
            match init.op1 {
                Operand::Unused => caller.this.clone(),
                Operand::Cv(i) => {
                    let Zval::Obj(obj) = &caller.slots[i as usize] else {
                        unreachable!()
                    };
                    Some(obj.clone())
                }
                Operand::Tmp(i) => {
                    let Zval::Obj(obj) = std::mem::take(&mut caller.slots[i as usize]) else {
                        unreachable!()
                    };
                    Some(obj)
                }
                _ => unreachable!(),
            }
        } else {
            None
        };
        // Bind and snapshot in source order, including repeated uses of a CV.
        let mut slots = crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize);
        caller.bind_sends(sends, plan.mask, &mut slots);
        let scope = func
            .scope
            .map(|id| self.resolve_scope_ce(fi, id, called_scope.as_ref()));
        let callee = FusedCallee {
            oa: oa.clone(),
            func,
            called_scope: called_scope.or_else(|| scope.clone()),
            scope,
            this,
            closure: None,
        };
        self.push_prepared_frame::<false>(fi, ip, site, callee, slots, plan.entry);
        true
    }

    /// All fallback checks precede this point. Fill the final slot buffer
    /// before reserving the frame so no borrow of the caller spans growth.
    #[inline(always)]
    fn push_fused_frame<const EXTRA: bool>(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        callee: FusedCallee,
    ) {
        let sends = &site[1..site.len() - 1];
        let num_slots = callee.oa.num_slots as usize;
        let mut slots = positional_slots(
            &self.frames[fi],
            sends,
            num_slots + if EXTRA { 1 } else { 0 },
        );
        if EXTRA {
            // Keep the surplus value out of CV/local slots; EXTRA_SCALAR makes
            // func_get_args read this tail slot without allocating Arguments.
            slots.swap(callee.func.num_params(), num_slots);
        }
        let entry = callee.func.positional_entry(sends.len() as u32);
        self.push_prepared_frame::<EXTRA>(fi, ip, site, callee, slots, entry);
    }

    #[inline(always)]
    fn push_prepared_frame<const EXTRA: bool>(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        callee: FusedCallee,
        slots: crate::value_buffer::ValueBuffer,
        entry: u32,
    ) {
        let [init, sends @ .., call] = site else {
            unreachable!()
        };
        let dynamic = init.code == Opcode::InitDynamicCall;
        let implicit_this =
            init.code == Opcode::InitMethodCall && init.op1.is_unused() && !callee.oa.is_generator;
        self.frames[fi].ip = (ip + site.len()) as u32;

        self.frames.push_with(|| {
            let mut f =
                Frame::with_slots_and_scope(callee.func, Some(callee.oa), slots, callee.scope);
            f.ip = entry;
            f.called_scope = callee.called_scope;
            f.this = callee.this;
            if implicit_this {
                f.flags |= fflags::BORROWED_THIS;
            }
            f.num_args = sends.len() as u32;
            if EXTRA {
                f.flags |= fflags::EXTRA_SCALAR;
            }
            f.ret_op = call.result;
            f.call_line = call.line;
            if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                f.flags |= fflags::RESULT_UNUSED;
            }
            if dynamic {
                f.flags |= fflags::DYNAMIC;
            }
            f.closure = callee.closure;
            f
        });
    }

    #[inline]
    fn builtin_events_clear(&self) -> bool {
        !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && (!self.timer.armed() || !self.timer.expired())
    }

    /// Both callers have excluded named arguments before testing binding
    /// and handler state. Nested calls must establish these guards too.
    #[inline(always)]
    pub(super) fn can_dispatch_unnamed_builtin(&self, call: &Call) -> bool {
        call.closure.is_none()
            && call.this.is_none()
            && call.called_scope.is_none()
            && !call.is_ctor
            && !self.exc_handler_call
            && !self.error_handler_call
            && self.exception.is_none()
            && !self.bailout
            && self.sandbox.is_none()
            && self.bundled_function_semantics(&call.func)
    }

    #[inline]
    pub(super) fn prepared_builtin_result(&self, call: &Call) -> Option<Zval> {
        if call.has_named || call.named.is_some() || !self.can_dispatch_unnamed_builtin(call) {
            return None;
        }
        self.prepared_positional_result(&call.func, &call.args)
    }

    /// Keep the pending call intact until the operation accepts its inputs.
    #[inline(always)]
    pub(super) fn prepared_positional_result(&self, func: &FuncRef, args: &[Zval]) -> Option<Zval> {
        let builtin = func.fast_builtin();
        if (builtin.is_none() && func.flags & acc::FAST_STRING_QUERY == 0)
            || self.exiting
            || self.delayed_oom.is_some()
            || self.safepoint.get() != 0
            || !self.builtin_events_clear()
        {
            return None;
        }
        self.eval_prepared_query(func, builtin, args)
    }

    // Ordinary framed calls need neither the query operand scratch space
    // nor the inlined scalar evaluator on their native stack.
    #[inline(never)]
    fn eval_prepared_query(
        &self,
        func: &FuncRef,
        builtin: Option<FastBuiltin>,
        args: &[Zval],
    ) -> Option<Zval> {
        if let Some(builtin) = builtin
            && let Some(value) = with_query_args(args, Some, |args| {
                self.eval_fast_fused_builtin(builtin, args)
            })
        {
            return Some(value);
        }
        if func.flags & acc::FAST_STRING_QUERY != 0
            && let Some(value) =
                crate::builtins::string::fast_string_query(func.name.as_bytes(), args)
            && (!self.timer.armed() || !self.timer.expired())
        {
            return Some(value);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_assignments_use_the_source_cv_and_commit_together() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.execute_source(
            br#"<?php
            class Pair {
                public int $left = 1;
                private int $right = 2;
                function __construct($a, $b) {
                    $this->left = $b;
                    $this->right = $a;
                }
            }
            new Pair(3, 4);
            "#,
            b"constructor.php",
            false,
            true,
        );
        let ce = &vm.classes[b"pair".as_slice()];
        let ctor = ce.magic.ctor.as_ref().unwrap();
        let oa = ctor.op_array().unwrap();
        let receiver = ZObj::from_defaults(ce);
        let init = |args: &[Zval]| {
            vm.init_constructor_properties(0, ctor, oa, &receiver, ConstructorArgs::Prepared(args))
        };
        // The first write is valid. The second would require coercion.
        assert!(init(&[Zval::from("7"), Zval::Long(8)]).is_none());
        assert!(matches!(
            &*receiver.props.borrow(),
            [Zval::Long(1), Zval::Long(2)]
        ));
        assert!(init(&[Zval::Long(7), Zval::Long(8)]).is_some());
        assert!(matches!(
            &*receiver.props.borrow(),
            [Zval::Long(8), Zval::Long(7)]
        ));
    }

    #[test]
    fn empty_constructor_still_checks_parameters_and_rejects_observable_bodies() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.execute_source(
            br#"<?php
            class Blank { function __construct() {} }
            class Typed { function __construct(int $n) {} }
            class Effect { function __construct() { echo "body"; } }
            class Frozen { function __construct(public readonly int $n) {} }
            new Blank; new Typed(1); new Frozen(1);
            "#,
            b"empty.php",
            false,
            true,
        );
        let accepts = |name: &[u8], args: &[Zval]| {
            let ce = &vm.classes[name];
            let ctor = ce.magic.ctor.as_ref().unwrap();
            vm.init_constructor_properties(
                0,
                ctor,
                ctor.op_array().unwrap(),
                &ZObj::from_defaults(ce),
                ConstructorArgs::Prepared(args),
            )
            .is_some()
        };
        assert!(accepts(b"blank", &[]));
        assert!(accepts(b"typed", &[Zval::Long(3)]));
        assert!(!accepts(b"typed", &[]));
        assert!(!accepts(b"typed", &[Zval::from("3")]));
        assert!(!accepts(b"effect", &[]));
        assert!(!accepts(b"frozen", &[Zval::Long(3)]));
    }

    #[test]
    fn reflection_literal_dispatch_works_without_a_user_method_cache() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.execute_source(
            br#"<?php class Target {} $r = new ReflectionClass(Target::class); $r->isInstantiable();"#,
            b"reflection.php", false, true,
        );
        let oa = vm.frame().oa.clone().unwrap();
        let ip = oa
            .ops
            .iter()
            .position(|op| op.code == Opcode::InitMethodCall)
            .unwrap();
        let end = ip + oa.ops[ip].jmp as usize;
        assert!(end > ip);
        assert!(vm.try_method_at(0, ip, &oa.ops[ip..=end]));
        assert_eq!(vm.frames.len(), 1);
        assert_eq!(vm.frame().ip as usize, end + 1);
    }

    #[test]
    fn reflection_queries_keep_user_overrides_and_argument_errors() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class Target {}
            class Custom extends ReflectionClass {
                public function isInstantiable(): bool { return false; }
            }
            function inspectClass($r, $flags) {
                echo (int) $r->isInstantiable();
                try { echo count($r->getAttributes(null, $flags)); }
                catch (ValueError $e) { echo 'E'; }
            }
            $r = new ReflectionClass(Target::class);
            inspectClass($r, 0);
            inspectClass($r, 0);
            inspectClass($r, 1);
            inspectClass(new Custom(Target::class), 0);
            try { $r->getAttributes('MissingFilter', ReflectionAttribute::IS_INSTANCEOF); }
            catch (Error $e) { echo 'A'; }
        "#,
        );
        assert_eq!(vm.take_output(), b"10101E00A");
        assert_eq!(status, 0);
    }
}
