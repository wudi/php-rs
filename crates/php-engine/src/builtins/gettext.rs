//! ext/gettext: `gettext.c`, over the same libintl the reference PHP links
//! (`libintl.8.dylib`). This module only reproduces PHP's argument checks and
//! the `realpath`/`getcwd` handling around the libintl calls; catalog lookup,
//! plural forms, domain binding and codeset conversion are libintl's.

use crate::args::Arguments as CallArgs;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong};

use super::arg;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

// libintl.h redirects these names to the `libintl_`-prefixed symbols, which is
// what the reference PHP imports too.
#[cfg_attr(not(target_os = "linux"), link(name = "intl"))]
unsafe extern "C" {
    #[cfg_attr(target_os = "linux", link_name = "textdomain")]
    fn libintl_textdomain(domain: *const c_char) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "gettext")]
    fn libintl_gettext(msgid: *const c_char) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "dgettext")]
    fn libintl_dgettext(domain: *const c_char, msgid: *const c_char) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "dcgettext")]
    fn libintl_dcgettext(
        domain: *const c_char,
        msgid: *const c_char,
        category: c_int,
    ) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "bindtextdomain")]
    fn libintl_bindtextdomain(domain: *const c_char, dir: *const c_char) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "ngettext")]
    fn libintl_ngettext(m1: *const c_char, m2: *const c_char, n: c_ulong) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "dngettext")]
    fn libintl_dngettext(
        domain: *const c_char,
        m1: *const c_char,
        m2: *const c_char,
        n: c_ulong,
    ) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "dcngettext")]
    fn libintl_dcngettext(
        domain: *const c_char,
        m1: *const c_char,
        m2: *const c_char,
        n: c_ulong,
        category: c_int,
    ) -> *mut c_char;
    #[cfg_attr(target_os = "linux", link_name = "bind_textdomain_codeset")]
    fn libintl_bind_textdomain_codeset(
        domain: *const c_char,
        codeset: *const c_char,
    ) -> *mut c_char;
}

/// PHP_GETTEXT_MAX_DOMAIN_LENGTH / PHP_GETTEXT_MAX_MSGID_LENGTH (gettext.c:50).
const MAX_DOMAIN: usize = 1024;
const MAX_MSGID: usize = 4096;

/// The two failures PHP_GETTEXT_DOMAIN_LENGTH_CHECK reports.
#[derive(PartialEq, Debug)]
enum LenErr {
    TooLong,
    Empty,
}

fn check_domain_len(n: usize) -> Option<LenErr> {
    if n > MAX_DOMAIN {
        Some(LenErr::TooLong)
    } else if n == 0 {
        Some(LenErr::Empty)
    } else {
        None
    }
}

fn check_msgid_len(n: usize) -> Option<LenErr> {
    (n > MAX_MSGID).then_some(LenErr::TooLong)
}

/// Report the length check's failure the way `zend_argument_value_error` does.
fn len_error(vm: &mut Vm, argno: usize, e: LenErr) -> bool {
    match e {
        LenErr::TooLong => vm.arg_value_error(argno, "is too long"),
        LenErr::Empty => vm.arg_value_error(argno, "must not be empty"),
    }
    false
}

/// `ZSTR_VAL` as a C string: the C code stops reading at the first NUL byte.
fn cstr(b: &[u8]) -> CString {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    CString::new(&b[..end]).unwrap_or_default()
}

fn bytes_arg(vm: &Vm, v: &Zval) -> Vec<u8> {
    match v {
        Zval::Str(s) => s.to_vec(),
        other => vm.zval_to_bytes_silent(other),
    }
}

/// Copy a libintl result; `None` when it returned NULL.
fn taken(p: *mut c_char) -> Option<Zval> {
    if p.is_null() {
        None
    } else {
        Some(Zval::Str(ZStr::new(
            unsafe { CStr::from_ptr(p) }.to_bytes().to_vec(),
        )))
    }
}

/// `gettext`/`dgettext`/`dcgettext`: when libintl hands back its own input
/// pointer the message was not translated, and PHP returns the whole original
/// string (`RETURN_STR_COPY(msgid)`) rather than the truncated C prefix.
fn translated(p: *mut c_char, input: &CString, full: &[u8]) -> Zval {
    if !p.is_null() && std::ptr::eq(p, input.as_ptr()) {
        return Zval::Str(ZStr::new(full.to_vec()));
    }
    taken(p).unwrap_or_else(|| Zval::Str(ZStr::new(full.to_vec())))
}

