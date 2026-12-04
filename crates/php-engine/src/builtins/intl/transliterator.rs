//! ext/intl/transliterator: the `Transliterator` class
//! (transliterator_methods.c). ICU's `utrans_*` owns the rule engine; this is
//! PHP's id/rule conversion, the direction argument and the
//! grow-on-overflow transliteration loop.

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `TRANSLITERATOR_FORWARD` / `_REVERSE`.
const FORWARD: i64 = 0;
const REVERSE: i64 = 1;
/// `UTRANS_FORWARD` / `UTRANS_REVERSE` (the same values).
const UTRANS_FORWARD: i32 = 0;
const UTRANS_REVERSE: i32 = 1;

pub struct TransData {
    pub utrans: *mut icu::UTransliterator,
    pub error: super::IntlError,
}

impl Drop for TransData {
    fn drop(&mut self) {
        if !self.utrans.is_null() {
            unsafe { icu::utrans_close(self.utrans) };
            self.utrans = std::ptr::null_mut();
        }
    }
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(TransData {
        utrans: std::ptr::null_mut(),
        error: Default::default(),
    }))
}

fn trans_of(o: &ZObj) -> Option<*mut icu::UTransliterator> {
    o.native(|d: &mut TransData| d.utrans)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut TransData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut TransData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

fn fetch(vm: &mut Vm, a: &CallArgs) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let p = trans_of(&o)?;
    if p.is_null() {
        vm.throw_error("Error", "Found unconstructed Transliterator");
        return None;
    }
    Some(o)
}

fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        let full = format!("{}(): {msg}", vm.current_function_name());
        set_obj(o, code, Some(full));
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

fn utf16_of(b: &[u8]) -> Result<Vec<u16>, i32> {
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
        if !icu::u_failure(status) && len == 0 {
            return Ok(Vec::new());
        }
        return Err(status);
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
        return Err(status);
    }
    out.truncate(got.max(0) as usize);
    Ok(out)
}

fn utf8_of(s: &[u16]) -> Option<Vec<u8>> {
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

/// `transliterator_object_construct`: store the ICU handle and write the
/// readonly `$id` property from `utrans_getUnicodeID`.
fn object_construct(vm: &mut Vm, o: &ZObj, utrans: *mut icu::UTransliterator) -> bool {
    o.native(|d: &mut TransData| d.utrans = utrans);
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    let p = unsafe { icu::utrans_getUnicodeID(utrans, &mut len) };
    if p.is_null() {
        set_obj(o, status, None);
        return check(vm, o, "internal constructor call failed");
    }
    let id = unsafe { std::slice::from_raw_parts(p, len.max(0) as usize) };
    let Some(s) = utf8_of(id) else {
        return false;
    };
    status = U_ZERO_ERROR;
    let _ = &mut status;
    // the readonly `$id` slot is the class's first declared property
    if let Some(slot) = o.props.borrow_mut().first_mut() {
        *slot = Zval::Str(ZStr::new(s));
    }
    let _ = vm;
    true
}

/// `create_transliterator` (transliterator_methods.c:30).
fn make(vm: &mut Vm, id: &[u8], direction: i64) -> Option<Zval> {
    let ce = vm.find_class(b"Transliterator")?;
    let o = vm.instantiate_raw(&ce);
    if direction != FORWARD && direction != REVERSE {
        return None;
    }
    let u = match utf16_of(id) {
        Ok(u) => u,
        Err(code) => {
            set_obj(&o, code, None);
            set_error_code(vm, code);
            set_custom_msg(vm, "String conversion of id to UTF-16 failed");
            return None;
        }
    };
    let mut status: i32 = U_ZERO_ERROR;
    let utrans = unsafe {
        icu::utrans_openU(
            u.as_ptr(),
            u.len() as i32,
            if direction == FORWARD {
                UTRANS_FORWARD
            } else {
                UTRANS_REVERSE
            },
            std::ptr::null(),
            -1,
            std::ptr::null_mut(),
            &mut status,
        )
    };
    if icu::u_failure(status) || utrans.is_null() {
        set_obj(&o, status, None);
        set_error_code(vm, status);
        set_custom_msg(
            vm,
            &format!(
                "unable to open ICU transliterator with id \"{}\"",
                String::from_utf8_lossy(id)
            ),
        );
        return None;
    }
    if !object_construct(vm, &o, utrans) {
        return None;
    }
    Some(Zval::Obj(o))
}

fn create_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let id = vm.zval_to_bytes_silent(&arg(a, 0));
    let dir = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FORWARD
    };
    if dir != FORWARD && dir != REVERSE {
        vm.arg_value_error(
            2,
            "must be either Transliterator::FORWARD or Transliterator::REVERSE",
        );
        return Zval::Null;
    }
    error_reset(vm);
    match make(vm, &id, dir) {
        Some(v) => v,
        None => Zval::Null,
    }
}

