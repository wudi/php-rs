//! ext/intl/spoofchecker: the `Spoofchecker` class (spoofchecker_main.c).
//! ICU's `uspoof_*` runs the confusable/suspicious checks and owns the
//! restriction levels; this is PHP's argument handling and error reporting.

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::args::Arguments as CallArgs;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::Zval;

use super::super::{BuiltinClass, arg, has_arg};

/// `USPOOF_*` restriction levels (uspoof.h:471).
const USPOOF_ASCII: i64 = 0x10000000;
const USPOOF_SINGLE_SCRIPT_RESTRICTIVE: i64 = 0x20000000;
const USPOOF_HIGHLY_RESTRICTIVE: i64 = 0x30000000;
const USPOOF_MODERATELY_RESTRICTIVE: i64 = 0x40000000;
const USPOOF_MINIMALLY_RESTRICTIVE: i64 = 0x50000000;
const USPOOF_UNRESTRICTIVE: i64 = 0x60000000;
/// `USET_*` pattern options (uset.h).
const USET_IGNORE_SPACE: i64 = 1;
const USET_CASE_INSENSITIVE: i64 = 2;
const USET_ADD_CASE_MAPPINGS: i64 = 4;
const USET_SIMPLE_CASE_INSENSITIVE: i64 = 0x0002_0000;

/// The `Spoofchecker_object`.
pub struct SpoofData {
    pub sc: *mut icu::USpoofChecker,
    pub res: *mut icu::USpoofCheckResult,
    pub error: super::IntlError,
}

impl Drop for SpoofData {
    fn drop(&mut self) {
        unsafe {
            if !self.res.is_null() {
                icu::uspoof_closeCheckResult(self.res);
            }
            if !self.sc.is_null() {
                icu::uspoof_close(self.sc);
            }
        }
    }
}

/// `Spoofchecker_object_create`: only the error starts out set; the checker
/// itself is opened by `__construct` (spoofchecker_create.c:39).
fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(SpoofData {
        sc: std::ptr::null_mut(),
        res: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

/// `Spoofchecker::__construct` (spoofchecker_create.c:24).
fn construct(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    if data(&o).map(|(sc, _)| !sc.is_null()).unwrap_or(false) {
        vm.throw_error("Error", "Spoofchecker object is already constructed");
        return Zval::Null;
    }
    let mut status: i32 = U_ZERO_ERROR;
    let sc = unsafe { icu::uspoof_open(&mut status) };
    set_obj(&o, status, None);
    if icu::u_failure(status) {
        vm.throw_error(
            "IntlException",
            "Spoofchecker::__construct(): unable to open ICU Spoof Checker",
        );
        return Zval::Null;
    }
    // ICU >= 58: default restriction level plus the check-result holder
    unsafe {
        icu::uspoof_setRestrictionLevel(sc, USPOOF_HIGHLY_RESTRICTIVE as i32);
    }
    let mut s2: i32 = U_ZERO_ERROR;
    let res = unsafe { icu::uspoof_openCheckResult(&mut s2) };
    o.native(|d: &mut SpoofData| {
        d.sc = sc;
        d.res = res;
    });
    Zval::Null
}

fn data(o: &ZObj) -> Option<(*mut icu::USpoofChecker, *mut icu::USpoofCheckResult)> {
    o.native(|d: &mut SpoofData| (d.sc, d.res))
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut SpoofData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    Some(o)
}

fn utf16_of(b: &[u8]) -> Vec<u16> {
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
    let mut out = vec![0u16; len as usize + 1];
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

/// `php_error_docref(NULL, E_WARNING, "(%d) %s", code, u_errorName(code))`.
fn warn_status(vm: &mut Vm, code: i32) {
    let name = icu::error_name(code);
    vm.warn(format!("{}(): ({code}) {name}", vm.current_function_name()));
}

fn is_suspicious(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let text = vm.zval_to_bytes_silent(&arg(a, base));
    let err_ref = match a.get(base + 1).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, res)) = data(&o) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let ret = unsafe {
        icu::uspoof_check2UTF8(
            sc,
            text.as_ptr() as *const _,
            text.len() as i32,
            res,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        set_obj(&o, status, None);
        warn_status(vm, status);
        let mut s2: i32 = U_ZERO_ERROR;
        let errmask = unsafe { icu::uspoof_getCheckResultChecks(res, &mut s2) };
        if errmask != ret {
            vm.warn(format!(
                "{}(): unexpected error ({ret}), does not relate to the flags passed to setChecks ({errmask})",
                vm.current_function_name()
            ));
        }
        return Zval::Bool(true);
    }
    if let Some(r) = &err_ref {
        vm.assign_to_typed_ref(r, Zval::Long(ret as i64));
    }
    Zval::Bool(ret != 0)
}

fn are_confusable(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let s1 = vm.zval_to_bytes_silent(&arg(a, base));
    let s2 = vm.zval_to_bytes_silent(&arg(a, base + 1));
    let err_ref = match a.get(base + 2).as_deref() {
        Some(Zval::Ref(r)) => Some(r.clone()),
        _ => None,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, _)) = data(&o) else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    let ret = if s1.len() > i32::MAX as usize || s2.len() > i32::MAX as usize {
        set_obj(&o, super::U_BUFFER_OVERFLOW_ERROR, None);
        return Zval::Bool(true);
    } else {
        unsafe {
            icu::uspoof_areConfusableUTF8(
                sc,
                s1.as_ptr() as *const _,
                s1.len() as i32,
                s2.as_ptr() as *const _,
                s2.len() as i32,
                &mut status,
            )
        }
    };
    if icu::u_failure(status) {
        set_obj(&o, status, None);
        warn_status(vm, status);
        return Zval::Bool(true);
    }
    if let Some(r) = &err_ref {
        vm.assign_to_typed_ref(r, Zval::Long(ret as i64));
    }
    Zval::Bool(ret != 0)
}

fn set_allowed_locales(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let locales = vm.zval_to_bytes_silent(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, _)) = data(&o) else {
        return Zval::Null;
    };
    let c = icu::cstring(&locales);
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::uspoof_setAllowedLocales(sc, c.as_ptr(), &mut status) };
    if icu::u_failure(status) {
        set_obj(&o, status, None);
        warn_status(vm, status);
    }
    Zval::Null
}

