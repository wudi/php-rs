//! PHP IntlListFormatter backed by ICU4X.

use icu_list::{
    ListFormatter,
    options::{ListFormatterOptions, ListLength},
};
use icu_locale_core::Locale;

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `ULISTFMT_TYPE_*`.
const TYPE_AND: i64 = 0;
const TYPE_OR: i64 = 1;
const TYPE_UNITS: i64 = 2;
/// `ULISTFMT_WIDTH_*`.
const WIDTH_WIDE: i64 = 0;
const WIDTH_SHORT: i64 = 1;
const WIDTH_NARROW: i64 = 2;

enum ListBackend {
    Icu4x {
        formatter: ListFormatter,
        hebrew_and: bool,
    },
    Separators {
        pair: &'static str,
        middle: &'static str,
        end: &'static str,
    },
}

impl ListBackend {
    fn format(&self, items: &[String]) -> String {
        match self {
            Self::Icu4x {
                formatter,
                hebrew_and,
            } => {
                let mut result = formatter.format_to_string(items.iter().map(String::as_str));
                if *hebrew_and && items.len() > 1 {
                    // ICU 79 uses ASCII hyphen in the Hebrew list literal.
                    // Locate the literal before the final item to preserve its bytes.
                    let end = result.len() - items.last().map_or(0, String::len);
                    if result[..end].ends_with(" ו‑") {
                        result.replace_range(end - '‑'.len_utf8()..end, "-");
                    }
                }
                result
            }
            Self::Separators { pair, middle, end } => match items {
                [] => String::new(),
                [item] => item.clone(),
                [first, second] => format!("{first}{pair}{second}"),
                [rest @ .., last] => {
                    let mut result = rest.join(middle);
                    result.push_str(end);
                    result.push_str(last);
                    result
                }
            },
        }
    }
}

fn reference_separators(language: &str, kind: i64, width: i64) -> Option<ListBackend> {
    // These locale patterns are absent from the ICU4X 2.4 compiled list data.
    let (pair, middle, end) = match (language, kind, width) {
        ("ccp", TYPE_AND, _) => (" 𑄃𑄳𑄃 ", ", ", " 𑄃𑄳𑄃 "),
        ("dz", TYPE_AND | TYPE_UNITS, _) => (" དང་ ", " དང་ ", " དང་ "),
        ("fur", TYPE_AND | TYPE_UNITS, _) => (" e ", ", ", " e "),
        ("gsw" | "wae", TYPE_AND | TYPE_UNITS, _) => (" und ", ", ", " und "),
        ("jgo", TYPE_AND | TYPE_UNITS, _) => (" pɔp ", ", ŋ́gɛ ", ", ḿbɛn ŋ́gɛ "),
        ("os", TYPE_AND | TYPE_UNITS, _) => (" ӕмӕ ", ", ", " ӕмӕ "),
        ("se", TYPE_AND, _) => (" ja ", ", ", " ja "),
        ("se", TYPE_UNITS, WIDTH_NARROW) => (" ", " ", " "),
        ("yi", TYPE_AND | TYPE_UNITS, _) => (" און ", ", ", " און "),
        _ => return None,
    };
    Some(ListBackend::Separators { pair, middle, end })
}

pub struct ListFmtData {
    formatter: Option<ListBackend>,
    error: super::IntlError,
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ListFmtData {
        formatter: None,
        error: Default::default(),
    }))
}

fn is_constructed(o: &ZObj) -> bool {
    o.native(|data: &mut ListFmtData| data.formatter.is_some())
        .unwrap_or(false)
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut ListFmtData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut ListFmtData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if !is_constructed(&o) {
        vm.throw_error("Error", "Found unconstructed IntlListFormatter");
        return None;
    }
    Some(o)
}

fn list_data_locale(id: &[u8]) -> Locale {
    // ICU selects list patterns from the resource bundle's base locale.
    // Keywords can affect locale parsing, but do not select list patterns.
    let Some(normalized) = super::locale::normalize_locale_id(id, true) else {
        return Locale::UNKNOWN;
    };
    let base = icu::cstr_bytes(&normalized);
    let base = base.split(|&byte| byte == b'@').next().unwrap_or_default();
    let base = icu::cstring(base);
    super::locale::locale_from_icu_id(base.as_c_str(), false).unwrap_or(Locale::UNKNOWN)
}