/// `transliterator_create_from_rules`: the synthetic id is "RulesTransPHP".
fn create_from_rules(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let rules = vm.zval_to_bytes_silent(&arg(a, 0));
    let dir = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        FORWARD
    };
    if dir != FORWARD && dir != REVERSE {
        vm.arg_value_error(
            2,
            "must be either Transliterator::FORWARD or Transliterator::REVERSE",
        );
        return Zval::Null;
    }
    error_reset(vm);
    let Some(ce) = vm.find_class(b"Transliterator") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    let urules = match utf16_of(&rules) {
        Ok(u) => u,
        Err(code) => {
            set_obj(&o, code, None);
            check(vm, &o, "String conversion of rules to UTF-16 failed");
            return Zval::Null;
        }
    };
    let id: Vec<u16> = "RulesTransPHP".encode_utf16().collect();
    let mut status: i32 = U_ZERO_ERROR;
    let mut pe = icu::UParseError::default();
    let utrans = unsafe {
        icu::utrans_openU(
            id.as_ptr(),
            id.len() as i32,
            if dir == FORWARD {
                UTRANS_FORWARD
            } else {
                UTRANS_REVERSE
            },
            urules.as_ptr(),
            urules.len() as i32,
            &mut pe,
            &mut status,
        )
    };
    set_obj(&o, status, None);
    set_error_code(vm, status);
    if icu::u_failure(status) || utrans.is_null() {
        let msg = format!(
            "unable to create ICU transliterator from rules ({})",
            super::msgformat::parse_error_string(&pe)
        );
        set_obj(
            &o,
            status,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, &msg);
        return Zval::Null;
    }
    if !object_construct(vm, &o, utrans) {
        return Zval::Null;
    }
    Zval::Obj(o)
}

fn create_inverse(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = trans_of(&o).unwrap_or(std::ptr::null_mut());
    let Some(ce) = vm.find_class(b"Transliterator") else {
        return Zval::Null;
    };
    let no = vm.instantiate_raw(&ce);
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::utrans_openInverse(p, &mut status) };
    set_obj(&no, status, None);
    if !check(vm, &no, "could not create inverse ICU transliterator") {
        return Zval::Null;
    }
    if !object_construct(vm, &no, n) {
        return Zval::Null;
    }
    Zval::Obj(no)
}

fn list_ids(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let mut status: i32 = U_ZERO_ERROR;
    let en = unsafe { icu::utrans_openIDs(&mut status) };
    if !super::check_status(vm, status, "Failed to obtain registered transliterators") {
        return Zval::Null;
    }
    let mut out = ZArray::new();
    loop {
        let mut len = 0i32;
        let elem = unsafe { icu::uenum_unext(en, &mut len, &mut status) };
        if elem.is_null() {
            break;
        }
        let u = unsafe { std::slice::from_raw_parts(elem, len.max(0) as usize) };
        match utf8_of(u) {
            Some(v) => {
                out.push(Zval::Str(ZStr::new(v)));
            }
            None => break,
        }
    }
    unsafe { icu::uenum_close(en) };
    set_error_code(vm, status);
    if icu::u_failure(status) {
        set_custom_msg(vm, "Failed to build array of registered transliterators");
        return Zval::Bool(false);
    }
    Zval::arr(out)
}