fn set_checks(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let checks = to_long(&arg(a, base));
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, _)) = data(&o) else {
        return Zval::Null;
    };
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::uspoof_setChecks(sc, checks as i32, &mut status) };
    if icu::u_failure(status) {
        set_obj(&o, status, None);
        warn_status(vm, status);
    }
    Zval::Null
}

fn set_restriction_level(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let level = to_long(&arg(a, base));
    if ![
        USPOOF_ASCII,
        USPOOF_SINGLE_SCRIPT_RESTRICTIVE,
        USPOOF_HIGHLY_RESTRICTIVE,
        USPOOF_MODERATELY_RESTRICTIVE,
        USPOOF_MINIMALLY_RESTRICTIVE,
        USPOOF_UNRESTRICTIVE,
    ]
    .contains(&level)
    {
        vm.arg_value_error(
            base + 1,
            "must be one of Spoofchecker::ASCII, Spoofchecker::SINGLE_SCRIPT_RESTRICTIVE, Spoofchecker::HIGHLY_RESTRICTIVE, Spoofchecker::MODERATELY_RESTRICTIVE, Spoofchecker::MINIMALLY_RESTRICTIVE, or Spoofchecker::UNRESTRICTIVE",
        );
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, _)) = data(&o) else {
        return Zval::Null;
    };
    unsafe { icu::uspoof_setRestrictionLevel(sc, level as i32) };
    Zval::Null
}

fn set_allowed_chars(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let base = super::common_base(vm);
    let pattern = vm.zval_to_bytes_silent(&arg(a, base));
    let option = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        0
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some((sc, _)) = data(&o) else {
        return Zval::Null;
    };
    if pattern.len() > i32::MAX as usize {
        vm.arg_value_error(
            base + 1,
            &format!("must be less than or equal to {} bytes long", i32::MAX),
        );
        return Zval::Null;
    }
    if pattern.first() != Some(&b'[') || pattern.last() != Some(&b']') {
        vm.arg_value_error(
            base + 1,
            "must be a valid regular expression character set pattern",
        );
        return Zval::Null;
    }
    let u = utf16_of(&pattern);
    let set = unsafe { icu::uset_openEmpty() };
    let ok_option = option == 0
        || option == USET_IGNORE_SPACE
        || option == (USET_IGNORE_SPACE | USET_SIMPLE_CASE_INSENSITIVE)
        || option == (USET_IGNORE_SPACE | USET_CASE_INSENSITIVE)
        || option == (USET_IGNORE_SPACE | USET_ADD_CASE_MAPPINGS);
    if !ok_option {
        vm.arg_value_error(
            base + 2,
            "must be a valid pattern option, 0 or (SpoofChecker::IGNORE_SPACE|(<none> or SpoofChecker::CASE_INSENSITIVE or SpoofChecker::ADD_CASE_MAPPINGS or SpoofChecker::SIMPLE_CASE_INSENSITIVE))",
        );
        unsafe { icu::uset_close(set) };
        return Zval::Null;
    }
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::uset_applyPattern(set, u.as_ptr(), u.len() as i32, option as u32, &mut status) };
    if icu::u_failure(status) {
        vm.arg_value_error(
            base + 1,
            &format!(
                "must be a valid regular expression character set pattern ({status}) {}",
                icu::error_name(status)
            ),
        );
        unsafe { icu::uset_close(set) };
        return Zval::Null;
    }
    unsafe {
        icu::uset_compact(set);
        icu::uspoof_setAllowedChars(sc, set, &mut status);
        icu::uset_close(set);
    }
    if icu::u_failure(status) {
        set_obj(&o, status, None);
        warn_status(vm, status);
    }
    Zval::Null
}

pub static SPOOFCHECKER: BuiltinClass = BuiltinClass {
    name: "spoofchecker",
    methods: &[
        ("__construct", construct),
        ("issuspicious", is_suspicious),
        ("areconfusable", are_confusable),
        ("setallowedlocales", set_allowed_locales),
        ("setchecks", set_checks),
        ("setrestrictionlevel", set_restriction_level),
        ("setallowedchars", set_allowed_chars),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `spoofchecker_clone_object` (spoofchecker_class.c): `uspoof_clone`, or an
/// error when unconstructed.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let (sc, _) = data(o)?;
    if sc.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized Spoofchecker");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::uspoof_clone(sc, &mut status) };
    if icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone Spoofchecker");
        set_error_code(vm, status);
        set_custom_msg(vm, "Failed to clone Spoofchecker");
        return Some(Extra::None);
    }
    let mut s2: i32 = U_ZERO_ERROR;
    let res = unsafe { icu::uspoof_openCheckResult(&mut s2) };
    Some(Extra::Native(Box::new(SpoofData {
        sc: n,
        res,
        error: Default::default(),
    })))
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    SpoofData,
    SpoofData {
        sc: _,
        res: _,
        error: _
    }
);
