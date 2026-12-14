//! Operators and conversions (`zend_operators.c`).

#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::{E, Vm};
use crate::array::{Key, ZArray};
use crate::byte_buffer::ByteBuffer;
use crate::opcode::Opcode;
use crate::zval::{ZStr, Zval};

thread_local! {
    /// Arrays currently being compared, mirroring `GC_PROTECT_RECURSION`.
    static COMPARING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

const MAX_COMPARISON_DEPTH: usize = 512;

/// Result of `_is_numeric_string_ex`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    Long(i64),
    Double(f64),
}

#[derive(Clone, Copy, Debug)]
pub struct NumInfo {
    pub num: Num,
    /// trailing garbage was present (allow_errors)
    pub trailing: bool,
    /// integer overflow direction (-1/1), 0 if none
    pub oflow: i32,
}

#[inline]
fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Parse the longest decimal float prefix (`zend_strtod`): returns the
/// value and the number of bytes consumed (0 if no number).
pub fn strtod_prefix(b: &[u8]) -> (f64, usize) {
    let mut i = 0;
    let n = b.len();
    if i < n && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ds = i;
    while i < n && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - ds;
    if i < n && b[i] == b'.' {
        let mut j = i + 1;
        while j < n && b[j].is_ascii_digit() {
            j += 1;
        }
        digits += j - i - 1;
        if digits > 0 {
            i = j;
        }
    }
    if digits == 0 {
        return (0.0, 0);
    }
    if i < n && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < n && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if j < n && b[j].is_ascii_digit() {
            while j < n && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let s = std::str::from_utf8(&b[..i]).unwrap_or("0");
    (s.parse::<f64>().unwrap_or(0.0), i)
}

/// `_is_numeric_string_ex`.
pub fn is_numeric_str(s: &[u8], allow_errors: bool) -> Option<NumInfo> {
    let mut i = 0;
    let n = s.len();
    if n == 0 {
        return None;
    }
    while i < n && is_ws(s[i]) {
        i += 1;
    }
    let start = i;
    let mut p = i;
    if p < n && (s[p] == b'-' || s[p] == b'+') {
        p += 1;
    }
    let neg = start < n && s[start] == b'-';
    let mut is_double = false;
    let mut oflow = 0;
    let end;
    if p < n && s[p].is_ascii_digit() {
        // skip leading zeros
        let mut q = p;
        while q < n && s[q] == b'0' {
            q += 1;
        }
        let digit_start = q;
        while q < n && s[q].is_ascii_digit() {
            q += 1;
        }
        let ndigits = q - digit_start;
        let mut e = q;
        if q < n && s[q] == b'.' {
            is_double = true;
        } else if q < n && (s[q] == b'e' || s[q] == b'E') {
            let mut k = q + 1;
            if k < n && (s[k] == b'-' || s[k] == b'+') {
                k += 1;
            }
            if k < n && s[k].is_ascii_digit() {
                is_double = true;
            }
        }
        if !is_double && ndigits >= 20 {
            is_double = true;
            oflow = if neg { -1 } else { 1 };
        }
        if is_double {
            let (_, used) = strtod_prefix(&s[start..]);
            e = start + used;
        }
        end = e;
        if !is_double && ndigits == 19 {
            // compare with LONG_MIN digits "9223372036854775808"
            let d = &s[digit_start..q];
            let lim = b"9223372036854775808";
            let cmp = d.cmp(lim);
            if !(cmp == std::cmp::Ordering::Less || (cmp == std::cmp::Ordering::Equal && neg)) {
                is_double = true;
                oflow = if neg { -1 } else { 1 };
            }
        }
    } else if p + 1 < n + 1 && p < n && s[p] == b'.' && p + 1 < n && s[p + 1].is_ascii_digit() {
        is_double = true;
        let (_, used) = strtod_prefix(&s[start..]);
        end = start + used;
    } else {
        return None;
    }
    let mut trailing = false;
    if end != n {
        let mut k = end;
        while k < n && is_ws(s[k]) {
            k += 1;
        }
        if k != n {
            if !allow_errors {
                return None;
            }
            trailing = true;
        }
    }
    let num = if is_double {
        let (d, _) = strtod_prefix(&s[start..]);
        Num::Double(d)
    } else {
        // parse integer (fits by construction)
        let mut v: i64 = 0;
        let digits = &s[p..end];
        for &c in digits {
            if !c.is_ascii_digit() {
                break;
            }
            v = v.wrapping_mul(10).wrapping_add((c - b'0') as i64);
        }
        Num::Long(if neg { v.wrapping_neg() } else { v })
    };
    Some(NumInfo {
        num,
        trailing,
        oflow,
    })
}

#[inline]
pub fn fits_long(d: f64) -> bool {
    d.is_nan() || (-9223372036854775808.0..9223372036854775808.0).contains(&d)
}

/// `zend_dval_to_lval_slow`: modular conversion.
pub fn dval_to_lval_mod(d: f64) -> i64 {
    let two64 = 18446744073709551616.0f64;
    let mut dmod = d % two64;
    if dmod < 0.0 {
        dmod += two64;
    }
    dmod as u64 as i64
}

/// Silent `zend_dval_to_lval_silent`.
pub fn dval_to_lval_silent(d: f64) -> i64 {
    if !d.is_finite() {
        0
    } else if !fits_long(d) {
        dval_to_lval_mod(d)
    } else {
        d as i64
    }
}

pub fn dval_to_lval_cap(d: f64) -> i64 {
    if !d.is_finite() {
        0
    } else if !fits_long(d) {
        if d > 0.0 { i64::MAX } else { i64::MIN }
    } else {
        d as i64
    }
}

/// Silent conversion to int (no diagnostics).
pub fn to_long(v: &Zval) -> i64 {
    match v {
        Zval::Undef | Zval::Null | Zval::Bool(false) => 0,
        Zval::Bool(true) => 1,
        Zval::Long(l) => *l,
        Zval::Double(d) => dval_to_lval_silent(*d),
        Zval::Str(s) => match is_numeric_str(s, true) {
            None => 0,
            Some(NumInfo {
                num: Num::Long(l), ..
            }) => l,
            Some(NumInfo {
                num: Num::Double(d),
                ..
            }) => dval_to_lval_cap(d),
        },
        Zval::Arr(a) => (!a.is_empty()) as i64,
        Zval::Obj(_) => 1,
        Zval::Resource(r) => r.id,
        Zval::Indirect(property) => i64::from(property.type_info()),
        Zval::Ref(r) => to_long(&r.borrow()),
    }
}

/// Silent conversion to float.
pub fn to_double(v: &Zval) -> f64 {
    match v {
        Zval::Undef | Zval::Null | Zval::Bool(false) => 0.0,
        Zval::Bool(true) => 1.0,
        Zval::Long(l) => *l as f64,
        Zval::Double(d) => *d,
        Zval::Str(s) => strtod_prefix(skip_ws(s)).0,
        Zval::Arr(a) => (!a.is_empty()) as i64 as f64,
        Zval::Obj(_) => 1.0,
        Zval::Resource(r) => r.id as f64,
        Zval::Indirect(property) => f64::from(property.type_info()),
        Zval::Ref(r) => to_double(&r.borrow()),
    }
}

fn skip_ws(s: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < s.len() && is_ws(s[i]) {
        i += 1;
    }
    &s[i..]
}

/// `zend_is_true` without diagnostics.
pub fn truthy(v: &Zval) -> bool {
    match v {
        Zval::Undef | Zval::Null | Zval::Indirect(_) => false,
        Zval::Bool(b) => *b,
        Zval::Long(l) => *l != 0,
        Zval::Double(d) => *d != 0.0,
        Zval::Str(s) => !(s.is_empty() || s.as_bytes() == b"0"),
        Zval::Arr(a) => !a.is_empty(),
        Zval::Obj(o) => {
            // zend_object_is_true -> cast_object(_IS_BOOL); the hook is pure
            // (no vm access needed)
            crate::builtins::classes::object_bool_cast(o)
        }
        Zval::Resource(_) => true,
        Zval::Ref(r) => truthy(&r.borrow()),
    }
}

/// `zend_is_identical`.
pub fn is_identical(vm: &mut Vm, a: &Zval, b: &Zval) -> bool {
    match (a, b) {
        (Zval::Ref(r), _) => {
            let a = r.borrow();
            is_identical(vm, &a, b)
        }
        (_, Zval::Ref(r)) => {
            let b = r.borrow();
            is_identical(vm, a, &b)
        }
        (Zval::Undef | Zval::Null, Zval::Undef | Zval::Null) => true,
        (Zval::Bool(x), Zval::Bool(y)) => x == y,
        (Zval::Long(x), Zval::Long(y)) => x == y,
        (Zval::Double(x), Zval::Double(y)) => x == y,
        (Zval::Str(x), Zval::Str(y)) => x == y,
        (Zval::Arr(x), Zval::Arr(y)) => {
            if ArrayHandle::ptr_eq(x, y) {
                return true;
            }
            // zend_hash_compare checks GC_IS_RECURSIVE before the element
            // count, so a cycle is an error even when the lengths differ
            let id = ArrayHandle::as_ptr(x) as usize;
            if COMPARING.with(|c| c.borrow().contains(&id)) {
                vm.plain_error("Nesting level too deep - recursive dependency?");
                return false;
            }
            if COMPARING.with(|c| c.borrow().len() >= MAX_COMPARISON_DEPTH) {
                vm.plain_error("Maximum call stack size reached during comparison");
                return false;
            }
            if x.len() != y.len() {
                return false;
            }
            // same order, same keys, identical values; like zend_hash_compare,
            // a cycle back into an array under comparison is an error
            COMPARING.with(|c| c.borrow_mut().push(id));
            let r = x.iter().zip(y.iter()).all(|((ka, va), (kb, vb))| {
                // hash_zval_identical_function dereferences first: a Ref to an
                // array is compared as that array, so the recursion guard of
                // the inner array is what reports the cycle
                let va = va.deref();
                let vb = vb.deref();
                *ka == *kb && is_identical(vm, &va, &vb)
            });
            COMPARING.with(|c| c.borrow_mut().pop());
            r
        }
        (Zval::Obj(x), Zval::Obj(y)) => crate::object::ZObj::ptr_eq(x, y),
        (Zval::Resource(x), Zval::Resource(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

pub fn long_to_bytes(l: i64) -> Vec<u8> {
    l.to_string().into_bytes()
}

/// Render directly into an owned PHP buffer, without adopting a temporary Vec.
pub fn long_to_buffer(l: i64) -> ByteBuffer {
    // i64::to_string reserved 19 digits plus a negative sign, even for short values.
    // Retain that capacity: echo/string conversions can expose its peak charge.
    let mut bytes = ByteBuffer::with_capacity(19 + usize::from(l < 0));
    bytes.extend_from_slice(itoa::Buffer::new().format(l).as_bytes());
    bytes
}

/// Concatenations that require neither PHP callbacks nor diagnostics.
pub(super) fn plain_concat(a: &Zval, b: &Zval) -> Option<ZStr> {
    use Zval::{Long, Str};
    let mut left = itoa::Buffer::new();
    let mut right = itoa::Buffer::new();
    Some(match (a, b) {
        (Str(x), Str(y)) => ZStr::concat_exact(x, y),
        (Str(s), Long(n)) | (Long(n), Str(s)) if s.is_empty() => ZStr::from_integer(*n),
        (Str(s), Long(n)) => ZStr::concat_bytes(s, right.format(*n).as_bytes(), s.is_valid_utf8()),
        (Long(n), Str(s)) => ZStr::concat_bytes(left.format(*n).as_bytes(), s, s.is_valid_utf8()),
        (Long(x), Long(y)) => ZStr::concat_bytes(
            left.format(*x).as_bytes(),
            right.format(*y).as_bytes(),
            true,
        ),
        _ => return None,
    })
}

/// The compiler and executor use the same allocation boundary for byte ops.
#[derive(Clone, Copy)]
pub(crate) enum StringBitwise {
    Or,
    And,
    Xor,
}

impl StringBitwise {
    pub(crate) fn apply(self, left: &[u8], right: &[u8]) -> ByteBuffer {
        let (long, short) = if left.len() >= right.len() {
            (left, right)
        } else {
            (right, left)
        };
        let mut result = ByteBuffer::from_slice(match self {
            Self::Or => long,
            Self::And | Self::Xor => short,
        });
        match self {
            Self::Or => {
                for (byte, other) in result.iter_mut().zip(short) {
                    *byte |= other;
                }
            }
            Self::And => {
                for (byte, other) in result.iter_mut().zip(long) {
                    *byte &= other;
                }
            }
            Self::Xor => {
                for (byte, other) in result.iter_mut().zip(long) {
                    *byte ^= other;
                }
            }
        }
        result
    }
}

/// `zend_binary_strcmp` normalized to -1/0/1.
pub fn strcmp_norm(a: &[u8], b: &[u8]) -> i32 {
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

#[inline]
fn threeway(a: f64, b: f64) -> i32 {
    if a == b {
        0
    } else if a < b {
        -1
    } else {
        1
    }
}

/// `zendi_smart_strcmp`.
pub fn smart_strcmp(s1: &[u8], s2: &[u8]) -> i32 {
    if let (Some(n1), Some(n2)) = (is_numeric_str(s1, false), is_numeric_str(s2, false)) {
        let d1 = match n1.num {
            Num::Double(d) => d,
            Num::Long(l) => l as f64,
        };
        let d2 = match n2.num {
            Num::Double(d) => d,
            Num::Long(l) => l as f64,
        };
        if n1.oflow != 0 && n1.oflow == n2.oflow && d1 - d2 == 0.0 {
            return strcmp_norm(s1, s2);
        }
        match (n1.num, n2.num) {
            (Num::Long(a), Num::Long(b)) => {
                return if a > b {
                    1
                } else if a < b {
                    -1
                } else {
                    0
                };
            }
            (Num::Long(_), Num::Double(_)) => {
                if n2.oflow != 0 {
                    return -n2.oflow;
                }
            }
            (Num::Double(_), Num::Long(_)) => {
                if n1.oflow != 0 {
                    return n1.oflow;
                }
            }
            (Num::Double(a), Num::Double(b)) => {
                if a == b && !a.is_finite() {
                    return strcmp_norm(s1, s2);
                }
            }
        }
        let diff = d1 - d2;
        return if diff > 0.0 {
            1
        } else if diff < 0.0 {
            -1
        } else {
            0
        };
    }
    strcmp_norm(s1, s2)
}

/// Only an uninterrupted carry through the whole input adds a byte.
fn increment_prefix(s: &[u8]) -> &'static [u8] {
    if !s.iter().rev().all(|c| matches!(c, b'z' | b'Z' | b'9')) {
        return b"";
    }
    match s.first() {
        Some(b'z') => b"a",
        Some(b'Z') => b"A",
        _ => b"1",
    }
}

/// A non-alphanumeric byte stops the carry, leaving the prefix intact.
fn increment_suffix(bytes: &mut [u8]) {
    for byte in bytes.iter_mut().rev() {
        match *byte {
            b'z' => *byte = b'a',
            b'Z' => *byte = b'A',
            b'9' => *byte = b'0',
            _ => {
                if byte.is_ascii_alphanumeric() {
                    *byte += 1;
                }
                break;
            }
        }
    }
}

/// `zend_string_increment` (perl-style "a" -> "b", "Az" -> "Ba").
pub fn str_increment(s: &[u8]) -> ByteBuffer {
    let prefix = increment_prefix(s);
    let mut bytes = ByteBuffer::with_capacity(prefix.len() + s.len());
    bytes.extend_from_slice(prefix);
    bytes.extend_from_slice(s);
    increment_suffix(&mut bytes[prefix.len()..]);
    bytes
}

/// Build the result in its final PHP allocation, including any carry byte.
pub(crate) fn increment_string(s: &[u8]) -> ZStr {
    let prefix = increment_prefix(s);
    let mut result = ZStr::concat_bytes(prefix, s, false);
    increment_suffix(&mut result.unique_bytes_mut()[prefix.len()..]);
    result
}

/// Fast-path truthiness check that returns `None` for values requiring the VM's
/// diagnostic or internal-handler slow path (`NAN`, `Ref`, `Resource`, internal
/// object handlers). Keeps fast paths aligned with `Vm::is_true()`.
#[inline]
pub(crate) fn pure_truthy(v: &Zval) -> Option<bool> {
    match v {
        Zval::Undef | Zval::Null => Some(false),
        Zval::Bool(b) => Some(*b),
        Zval::Long(n) => Some(*n != 0),
        Zval::Double(d) if !d.is_nan() => Some(*d != 0.0),
        Zval::Str(s) => Some(!s.is_empty() && s.as_bytes() != b"0"),
        Zval::Arr(a) => Some(!a.is_empty()),
        Zval::Obj(o) if !o.ce().has_internal_handlers => Some(true),
        _ => None,
    }
}

impl Vm<'_> {
    /// `zend_is_true` (8.5 warns when NAN is coerced).
    pub fn is_true(&mut self, v: &Zval) -> bool {
        if let Zval::Double(d) = v
            && d.is_nan()
        {
            self.warn("unexpected NAN value was coerced to bool");
        }
        truthy(v)
    }

    /// `zend_dval_to_lval` with the 8.5 out-of-range warning.
    pub fn dval_to_lval(&mut self, d: f64) -> i64 {
        if !d.is_finite() {
            self.warn(format!(
                "The float {} is not representable as an int, cast occurred",
                super::fmt::format_double_repr(d, -1)
            ));
            0
        } else if !fits_long(d) {
            self.warn(format!(
                "The float {} is not representable as an int, cast occurred",
                super::fmt::format_double_repr(d, -1)
            ));
            dval_to_lval_mod(d)
        } else {
            d as i64
        }
    }

    /// `zend_dval_to_lval_safe`: also deprecates fractional parts.
    pub fn dval_to_lval_safe(&mut self, d: f64) -> i64 {
        let l = self.dval_to_lval(d);
        if (l as f64) != d && fits_long(d) {
            self.deprecated(format!(
                "Implicit conversion from float {} to int loses precision",
                super::fmt::format_double_repr(d, -1)
            ));
        }
        l
    }

    /// `(int)` cast (`zval_get_long` with cast diagnostics).
    pub fn to_long_cast(&mut self, v: &Zval) -> i64 {
        match v {
            Zval::Double(d) => self.dval_to_lval(*d),
            Zval::Str(s) => match is_numeric_str(s, true) {
                None => 0,
                Some(NumInfo {
                    num: Num::Long(l), ..
                }) => l,
                // zval_get_long_func: a string float saturates silently
                Some(NumInfo {
                    num: Num::Double(d),
                    ..
                }) => dval_to_lval_cap(d),
            },
            Zval::Obj(o) => {
                // cast_object(IS_LONG)
                if let Some(v @ (Zval::Long(_) | Zval::Double(_))) =
                    crate::builtins::classes::object_cast_number(
                        self,
                        o,
                        crate::builtins::classes::NumWant::Long,
                    )
                {
                    return to_long(&v);
                }
                self.warn(format!(
                    "Object of class {} could not be converted to int",
                    o.class_name().c_str()
                ));
                1
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.to_long_cast(&v)
            }
            v => to_long(v),
        }
    }

    pub fn to_double_cast(&mut self, v: &Zval) -> f64 {
        match v {
            Zval::Obj(o) => {
                if let Some(v @ (Zval::Long(_) | Zval::Double(_))) =
                    crate::builtins::classes::object_cast_number(
                        self,
                        o,
                        crate::builtins::classes::NumWant::Double,
                    )
                {
                    return to_double(&v);
                }
                self.warn(format!(
                    "Object of class {} could not be converted to float",
                    o.class_name().c_str()
                ));
                1.0
            }
            Zval::Str(s) => {
                let t = skip_ws(s);
                strtod_prefix(t).0
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.to_double_cast(&v)
            }
            v => to_double(v),
        }
    }

    /// `zval_get_string`: string conversion with diagnostics and __toString.
    /// Returns None when an exception was thrown.
    pub fn to_zstr(&mut self, v: &Zval) -> Option<ZStr> {
        Some(match v {
            Zval::Str(s) => s.clone(),
            Zval::Undef | Zval::Null | Zval::Bool(false) => ZStr::empty(),
            Zval::Bool(true) => ZStr::from("1"),
            Zval::Long(l) => ZStr::from_integer(*l),
            Zval::Double(d) => {
                if d.is_nan() {
                    self.warn("unexpected NAN value was coerced to string");
                }
                ZStr::from(super::fmt::format_double_prec(*d, self.precision))
            }
            Zval::Arr(_) => {
                self.warn("Array to string conversion");
                if self.exception.is_some() {
                    return None;
                }
                ZStr::from("Array")
            }
            Zval::Obj(o) => return self.object_to_string(o),
            Zval::Resource(r) => ZStr::from(format!("Resource id #{}", r.id)),
            Zval::Indirect(property) => {
                ZStr::from(format!("Resource id #{}", property.type_info()))
            }
            Zval::Ref(r) => {
                let v = r.get();
                return self.to_zstr(&v);
            }
        })
    }

    /// Convert a borrowed array element without keeping a bucket version or
    /// adding an extra PHP object owner through __toString. The one object
    /// handle acquired by the projection becomes the method's existing $this
    /// pin; it is moved into the call rather than cloned a second time.
    pub(crate) fn array_entry_to_zstr(
        &mut self,
        entry: &crate::array::EntryCursor<'_>,
    ) -> Option<ZStr> {
        enum Input {
            Value(Zval),
            Array,
            Object(crate::object::ZObj),
        }
        let input = entry.query(|_, value| match value {
            Zval::Arr(_) => Input::Array,
            Zval::Obj(object) => Input::Object(object.clone()),
            Zval::Ref(reference) => Input::Value(reference.get()),
            value => Input::Value(value.clone()),
        })?;
        match input {
            Input::Value(value) => self.to_zstr(&value),
            Input::Array => {
                self.warn("Array to string conversion");
                self.exception.is_none().then(|| ZStr::from("Array"))
            }
            Input::Object(object) => {
                // Try the native cast before invoking a user-defined __toString.
                if let Some(result) = crate::builtins::classes::object_cast_string(self, &object) {
                    return result;
                }
                let class = object.ce().clone();
                let Some(function) = class.magic.tostring.clone() else {
                    drop(object);
                    if self.exception.is_none() {
                        self.plain_error(format!(
                            "Object of class {} could not be converted to string",
                            class.name.c_str()
                        ));
                    }
                    return None;
                };
                let result = self.call_method_func(object, function, Vec::new())?;
                match result.deref() {
                    Zval::Str(string) => Some(string),
                    other => {
                        if self.exception.is_none() {
                            self.plain_error(format!("{}::__toString(): Return value must be of type string, {} returned", class.name.c_str(), other.value_name()));
                        }
                        None
                    }
                }
            }
        }
    }

    /// String conversion for internal use (no warnings, no user code).
    pub fn zval_to_bytes_silent(&self, v: &Zval) -> Vec<u8> {
        match v {
            Zval::Str(s) => s.to_vec(),
            Zval::Undef | Zval::Null | Zval::Bool(false) => Vec::new(),
            Zval::Bool(true) => b"1".to_vec(),
            Zval::Long(l) => long_to_bytes(*l),
            Zval::Double(d) => super::fmt::format_double_prec(*d, self.precision).into_bytes(),
            Zval::Arr(_) => b"Array".to_vec(),
            Zval::Obj(o) => o.class_name().to_vec(),
            Zval::Resource(r) => format!("Resource id #{}", r.id).into_bytes(),
            Zval::Indirect(property) => {
                format!("Resource id #{}", property.type_info()).into_bytes()
            }
            Zval::Ref(r) => self.zval_to_bytes_silent(&r.borrow()),
        }
    }

    // ---- arithmetic ----------------------------------------------------------------------

    fn binop_error(&mut self, op: &str, a: &Zval, b: &Zval) {
        let ta = binop_type_name(a);
        let tb = binop_type_name(b);
        self.type_error(format!("Unsupported operand types: {ta} {op} {tb}"));
    }

    /// `zendi_try_convert_scalar_to_number`: None = TypeError raised.
    fn coerce_number(&mut self, v: &Zval, op: &str, a: &Zval, b: &Zval) -> Option<Num> {
        match v {
            Zval::Long(l) => Some(Num::Long(*l)),
            Zval::Double(d) => Some(Num::Double(*d)),
            Zval::Undef | Zval::Null | Zval::Bool(false) => Some(Num::Long(0)),
            Zval::Bool(true) => Some(Num::Long(1)),
            Zval::Str(s) => match is_numeric_str(s, true) {
                None => {
                    self.binop_error(op, a, b);
                    None
                }
                Some(info) => {
                    if info.trailing {
                        self.warn("A non-numeric value encountered");
                        if self.exception.is_some() {
                            return None;
                        }
                    }
                    Some(info.num)
                }
            },
            Zval::Arr(_) | Zval::Resource(_) | Zval::Indirect(_) => {
                self.binop_error(op, a, b);
                None
            }
            Zval::Obj(o) => match crate::builtins::classes::object_do_operation_number(self, o) {
                Some(n) => Some(n),
                None => {
                    if self.exception.is_none() {
                        self.binop_error(op, a, b);
                    }
                    None
                }
            },
            Zval::Ref(r) => {
                let v = r.get();
                self.coerce_number(&v, op, a, b)
            }
        }
    }

    /// `zendi_try_get_long`: string operands of `%`, `<<`, `>>`, `&`, `|`
    /// and `^` saturate silently and then report the precision loss as a
    /// float-*string* deprecation (zend_operators.c).
    fn coerce_int_operand(&mut self, v: &Zval, op: &str, a: &Zval, b: &Zval) -> Option<i64> {
        match v {
            Zval::Long(l) => Some(*l),
            Zval::Double(d) => {
                let l = self.dval_to_lval(*d);
                if l as f64 != *d && fits_long(*d) {
                    self.deprecated(format!(
                        "Implicit conversion from float {} to int loses precision",
                        super::fmt::format_double_repr(*d, -1)
                    ));
                    if self.exception.is_some() {
                        return None;
                    }
                }
                Some(l)
            }
            Zval::Str(s) => match is_numeric_str(s, true) {
                None => {
                    self.binop_error(op, a, b);
                    None
                }
                Some(info) => {
                    if info.trailing {
                        self.warn("A non-numeric value encountered");
                        if self.exception.is_some() {
                            return None;
                        }
                    }
                    match info.num {
                        Num::Long(l) => Some(l),
                        Num::Double(d) => {
                            let l = dval_to_lval_cap(d);
                            if l as f64 != d {
                                self.deprecated(format!(
                                    "Implicit conversion from float-string \"{}\" to int loses precision",
                                    String::from_utf8_lossy(s)
                                ));
                                if self.exception.is_some() {
                                    return None;
                                }
                            }
                            Some(l)
                        }
                    }
                }
            },
            Zval::Undef | Zval::Null | Zval::Bool(false) => Some(0),
            Zval::Bool(true) => Some(1),
            Zval::Arr(_) | Zval::Resource(_) | Zval::Indirect(_) => {
                self.binop_error(op, a, b);
                None
            }
            Zval::Obj(o) => match crate::builtins::classes::object_do_operation_number(self, o) {
                Some(Num::Long(l)) => Some(l),
                Some(Num::Double(d)) => Some(self.dval_to_lval(d)),
                None => {
                    if self.exception.is_none() {
                        self.binop_error(op, a, b);
                    }
                    None
                }
            },
            Zval::Ref(r) => {
                let v = r.get();
                self.coerce_int_operand(&v, op, a, b)
            }
        }
    }

    /// Execute a binary operator opcode. Returns Undef if an exception was thrown.
    pub fn binary_op(&mut self, code: Opcode, a: &Zval, b: &Zval) -> Zval {
        use Zval::*;
        if matches!(code, Opcode::Add | Opcode::Sub | Opcode::Mul)
            && let Some(value) = plain_numeric_result(code, a, b)
        {
            return value;
        }
        match code {
            Opcode::Concat => self.concat(a, b),
            Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div | Opcode::Mod | Opcode::Pow => {
                // BcMath\Number handles these ops itself (bcmath_number_do_operation)
                if let Some(v) = crate::builtins::classes::object_do_operation(self, code, a, b) {
                    return v;
                }
                if self.exception.is_some() {
                    return Undef;
                }
                match code {
                    Opcode::Add => {
                        // array union (zend_binary_op_add)
                        if let (Arr(x), Arr(y)) = (a.deref(), b.deref()) {
                            let mut r = (*x).clone();
                            for (k, v) in y.iter() {
                                if !r.contains_key(&k) {
                                    r.set(k.clone(), v.clone());
                                }
                            }
                            return Zval::arr(r);
                        }
                        self.arith(code, "+", a, b)
                    }
                    Opcode::Sub => self.arith(code, "-", a, b),
                    Opcode::Mul => self.arith(code, "*", a, b),
                    Opcode::Div => self.arith(code, "/", a, b),
                    Opcode::Mod => self.arith_mod(a, b),
                    Opcode::Pow => self.arith(code, "**", a, b),
                    _ => unreachable!(),
                }
            }
            Opcode::Sl | Opcode::Sr => {
                let opname = if code == Opcode::Sl { "<<" } else { ">>" };
                if let Some(v) = crate::builtins::classes::object_do_operation(self, code, a, b) {
                    return v;
                }
                if self.exception.is_some() {
                    return Undef;
                }
                let Some(x) = self.coerce_int_operand(a, opname, a, b) else {
                    return Undef;
                };
                let Some(y) = self.coerce_int_operand(b, opname, a, b) else {
                    return Undef;
                };
                if y < 0 {
                    self.throw_error("ArithmeticError", "Bit shift by negative number");
                    return Undef;
                }
                if code == Opcode::Sl {
                    if y >= 64 {
                        Long(0)
                    } else {
                        Long(x.wrapping_shl(y as u32))
                    }
                } else if y >= 64 {
                    Long(if x < 0 { -1 } else { 0 })
                } else {
                    Long(x >> y)
                }
            }
            Opcode::BwOr | Opcode::BwAnd | Opcode::BwXor => {
                let (ad, bd) = (a.deref(), b.deref());
                if let (Str(x), Str(y)) = (&ad, &bd) {
                    let op = match code {
                        Opcode::BwOr => StringBitwise::Or,
                        Opcode::BwAnd => StringBitwise::And,
                        _ => StringBitwise::Xor,
                    };
                    return Str(ZStr::from_buffer(op.apply(x, y)));
                }
                if let Some(v) = crate::builtins::classes::object_do_operation(self, code, a, b) {
                    return v;
                }
                if self.exception.is_some() {
                    return Undef;
                }
                let opname = match code {
                    Opcode::BwOr => "|",
                    Opcode::BwAnd => "&",
                    _ => "^",
                };
                let Some(x) = self.coerce_int_operand(&ad, opname, &ad, &bd) else {
                    return Undef;
                };
                let Some(y) = self.coerce_int_operand(&bd, opname, &ad, &bd) else {
                    return Undef;
                };
                Long(match code {
                    Opcode::BwOr => x | y,
                    Opcode::BwAnd => x & y,
                    _ => x ^ y,
                })
            }
            Opcode::BoolXor => {
                let x = self.is_true(a);
                let y = self.is_true(b);
                Bool(x ^ y)
            }
            Opcode::IsEqual => Bool(self.is_equal(a, b)),
            Opcode::IsNotEqual => Bool(!self.is_equal(a, b)),
            Opcode::IsIdentical => Bool(is_identical(self, a, b)),
            Opcode::IsNotIdentical => Bool(!is_identical(self, a, b)),
            Opcode::IsSmaller => Bool(self.compare(a, b) < 0),
            Opcode::IsSmallerOrEqual => Bool(self.compare(a, b) <= 0),
            Opcode::Spaceship => Long(self.compare(a, b) as i64),
            _ => unreachable!("binary_op {:?}", code),
        }
    }

    /// `%` on ints (zend_mod_operator after `zendi_try_get_long`).
    fn arith_mod(&mut self, a: &Zval, b: &Zval) -> Zval {
        let Some(x) = self.coerce_int_operand(a, "%", a, b) else {
            return Zval::Undef;
        };
        let Some(y) = self.coerce_int_operand(b, "%", a, b) else {
            return Zval::Undef;
        };
        if y == 0 {
            self.throw_error("DivisionByZeroError", "Modulo by zero");
            return Zval::Undef;
        }
        if y == -1 {
            return Zval::Long(0);
        }
        Zval::Long(x % y)
    }

    fn arith(&mut self, code: Opcode, op: &str, a: &Zval, b: &Zval) -> Zval {
        let Some(x) = self.coerce_number(a, op, a, b) else {
            return Zval::Undef;
        };
        let Some(y) = self.coerce_number(b, op, a, b) else {
            return Zval::Undef;
        };
        match code {
            Opcode::Add | Opcode::Sub | Opcode::Mul => arithmetic(code, x, y),
            Opcode::Div => {
                if numf(y) == 0.0 {
                    self.throw_error("DivisionByZeroError", "Division by zero");
                    return Zval::Undef;
                }
                match (x, y) {
                    (Num::Long(x), Num::Long(y)) => {
                        if y == -1 && x == i64::MIN {
                            return Zval::Double(x as f64 / -1.0);
                        }
                        if x % y == 0 {
                            Zval::Long(x / y)
                        } else {
                            Zval::Double(x as f64 / y as f64)
                        }
                    }
                    _ => Zval::Double(numf(x) / numf(y)),
                }
            }
            Opcode::Pow => self.pow(x, y),
            _ => unreachable!(),
        }
    }

    /// `pow_function_base`.
    pub fn pow(&mut self, x: Num, y: Num) -> Zval {
        if let (Num::Long(b), Num::Long(e)) = (x, y) {
            if e >= 0 {
                let mut l1: i64 = 1;
                let mut l2 = b;
                let mut i = e;
                if i == 0 {
                    return Zval::Long(1);
                } else if l2 == 0 {
                    return Zval::Long(0);
                }
                // calculate pow(long,long) in O(log exp) operations, bail if overflow
                while i >= 1 {
                    if i % 2 != 0 {
                        match l1.checked_mul(l2) {
                            Some(v) => l1 = v,
                            None => {
                                return Zval::Double(l1 as f64 * (l2 as f64).powf(i as f64));
                            }
                        }
                        i -= 1;
                    } else {
                        match l2.checked_mul(l2) {
                            Some(v) => {
                                l2 = v;
                                i /= 2;
                            }
                            None => {
                                return Zval::Double(l1 as f64 * (l2 as f64).powf(i as f64));
                            }
                        }
                    }
                }
                return Zval::Long(l1);
            }
            if b == 0 {
                self.deprecated("Power of base 0 and negative exponent is deprecated");
            }
            return Zval::Double((b as f64).powf(e as f64));
        }
        let (fb, fe) = (numf(x), numf(y));
        if fb == 0.0 && fe < 0.0 {
            self.deprecated("Power of base 0 and negative exponent is deprecated");
        }
        Zval::Double(fb.powf(fe))
    }

    pub fn concat(&mut self, a: &Zval, b: &Zval) -> Zval {
        if let Some(result) = plain_concat(a, b) {
            return Zval::Str(result);
        }
        let Some(x) = self.to_zstr(a) else {
            return Zval::Undef;
        };
        let Some(y) = self.to_zstr(b) else {
            return Zval::Undef;
        };
        Zval::Str(ZStr::concat_exact(&x, &y))
    }

    pub fn bw_not(&mut self, a: &Zval) -> Zval {
        if let Some(v) = crate::builtins::classes::object_bw_not(self, a) {
            return v;
        }
        match a {
            Zval::Long(l) => Zval::Long(!l),
            Zval::Double(d) => {
                let l = self.dval_to_lval_safe(*d);
                Zval::Long(!l)
            }
            Zval::Str(s) => {
                let mut bytes = ByteBuffer::from_slice(s);
                for byte in bytes.iter_mut() {
                    *byte = !*byte;
                }
                Zval::Str(ZStr::from_buffer(bytes))
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.bw_not(&v)
            }
            v => {
                self.type_error(format!(
                    "Cannot perform bitwise not on {}",
                    v.value_name_for_bwnot()
                ));
                Zval::Undef
            }
        }
    }

    // ---- comparison --------------------------------------------------------------------------

    pub fn is_equal(&mut self, a: &Zval, b: &Zval) -> bool {
        use Zval::*;
        match (a, b) {
            (Long(x), Long(y)) => x == y,
            (Str(x), Str(y)) => {
                if x.as_bytes() == y.as_bytes() {
                    return true;
                }
                smart_strcmp(x, y) == 0
            }
            (Double(x), Double(y)) => x == y,
            _ => self.compare(a, b) == 0,
        }
    }

    /// `zend_compare`.
    #[inline]
    pub fn compare(&mut self, a: &Zval, b: &Zval) -> i32 {
        // ZEND_COMPARE_OBJECTS only initializes when both sides can be objects;
        // skip all cloning on the dominant non-object path.
        if !matches!(a, Zval::Obj(_) | Zval::Ref(_)) || !matches!(b, Zval::Obj(_) | Zval::Ref(_)) {
            return self.compare_inner(a, b);
        }
        let a = self.deferred_lazy_value(a, b);
        let b = self.deferred_lazy_value(b, &a);
        self.compare_inner(&a, &b)
    }

    /// `ZEND_COMPARE_OBJECTS` only initializes when both sides are objects
    /// (the property tables are what gets compared); an object/scalar compare
    /// casts the object instead.
    fn deferred_lazy_value(&mut self, v: &Zval, other: &Zval) -> Zval {
        if !matches!(other.deref(), Zval::Obj(_)) {
            return v.clone();
        }
        match v.deref() {
            Zval::Obj(o) if crate::builtins::lazy::must_init(&o) => {
                match crate::builtins::lazy::init_lazy(self, &o) {
                    Some(inst) => Zval::Obj(inst),
                    None => v.clone(),
                }
            }
            _ => v.clone(),
        }
    }

    fn compare_inner(&mut self, a: &Zval, b: &Zval) -> i32 {
        use Zval::*;
        match (a, b) {
            (Ref(r), _) => {
                let v = r.get();
                return self.compare_inner(&v, b);
            }
            (_, Ref(r)) => {
                let v = r.get();
                return self.compare_inner(a, &v);
            }
            (Long(x), Long(y)) => {
                return if x > y {
                    1
                } else if x < y {
                    -1
                } else {
                    0
                };
            }
            (Double(x), Long(y)) => return threeway(*x, *y as f64),
            (Long(x), Double(y)) => return threeway(*x as f64, *y),
            (Double(x), Double(y)) => return threeway(*x, *y),
            (Arr(x), Arr(y)) => return self.compare_arrays(x, y),
            (Null | Undef, Null | Undef)
            | (Null | Undef, Bool(false))
            | (Bool(false), Null | Undef) => return 0,
            (Bool(x), Bool(y)) => return (*x as i32) - (*y as i32),
            (Null | Undef, Bool(true)) => return -1,
            (Bool(true), Null | Undef) => return 1,
            (Str(x), Str(y)) => return smart_strcmp(x, y),
            (Null | Undef, Str(y)) => return if y.is_empty() { 0 } else { -1 },
            (Str(x), Null | Undef) => return if x.is_empty() { 0 } else { 1 },
            (Long(x), Str(y)) => return compare_long_to_string(*x, y),
            (Str(x), Long(y)) => return -compare_long_to_string(*y, x),
            (Double(x), Str(y)) => {
                if x.is_nan() {
                    return 1;
                }
                return self.compare_double_to_string(*x, y);
            }
            (Str(x), Double(y)) => {
                if y.is_nan() {
                    return 1;
                }
                return -self.compare_double_to_string(*y, x);
            }
            (Obj(_), Null | Undef) => return 1,
            (Null | Undef, Obj(_)) => return -1,
            _ => {}
        }
        if let (Obj(_), _) | (_, Obj(_)) = (a, b) {
            let (object, other, obj_lhs) = match a {
                Obj(o) => (o.clone(), b.clone(), true),
                _ => (b.as_obj().unwrap().clone(), a.clone(), false),
            };
            if let Obj(o2) = &other {
                if crate::object::ZObj::ptr_eq(&object, o2) {
                    return 0;
                }
                if let Some(r) = crate::builtins::classes::object_compare(self, a, b) {
                    return r;
                }
                // zend_std_compare_objects -> zend_std_get_properties_ex: both
                // lazy objects initialize before the tables are compared
                let la = self.deferred_lazy_value(a, b);
                let lb = self.deferred_lazy_value(b, a);
                return self.compare_objects(la.as_obj().unwrap(), lb.as_obj().unwrap());
            }
            if let Bool(_) = other {
                // zend_compare: cast_object(_IS_BOOL) first; on failure object
                // compares as true
                if let Some(v) = crate::builtins::classes::object_cast_number(
                    self,
                    &object,
                    crate::builtins::classes::NumWant::Bool,
                ) {
                    return if obj_lhs {
                        self.compare_inner(&v, &other)
                    } else {
                        self.compare_inner(&other, &v)
                    };
                }
                let casted = Bool(true);
                return if obj_lhs {
                    self.compare_inner(&casted, &other)
                } else {
                    self.compare_inner(&other, &casted)
                };
            }
            if let Some(r) = crate::builtins::classes::object_compare(self, a, b) {
                return r;
            }
            // object vs scalar: cast object to the other's type (no lazy
            // initialization: zend_std_compare_objects is not reached)
            let casted = match &other {
                Str(_) => {
                    if object.ce().magic.tostring.is_some() {
                        match self.object_to_string(&object) {
                            Some(s) => Str(s),
                            None => return 1,
                        }
                    } else {
                        return if obj_lhs { 1 } else { -1 };
                    }
                }
                Long(_) => {
                    if let Some(v) = crate::builtins::classes::object_cast_number(
                        self,
                        &object,
                        crate::builtins::classes::NumWant::Number,
                    ) {
                        v
                    } else {
                        self.notice(format!(
                            "Object of class {} could not be converted to int",
                            object.class_name().c_str()
                        ));
                        Long(1)
                    }
                }
                Double(_) => {
                    if let Some(v) = crate::builtins::classes::object_cast_number(
                        self,
                        &object,
                        crate::builtins::classes::NumWant::Double,
                    ) {
                        v
                    } else {
                        self.notice(format!(
                            "Object of class {} could not be converted to float",
                            object.class_name().c_str()
                        ));
                        Double(1.0)
                    }
                }
                _ => return if obj_lhs { 1 } else { -1 },
            };
            return if obj_lhs {
                self.compare(&casted, &other)
            } else {
                self.compare(&other, &casted)
            };
        }
        // remaining scalar mixes involving bool/null/arrays
        let is_nan = |v: &Zval| matches!(v, Double(d) if d.is_nan());
        if is_nan(a) || is_nan(b) {
            if matches!(a, Null | Undef | Bool(false)) {
                return -1;
            } else if matches!(a, Bool(true)) || matches!(b, Bool(true)) {
                return 0;
            } else if matches!(b, Null | Undef | Bool(false)) {
                return 1;
            }
            // an array keeps its type through the conversion, and the retry
            // orders it after every scalar (zend_operators.c:2442); recursing
            // here would compare the same pair again
            if matches!(a, Arr(_)) {
                return 1;
            }
            if matches!(b, Arr(_)) {
                return -1;
            }
            if matches!(a, Indirect(_)) || matches!(b, Indirect(_)) {
                return -1;
            }
            let x = convert_scalar_to_number_silent(a);
            let y = convert_scalar_to_number_silent(b);
            return self.compare(&x, &y);
        }
        match (a, b) {
            (Null | Undef | Bool(false), _) => {
                if truthy(b) {
                    -1
                } else {
                    0
                }
            }
            (Bool(true), _) => {
                if truthy(b) {
                    0
                } else {
                    1
                }
            }
            (_, Null | Undef | Bool(false)) => {
                if truthy(a) {
                    1
                } else {
                    0
                }
            }
            (_, Bool(true)) => {
                if truthy(a) {
                    0
                } else {
                    -1
                }
            }
            (Arr(_), _) => 1,
            (_, Arr(_)) => -1,
            (Indirect(_), _) | (_, Indirect(_)) => -1,
            _ => {
                let x = convert_scalar_to_number_silent(a);
                let y = convert_scalar_to_number_silent(b);
                self.compare(&x, &y)
            }
        }
    }

    fn compare_double_to_string(&mut self, d: f64, s: &[u8]) -> i32 {
        match is_numeric_str(s, false) {
            Some(NumInfo {
                num: Num::Long(l), ..
            }) => threeway(d, l as f64),
            Some(NumInfo {
                num: Num::Double(x),
                ..
            }) => threeway(d, x),
            None => {
                let ds = super::fmt::format_double_prec(d, self.precision);
                strcmp_norm(ds.as_bytes(), s)
            }
        }
    }

    /// `zend_compare_arrays` (`zend_hash_compare`, unordered).
    pub fn compare_arrays(&mut self, x: &ArrayHandle, y: &ArrayHandle) -> i32 {
        if ArrayHandle::ptr_eq(x, y) {
            return 0;
        }
        // GC_IS_RECURSIVE: only the left array is protected, so a cycle that
        // runs back into it is an error rather than a stack overflow.
        let id = ArrayHandle::as_ptr(x) as usize;
        if COMPARING.with(|c| c.borrow().contains(&id)) {
            self.plain_error("Nesting level too deep - recursive dependency?");
            return 1;
        }
        if COMPARING.with(|c| c.borrow().len() >= MAX_COMPARISON_DEPTH) {
            self.plain_error("Maximum call stack size reached during comparison");
            return 1;
        }
        COMPARING.with(|c| c.borrow_mut().push(id));
        let r = self.compare_arrays_impl(x, y);
        COMPARING.with(|c| c.borrow_mut().pop());
        r
    }

    pub(crate) fn compare_arrays_impl(&mut self, x: &ZArray, y: &ZArray) -> i32 {
        let d = x.len() as i64 - y.len() as i64;
        if d != 0 {
            return if d > 0 { 1 } else { -1 };
        }
        for (k, v) in x.iter() {
            let Some(w) = y.get(&k) else { return 1 };
            let (v, w) = (v.clone(), w.clone());
            let r = self.compare(&v, &w);
            if r != 0 {
                return r;
            }
        }
        0
    }

    /// Ordered comparison used by `==` on arrays inside `array_*` helpers.
    pub fn compare_objects(&mut self, a: &crate::object::ZObj, b: &crate::object::ZObj) -> i32 {
        if !Rc::ptr_eq(a.ce(), b.ce()) {
            return 1;
        }
        #[cfg(all(not(target_os = "wasi"), feature = "ext-mongodb"))]
        if let Some(ord) = crate::builtins::mongodb::compare_objects(a, b) {
            return ord;
        }
        // `Z_PROTECT_RECURSION` on the left object only. A property that
        // points back at it (`$o->x = $o`) is the same object, so the next
        // `==` sees the flag instead of recursing forever.
        if a.flags() & crate::object::oflags::COMPARING != 0 {
            self.plain_error("Nesting level too deep - recursive dependency?");
            return 1;
        }
        // Dynamic properties make `zend_std_compare_objects` compare the
        // property hashtables. That stack check reports "during comparison";
        // the object-handler wording is only for the declared-property walk.
        let via_properties_table = a.dyn_props.borrow().is_some() || b.dyn_props.borrow().is_some();
        #[cfg(all(unix, feature = "ext-ev"))]
        let ev = crate::builtins::ev::comparison(a, b);
        #[cfg(all(unix, feature = "ext-ev"))]
        let via_properties_table = via_properties_table
            || ev
                .as_ref()
                .is_some_and(|properties| properties.materialized());
        if COMPARING.with(|c| c.borrow().len() >= MAX_COMPARISON_DEPTH) {
            if via_properties_table {
                self.plain_error("Maximum call stack size reached during comparison");
            } else {
                self.plain_error("Maximum call stack size reached during object comparison");
            }
            return 1;
        }
        a.set_flag(crate::object::oflags::COMPARING);
        COMPARING.with(|c| c.borrow_mut().push(0));
        #[cfg(all(unix, feature = "ext-ev"))]
        let r = match ev {
            Some(comparison) => comparison.compare(self, a, b, via_properties_table),
            None => self.compare_objects_props(a, b),
        };
        #[cfg(not(all(unix, feature = "ext-ev")))]
        let r = self.compare_objects_props(a, b);
        COMPARING.with(|c| c.borrow_mut().pop());
        a.clear_flag(crate::object::oflags::COMPARING);
        r
    }

    pub(crate) fn compare_object_slots(
        &mut self,
        a: &crate::object::ZObj,
        b: &crate::object::ZObj,
        mut project: impl FnMut(usize) -> (Option<Zval>, Option<Zval>),
    ) -> i32 {
        let n = a.props.borrow().len();
        for i in 0..n {
            let (p1, p2) = project(i);
            let p1 = p1.unwrap_or_else(|| a.props.borrow()[i].clone());
            let p2 = p2.unwrap_or_else(|| b.props.borrow()[i].clone());
            match (p1.is_undef(), p2.is_undef()) {
                (false, false) => {
                    let r = self.compare(&p1, &p2);
                    if r != 0 {
                        return r;
                    }
                }
                (true, true) => {}
                _ => return 1,
            }
        }
        0
    }

    fn compare_objects_props(&mut self, a: &crate::object::ZObj, b: &crate::object::ZObj) -> i32 {
        let r = self.compare_object_slots(a, b, |_| (None, None));
        if r != 0 {
            return r;
        }
        // dynamic properties
        let da = a.dyn_props.borrow().as_ref().map(|d| (**d).clone());
        let db = b.dyn_props.borrow().as_ref().map(|d| (**d).clone());
        match (da, db) {
            (None, None) => 0,
            (Some(x), None) => {
                if x.is_empty() {
                    0
                } else {
                    1
                }
            }
            (None, Some(y)) => {
                if y.is_empty() {
                    0
                } else {
                    -1
                }
            }
            (Some(x), Some(y)) => self.compare_arrays(&ArrayHandle::new(x), &ArrayHandle::new(y)),
        }
    }

    // ---- increment / decrement -------------------------------------------------------------

    /// `increment_function`; returns the new value.
    pub fn increment(&mut self, v: &Zval) -> Zval {
        match v {
            Zval::Indirect(_) => v.clone(),
            Zval::Long(l) => match l.checked_add(1) {
                Some(r) => Zval::Long(r),
                None => Zval::Double(*l as f64 + 1.0),
            },
            Zval::Double(d) => Zval::Double(d + 1.0),
            Zval::Undef | Zval::Null => Zval::Long(1),
            Zval::Bool(_) => {
                self.warn("Increment on type bool has no effect, this will change in the next major version of PHP");
                v.clone()
            }
            Zval::Str(s) => {
                // `increment_string` warns for every non-numeric string,
                // alphanumeric or not (zend_operators.c:2624)
                let deprecation =
                    "Increment on non-numeric string is deprecated, use str_increment() instead";
                if s.is_empty() {
                    self.deprecated(deprecation);
                    return Zval::str("1");
                }
                match is_numeric_str(s, false) {
                    Some(NumInfo {
                        num: Num::Long(l), ..
                    }) => match l.checked_add(1) {
                        Some(r) => Zval::Long(r),
                        None => Zval::Double(l as f64 + 1.0),
                    },
                    Some(NumInfo {
                        num: Num::Double(d),
                        ..
                    }) => Zval::Double(d + 1.0),
                    None => {
                        self.deprecated(deprecation);
                        Zval::Str(increment_string(s))
                    }
                }
            }
            Zval::Arr(_) => {
                self.type_error("Cannot increment array");
                Zval::Undef
            }
            Zval::Resource(_) => {
                self.type_error("Cannot increment resource");
                Zval::Undef
            }
            Zval::Obj(o) => {
                if let Some(Num::Long(l)) =
                    crate::builtins::classes::object_do_operation_number(self, o)
                {
                    return Zval::Long(l + 1);
                }
                // BcMath\Number: increment_function tries do_operation(ZEND_ADD, 1)
                let one = Zval::Long(1);
                if let Some(v) =
                    crate::builtins::classes::object_do_operation(self, Opcode::Add, v, &one)
                {
                    return v;
                }
                self.type_error(format!("Cannot increment {}", o.class_name().c_str()));
                Zval::Undef
            }
            Zval::Ref(r) => {
                let x = r.get();
                self.increment(&x)
            }
        }
    }

    pub fn decrement(&mut self, v: &Zval) -> Zval {
        match v {
            Zval::Long(l) => match l.checked_sub(1) {
                Some(r) => Zval::Long(r),
                None => Zval::Double(*l as f64 - 1.0),
            },
            Zval::Double(d) => Zval::Double(d - 1.0),
            Zval::Undef | Zval::Null | Zval::Indirect(_) => {
                self.warn("Decrement on type null has no effect, this will change in the next major version of PHP");
                if v.is_undef() { Zval::Null } else { v.clone() }
            }
            Zval::Bool(_) => {
                self.warn("Decrement on type bool has no effect, this will change in the next major version of PHP");
                v.clone()
            }
            Zval::Str(s) => {
                if s.is_empty() {
                    self.deprecated("Decrement on empty string is deprecated as non-numeric");
                    return Zval::Long(-1);
                }
                match is_numeric_str(s, false) {
                    Some(NumInfo {
                        num: Num::Long(l), ..
                    }) => match l.checked_sub(1) {
                        Some(r) => Zval::Long(r),
                        None => Zval::Double(l as f64 - 1.0),
                    },
                    Some(NumInfo {
                        num: Num::Double(d),
                        ..
                    }) => Zval::Double(d - 1.0),
                    None => {
                        self.deprecated(
                            "Decrement on non-numeric string has no effect and is deprecated",
                        );
                        v.clone()
                    }
                }
            }
            Zval::Arr(_) => {
                self.type_error("Cannot decrement array");
                Zval::Undef
            }
            Zval::Resource(_) => {
                self.type_error("Cannot decrement resource");
                Zval::Undef
            }
            Zval::Obj(o) => {
                if let Some(Num::Long(l)) =
                    crate::builtins::classes::object_do_operation_number(self, o)
                {
                    return Zval::Long(l - 1);
                }
                // BcMath\Number: decrement_function tries do_operation(ZEND_SUB, 1)
                let one = Zval::Long(1);
                if let Some(v) =
                    crate::builtins::classes::object_do_operation(self, Opcode::Sub, v, &one)
                {
                    return v;
                }
                self.type_error(format!("Cannot decrement {}", o.class_name().c_str()));
                Zval::Undef
            }
            Zval::Ref(r) => {
                let x = r.get();
                self.decrement(&x)
            }
        }
    }

    // ---- casts ---------------------------------------------------------------------------------

    /// `(array)` cast.
    pub fn to_array_cast(&mut self, v: &Zval) -> Zval {
        match v {
            Zval::Arr(_) => v.clone(),
            Zval::Undef | Zval::Null => Zval::new_arr(),
            // `(array)`: zend_get_properties_no_lazy_init, so a lazy object
            // contributes its current (uninitialized) property table. A class
            // with hooked properties reads its handler table — the backing
            // slots — without running the get hooks.
            // `zend_cast_zval_to_array`: a Closure is not unwrapped into its
            // property table, it becomes element 0 like any other value
            Zval::Obj(o) if o.ce().lcname.as_bytes() == b"closure" => {
                Zval::arr(ZArray::from_list(vec![v.clone()]))
            }
            Zval::Obj(o) => Zval::arr(self.object_to_array_no_init(o)),
            Zval::Ref(r) => {
                let x = r.get();
                self.to_array_cast(&x)
            }
            Zval::Double(d) if d.is_nan() => {
                self.warn("unexpected NAN value was coerced to array");
                Zval::arr(ZArray::from_list(vec![Zval::Double(*d)]))
            }
            v => Zval::arr(ZArray::from_list(vec![v.clone()])),
        }
    }

    /// `(object)` cast.
    pub fn to_object_cast(&mut self, v: &Zval) -> Zval {
        match v {
            Zval::Obj(_) => v.clone(),
            Zval::Arr(a) => {
                let o = self.new_stdclass();
                let mut d = ZArray::new();
                for (k, v) in a.iter() {
                    // integer keys become string property names
                    let key = match &*k {
                        Key::Int(i) => Key::Str(ZStr::from_buffer(long_to_buffer(*i))),
                        k => k.clone(),
                    };
                    d.set(key, v.clone());
                }
                *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
                Zval::Obj(o)
            }
            Zval::Undef | Zval::Null => Zval::Obj(self.new_stdclass()),
            Zval::Ref(r) => {
                let x = r.get();
                self.to_object_cast(&x)
            }
            Zval::Double(d) if d.is_nan() => {
                let dval = *d;
                self.warn("unexpected NAN value was coerced to object");
                let o = self.new_stdclass();
                let mut table = ZArray::new();
                table.set(Key::from("scalar"), Zval::Double(dval));
                *o.dyn_props.borrow_mut() = Some(BoxArray::new(table));
                Zval::Obj(o)
            }
            v => {
                let o = self.new_stdclass();
                let mut d = ZArray::new();
                d.set(Key::from("scalar"), v.clone());
                *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
                Zval::Obj(o)
            }
        }
    }

    pub fn cast(&mut self, kind: u32, v: &Zval) -> Zval {
        use crate::compile::expr::*;
        match kind {
            CAST_NULL => {
                if let Zval::Double(d) = v
                    && d.is_nan()
                {
                    self.warn("unexpected NAN value was coerced to null");
                }
                Zval::Null
            }
            CAST_BOOL => Zval::Bool(self.is_true(v)),
            CAST_LONG => Zval::Long(self.to_long_cast(v)),
            CAST_DOUBLE => Zval::Double(self.to_double_cast(v)),
            CAST_STRING => match self.to_zstr(v) {
                Some(s) => Zval::Str(s),
                None => Zval::Undef,
            },
            CAST_ARRAY => self.to_array_cast(v),
            CAST_OBJECT => self.to_object_cast(v),
            _ => v.clone(),
        }
    }
}

/// Pure scalar operations. Keep comparisons in the integer domain when
/// both operands are integers, even beyond the exact range of a double.
#[inline(always)]
pub(super) fn plain_numeric_result(code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let comparison = matches!(code, Opcode::IsSmaller | Opcode::IsSmallerOrEqual);
    let number = |value: &Zval| match value {
        Zval::Long(n) => Some(Num::Long(*n)),
        Zval::Double(d) => Some(Num::Double(*d)),
        Zval::Bool(b) if !comparison => Some(Num::Long(i64::from(*b))),
        _ => None,
    };
    let (x, y) = (number(a)?, number(b)?);
    if comparison {
        let less = code == Opcode::IsSmaller;
        return Some(Zval::Bool(match (x, y) {
            (Num::Long(a), Num::Long(b)) => {
                if less {
                    a < b
                } else {
                    a <= b
                }
            }
            _ => {
                if less {
                    numf(x) < numf(y)
                } else {
                    numf(x) <= numf(y)
                }
            }
        }));
    }
    Some(arithmetic(code, x, y))
}

#[inline]
fn arithmetic(code: Opcode, x: Num, y: Num) -> Zval {
    match code {
        Opcode::Add => match (x, y) {
            (Num::Long(x), Num::Long(y)) => match x.checked_add(y) {
                Some(r) => Zval::Long(r),
                None => Zval::Double(x as f64 + y as f64),
            },
            _ => Zval::Double(numf(x) + numf(y)),
        },
        Opcode::Sub => match (x, y) {
            (Num::Long(x), Num::Long(y)) => match x.checked_sub(y) {
                Some(r) => Zval::Long(r),
                None => Zval::Double(x as f64 - y as f64),
            },
            _ => Zval::Double(numf(x) - numf(y)),
        },
        Opcode::Mul => match (x, y) {
            (Num::Long(x), Num::Long(y)) => match x.checked_mul(y) {
                Some(r) => Zval::Long(r),
                None => Zval::Double(x as f64 * y as f64),
            },
            _ => Zval::Double(numf(x) * numf(y)),
        },
        _ => unreachable!(),
    }
}

fn numf(n: Num) -> f64 {
    match n {
        Num::Long(l) => l as f64,
        Num::Double(d) => d,
    }
}

fn compare_long_to_string(l: i64, s: &[u8]) -> i32 {
    match is_numeric_str(s, false) {
        Some(NumInfo {
            num: Num::Long(sl), ..
        }) => {
            if l > sl {
                1
            } else if l < sl {
                -1
            } else {
                0
            }
        }
        Some(NumInfo {
            num: Num::Double(d),
            ..
        }) => threeway(l as f64, d),
        None => strcmp_norm(&long_to_bytes(l), s),
    }
}

/// `_zendi_convert_scalar_to_number_silent`.
fn convert_scalar_to_number_silent(v: &Zval) -> Zval {
    match v {
        Zval::Undef | Zval::Null | Zval::Bool(false) => Zval::Long(0),
        Zval::Bool(true) => Zval::Long(1),
        Zval::Str(s) => match is_numeric_str(s, true) {
            Some(NumInfo {
                num: Num::Long(l), ..
            }) => Zval::Long(l),
            Some(NumInfo {
                num: Num::Double(d),
                ..
            }) => Zval::Double(d),
            None => Zval::Long(0),
        },
        Zval::Obj(_) => Zval::Long(1),
        Zval::Resource(r) => Zval::Long(r.id),
        v => v.clone(),
    }
}

/// Type name used in "Unsupported operand types" (`zend_zval_type_name`).
pub fn binop_type_name(v: &Zval) -> String {
    match v {
        Zval::Obj(o) => o.class_name().c_str(),
        Zval::Ref(r) => binop_type_name(&r.borrow()),
        v => v.type_name().to_string(),
    }
}

impl Zval {
    fn value_name_for_bwnot(&self) -> String {
        match self {
            Zval::Obj(o) => o.class_name().c_str(),
            Zval::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            v => v.type_name().to_string(),
        }
    }
}

/// Convert a Zval into an array key (`zend_fetch_dimension_address_inner`
/// key handling, without diagnostics). None for illegal offset types.
pub fn zval_to_key_silent(v: &Zval) -> Option<Key> {
    match v {
        Zval::Long(l) => Some(Key::Int(*l)),
        Zval::Str(s) => Some(Key::from_zstr(s)),
        Zval::Undef | Zval::Null => Some(Key::Str(ZStr::empty())),
        Zval::Bool(b) => Some(Key::Int(*b as i64)),
        Zval::Double(d) => Some(Key::Int(dval_to_lval_silent(*d))),
        Zval::Resource(r) => Some(Key::Int(r.id)),
        Zval::Ref(r) => zval_to_key_silent(&r.borrow()),
        _ => None,
    }
}

#[allow(dead_code)]
pub(crate) fn unused_e() -> i64 {
    E::ALL
}
