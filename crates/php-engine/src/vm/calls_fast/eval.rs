//! Guarded operations on borrowed builtin arguments.

use super::fast_spec::{Other, Short, VmDispatch};
use super::query::pure_query;
use super::{FastBuiltin, Key, Vm, ZArray, ZStr, Zval, acc};
use crate::builtins::string::{explode_value, substr_value};
use crate::class::ClassEntry;
use std::rc::Rc;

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
fn trim_string(left: bool, right: bool, s: &ZStr, rest: &[&Zval]) -> Option<Zval> {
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
    if left {
        while bytes.first().is_some_and(trim) {
            bytes = &bytes[1..];
        }
    }
    if right {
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
        let spec = builtin.spec();
        if !spec.accepts_fused(args.len()) {
            return None;
        }
        match spec.dispatch {
            VmDispatch::Captures => {
                let [Zval::Str(pattern), Zval::Str(subject)] = args else {
                    return None;
                };
                crate::builtins::pcre::fast_preg_match_2(self, pattern, subject.as_bytes())
            }
            VmDispatch::Query(query) => pure_query(builtin, query, args),
            VmDispatch::Short(op) => self.eval_short_builtin(op, args),
            VmDispatch::Other(op) => self.eval_other_builtin(op, args),
            VmDispatch::Direct => None,
        }
    }

    // Keep common exact calls out of the general evaluator's scratch space.
    // The JIT, adjacent sends and prepared calls all use the same guards.
    #[inline(never)]
    fn eval_short_builtin(&self, op: Short, args: &[&Zval]) -> Option<Zval> {
        match (op, args) {
            (Short::Utf8 { check }, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_utf8_query(self, s, None, check)
            }
            (Short::Utf8 { check }, [Zval::Str(s), Zval::Str(enc)]) => {
                crate::builtins::mbstring::fast_utf8_query(self, s, Some(enc), check)
            }
            (Short::GetClass, [Zval::Obj(o)]) => Some(Zval::Str(o.ce().name.clone())),
            (Short::Lowercase, [Zval::Str(s)]) => Some(Zval::Str(s.to_ascii_lowercase())),
            (Short::Uppercase, [Zval::Str(s)]) => Some(Zval::Str(s.ascii_uppercase())),
            (Short::Trim { left, right }, [Zval::Str(s), rest @ ..]) => {
                trim_string(left, right, s, rest)
            }
            (Short::Replace, [Zval::Str(search), Zval::Str(replace), Zval::Str(subject)]) => {
                crate::builtins::string::fast_str_replace(search, replace, subject)
            }
            (Short::ArrayValues, [Zval::Arr(a)]) => {
                Some(crate::builtins::array::array_values_from(a.clone()))
            }
            (Short::ArrayKeys, [Zval::Arr(a)]) => Some(array_keys(a)),
            _ => None,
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
        let key = crate::vm::lowercase_lookup_name(raw, &mut buffer);
        self.classes.get(key.as_ref()).map(Rc::as_ref)
    }

    #[inline(never)]
    fn eval_other_builtin(&self, op: Other, args: &[&Zval]) -> Option<Zval> {
        match (op, args) {
            (Other::NumberFormat, _) => crate::builtins::string::fast_number_format(args),
            (Other::Microtime, [Zval::Bool(true)]) => {
                let d = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                Some(Zval::Double(d.as_secs_f64()))
            }
            (
                Other::Span { .. } | Other::SubstrCount,
                [Zval::Str(s), Zval::Str(needle), rest @ ..],
            ) => {
                let (offset, length) = match rest {
                    [] => (0, None),
                    [Zval::Long(n)] | [Zval::Long(n), Zval::Null] => (*n, None),
                    [Zval::Long(n), Zval::Long(len)] => (*n, Some(*len)),
                    _ => return None,
                };
                let Other::Span { accept } = op else {
                    return crate::builtins::string::count_substrings(
                        s.as_bytes(),
                        needle.as_bytes(),
                        offset,
                        length,
                    )
                    .ok()
                    .map(Zval::Long);
                };
                let size = crate::builtins::string::byte_span(
                    s.as_bytes(),
                    needle.as_bytes(),
                    offset,
                    length,
                    accept,
                );
                Some(Zval::Long(size as i64))
            }
            (Other::SubstrCompare, [Zval::Str(h), Zval::Str(n), Zval::Long(off)]) => {
                fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, false)
            }
            (
                Other::SubstrCompare,
                [Zval::Str(h), Zval::Str(n), Zval::Long(off), Zval::Long(len)],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), false),
            (
                Other::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Null,
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, None, *ci),
            (
                Other::SubstrCompare,
                [
                    Zval::Str(h),
                    Zval::Str(n),
                    Zval::Long(off),
                    Zval::Long(len),
                    Zval::Bool(ci),
                ],
            ) => fast_substr_compare(h.as_bytes(), n.as_bytes(), *off, Some(*len), *ci),
            (Other::Ord, [Zval::Str(s)]) if s.len() == 1 => {
                Some(Zval::Long(s.as_bytes()[0] as i64))
            }
            (Other::Substr, [Zval::Str(s), Zval::Long(off)]) => Some(substr_value(s, *off, None)),
            (Other::Substr, [Zval::Str(s), Zval::Long(off), Zval::Null]) => {
                Some(substr_value(s, *off, None))
            }
            (Other::Substr, [Zval::Str(s), Zval::Long(off), Zval::Long(len)]) => {
                Some(substr_value(s, *off, Some(*len)))
            }
            (Other::HtmlSpecialChars, args) => crate::builtins::html::fast_specialchars(self, args),
            (Other::ArrayMerge, [Zval::Arr(a), Zval::Arr(b)]) if !a.is_empty() && !b.is_empty() => {
                let count = a.len() as u64 + b.len() as u64;
                if count >= crate::builtins::array::HT_MAX_SIZE {
                    return None;
                }
                let mut out = ZArray::with_capacity(count as usize);
                crate::builtins::array::merge_into(&mut out, a);
                crate::builtins::array::merge_into(&mut out, b);
                Some(Zval::arr(out))
            }
            (Other::ArrayKeyFirst, [Zval::Arr(a)]) => {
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
            (Other::ArrayKeyLast, [Zval::Arr(a)]) => match a.iter().next_back() {
                Some((k, _)) => match &*k {
                    Key::Int(i) => Some(Zval::Long(*i)),
                    Key::Str(s) => Some(Zval::Str(s.clone())),
                },
                None => Some(Zval::Null),
            },
            (Other::Explode, [Zval::Str(sep), Zval::Str(s)]) if !sep.is_empty() => {
                Some(explode_value(sep, s, i64::MAX))
            }
            (Other::Explode, [Zval::Str(sep), Zval::Str(s), Zval::Long(limit)])
                if !sep.is_empty() =>
            {
                Some(explode_value(sep, s, *limit))
            }
            (Other::Implode, [Zval::Str(glue), Zval::Arr(a)]) => {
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
            (Other::FunctionExists, [Zval::Str(s)]) => {
                let raw = s.as_bytes().strip_prefix(b"\\").unwrap_or(s.as_bytes());
                let mut buffer = [0; 128];
                let lc = crate::vm::lowercase_lookup_name(raw, &mut buffer);
                // A miss can still resolve a host function or load indexed code.
                (self.functions.contains_key(lc.as_ref())
                    || self.builtin_fns.contains_key(lc.as_ref()))
                .then_some(Zval::Bool(true))
            }
            (Other::IsCallable, [Zval::Obj(o)]) if o.ce().magic.invoke.is_some() => {
                Some(Zval::Bool(true))
            }
            (
                Other::ClassExists { interface },
                [Zval::Str(name)] | [Zval::Str(name), Zval::Bool(_)],
            ) => {
                use crate::class::cflags;
                let ce = self.loaded_query_class(name)?;
                Some(Zval::Bool(if !interface {
                    ce.flags & (cflags::INTERFACE | cflags::TRAIT) == 0
                } else {
                    ce.flags & cflags::INTERFACE != 0
                }))
            }
            (Other::MethodExists, [subject, Zval::Str(method)]) => {
                let ce = match subject {
                    Zval::Obj(o) => o.ce().as_ref(),
                    Zval::Str(name) => self.loaded_query_class(name)?,
                    _ => return None,
                };
                if ce.has_internal_handlers
                    || ce.lcname.as_bytes() == crate::builtins::funcs::CLOSURE.name.as_bytes()
                {
                    return None;
                }
                let mut buffer = [0; 64];
                let key = crate::vm::lowercase_lookup_name(method.as_bytes(), &mut buffer);
                // Only a class-name lookup excludes inherited private methods.
                Some(Zval::Bool(ce.methods.get(key.as_ref()).is_some_and(|f| {
                    matches!(subject, Zval::Obj(_))
                        || f.flags & acc::PRIVATE == 0
                        || f.scope == Some(ce.id)
                })))
            }
            (Other::UrlDecode { plus }, [Zval::Str(s)])
                if crate::mem::has_string_result_headroom(s.len()) =>
            {
                Some(Zval::Str(crate::builtins::string::url_decode_string(
                    s, plus,
                )))
            }
            (Other::UrlEncode { raw }, [Zval::Str(s)]) => {
                let enc = crate::builtins::string::url_encode(s.as_bytes(), raw);
                Some(Zval::Str(ZStr::from_buffer(enc)))
            }
            (Other::ArrayFirst, [Zval::Arr(a)]) => {
                Some(a.first().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (Other::ArrayLast, [Zval::Arr(a)]) => {
                Some(a.last().map(|(_, v)| v.deref()).unwrap_or(Zval::Null))
            }
            (Other::InstanceOf { allow_same }, [subject, Zval::Str(name), rest @ ..]) => {
                let ce = match (subject, rest) {
                    (Zval::Obj(o), [] | [Zval::Bool(_)]) => o.ce().as_ref(),
                    (Zval::Str(class), [Zval::Bool(true)]) => self.loaded_query_class(class)?,
                    _ => return None,
                };
                Some(Zval::Bool(self.loaded_query_class(name).is_some_and(
                    |target| (allow_same || ce.id != target.id) && ce.instance_of(target),
                )))
            }
            (Other::Intdiv, [Zval::Long(a), Zval::Long(b)])
                if *b != 0 && !(*a == i64::MIN && *b == -1) =>
            {
                Some(Zval::Long(a / b))
            }
            (Other::Strtr, [Zval::Str(s), Zval::Arr(map)]) => {
                crate::builtins::string::fast_strtr_map(s, map)
            }
            (Other::Strtr, [Zval::Str(s), Zval::Str(from), Zval::Str(to)]) => {
                Some(crate::builtins::string::translate_string(s, from, to))
            }
            (Other::Strpbrk, [Zval::Str(s), Zval::Str(chars)]) if !chars.is_empty() => {
                let mask = chars.as_bytes();
                Some(match s.iter().position(|b| mask.contains(b)) {
                    Some(i) => Zval::Str(ZStr::from_slice(&s[i..])),
                    None => Zval::Bool(false),
                })
            }
            (Other::MbCase { upper }, [Zval::Str(s)]) => {
                crate::builtins::mbstring::fast_case(self, s, None, upper)
            }
            (Other::MbCase { upper }, [Zval::Str(s), Zval::Str(enc)]) => {
                crate::builtins::mbstring::fast_case(self, s, Some(enc), upper)
            }
            (Other::ArrayPad, [Zval::Arr(a), Zval::Long(size), val]) => {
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
            (Other::IsNumeric, [v]) => match v {
                Zval::Long(_) | Zval::Double(_) => Some(Zval::Bool(true)),
                Zval::Str(s) => Some(Zval::Bool(crate::vm::ops::is_numeric_string(s))),
                Zval::Null | Zval::Bool(_) | Zval::Arr(_) | Zval::Obj(_) => Some(Zval::Bool(false)),
                _ => None,
            },
            _ => None,
        }
    }
}
