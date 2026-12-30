//! ext/gettext argument validation, domain bindings and catalog dispatch.

mod catalog;
mod lookup;
mod plural;

use std::collections::HashMap;
use std::path::PathBuf;

use super::arg;
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::Zval;

#[derive(Default)]
struct Binding {
    dir: Option<PathBuf>,
    codeset: Option<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct State {
    domain: Option<Vec<u8>>,
    bindings: HashMap<Vec<u8>, Binding>,
    catalogs: HashMap<PathBuf, catalog::Catalog>,
}

impl State {
    fn domain(&self) -> &[u8] {
        self.domain.as_deref().unwrap_or(b"messages")
    }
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

/// Report the length check's failure the way `argument_value_error` does.
fn len_error(vm: &mut Vm, argno: usize, e: LenErr) -> bool {
    match e {
        LenErr::TooLong => vm.arg_value_error(argno, "is too long"),
        LenErr::Empty => vm.arg_value_error(argno, "must not be empty"),
    }
    false
}

/// `ZSTR_VAL` as a C string: the C code stops reading at the first NUL byte.
fn cstr(bytes: &[u8]) -> &[u8] {
    &bytes[..memchr::memchr(0, bytes).unwrap_or(bytes.len())]
}

fn bytes_arg(vm: &Vm, v: &Zval) -> Vec<u8> {
    match v {
        Zval::Str(s) => s.to_vec(),
        other => vm.zval_to_bytes_silent(other),
    }
}

fn textdomain(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if let Zval::Str(domain) = arg(a, 0) {
        if let Some(e) = check_domain_len(domain.len()) {
            len_error(vm, 1, e);
            return Zval::Null;
        }
        if domain.as_bytes() == b"0" {
            vm.arg_value_error(1, "cannot be zero");
            return Zval::Null;
        }
        let name = cstr(domain.as_bytes());
        vm.ext.gettext.domain = (!name.is_empty()).then(|| name.to_vec());
    }
    Zval::str(vm.ext.gettext.domain().to_vec())
}

fn singular(vm: &mut Vm, domain: &[u8], message: Vec<u8>, category: i32) -> Zval {
    // A miss returns the entire original PHP string, including embedded NULs.
    Zval::str(
        lookup::translate(vm, cstr(domain), category, cstr(&message), None).unwrap_or(message),
    )
}

fn plural(vm: &mut Vm, domain: &[u8], one: &[u8], many: &[u8], n: u64, category: i32) -> Zval {
    // The plural APIs always return a C string, including on a miss.
    Zval::str(
        lookup::translate(vm, cstr(domain), category, cstr(one), Some(n))
            .unwrap_or_else(|| cstr(if n == 1 { one } else { many }).to_vec()),
    )
}

fn gettext(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let msgid = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_msgid_len(msgid.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let domain = vm.ext.gettext.domain().to_vec();
    singular(vm, &domain, msgid, libc::LC_MESSAGES)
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
    singular(vm, &domain, msgid, libc::LC_MESSAGES)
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
    singular(vm, &domain, msgid, category as i32)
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
    let dir = match arg(a, 1) {
        Zval::Str(s) => Some(s.to_vec()),
        _ => None,
    };
    let target = match dir {
        None => {
            let dir = vm
                .ext
                .gettext
                .bindings
                .get(&domain)
                .and_then(|b| b.dir.clone());
            if cfg!(target_env = "musl") && dir.is_none() {
                return Zval::Bool(false);
            }
            return Zval::str(
                dir.unwrap_or_else(lookup::default_dir)
                    .into_os_string()
                    .into_encoded_bytes(),
            );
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
    vm.ext.gettext.bindings.entry(domain).or_default().dir =
        Some(super::fs::os_path(&target).into());
    Zval::str(target)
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
    let n = to_long(&arg(a, 2)) as u64;
    let domain = vm.ext.gettext.domain().to_vec();
    plural(vm, &domain, &m1, &m2, n, libc::LC_MESSAGES)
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
    let n = to_long(&arg(a, 3)) as u64;
    plural(vm, &domain, &m1, &m2, n, libc::LC_MESSAGES)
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
    let n = to_long(&arg(a, 3)) as u64;
    let category = to_long(&arg(a, 4));
    if category == libc::LC_ALL as i64 {
        vm.arg_value_error(5, "cannot be LC_ALL");
        return Zval::Null;
    }
    plural(vm, &domain, &m1, &m2, n, category as i32)
}

fn bind_textdomain_codeset(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let domain = bytes_arg(vm, &arg(a, 0));
    if let Some(e) = check_domain_len(domain.len()) {
        len_error(vm, 1, e);
        return Zval::Null;
    }
    let domain = cstr(&domain);
    if domain.is_empty() {
        return Zval::Bool(false);
    }
    let bindings = &mut vm.ext.gettext.bindings;
    if let Zval::Str(s) = arg(a, 1) {
        let name = cstr(s.as_bytes()).to_vec();
        bindings.entry(domain.to_vec()).or_default().codeset = Some(name.clone());
        return Zval::str(name);
    }
    bindings
        .get(domain)
        .and_then(|b| b.codeset.clone())
        .map_or(Zval::Bool(false), Zval::str)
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
        assert_eq!(cstr(b"ab\0cd"), b"ab");
        assert_eq!(cstr(b"abc"), b"abc");
    }
}