fn textdomain(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = match arg(a, 0) {
        Zval::Str(s) => Some(s.to_vec()),
        _ => None,
    };
    let c = match &domain {
        Some(d) => {
            if let Some(e) = check_domain_len(d.len()) {
                len_error(vm, 1, e);
                return Zval::Null;
            }
            if d == b"0" {
                vm.arg_value_error(1, "cannot be zero");
                return Zval::Null;
            }
            Some(cstr(d))
        }
        None => None,
    };
    let r = unsafe { libintl_textdomain(c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())) };
    taken(r).unwrap_or_else(|| Zval::Str(ZStr::empty()))
}

fn gettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msgid = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_msgid_len(msgid.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let c = cstr(&msgid);
    translated(unsafe { libintl_gettext(c.as_ptr()) }, &c, &msgid)
}

fn dgettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let msgid = bytes_arg(vm, &arg(a, 1));
    if let Some(e) = check_msgid_len(msgid.len()) {
        len_error(vm, 2, e);
        return Zval::Null;
    }
    let (d, m) = (cstr(&domain), cstr(&msgid));
    translated(
        unsafe { libintl_dgettext(d.as_ptr(), m.as_ptr()) },
        &m,
        &msgid,
    )
}

fn dcgettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let msgid = bytes_arg(vm, &arg(a, 1));
    if let Some(e) = check_msgid_len(msgid.len()) {
        len_error(vm, 2, e);
        return Zval::Null;
    }
    let category = to_long(&arg(a, 2));
    if category == libc::LC_ALL as i64 {
        vm.arg_value_error(3, "cannot be LC_ALL");
        return Zval::Null;
    }
    let (d, m) = (cstr(&domain), cstr(&msgid));
    translated(
        unsafe { libintl_dcgettext(d.as_ptr(), m.as_ptr(), category as c_int) },
        &m,
        &msgid,
    )
}

/// `VCWD_REALPATH`: canonicalize against the VM's cwd, not the process's (php-rs
/// tracks `chdir()` itself).
fn realpath(vm: &Vm, p: &[u8]) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(p));
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(std::ffi::OsStr::from_bytes(&vm.cwd)).join(path)
    };
    std::fs::canonicalize(full)
        .ok()
        .map(|p| p.as_os_str().as_bytes().to_vec())
}

fn bindtextdomain(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let cd = cstr(&domain);
    let dir = match arg(a, 1) {
        Zval::Str(s) => Some(s.to_vec()),
        _ => None,
    };
    let target = match dir {
        None => {
            // a POSIX implementation may return NULL for an unbound domain
            return match taken(unsafe { libintl_bindtextdomain(cd.as_ptr(), std::ptr::null()) }) {
                Some(v) => v,
                None => Zval::Bool(false),
            };
        }
        // "" and "0" mean the current directory
        Some(d) if !d.is_empty() && d != b"0" => match realpath(vm, &d) {
            Some(p) => p,
            None => return Zval::Bool(false),
        },
        Some(_) => match realpath(vm, &vm.cwd.clone()) {
            Some(p) => p,
            None => return Zval::Bool(false),
        },
    };
    let ct = cstr(&target);
    taken(unsafe { libintl_bindtextdomain(cd.as_ptr(), ct.as_ptr()) }).unwrap_or(Zval::Bool(false))
}

fn ngettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let m1 = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_msgid_len(m1.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let m2 = bytes_arg(vm, &arg(a, 1));
    if let Some(e) = check_msgid_len(m2.len()) {
        len_error(vm, 2, e);
        return Zval::Null;
    }
    let n = to_long(&arg(a, 2)) as c_ulong;
    let (c1, c2) = (cstr(&m1), cstr(&m2));
    taken(unsafe { libintl_ngettext(c1.as_ptr(), c2.as_ptr(), n) })
        .unwrap_or_else(|| Zval::Str(ZStr::new(m1)))
}

