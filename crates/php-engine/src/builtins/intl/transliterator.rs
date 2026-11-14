//! ext/intl/transliterator: the `Transliterator` class
//! (transliterator_methods.c). ICU's `utrans_*` owns the rule engine; this is
//! PHP's id/rule conversion, the direction argument and the
//! grow-on-overflow transliteration loop.

use self::{
    case::{Case, LocaleCase},
    hex::Hex,
    kana::Kana,
    keyboard::Keyboard,
    latin_ascii::LatinAscii,
    width::Width,
};
use super::icu::{self, U_ZERO_ERROR};
use super::normalization_boundaries;
use super::normalizer::Form;
use super::utf::{utf8, utf8_or_none as utf8_of, utf16 as utf16_of};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

mod case;
mod hex;
mod kana;
mod keyboard;
mod latin_ascii;
mod latin_ascii_tables;
mod name;
mod width;
mod width_tables;

/// `TRANSLITERATOR_FORWARD` / `_REVERSE`.
const FORWARD: i64 = 0;
const REVERSE: i64 = 1;
/// `UTRANS_FORWARD` / `UTRANS_REVERSE` (the same values).
const UTRANS_FORWARD: i32 = 0;
const UTRANS_REVERSE: i32 = 1;
const U_INVALID_ID: i32 = 65569;

pub struct TransData {
    pub utrans: *mut icu::UTransliterator,
    pub error: super::IntlError,
    native: Option<NativeTransliterator>,
}

#[derive(Clone)]
struct NativeTransliterator {
    steps: Vec<Step>,
}

#[derive(Clone)]
struct Step {
    id: String,
    explicit_any: bool,
    operation: Operation,
}

#[derive(Clone, Copy)]
enum Operation {
    Normalize(Form),
    Remove,
    Identity,
    Hex(Hex),
    Name { encode: bool },
    Width(Width),
    Kana(Kana),
    LatinAscii(LatinAscii),
    Keyboard(Keyboard),
    Case(Case),
    LocaleCase(LocaleCase),
}

