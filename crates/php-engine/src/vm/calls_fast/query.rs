//! Shared borrowed inputs and exact queries for adjacent and prepared calls.

use super::fast_spec::{FastBuiltinSpec, MAX_STRING_INPUTS, Query, VmDispatch};
use super::{FastBuiltin, FuncRef, Op, Operand, ZArray, ZObj, ZStr, Zval};

#[inline(always)]
pub(super) fn send_value<'a>(
    send: &Op,
    slots: &'a [Zval],
    literals: &'a [Zval],
) -> Option<&'a Zval> {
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
pub(super) fn with_query_args<'a, T: 'a>(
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
pub(in crate::vm) fn resolved_query(
    func: &FuncRef,
    sends: &[Op],
    slots: &[Zval],
    literals: &[Zval],
) -> Option<Zval> {
    let builtin = func.fast_builtin()?;
    let spec = builtin.spec();
    let VmDispatch::Query(query) = spec.dispatch else {
        return None;
    };
    if !FastBuiltinSpec::eligible(func)
        || !spec.accepts_fused(sends.len())
        || !func.accepts_positional_values(sends.len())
    {
        return None;
    }
    with_query_args(
        sends,
        |send| send_value(send, slots, literals),
        |args| pure_query(builtin, query, args),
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
    let spec = FastBuiltinSpec::string_query(func, func.fast_builtin(), inputs.len())?;
    let mut values = [const { Zval::Undef }; MAX_STRING_INPUTS];
    let args = values.get_mut(..inputs.len())?;
    for (slot, value) in args.iter_mut().zip(inputs) {
        *slot = match value {
            Zval::Str(s) => Zval::Str(s.clone()),
            Zval::Long(n) => Zval::Long(*n),
            Zval::Null => Zval::Null,
            _ => return None,
        };
    }
    crate::builtins::string::fast_string_query(spec.name, args)
}

/// Pure queries return scalars and never consume a borrowed argument.
#[inline(always)]
pub(super) fn pure_query(builtin: FastBuiltin, query: Query, args: &[&Zval]) -> Option<Zval> {
    match (query, args) {
        (Query::Length, [Zval::Str(s)]) => Some(Zval::Long(s.len() as i64)),
        (Query::Count, [Zval::Arr(a)]) => Some(Zval::Long(a.len() as i64)),
        (Query::KeyExists, [key, subject]) => {
            if !matches!(key, Zval::Long(_) | Zval::Str(_)) {
                return None;
            }
            crate::vm::execute::array_key_exists_fast(subject, key).map(Zval::Bool)
        }
        (Query::StrictSearch { return_key }, [needle, Zval::Arr(a), Zval::Bool(true)]) => {
            strict_search(return_key, needle, a)
        }
        (Query::Position { reverse }, [Zval::Str(h), Zval::Str(n), rest @ ..]) => {
            let offset = match rest {
                [] => 0,
                [Zval::Long(offset)] => *offset,
                _ => return None,
            };
            string_position(h, n, offset, reverse)
        }
        (Query::Contains, [Zval::Str(h), Zval::Str(n)]) => {
            let nb = n.as_bytes();
            let found = match nb {
                [] => true,
                [b0] => memchr::memchr(*b0, h.as_bytes()).is_some(),
                _ => memchr::memmem::find(h.as_bytes(), nb).is_some(),
            };
            Some(Zval::Bool(found))
        }
        (Query::StartsWith, [Zval::Str(h), Zval::Str(n)]) => {
            Some(Zval::Bool(h.as_bytes().starts_with(n.as_bytes())))
        }
        (Query::EndsWith, [Zval::Str(h), Zval::Str(n)]) => {
            Some(Zval::Bool(h.as_bytes().ends_with(n.as_bytes())))
        }
        (Query::Predicate, [value]) => builtin
            .typecheck_mask()
            .map(|mask| Zval::Bool(crate::vm::typecheck::plain_type_mask(value) & mask != 0)),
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
pub(super) fn strict_search(return_key: bool, needle: &Zval, array: &ZArray) -> Option<Zval> {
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
    fn scan(array: &ZArray, return_key: bool, matches: impl Fn(&Zval) -> bool) -> Zval {
        let found = |value: &Zval| match value {
            Zval::Ref(r) => matches_reference(r, &matches),
            value => matches(value),
        };
        if return_key {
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
                return_key,
                move |v| matches!(v, Zval::Str(s) if equal(s)),
            ))
        }
        Zval::Long(n) => {
            let n = *n;
            Some(scan(
                array,
                return_key,
                move |v| matches!(v, Zval::Long(i) if *i == n),
            ))
        }
        Zval::Null | Zval::Bool(_) | Zval::Double(_) | Zval::Obj(_) => {
            Some(scan(array, return_key, |value| match (needle, value) {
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

#[inline]
pub(crate) fn unary_scalar_bound(builtin: FastBuiltin, len: usize) -> Option<usize> {
    builtin.spec().unary_scalar_bound(len)
}
