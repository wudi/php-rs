//! ext/intl/collator: the `Collator` class (collator_*.c). ICU owns
//! collation, sort keys and locales; this is PHP's argument conversion (UTF-8
//! to UTF-16 and back), its three sort flags and the object's error state.

use super::icu::{self, U_ZERO_ERROR};
use super::{
    U_ILLEGAL_ARGUMENT_ERROR, check_locale_len, error_reset, set_custom_msg, set_error_code,
};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// The `Collator_object`: the ICU collator plus its own error.
pub struct CollData {
    pub ucoll: *mut icu::UCollator,
    pub error: super::IntlError,
}

impl Drop for CollData {
    fn drop(&mut self) {
        if !self.ucoll.is_null() {
            unsafe { icu::ucol_close(self.ucoll) };
            self.ucoll = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(CollData {
        ucoll: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

fn coll_ptr(o: &ZObj) -> Option<*mut icu::UCollator> {
    o.native(|d: &mut CollData| d.ucoll)
}

/// `collator_check_initialized` (collator_class.h:57): the two error codes are
/// copied to the global error before the `Error` is thrown.
fn check_initialized(vm: &mut Vm, o: &ZObj) -> bool {
    let Some(p) = coll_ptr(o) else {
        return false;
    };
    if p.is_null() {
        let code = obj_code(o);
        set_error_code(vm, code);
        set_custom_msg(vm, "Object not initialized");
        vm.throw_error("Error", "Object not initialized");
        return false;
    }
    true
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut CollData| d.error.code).unwrap_or(0)
}

fn set_obj_error(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut CollData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `zend_parse_method_parameters(..., "O", &object, Collator_ce_ptr)`: a
/// method gets `$this`, a procedural call its first argument (which the
/// wrapper functions pass through the same slot).
fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = match vm.this() {
        Some(o) => o,
        None => match arg(a, 0).deref() {
            Zval::Obj(o) => o,
            _ => return None,
        },
    };
    set_obj_error(&o, U_ZERO_ERROR, None);
    Some(o)
}

/// The index of the first real argument: a procedural call passes the object
/// in slot 0, a method call has no such slot.
fn args_after_object(vm: &Vm) -> usize {
    if vm.this().is_some() { 0 } else { 1 }
}

/// `COLLATOR_CHECK_STATUS`: publish the object's code globally and, on
/// failure, record `msg` on both and report `false`.
fn check_status(vm: &mut Vm, o: &ZObj, code: i32, msg: &str) -> bool {
    set_error_code(vm, code);
    if icu::u_failure(code) {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj_error(o, code, Some(full.clone()));
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

// ---- UTF-16 helpers --------------------------------------------------------------------

fn utf16(b: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        return Vec::new();
    }
    out.resize(len as usize + 1, 0);
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            out.as_mut_ptr(),
            out.len() as i32,
            &mut got,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return Vec::new();
    }
    out.truncate(got.max(0) as usize);
    out
}

fn from_utf16(s: &[u16]) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strToUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let mut out = vec![0u8; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strToUTF8(
            out.as_mut_ptr() as *mut _,
            len + 1,
            &mut got,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

/// The UTF-16 bytes a sort stores in the array (`intl_convert_utf8_to_utf16_zstr`).
fn zstr_utf16(b: &[u8]) -> Vec<u8> {
    let u = utf16(b);
    let mut out = Vec::with_capacity(u.len() * 2);
    for c in u {
        out.extend_from_slice(&c.to_ne_bytes());
    }
    out
}

fn utf16_of_zstr(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_ne_bytes)
        .collect()
}

// ---- numeric string detection (collator_is_numeric.c) -----------------------------------

/// `collator_u_strtol` / `collator_u_strtod` combined into the "is the whole
/// UTF-16 string a number" test. Returns `Zval::Long`/`Zval::Double`, or None.
enum NumVal {
    Long(i64),
    Double(f64),
}

fn is_ws(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0a | 0x0d | 0x0b | 0x0c)
}

/// `collator_u_strtol` with base 10: the value and the end offset (`None` on
/// overflow, like `errno == ERANGE`).
fn u_strtol(s: &[u16]) -> (i64, Option<usize>) {
    let mut i = 0;
    while i < s.len() && is_ws(s[i]) {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && s[i] == b'-' as u16 {
        neg = true;
        i += 1;
    } else if i < s.len() && s[i] == b'+' as u16 {
        i += 1;
    }
    let start_digits = i;
    let mut acc: i128 = 0;
    let mut any = false;
    let mut overflow = false;
    while i < s.len() {
        let c = s[i];
        let d = match c {
            0x30..=0x39 => (c - 0x30) as i128,
            0x41..=0x5a => (c - 0x41) as i128 + 10,
            0x61..=0x7a => (c - 0x61) as i128 + 10,
            _ => break,
        };
        if d >= 10 {
            break;
        }
        any = true;
        acc = acc * 10 + d;
        if acc > i64::MAX as i128 {
            overflow = true;
        }
        i += 1;
    }
    if !any {
        return (0, Some(start_digits.min(s.len())));
    }
    if overflow {
        // strtol saturates and sets ERANGE
        return (if neg { i64::MIN } else { i64::MAX }, None);
    }
    let v = if neg { -(acc as i64) } else { acc as i64 };
    (v, Some(i))
}

/// `collator_u_strtod`: the value and the end offset (`None` when nothing was
/// consumed).
fn u_strtod(s: &[u16]) -> (f64, Option<usize>) {
    let mut i = 0;
    while i < s.len() && is_ws(s[i]) {
        i += 1;
    }
    let nstart = i;
    if i < s.len() && (s[i] == b'-' as u16 || s[i] == b'+' as u16) {
        i += 1;
    }
    let mut any = false;
    while i < s.len() && (0x30..=0x39).contains(&s[i]) {
        any = true;
        i += 1;
    }
    if i < s.len() && s[i] == b'.' as u16 {
        i += 1;
        while i < s.len() && (0x30..=0x39).contains(&s[i]) {
            any = true;
            i += 1;
        }
    }
    if i < s.len() && (s[i] == b'e' as u16 || s[i] == b'E' as u16) && any {
        let e = i;
        i += 1;
        if i < s.len() && (s[i] == b'-' as u16 || s[i] == b'+' as u16) {
            i += 1;
        }
        let mut any_exp = false;
        while i < s.len() && (0x30..=0x39).contains(&s[i]) {
            any_exp = true;
            i += 1;
        }
        if !any_exp {
            i = e;
        }
    }
    if !any {
        return (0.0, None);
    }
    let txt: String = s[nstart..i]
        .iter()
        .map(|&c| if c < 0x80 { c as u8 as char } else { '?' })
        .collect();
    (txt.parse::<f64>().unwrap_or(0.0), Some(i))
}

/// `collator_is_numeric` (collator_is_numeric.c:214).
fn is_numeric_u16(s: &[u16]) -> Option<NumVal> {
    if s.is_empty() {
        return None;
    }
    let (lval, lend) = u_strtol(s);
    let mut lpos: Option<usize> = None;
    if let Some(mut e) = lend {
        while e < s.len() && is_ws(s[e]) {
            e += 1;
        }
        if e == s.len() {
            return Some(NumVal::Long(lval));
        }
        if e == 0
            && s.get(e).copied().unwrap_or(0) != 0
            && s[0] != b'.' as u16
            && s[0] != b'-' as u16
        {
            return None;
        }
        lpos = Some(e);
    }
    let (dval, dend) = u_strtod(s);
    let dpos = match dend {
        None => None,
        Some(mut e) => {
            while e < s.len() && is_ws(s[e]) {
                e += 1;
            }
            if e == s.len() {
                if !dval.is_finite() {
                    return None;
                }
                return Some(NumVal::Double(dval));
            }
            Some(e)
        }
    };
    // allow_errors is false for the callers here
    let _ = (lpos, dpos);
    None
}

// ---- string conversions used by the sort comparators ------------------------------------

/// `collator_convert_object_to_string`: an object is cast to a string and
/// stored as UTF-16; anything else comes back untouched.
fn convert_object_to_string(vm: &mut Vm, v: &Zval) -> Zval {
    let Zval::Obj(o) = v.deref() else {
        return v.deref();
    };
    // cast_object(IS_STRING) fails for an object without __toString; the C
    // code then returns the object itself
    if o.ce().magic.tostring.is_none() {
        return v.deref();
    }
    match vm.object_to_string(&o) {
        Some(s) => {
            if vm.exception.is_some() {
                return v.deref();
            }
            Zval::Str(ZStr::new(zstr_utf16(s.as_bytes())))
        }
        None => v.deref(),
    }
}

/// `collator_convert_string_to_number_if_possible` on the UTF-16 payload.
fn string_to_number(b: &[u8]) -> Option<Zval> {
    match is_numeric_u16(&utf16_of_zstr(b))? {
        NumVal::Long(l) => Some(Zval::Long(l)),
        NumVal::Double(d) => Some(Zval::Double(d)),
    }
}

/// `collator_convert_zstr_utf16_to_utf8`.
fn zstr_utf16_to_utf8(b: &[u8]) -> Vec<u8> {
    from_utf16(&utf16_of_zstr(b)).unwrap_or_default()
}

/// `collator_normalize_sort_argument`: a numeric string becomes a number,
/// anything else a string keeps its UTF-8 form.
fn normalize_sort_argument(v: &Zval) -> Zval {
    let Zval::Str(s) = v else {
        return v.clone();
    };
    match string_to_number(s.as_bytes()) {
        Some(n) => n,
        None => Zval::Str(ZStr::new(zstr_utf16_to_utf8(s.as_bytes()))),
    }
}

/// `collator_zval_to_string`: strings are already UTF-16; everything else is
/// string-cast and converted.
fn zval_to_utf16(vm: &mut Vm, v: &Zval) -> Vec<u16> {
    match v.deref() {
        Zval::Str(s) => utf16_of_zstr(s.as_bytes()),
        other => {
            let s = vm.to_zstr(&other).unwrap_or_default();
            utf16(s.as_bytes())
        }
    }
}

fn ucol_strcoll(coll: *mut icu::UCollator, a: &[u16], b: &[u16]) -> i32 {
    unsafe { icu::ucol_strcoll(coll, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32) }
}

// ---- sort ---------------------------------------------------------------------------

const SORT_REGULAR: i64 = 0;
const SORT_STRING: i64 = 1;
const SORT_NUMERIC: i64 = 2;

/// `collator_regular_compare_function` (collator_sort.c:50).
fn regular_compare(vm: &mut Vm, coll: *mut icu::UCollator, a: &Zval, b: &Zval) -> i32 {
    let s1 = convert_object_to_string(vm, a);
    let s2 = convert_object_to_string(vm, b);
    if vm.exception.is_some() {
        return 0;
    }
    let both_strings = matches!(s1, Zval::Str(_)) && matches!(s2, Zval::Str(_));
    if both_strings {
        let num1 = match &s1 {
            Zval::Str(s) => string_to_number(s.as_bytes()).is_none(),
            _ => false,
        };
        let num2 = match &s2 {
            Zval::Str(s) => string_to_number(s.as_bytes()).is_none(),
            _ => false,
        };
        // "either of args is not numeric string" -> ICU compare
        if num1 || num2 {
            let (Zval::Str(a), Zval::Str(b)) = (&s1, &s2) else {
                unreachable!()
            };
            return ucol_strcoll(
                coll,
                &utf16_of_zstr(a.as_bytes()),
                &utf16_of_zstr(b.as_bytes()),
            );
        }
        // both numeric: PHP compares the numbers
        let n1 = string_to_number(match &s1 {
            Zval::Str(s) => s.as_bytes(),
            _ => b"",
        })
        .unwrap_or(Zval::Long(0));
        let n2 = string_to_number(match &s2 {
            Zval::Str(s) => s.as_bytes(),
            _ => b"",
        })
        .unwrap_or(Zval::Long(0));
        return vm.compare(&n1, &n2);
    }
    // a non-string operand: normalize both (numeric strings become numbers,
    // other strings lose their UTF-16 form) and use PHP's comparison
    let n1 = normalize_sort_argument(&s1);
    let n2 = normalize_sort_argument(&s2);
    vm.compare(&n1, &n2)
}

fn compare_with(vm: &mut Vm, coll: *mut icu::UCollator, flags: i64, a: &Zval, b: &Zval) -> i32 {
    match flags {
        SORT_NUMERIC => {
            let n = |v: &Zval| -> Zval {
                match v.deref() {
                    Zval::Str(s) => match string_to_number(s.as_bytes()) {
                        Some(n) => n,
                        None => Zval::Long(0),
                    },
                    Zval::Long(l) => Zval::Double(l as f64),
                    Zval::Double(d) => Zval::Double(d),
                    other => other,
                }
            };
            let x = n(a);
            let y = n(b);
            vm.compare(&x, &y)
        }
        SORT_STRING => {
            let x = zval_to_utf16(vm, a);
            let y = zval_to_utf16(vm, b);
            if vm.exception.is_some() {
                return 0;
            }
            ucol_strcoll(coll, &x, &y)
        }
        _ => regular_compare(vm, coll, a, b),
    }
}

/// `collator_sort_internal` (collator_sort.c:281): the values are compared in
/// their UTF-16 form, then written back as UTF-8. `renumber` drops the keys.
fn sort_internal(vm: &mut Vm, a: &mut CallArgs, renumber: bool) -> Zval {
    let base = args_after_object(vm);
    let Some(r) = a.get(base).as_deref().and_then(array_ref) else {
        return Zval::Bool(false);
    };
    let flags = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        SORT_REGULAR
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let Some(coll) = coll_ptr(&o) else {
        return Zval::Bool(false);
    };
    if coll.is_null() {
        vm.throw_error("Error", "Object not initialized");
        return Zval::Null;
    }
    // copy the entries so a callback cannot see the in-place changes, then
    // convert the strings to UTF-16
    let mut entries: Vec<(Key, Zval)> = {
        let v = r.borrow();
        match &*v {
            Zval::Arr(x) => x.map_entries(|k, v| (k.clone(), v.deref())),
            _ => return Zval::Bool(false),
        }
    };
    for (_, v) in entries.iter_mut() {
        if let Zval::Str(s) = v {
            *v = Zval::Str(ZStr::new(zstr_utf16(s.as_bytes())));
        }
    }
    let mut cmp =
        |vm: &mut Vm, x: &(Key, Zval), y: &(Key, Zval)| compare_with(vm, coll, flags, &x.1, &y.1);
    let entries = stable_sort(vm, entries, &mut cmp);
    let mut out = ZArray::new();
    for (k, mut v) in entries {
        if let Zval::Str(s) = &v {
            v = Zval::Str(ZStr::new(zstr_utf16_to_utf8(s.as_bytes())));
        }
        if renumber {
            out.push(v);
        } else {
            out.set(k, v);
        }
    }
    *r.borrow_mut() = Zval::arr(out);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Bool(true)
}

/// A stable merge sort whose comparator needs the VM (the collator sorts call
/// back into PHP comparison for the non-string cases).
fn stable_sort<T: Clone>(
    vm: &mut Vm,
    mut v: Vec<T>,
    cmp: &mut dyn FnMut(&mut Vm, &T, &T) -> i32,
) -> Vec<T> {
    let n = v.len();
    if n < 2 {
        return v;
    }
    let mid = n / 2;
    let right = v.split_off(mid);
    let left = stable_sort(vm, v, cmp);
    let right = stable_sort(vm, right, cmp);
    let mut out = Vec::with_capacity(n);
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if cmp(vm, &left[i], &right[j]) <= 0 {
            out.push(left[i].clone());
            i += 1;
        } else {
            out.push(right[j].clone());
            j += 1;
        }
    }
    out.extend_from_slice(&left[i..]);
    out.extend_from_slice(&right[j..]);
    out
}

fn array_ref(v: &Zval) -> Option<crate::zval::ZRef> {
    match v {
        Zval::Ref(r) => Some(r.clone()),
        _ => None,
    }
}

fn sort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    sort_internal(vm, a, true)
}
fn asort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    sort_internal(vm, a, false)
}

/// `collator_sort_with_sort_keys` (collator_sort.c:361): one ICU sort key per
/// value, compared with `strcmp`; the result is a fresh packed array.
fn sort_with_sort_keys(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = args_after_object(vm);
    let Some(r) = a.get(base).as_deref().and_then(array_ref) else {
        return Zval::Bool(false);
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let Some(coll) = coll_ptr(&o) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let entries: Vec<Zval> = {
        let v = r.borrow();
        match &*v {
            Zval::Arr(x) => x.values().map(|v| v.deref()).collect(),
            _ => return Zval::Bool(false),
        }
    };
    if entries.is_empty() {
        return Zval::Bool(true);
    }
    let mut keyed: Vec<(Vec<u8>, Zval)> = Vec::with_capacity(entries.len());
    for v in entries {
        let u = match &v {
            Zval::Str(s) => match utf16(s.as_bytes()) {
                u if u.len() == utf16(s.as_bytes()).len() => utf16(s.as_bytes()),
                u => u,
            },
            _ => Vec::new(),
        };
        let key = match sort_key(coll, &u) {
            Some(k) => k,
            None => {
                set_error_code(vm, obj_code(&o));
                let full = format!(
                    "{}(): Sort with sort keys failed",
                    vm.current_function_name()
                );
                set_obj_error(&o, obj_code(&o), Some(full));
                set_custom_msg(vm, "Sort with sort keys failed");
                return Zval::Bool(false);
            }
        };
        keyed.push((key, v));
    }
    keyed.sort_by(|x, y| x.0.cmp(&y.0));
    let mut out = ZArray::new();
    for (_, v) in keyed {
        out.push(v);
    }
    *r.borrow_mut() = Zval::arr(out);
    Zval::Bool(true)
}

/// `ucol_getSortKey` into an owned buffer. The C key includes the trailing
/// NUL; `getSortKey` strips it, the sort only needs the ordering.
fn sort_key(coll: *mut icu::UCollator, s: &[u16]) -> Option<Vec<u8>> {
    let n =
        unsafe { icu::ucol_getSortKey(coll, s.as_ptr(), s.len() as i32, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut buf = vec![0u8; n as usize];
    let got =
        unsafe { icu::ucol_getSortKey(coll, s.as_ptr(), s.len() as i32, buf.as_mut_ptr(), n) };
    if got <= 0 {
        return None;
    }
    buf.truncate(got as usize);
    // the C code compares NUL-terminated keys with strcmp, so the trailing NUL
    // never takes part
    if buf.last() == Some(&0) {
        buf.pop();
    }
    Some(buf)
}

// ---- the rest of the class -----------------------------------------------------------

/// `collator_ctor` (collator_create.c:22).
fn ctor(vm: &mut Vm, o: &ZObj, locale: &[u8]) -> bool {
    error_reset(vm);
    if !check_locale_len(vm, locale.len()) {
        return false;
    }
    let Some(p) = coll_ptr(o) else {
        return false;
    };
    if !p.is_null() {
        vm.throw_error("Error", "Collator object is already constructed");
        return false;
    }
    let loc = if locale.is_empty() {
        super::default_locale(&*vm.ext.intl_mut())
    } else {
        String::from_utf8_lossy(locale).into_owned()
    };
    let c = icu::cstring(loc.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let ucoll = unsafe { icu::ucol_open(c.as_ptr(), &mut status) };
    set_obj_error(o, status, None);
    set_error_code(vm, status);
    if icu::u_failure(status) {
        let msg = "unable to open ICU collator";
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj_error(o, status, Some(full));
        set_custom_msg(vm, msg);
        return false;
    }
    o.native(|d: &mut CollData| d.ucoll = ucoll);
    true
}

fn construct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let old_exc = vm.ext.intl_mut().use_exceptions;
    let old_level = vm.ext.intl_mut().error_level;
    vm.ext.intl_mut().use_exceptions = true;
    vm.ext.intl_mut().error_level = 0;
    ctor(vm, &o, &locale);
    vm.ext.intl_mut().use_exceptions = old_exc;
    vm.ext.intl_mut().error_level = old_level;
    Zval::Null
}

/// `collator_create` / `Collator::create`: a fresh object, or null.
fn make(vm: &mut Vm, locale: &[u8]) -> Zval {
    let Some(ce) = vm.find_class(b"Collator") else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    if !ctor(vm, &o, locale) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let locale = vm.zval_to_bytes_silent(&arg(a, 0));
    make(vm, &locale)
}

fn compare(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = args_after_object(vm);
    let s1 = vm.zval_to_bytes_silent(&arg(a, base));
    let s2 = vm.zval_to_bytes_silent(&arg(a, base + 1));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let u1 = utf16(&s1);
    let u2 = utf16(&s2);
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    Zval::Long(ucol_strcoll(coll, &u1, &u2) as i64)
}

fn get_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let attr = to_long(&arg(a, args_after_object(vm)));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let v = unsafe { icu::ucol_getAttribute(coll, attr as i32, &mut status) };
    set_obj_error(&o, status, None);
    if !check_status(vm, &o, status, "Error getting attribute value") {
        return Zval::Bool(false);
    }
    Zval::Long(v as i64)
}

fn set_attribute(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = args_after_object(vm);
    let attr = to_long(&arg(a, base));
    let value = to_long(&arg(a, base + 1));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ucol_setAttribute(coll, attr as i32, value as i32, &mut status) };
    set_obj_error(&o, status, None);
    Zval::Bool(check_status(
        vm,
        &o,
        status,
        "Error setting attribute value",
    ))
}

fn get_strength(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    Zval::Long(unsafe { icu::ucol_getStrength(coll) } as i64)
}

fn set_strength(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let strength = to_long(&arg(a, args_after_object(vm)));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    unsafe { icu::ucol_setStrength(coll, strength as i32) };
    Zval::Bool(true)
}

fn get_locale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let type_ = to_long(&arg(a, args_after_object(vm)));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ucol_getLocaleByType(coll, type_ as i32, &mut status) };
    set_obj_error(&o, status, None);
    if !check_status(vm, &o, status, "Error getting locale by type") {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec(),
    ))
}