impl NativeTransliterator {
    fn parse(id: &[u8]) -> Option<Self> {
        let id = std::str::from_utf8(id).ok()?.trim_ascii();
        let id = id.strip_suffix(';').unwrap_or(id);
        let mut steps = Vec::new();
        for step in id.split(';').map(str::trim_ascii) {
            if let Some((id, ascii)) = LatinAscii::parse(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::LatinAscii(ascii),
                });
                continue;
            }
            if let Some((id, kana)) = Kana::parse(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::Kana(kana),
                });
                continue;
            }
            if let Some((id, keyboard)) = Keyboard::parse(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::Keyboard(keyboard),
                });
                continue;
            }
            if let Some((id, width)) = Width::parse(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::Width(width),
                });
                continue;
            }
            if let Some((id, encode)) = name::parse_id(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::Name { encode },
                });
                continue;
            }
            if let Some((id, hex)) = Hex::parse(step) {
                steps.push(Step {
                    id,
                    explicit_any: false,
                    operation: Operation::Hex(hex),
                });
                continue;
            }
            let upper = step.to_ascii_uppercase();
            let target = upper.strip_prefix("ANY-").unwrap_or(&upper);
            let operation = match target {
                "NFC" => Operation::Normalize(Form::Nfc),
                "NFD" => Operation::Normalize(Form::Nfd),
                "NFKC" => Operation::Normalize(Form::Nfkc),
                "NFKD" => Operation::Normalize(Form::Nfkd),
                "FCD" => Operation::Normalize(Form::Fcd),
                "FCC" => Operation::Normalize(Form::Fcc),
                "REMOVE" => Operation::Remove,
                "NULL" => Operation::Identity,
                "UPPER" => Operation::Case(Case::Upper),
                "LOWER" => Operation::Case(Case::Lower),
                "TITLE" => Operation::Case(Case::Title),
                _ => Operation::LocaleCase(LocaleCase::parse(&upper)?),
            };
            steps.push(Step {
                id: step.to_owned(),
                explicit_any: target != upper,
                operation,
            });
        }
        Some(Self { steps })
    }

    fn inverse(&self) -> Option<Self> {
        let steps = self
            .steps
            .iter()
            .rev()
            .map(|step| {
                if let Operation::Hex(hex) = step.operation {
                    let (id, hex) = hex.inverse(&step.id);
                    return Some(Step {
                        id,
                        explicit_any: false,
                        operation: Operation::Hex(hex),
                    });
                }
                let reversed = match step.operation {
                    Operation::Name { encode } => Some(Operation::Name { encode: !encode }),
                    Operation::Width(width) => Some(Operation::Width(width.inverse())),
                    Operation::Kana(kana) => Some(Operation::Kana(kana.inverse())),
                    Operation::LatinAscii(ascii) => Some(Operation::LatinAscii(ascii.inverse())),
                    Operation::Keyboard(keyboard) => Some(Operation::Keyboard(keyboard.inverse())),
                    _ => None,
                };
                if let Some(operation) = reversed {
                    let (source, target) = step.id.split_once('-').unwrap_or(("Any", &step.id));
                    return Some(Step {
                        id: format!("{target}-{source}"),
                        explicit_any: false,
                        operation,
                    });
                }
                let (target, operation) = match step.operation {
                    Operation::Normalize(Form::Nfc) => ("NFD", Operation::Normalize(Form::Nfd)),
                    Operation::Normalize(Form::Nfd) => ("NFC", Operation::Normalize(Form::Nfc)),
                    Operation::Normalize(Form::Nfkc) => ("NFKD", Operation::Normalize(Form::Nfkd)),
                    Operation::Normalize(Form::Nfkd) => ("NFKC", Operation::Normalize(Form::Nfkc)),
                    Operation::Normalize(Form::Fcd) => ("FCD", Operation::Normalize(Form::Fcd)),
                    Operation::Normalize(Form::Fcc) => ("NFD", Operation::Normalize(Form::Nfd)),
                    Operation::Remove | Operation::Identity => ("Null", Operation::Identity),
                    Operation::Case(Case::Upper | Case::Title) => {
                        ("Lower", Operation::Case(Case::Lower))
                    }
                    Operation::Case(Case::Lower) => ("Upper", Operation::Case(Case::Upper)),
                    Operation::LocaleCase(_) => return None,
                    Operation::Hex(_)
                    | Operation::Name { .. }
                    | Operation::Width(_)
                    | Operation::Kana(_)
                    | Operation::LatinAscii(_)
                    | Operation::Keyboard(_) => {
                        unreachable!()
                    }
                    Operation::Normalize(Form::NfkcCasefold) => {
                        unreachable!("unsupported transliterator form")
                    }
                };
                let id = if step.explicit_any {
                    format!("Any-{target}")
                } else {
                    target.to_owned()
                };
                Some(Step {
                    id,
                    explicit_any: step.explicit_any,
                    operation,
                })
            })
            .collect::<Option<_>>()?;
        Some(Self { steps })
    }

    fn id(&self) -> String {
        self.steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>()
            .join(";")
    }

    fn apply(&self, input: &[u16], start: usize, mut end: usize) -> Option<Result<Vec<u8>, i32>> {
        let mut input = input.to_vec();
        for step in &self.steps {
            if start >= end {
                break;
            }
            match step.operation {
                Operation::Normalize(form) => {
                    end = normalize_range(form, &mut input, start, end);
                }
                Operation::Remove => {
                    input.drain(start..end);
                    break;
                }
                Operation::Identity => {}
                Operation::Hex(hex) => {
                    end = hex.apply(&mut input, start, end);
                }
                Operation::Name { encode } => {
                    end = if encode {
                        name::encode(&mut input, start, end)
                    } else {
                        name::decode(&mut input, start, end)
                    };
                }
                Operation::Width(width) => {
                    end = width.apply(&mut input, start, end);
                }
                Operation::Keyboard(keyboard) => {
                    end = keyboard.apply(&mut input, start, end);
                }
                Operation::LatinAscii(ascii) => {
                    end = ascii.apply(&mut input, start, end);
                }
                Operation::Kana(kana) => {
                    end = kana.apply(&mut input, start, end);
                }
                Operation::Case(case) => {
                    end = case.apply(&mut input, start, end);
                }
                Operation::LocaleCase(case) => {
                    end = case.apply(&mut input, start, end)?;
                }
            }
        }
        Some(utf8(&input))
    }
}