fn construct(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let mut locale = vm.zval_to_bytes_silent(&arg(a, 0));
    let type_ = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        TYPE_AND
    };
    let width = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        WIDTH_WIDE
    };
    error_reset(vm);
    set_obj(&o, U_ZERO_ERROR, None);
    if is_constructed(&o) {
        vm.throw_error("Error", "IntlListFormatter object is already constructed");
        return Zval::Null;
    }
    if locale.is_empty() {
        locale = super::default_locale(&vm.ext.intl).into_bytes();
    }
    if locale.len() > super::INTL_MAX_LOCALE_LEN {
        vm.arg_value_error(
            1,
            &format!(
                "must be less than or equal to {} characters",
                super::INTL_MAX_LOCALE_LEN
            ),
        );
        return Zval::Null;
    }
    if !super::locale::has_iso3_language(&locale) {
        vm.arg_value_error(
            1,
            &format!(
                "\"{}\" is invalid",
                String::from_utf8_lossy(icu::cstr_bytes(&locale))
            ),
        );
        return Zval::Null;
    }
    if ![TYPE_AND, TYPE_OR, TYPE_UNITS].contains(&type_) {
        vm.arg_value_error(
            2,
            "must be one of IntlListFormatter::TYPE_AND, IntlListFormatter::TYPE_OR, or IntlListFormatter::TYPE_UNITS",
        );
        return Zval::Null;
    }
    if ![WIDTH_WIDE, WIDTH_SHORT, WIDTH_NARROW].contains(&width) {
        vm.arg_value_error(
            3,
            "must be one of IntlListFormatter::WIDTH_WIDE, IntlListFormatter::WIDTH_SHORT, or IntlListFormatter::WIDTH_NARROW",
        );
        return Zval::Null;
    }
    let language = locale
        .split(|&byte| matches!(byte, b'_' | b'-' | b'@' | b'.' | 0))
        .next()
        .unwrap_or_default();
    // ICU's resource bundles retain the legacy Hebrew and Indonesian
    // aliases. Yiddish's legacy spelling instead uses the process locale.
    let mut locale = if language.eq_ignore_ascii_case(b"ji") {
        list_data_locale(super::process_default_locale().as_bytes())
    } else {
        list_data_locale(&locale)
    };
    match locale.id.language.as_str() {
        "la" | "tlh" => locale = list_data_locale(super::process_default_locale().as_bytes()),
        "tl" => locale = icu_locale_core::locale!("fil"),
        _ => {}
    }
    let language = locale.id.language.as_str();
    let hebrew_and = language == "he" && type_ == TYPE_AND;
    if let Some(formatter) = reference_separators(language, type_, width) {
        o.native(|d: &mut ListFmtData| d.formatter = Some(formatter));
        return Zval::Null;
    }
    let options = ListFormatterOptions::default().with_length(match width {
        WIDTH_WIDE => ListLength::Wide,
        WIDTH_SHORT => ListLength::Short,
        _ => ListLength::Narrow,
    });
    let formatter = match type_ {
        TYPE_AND => ListFormatter::try_new_and(locale.into(), options),
        TYPE_OR => ListFormatter::try_new_or(locale.into(), options),
        _ => ListFormatter::try_new_unit(locale.into(), options),
    };
    let Ok(formatter) = formatter else {
        set_error_code(vm, 2); // U_MISSING_RESOURCE_ERROR
        set_custom_msg(vm, "Constructor failed");
        vm.throw_error("IntlException", "Constructor failed");
        return Zval::Null;
    };
    o.native(|d: &mut ListFmtData| {
        d.formatter = Some(ListBackend::Icu4x {
            formatter,
            hebrew_and,
        });
    });
    Zval::Null
}

fn format(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let base = super::common_base(vm);
    let arr = match arg(a, base) {
        Zval::Arr(x) => x,
        _ => return Zval::Null,
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    if arr.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    let mut items = Vec::with_capacity(arr.len());
    for (_, value) in arr.iter() {
        let item = vm.to_zstr(&value.deref()).unwrap_or_default();
        let Ok(item) = String::from_utf8(item.as_bytes().to_vec()) else {
            let code = icu::U_INVALID_CHAR_FOUND;
            set_obj(
                &o,
                code,
                Some(format!(
                    "{}(): Failed to convert string to UTF-16",
                    vm.current_function_name()
                )),
            );
            set_error_code(vm, code);
            set_custom_msg(vm, "Failed to convert string to UTF-16");
            return Zval::Bool(false);
        };
        items.push(item);
    }
    let result = o.native(|data: &mut ListFmtData| {
        data.formatter
            .as_ref()
            .map(|formatter| formatter.format(&items))
    });
    result.flatten().map_or(Zval::Bool(false), Zval::from)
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
        .native(|d: &mut ListFmtData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

pub static LIST_FORMATTER: BuiltinClass = BuiltinClass {
    name: "intllistformatter",
    methods: &[
        ("__construct", construct),
        ("format", format),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
    ],
    create: Some(create),
    no_new: false,
    // the class is final and its handlers have no clone_obj
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// Owns Rust data only; no collectable PHP references.
crate::native_leaf!(
    ListFmtData,
    ListFmtData {
        formatter: _,
        error: _
    }
);