/// `transliterator_transliterate` (transliterator_methods.c:256).
fn transliterate(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let is_method = vm.this().is_some();
    // the procedural form takes the transliterator (or an id string) first
    let (target, s, base) = if is_method {
        let s = vm.zval_to_bytes_silent(&arg(a, 0));
        (vm.this(), s, 0)
    } else {
        let first = arg(a, 0).deref();
        let s = vm.zval_to_bytes_silent(&arg(a, 1));
        if let Zval::Obj(o) = &first
            && o.ce().is_subclass_of_name(b"transliterator")
        {
            (Some(o.clone()), s, 1)
        } else {
            // Z_PARAM_OBJ_OF_CLASS_OR_STR: anything else is an id, an object
            // going through __toString
            let Some(id) = vm.to_zstr(&first) else {
                return Zval::Null;
            };
            match make(vm, id.as_bytes(), FORWARD) {
                Some(Zval::Obj(o)) => (Some(o), s, 1),
                _ => {
                    if vm.exception.is_none() {
                        let msg = super::error_message(vm);
                        vm.warn(format!(
                            "{}(): Could not create transliterator with ID \"{}\" ({msg})",
                            vm.current_function_name(),
                            id.to_string_lossy()
                        ));
                    }
                    return Zval::Bool(false);
                }
            }
        }
    };
    let start = if has_arg(a, base + 1) {
        to_long(&arg(a, base + 1))
    } else {
        0
    };
    let limit = if has_arg(a, base + 2) {
        to_long(&arg(a, base + 2))
    } else {
        -1
    };
    let argoff = |n: usize| if is_method { n } else { n + 1 };
    if limit < -1 {
        vm.arg_value_error(argoff(3), "must be greater than or equal to -1");
        return Zval::Null;
    }
    if start < 0 {
        vm.arg_value_error(argoff(2), "must be greater than or equal to 0");
        return Zval::Null;
    }
    if limit != -1 && start > limit {
        vm.arg_value_error(
            argoff(2),
            &format!(
                "must be less than or equal to argument #{} ($end)",
                argoff(3)
            ),
        );
        return Zval::Null;
    }
    let Some(o) = target else {
        return Zval::Null;
    };
    error_reset(vm);
    set_obj(&o, U_ZERO_ERROR, None);
    let ustr = match utf16_of(&s) {
        Ok(u) => u,
        Err(code) => {
            set_obj(&o, code, None);
            check(vm, &o, "String conversion of string to UTF-16 failed");
            return Zval::Bool(false);
        }
    };
    if start as usize > ustr.len() || (limit != -1 && limit as usize > ustr.len()) {
        let msg = format!(
            "Neither \"start\" nor the \"end\" arguments can exceed the number of UTF-16 code units (in this case, {})",
            ustr.len()
        );
        set_obj(
            &o,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, &msg);
        return Zval::Bool(false);
    }
    let p = trans_of(&o).unwrap_or(std::ptr::null_mut());
    let mut capacity = ustr.len() + 1;
    loop {
        // ICU writes into a scratch copy; ustr stays the source for a retry
        let mut cur = vec![0u16; capacity];
        cur[..ustr.len()].copy_from_slice(&ustr);
        let mut len = ustr.len() as i32;
        let mut lim = if limit == -1 {
            ustr.len() as i32
        } else {
            limit as i32
        };
        let mut status: i32 = U_ZERO_ERROR;
        unsafe {
            icu::utrans_transUChars(
                p,
                cur.as_mut_ptr(),
                &mut len,
                capacity as i32,
                start as i32,
                &mut lim,
                &mut status,
            )
        };
        if status == super::U_BUFFER_OVERFLOW_ERROR {
            capacity = len.max(0) as usize + 1;
            set_obj(&o, U_ZERO_ERROR, None);
            continue;
        }
        if status == super::U_STRING_NOT_TERMINATED_WARNING {
            // the output fits, it just has no room for a terminator
            set_obj(&o, U_ZERO_ERROR, None);
        } else if icu::u_failure(status) {
            set_error_code(vm, status);
            let msg = "transliteration failed";
            set_obj(
                &o,
                status,
                Some(format!("{}(): {msg}", vm.current_function_name())),
            );
            set_custom_msg(vm, msg);
            return Zval::Bool(false);
        } else {
            set_obj(&o, status, None);
        }
        return match utf8_of(&cur[..len.max(0) as usize]) {
            Some(v) => Zval::Str(ZStr::new(v)),
            None => {
                set_obj(&o, icu::U_INVALID_CHAR_FOUND, None);
                check(vm, &o, "Error converting value to UTF-8");
                Zval::Bool(false)
            }
        };
    }
}

fn get_error_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut TransData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

pub static TRANSLITERATOR: BuiltinClass = BuiltinClass {
    name: "transliterator",
    methods: &[
        ("create", create_fn),
        ("createfromrules", create_from_rules),
        ("createinverse", create_inverse),
        ("listids", list_ids),
        ("transliterate", transliterate),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// `transliterator_clone_object`: `utrans_clone` and a fresh `$id`.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let p = trans_of(o)?;
    if p.is_null() {
        vm.throw_error("Error", "Cannot clone uninitialized Transliterator");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::utrans_clone(p, &mut status) };
    if icu::u_failure(status) {
        vm.throw_error("Error", "Failed to clone Transliterator");
        set_error_code(vm, status);
        set_custom_msg(vm, "Failed to clone Transliterator");
        return Some(Extra::None);
    }
    Some(Extra::Native(Box::new(TransData {
        utrans: n,
        error: Default::default(),
    })))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "transliterator_create" => create_fn(
        php_param!(id: string),
        php_param!(direction: int = ("Transliterator::FORWARD", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Transliterator"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Transliterator"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FORWARD")))) }))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }]),
    php_function!("intl", "transliterator_create_from_rules" => create_from_rules(
        php_param!(rules: string),
        php_param!(direction: int = ("Transliterator::FORWARD", crate::constexpr::CExpr::ClassConst { class: crate::constexpr::CClass::Named { name: crate::zval::ZStr::from_slice(b"Transliterator"), attr: crate::constexpr::NameAttr::NotFq }, src: crate::zval::ZStr::from_slice(b"Transliterator"), line: 1, name: Box::new(crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"FORWARD")))) }))
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }]),
    php_function!("intl", "transliterator_create_inverse" => create_inverse(
        php_param!(transliterator: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }]),
    php_function!("intl", "transliterator_list_ids" => list_ids() -> (false|array)),
    php_function!("intl", "transliterator_transliterate" => transliterate(
        php_param!(transliterator: [crate::types::TypeDecl { mask: 32, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }]),
        php_param!(string: string),
        php_param!(start: int = php_default!(0)),
        php_param!(end: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> (false|string)),
    php_function!("intl", "transliterator_get_error_code" => get_error_code(
        php_param!(transliterator: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }])
    ) -> int),
    php_function!("intl", "transliterator_get_error_message" => get_error_message(
        php_param!(transliterator: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Transliterator"))] }])
    ) -> string),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    TransData,
    TransData {
        utrans: _,
        error: _
    }
);