fn get_error_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let o = match vm.this() {
        Some(o) => o,
        None => match arg(a, 0).deref() {
            Zval::Obj(o) => o,
            _ => return Zval::Bool(false),
        },
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let o = match vm.this() {
        Some(o) => o,
        None => match arg(a, 0).deref() {
            Zval::Obj(o) => o,
            _ => return Zval::Bool(false),
        },
    };
    let (code, msg) = o
        .native(|d: &mut CollData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

fn get_sort_key(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, args_after_object(vm)));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if !check_initialized(vm, &o) {
        return Zval::Null;
    }
    let coll = coll_ptr(&o).unwrap_or(std::ptr::null_mut());
    let u = utf16(&s);
    // ucol_getSortKey's length includes the NUL terminator, which the returned
    // string drops
    let n =
        unsafe { icu::ucol_getSortKey(coll, u.as_ptr(), u.len() as i32, std::ptr::null_mut(), 0) };
    if n == 0 {
        return Zval::Bool(false);
    }
    let mut buf = vec![0u8; n as usize];
    let got =
        unsafe { icu::ucol_getSortKey(coll, u.as_ptr(), u.len() as i32, buf.as_mut_ptr(), n) };
    if got == 0 {
        return Zval::Bool(false);
    }
    buf.truncate(got as usize - 1);
    Zval::Str(ZStr::new(buf))
}