fn code_point_at(text: &[u16], index: usize) -> u32 {
    let unit = text[index];
    let pair = match unit {
        0xd800..=0xdbff => text.get(index + 1).map(|&low| (unit, low)),
        0xdc00..=0xdfff if index != 0 => Some((text[index - 1], unit)),
        _ => None,
    };
    if let Some((high @ 0xd800..=0xdbff, low @ 0xdc00..=0xdfff)) = pair {
        return 0x10000 + (u32::from(high - 0xd800) << 10) + u32::from(low - 0xdc00);
    }
    u32::from(unit)
}

fn normalize_range(form: Form, text: &mut Vec<u16>, start: usize, end: usize) -> usize {
    let splits_pair = |index| matches!(text.get(index), Some(0xdc00..=0xdfff));
    if !splits_pair(start)
        && !splits_pair(end)
        && let Ok(segment) = String::from_utf16(&text[start..end])
    {
        let normalized = form.normalize(&segment);
        if normalized == segment {
            return end;
        }
        let length = normalized.encode_utf16().count();
        text.splice(start..end, normalized.encode_utf16());
        return start + length;
    }

    let no_boundary = match form {
        Form::Nfc | Form::Fcc => normalization_boundaries::NFC,
        Form::Nfd | Form::Fcd => normalization_boundaries::NFD,
        Form::Nfkc => normalization_boundaries::NFKC,
        Form::Nfkd => normalization_boundaries::NFKD,
        Form::NfkcCasefold => unreachable!("unsupported transliterator form"),
    };
    // ICU reads the code point containing the cursor, but advances and
    // replaces from the original UTF-16 offset. This can cross the end
    // of the selected range when either endpoint is inside a pair.
    let mut limit = end;
    let mut cursor = start;
    let mut point = code_point_at(text, cursor);
    let mut segment = String::new();
    while cursor < limit {
        if char::from_u32(point).is_none() {
            // An unpaired surrogate is inert and separates normalization segments.
            cursor += 1;
            if cursor < limit {
                point = code_point_at(text, cursor);
            }
            continue;
        }
        let segment_start = cursor;
        segment.clear();
        while let Some(ch) = char::from_u32(point) {
            cursor += ch.len_utf16();
            segment.push(ch);
            if cursor >= limit {
                break;
            }
            point = code_point_at(text, cursor);
            let index = no_boundary.partition_point(|&(_, last)| last < point);
            if no_boundary
                .get(index)
                .is_none_or(|&(first, _)| first > point)
            {
                break;
            }
        }
        let normalized = form.normalize(&segment);
        if normalized != segment {
            let length = normalized.encode_utf16().count();
            let consumed = cursor - segment_start;
            let replace_end = cursor.min(text.len());
            text.splice(segment_start..replace_end, normalized.encode_utf16());
            cursor = segment_start + length;
            limit = (limit + length).saturating_sub(consumed);
        }
    }
    limit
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
        native: None,
    }))
}

fn trans_of(o: &ZObj) -> Option<*mut icu::UTransliterator> {
    o.native(|d: &mut TransData| d.utrans)
}