fn dngettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let m1 = bytes_arg(vm, &arg(a, 1));
    if let Some(e) = check_msgid_len(m1.len()) {
        len_error(vm, 2, e);
        return Zval::Null;
    }
    let m2 = bytes_arg(vm, &arg(a, 2));
    if let Some(e) = check_msgid_len(m2.len()) {
        len_error(vm, 3, e);
        return Zval::Null;
    }
    let n = to_long(&arg(a, 3)) as c_ulong;
    let (d, c1, c2) = (cstr(&domain), cstr(&m1), cstr(&m2));
    taken(unsafe { libintl_dngettext(d.as_ptr(), c1.as_ptr(), c2.as_ptr(), n) })
        .unwrap_or_else(|| Zval::Str(ZStr::new(m1)))
}

fn dcngettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let m1 = bytes_arg(vm, &arg(a, 1));
    if let Some(e) = check_msgid_len(m1.len()) {
        len_error(vm, 2, e);
        return Zval::Null;
    }
    let m2 = bytes_arg(vm, &arg(a, 2));
    if let Some(e) = check_msgid_len(m2.len()) {
        len_error(vm, 3, e);
        return Zval::Null;
    }
    let n = to_long(&arg(a, 3)) as c_ulong;
    let category = to_long(&arg(a, 4));
    if category == libc::LC_ALL as i64 {
        vm.arg_value_error(5, "cannot be LC_ALL");
        return Zval::Null;
    }
    let (d, c1, c2) = (cstr(&domain), cstr(&m1), cstr(&m2));
    taken(unsafe { libintl_dcngettext(d.as_ptr(), c1.as_ptr(), c2.as_ptr(), n, category as c_int) })
        .unwrap_or_else(|| Zval::Str(ZStr::new(m1)))
}

fn bind_textdomain_codeset(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let codeset = match arg(a, 1) {
        Zval::Str(s) => Some(cstr(s.as_bytes())),
        _ => None,
    };
    let cd = cstr(&domain);
    let r = unsafe {
        libintl_bind_textdomain_codeset(
            cd.as_ptr(),
            codeset.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        )
    };
    taken(r).unwrap_or(Zval::Bool(false))
}

// registration order is the reference's `ext_functions` table
// (`get_extension_funcs('gettext')` lists it in this order)
pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("gettext", textdomain(php_param!(domain: (null|string) = php_default!(null))) -> string),
    php_function!("gettext", gettext(php_param!(message: string)) -> string),
    php_function!("gettext", "_" => gettext(php_param!(message: string)) -> string),
    php_function!("gettext", dgettext(php_param!(domain: string), php_param!(message: string)) -> string),
    php_function!("gettext", dcgettext(
        php_param!(domain: string),
        php_param!(message: string),
        php_param!(category: int)
    ) -> string),
    php_function!("gettext", bindtextdomain(
        php_param!(domain: string),
        php_param!(directory: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("gettext", ngettext(
        php_param!(singular: string),
        php_param!(plural: string),
        php_param!(count: int)
    ) -> string),
    php_function!("gettext", dngettext(
        php_param!(domain: string),
        php_param!(singular: string),
        php_param!(plural: string),
        php_param!(count: int)
    ) -> string),
    php_function!("gettext", dcngettext(
        php_param!(domain: string),
        php_param!(singular: string),
        php_param!(plural: string),
        php_param!(count: int),
        php_param!(category: int)
    ) -> string),
    php_function!("gettext", bind_textdomain_codeset(
        php_param!(domain: string),
        php_param!(codeset: (null|string) = php_default!(null))
    ) -> (false|string)),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_checks_match_gettext_c() {
        // PHP_GETTEXT_DOMAIN_LENGTH_CHECK: > 1024 too long, then == 0 empty
        assert_eq!(check_domain_len(1), None);
        assert_eq!(check_domain_len(MAX_DOMAIN), None);
        assert_eq!(check_domain_len(MAX_DOMAIN + 1), Some(LenErr::TooLong));
        assert_eq!(check_domain_len(0), Some(LenErr::Empty));
        // PHP_GETTEXT_LENGTH_CHECK: only the upper bound
        assert_eq!(check_msgid_len(MAX_MSGID), None);
        assert_eq!(check_msgid_len(MAX_MSGID + 1), Some(LenErr::TooLong));
        assert_eq!(check_msgid_len(0), None);
    }

    #[test]
    fn cstr_stops_at_embedded_nul() {
        assert_eq!(cstr(b"ab\0cd").to_bytes(), b"ab");
        assert_eq!(cstr(b"abc").to_bytes(), b"abc");
    }
}
