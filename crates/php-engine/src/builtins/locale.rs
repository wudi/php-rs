//! ext/ctype, setlocale, localeconv and nl_langinfo.

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::arg;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) fn glibc_version() -> &'static [u8] {
    // SAFETY: glibc returns a static NUL-terminated version string.
    unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) }.to_bytes()
}

/// `ctype_impl` from ext/ctype/ctype.c: a string is checked byte by byte; any
/// other type goes through `ctype_fallback`, which is deprecated and only an
/// int still selects a character (or the digits/minus allowance).
fn ctype_check(
    vm: &mut Vm,
    a: &mut CallArgs,
    kind: &str,
    allow_digits: bool,
    allow_minus: bool,
) -> Zval {
    let v = &arg(a, 0);
    let iswhat = |c: u8| match kind {
        "digit" => c.is_ascii_digit(),
        "alpha" => c.is_ascii_alphabetic(),
        "alnum" => c.is_ascii_alphanumeric(),
        "upper" => c.is_ascii_uppercase(),
        "lower" => c.is_ascii_lowercase(),
        "punct" => c.is_ascii_punctuation(),
        "space" => matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C),
        "print" => (0x20..0x7F).contains(&c),
        "graph" => (0x21..0x7F).contains(&c),
        "xdigit" => c.is_ascii_hexdigit(),
        _ => c < 0x20 || c == 0x7F, // cntrl
    };
    let s = match v {
        Zval::Str(s) => s.as_bytes(),
        _ => {
            let d = v.deref();
            let ty = match &d {
                Zval::Obj(o) => o.class_name().c_str(),
                other => other.type_name().to_string(),
            };
            vm.docref_message(
                crate::vm::E::DEPRECATED,
                &format!("ctype_{kind}"),
                format!("Argument of type {ty} will be interpreted as string in the future")
                    .as_bytes(),
            );
            let i = match v {
                Zval::Long(i) => *i,
                _ => return Zval::Bool(false),
            };
            return Zval::Bool(if (0..=255).contains(&i) {
                iswhat(i as u8)
            } else if (-128..=-1).contains(&i) {
                iswhat((i + 256) as u8)
            } else if i >= 0 {
                allow_digits
            } else {
                allow_minus
            });
        }
    };
    Zval::Bool(!s.is_empty() && s.iter().all(|&c| iswhat(c)))
}

fn ctype_digit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "digit", true, false)
}
fn ctype_alpha(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "alpha", false, false)
}
fn ctype_alnum(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "alnum", true, false)
}
fn ctype_upper(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "upper", false, false)
}
fn ctype_lower(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "lower", false, false)
}
fn ctype_punct(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "punct", false, false)
}
fn ctype_space(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "space", false, false)
}
fn ctype_print(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "print", true, true)
}
fn ctype_graph(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "graph", true, true)
}
fn ctype_xdigit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "xdigit", true, false)
}
fn ctype_cntrl(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    ctype_check(vm, a, "cntrl", false, false)
}

fn setlocale(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if a.len() < 2 {
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "setlocale() expects at least 2 arguments, {} given",
                a.len()
            ),
        );
        return Zval::Null;
    }
    let cat = to_long(&arg(a, 0)) as libc::c_int;
    // each $locales is array|string|null; strict mode rejects ints outright,
    // weak mode converts scalars and objects with __toString()
    let strict = vm.frames.last().is_some_and(|f| match &f.oa {
        Some(oa) => oa.strict_types,
        None => false,
    }) || vm
        .frames
        .iter()
        .rev()
        .skip(1)
        .find_map(|f| f.oa.as_ref())
        .is_some_and(|oa| oa.strict_types);
    for (i, loc_arg) in a.iter().skip(1).enumerate() {
        let ok = match loc_arg.deref() {
            Zval::Arr(_) | Zval::Null | Zval::Str(_) => true,
            Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) => !strict,
            Zval::Obj(o) => !strict && o.ce().magic.tostring.is_some(),
            Zval::Resource(_) | Zval::Undef | Zval::Indirect(_) => false,
            Zval::Ref(r) => {
                let v = r.get();
                matches!(v, Zval::Arr(_) | Zval::Null | Zval::Str(_))
                    || (!strict
                        && !matches!(v, Zval::Resource(_) | Zval::Undef | Zval::Indirect(_)))
            }
        };
        if !ok {
            // #2 is the declared $locales parameter; the rest are the
            // variadic, which has no per-argument arg_info name
            let pn = if i == 0 { " ($locales)" } else { "" };
            let msg = format!(
                "setlocale(): Argument #{}{pn} must be of type array|string|null, {} given",
                i + 2,
                loc_arg.deref().value_name()
            );
            vm.throw_error("TypeError", &msg);
            return Zval::Null;
        }
    }
    for loc_arg in a.slice(1..).to_vec() {
        let cands: Vec<Zval> = match loc_arg.deref() {
            Zval::Arr(arr) => arr.values().map(|v| v.deref()).collect(),
            other => vec![other],
        };
        for c in cands {
            let Some(s) = vm.to_zstr(&c) else { continue };
            if let Some(r) = try_setlocale(vm, cat, s.as_bytes()) {
                return Zval::Str(ZStr::new(r));
            }
        }
    }
    Zval::Bool(false)
}