fn native_of(o: &ZObj) -> Option<NativeTransliterator> {
    o.native(|d: &mut TransData| d.native.clone()).flatten()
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

fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    let p = trans_of(&o)?;
    if p.is_null() && native_of(&o).is_none() {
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
    write_id(o, Zval::Str(ZStr::new(s)));
    let _ = vm;
    true
}

fn write_id(o: &ZObj, id: Zval) {
    if let Some(slot) = o.props.borrow_mut().first_mut() {
        *slot = id;
    }
}

fn install_native(o: &ZObj, native: NativeTransliterator) {
    write_id(o, Zval::from(native.id()));
    o.native(|d: &mut TransData| d.native = Some(native));
}

/// `create_transliterator` (transliterator_methods.c:30).
fn make(vm: &mut Vm, id: &[u8], direction: i64) -> Option<Zval> {
    make_inner(vm, id, direction, true)
}

fn make_inner(vm: &mut Vm, id: &[u8], direction: i64, allow_native: bool) -> Option<Zval> {
    let ce = vm.find_class(b"Transliterator")?;
    let o = vm.instantiate_raw(&ce);
    if direction != FORWARD && direction != REVERSE {
        return None;
    }
    if allow_native && let Some(native) = NativeTransliterator::parse(id) {
        let native = if direction == REVERSE {
            let Some(inverse) = native.inverse() else {
                report_open_error(vm, id, U_INVALID_ID);
                return None;
            };
            inverse
        } else {
            native
        };
        install_native(&o, native);
        return Some(Zval::Obj(o));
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
        report_open_error(vm, id, status);
        return None;
    }
    if !object_construct(vm, &o, utrans) {
        return None;
    }
    Some(Zval::Obj(o))
}

fn report_open_error(vm: &mut Vm, id: &[u8], status: i32) {
    set_error_code(vm, status);
    set_custom_msg(
        vm,
        &format!(
            "unable to open ICU transliterator with id \"{}\"",
            String::from_utf8_lossy(id)
        ),
    );
}

fn create_fn(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
fn create_from_rules(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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

fn create_inverse(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let p = trans_of(&o).unwrap_or(std::ptr::null_mut());
    let Some(ce) = vm.find_class(b"Transliterator") else {
        return Zval::Null;
    };
    let no = vm.instantiate_raw(&ce);
    if let Some(native) = native_of(&o) {
        if let Some(inverse) = native.inverse() {
            install_native(&no, inverse);
            return Zval::Obj(no);
        }
        set_obj(&no, U_INVALID_ID, None);
        check(vm, &no, "could not create inverse ICU transliterator");
        return Zval::Null;
    }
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

fn list_ids(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let mut out = ZArray::new();
    for id in include_str!("transliterator_ids.txt").lines().skip(2) {
        out.push(Zval::from(id));
    }
    Zval::arr(out)
}

/// `transliterator_transliterate` (transliterator_methods.c:256).
fn transliterate(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
    let compatibility;
    let p = if let Some(native) = native_of(&o) {
        let end = if limit == -1 {
            ustr.len()
        } else {
            limit as usize
        };
        if let Some(result) = native.apply(&ustr, start as usize, end) {
            return match result {
                Ok(text) => Zval::Str(ZStr::new(text)),
                Err(code) => {
                    set_obj(&o, code, None);
                    check(vm, &o, "Error converting value to UTF-8");
                    Zval::Bool(false)
                }
            };
        }
        let Some(Zval::Obj(object)) = make_inner(vm, native.id().as_bytes(), FORWARD, false) else {
            return Zval::Bool(false);
        };
        compatibility = object;
        trans_of(&compatibility).unwrap_or(std::ptr::null_mut())
    } else {
        trans_of(&o).unwrap_or(std::ptr::null_mut())
    };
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

fn get_error_code(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut [Zval]) -> Zval {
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
    if let Some(mut native) = native_of(o) {
        // ICU's standalone Null and Remove clones use the internal Any
        // source when creating an inverse, while retaining the public ID.
        if let [step] = native.steps.as_mut_slice()
            && matches!(step.operation, Operation::Identity | Operation::Remove)
        {
            step.explicit_any = true;
        }
        return Some(Extra::Native(Box::new(TransData {
            utrans: std::ptr::null_mut(),
            error: Default::default(),
            native: Some(native),
        })));
    }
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
        native: None,
    })))
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("transliterator_create", create_fn),
    ("transliterator_create_from_rules", create_from_rules),
    ("transliterator_create_inverse", create_inverse),
    ("transliterator_list_ids", list_ids),
    ("transliterator_transliterate", transliterate),
    ("transliterator_get_error_code", get_error_code),
    ("transliterator_get_error_message", get_error_message),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    TransData,
    TransData {
        utrans: _,
        error: _,
        native: _
    }
);