pub static COLLATOR: BuiltinClass = BuiltinClass {
    name: "collator",
    methods: &[
        ("__construct", construct),
        ("create", create_fn),
        ("compare", compare),
        ("sort", sort),
        ("sortwithsortkeys", sort_with_sort_keys),
        ("asort", asort),
        ("getattribute", get_attribute),
        ("setattribute", set_attribute),
        ("getstrength", get_strength),
        ("setstrength", set_strength),
        ("getlocale", get_locale),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getsortkey", get_sort_key),
    ],
    create: Some(create),
    no_new: false,
    // `clone_obj` is NULL: Collator cannot be cloned
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "collator_create" => create_fn(
        php_param!(locale: string)
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
    php_function!("intl", "collator_compare" => compare(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(string1: string),
        php_param!(string2: string)
    ) -> (false|int)),
    php_function!("intl", "collator_get_attribute" => get_attribute(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(attribute: int)
    ) -> (false|int)),
    php_function!("intl", "collator_set_attribute" => set_attribute(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(attribute: int),
        php_param!(value: int)
    ) -> bool),
    php_function!("intl", "collator_get_strength" => get_strength(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }])
    ) -> int),
    php_function!("intl", "collator_set_strength" => set_strength(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(strength: int)
    ) -> true),
    php_function!("intl", "collator_sort" => sort(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(&array: array),
        php_param!(flags: int = ("Collator::SORT_REGULAR", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Collator"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Collator"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"SORT_REGULAR")))) }))
    ) -> bool),
    php_function!("intl", "collator_sort_with_sort_keys" => sort_with_sort_keys(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(&array: array)
    ) -> bool),
    php_function!("intl", "collator_asort" => asort(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(&array: array),
        php_param!(flags: int = ("Collator::SORT_REGULAR", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Collator"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Collator"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"SORT_REGULAR")))) }))
    ) -> bool),
    php_function!("intl", "collator_get_locale" => get_locale(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!("type": int)
    ) -> (false|string)),
    php_function!("intl", "collator_get_error_code" => get_error_code(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }])
    ) -> (false|int)),
    php_function!("intl", "collator_get_error_message" => get_error_message(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }])
    ) -> (false|string)),
    php_function!("intl", "collator_get_sort_key" => get_sort_key(
        php_param!(object: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Collator"))] }]),
        php_param!(string: string)
    ) -> (false|string)),
];

#[allow(dead_code)]
fn _keep(_: &Zval) {
    let _ = U_ILLEGAL_ARGUMENT_ERROR;
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(CollData, CollData { ucoll: _, error: _ });