fn strcoll(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s1 = vm.zval_to_bytes_silent(&arg(a, 0));
    let s2 = vm.zval_to_bytes_silent(&arg(a, 1));
    Zval::Long(strcoll_bytes(&s1, &s2) as i64)
}

/// `strcoll` on byte strings (also used by SORT_LOCALE_STRING).
pub(crate) fn strcoll_bytes(s1: &[u8], s2: &[u8]) -> i32 {
    let (Ok(c1), Ok(c2)) = (std::ffi::CString::new(s1), std::ffi::CString::new(s2)) else {
        // strcoll() stops at an embedded NUL: compare those prefixes
        let p1: Vec<u8> = s1.iter().take_while(|&&c| c != 0).copied().collect();
        let p2: Vec<u8> = s2.iter().take_while(|&&c| c != 0).copied().collect();
        return crate::vm::ops::strcmp_norm(&p1, &p2);
    };
    // reads the same process-global collation state setlocale writes
    let _guard = locale_lock();
    unsafe { libc::strcoll(c1.as_ptr(), c2.as_ptr()) }
}

/// setlocale() mutates process-global libc state and is not thread-safe on
/// macOS: serialize it, and hold the lock while copying the returned string
/// (the pointer is into shared state). Other workers still see the change —
/// a locale set by one request leaks into the next on any thread, as it does
/// in php-fpm, where workers are separate processes and it does not.
static LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold while calling a libc function that reads the process locale
/// (`strcoll`, `strftime`): a concurrent `setlocale` may not race it.
pub(crate) fn locale_lock() -> std::sync::MutexGuard<'static, ()> {
    LOCALE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Initialize process-wide LC_CTYPE once, serialized with other libc locale
/// operations. PHP resets this category during process startup.
pub(crate) fn initialize_ctype() {
    static INITIALIZED: std::sync::Once = std::sync::Once::new();
    INITIALIZED.call_once(|| {
        let _guard = locale_lock();
        // SAFETY: setlocale reads these NUL-terminated literals and its
        // returned process-global pointer is inspected only for nullness.
        unsafe {
            if libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr()).is_null() {
                libc::setlocale(libc::LC_CTYPE, c"C".as_ptr());
            }
        }
    });
}

fn try_setlocale(vm: &mut Vm, cat: libc::c_int, loc: &[u8]) -> Option<Vec<u8>> {
    let query = loc == b"0";
    // string.c:4905: only an over-long name warns; every candidate is tried
    if !query && loc.len() >= 255 {
        vm.warn("setlocale(): Specified locale name is too long");
        return None;
    }
    let c = std::ffi::CString::new(loc).ok()?;
    let _guard = locale_lock();
    let r = unsafe { libc::setlocale(cat, if query { std::ptr::null() } else { c.as_ptr() }) };
    if r.is_null() {
        None
    } else {
        let s = unsafe { std::ffi::CStr::from_ptr(r) }.to_bytes().to_vec();
        // string.c:5044: remember a *set* LC_CTYPE, not a query; "C" is NULL
        if !query && (cat == libc::LC_CTYPE || cat == libc::LC_ALL) {
            crate::builtins::pcre::set_ctype_string(&s);
        }
        Some(s)
    }
}

/// The decimal point of the current `LC_NUMERIC` locale (`LCONV_DECIMAL_POINT`,
/// only the first byte: `*lconv->decimal_point`).
pub(crate) fn decimal_point() -> u8 {
    let _guard = locale_lock();
    unsafe {
        let p = (*libc::localeconv()).decimal_point;
        if p.is_null() { b'.' } else { *p as u8 }
    }
}

/// `localeconv()`: every string copied out of libc's static `lconv` under the
/// lock, `grouping`/`mon_grouping` as arrays of the raw `CHAR_MAX`-style bytes.
fn localeconv(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut out = ZArray::new();
    let (strs, longs, grouping, mon_grouping) = {
        let _guard = locale_lock();
        let lc = unsafe { *libc::localeconv() };
        let cs = |p: *const libc::c_char| -> Vec<u8> {
            if p.is_null() {
                Vec::new()
            } else {
                unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
            }
        };
        (
            [
                cs(lc.decimal_point),
                cs(lc.thousands_sep),
                cs(lc.int_curr_symbol),
                cs(lc.currency_symbol),
                cs(lc.mon_decimal_point),
                cs(lc.mon_thousands_sep),
                cs(lc.positive_sign),
                cs(lc.negative_sign),
            ],
            [
                lc.int_frac_digits,
                lc.frac_digits,
                lc.p_cs_precedes,
                lc.p_sep_by_space,
                lc.n_cs_precedes,
                lc.n_sep_by_space,
                lc.p_sign_posn,
                lc.n_sign_posn,
            ],
            cs(lc.grouping),
            cs(lc.mon_grouping),
        )
    };
    for (k, v) in [
        "decimal_point",
        "thousands_sep",
        "int_curr_symbol",
        "currency_symbol",
        "mon_decimal_point",
        "mon_thousands_sep",
        "positive_sign",
        "negative_sign",
    ]
    .iter()
    .zip(strs)
    {
        out.set(Key::from_bytes(k.as_bytes()), Zval::Str(ZStr::new(v)));
    }
    for (k, v) in [
        "int_frac_digits",
        "frac_digits",
        "p_cs_precedes",
        "p_sep_by_space",
        "n_cs_precedes",
        "n_sep_by_space",
        "p_sign_posn",
        "n_sign_posn",
    ]
    .iter()
    .zip(longs)
    {
        out.set(Key::from_bytes(k.as_bytes()), Zval::Long(v as i64));
    }
    // the C library encodes them as one char per group, CHAR_MAX meaning "no further"
    let groups = |b: Vec<u8>| Zval::arr(b.into_iter().map(|c| Zval::Long(c as i64)).collect());
    out.set(Key::from_bytes(b"grouping"), groups(grouping));
    out.set(Key::from_bytes(b"mon_grouping"), groups(mon_grouping));
    Zval::arr(out)
}

/// The items PHP's `nl_langinfo()` accepts. macOS `_langinfo.h` defines them
/// contiguously CODESET(0)..CRNCYSTR(56), and PHP's `#ifdef` whitelist covers
/// every one of those.
#[cfg(target_os = "macos")]
fn langinfo_item(item: i64) -> bool {
    (0..=56).contains(&item)
}

/// glibc spreads the categories over non-contiguous bases; these are the
/// values of the macros PHP's `#ifdef` whitelist covers in that build.
#[cfg(not(target_os = "macos"))]
fn langinfo_item(item: i64) -> bool {
    matches!(
        item,
        14 | 65_536..=65_538
            | 131_072..=131_116
            | 131_118..=131_121
            | 262_144..=262_159
            | 327_680..=327_683
    )
}

fn nl_langinfo(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let item = to_long(&arg(a, 0));
    if !langinfo_item(item) {
        vm.warn(format!("nl_langinfo(): Item '{item}' is not valid"));
        return Zval::Bool(false);
    }
    let _guard = locale_lock();
    let p = unsafe { libc::nl_langinfo(item as libc::nl_item) };
    if p.is_null() {
        Zval::Bool(false)
    } else {
        Zval::Str(ZStr::new(
            unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec(),
        ))
    }
}

pub(super) static CTYPE_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("ctype", ctype_digit(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_alpha(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_alnum(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_upper(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_lower(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_punct(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_space(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_print(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_graph(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_xdigit(php_param!(text: mixed)) -> bool),
    php_function!("ctype", ctype_cntrl(php_param!(text: mixed)) -> bool),
];

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", setlocale(
        php_param!(category: int),
        php_param!(locales: none),
        php_param!(...rest: none)
    ) -> (false|string)),
    php_function!("standard", localeconv() -> array),
    php_function!("standard", nl_langinfo(php_param!(item: int)) -> (false|string)),
    php_function!("standard", strcoll(php_param!(string1: string), php_param!(string2: string)) -> int),
];
