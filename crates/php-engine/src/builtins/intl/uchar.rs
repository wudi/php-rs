//! PHP's IntlChar API over ICU4X properties and case mapping, with ICU4C
//! for the remaining character metadata APIs.

use std::borrow::Cow;

use icu_casemap::CaseMapper;
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{
        Alphabetic, BidiClass, BidiMirrored, BidiMirroringGlyph, BidiPairedBracketType,
        CanonicalCombiningClass, GeneralCategory as Category, GeneralCategoryGroup as Group,
        IdContinue, IdStart, Lowercase, Uppercase, WhiteSpace,
    },
};

use super::icu;
use super::uchar_aliases::{
    PROPERTY_ALIASES, PROPERTY_NAMES, PROPERTY_VALUE_ALIASES, PROPERTY_VALUE_NAMES,
};
use super::uchar_name_ranges::HEX_NAME_RANGES;
use super::uchar_tables::{
    AGE_STARTS, BLOCK_STARTS, DECIMAL_ZEROS, FC_NFKC_CLOSURES, NUMERIC_VALUES, PROPERTY_BOUNDS,
    PROPERTY_VALUE_STARTS,
};
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{BuiltinClass, arg, has_arg};

/// `UCHAR_MIN_VALUE` / `UCHAR_MAX_VALUE`.
const CP_MIN: i64 = 0;
const CP_MAX: i64 = 0x10FFFF;

/// `parse_code_point_param`: the code point, plus whether the caller passed a
/// string (some methods then answer with a UTF-8 string instead of an int).
fn parse_cp(vm: &mut Vm, a: &[Zval]) -> Option<(i64, bool)> {
    let v = arg(a, 0);
    let (cp, from_string) = match v {
        Zval::Str(s) => {
            let b = s.as_bytes();
            let it = std::str::from_utf8(b).ok();
            let first = it.and_then(|s| s.chars().next());
            match first {
                Some(c) if c.len_utf8() == b.len() => (c as i64, true),
                Some(_) => {
                    super::error_set(
                        vm,
                        super::U_ILLEGAL_ARGUMENT_ERROR,
                        "Passing a UTF-8 character for codepoint requires a string which is exactly one UTF-8 codepoint long.",
                    );
                    return None;
                }
                None => {
                    super::error_set(
                        vm,
                        super::U_ILLEGAL_ARGUMENT_ERROR,
                        "Passing a UTF-8 character for codepoint requires a string which is exactly one UTF-8 codepoint long.",
                    );
                    return None;
                }
            }
        }
        other => (to_long(&other), false),
    };
    if !(CP_MIN..=CP_MAX).contains(&cp) {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "Codepoint out of range",
        );
        return None;
    }
    Some((cp, from_string))
}

fn utf8_of_cp(cp: i64) -> Vec<u8> {
    let c = char::from_u32(cp as u32).unwrap_or('\u{fffd}');
    let mut buf = [0u8; 4];
    c.encode_utf8(&mut buf).as_bytes().to_vec()
}

/// The shared body of `IC_CHAR_METHOD_CHAR` (charMirror/tolower/…): a string
/// in gives a string out.
fn char_method(vm: &mut Vm, a: &[Zval], f: impl Fn(i32) -> i32) -> Zval {
    super::error_reset(vm);
    let Some((cp, from_string)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let r = f(cp as i32);
    if from_string {
        Zval::Str(ZStr::new(utf8_of_cp(r as i64)))
    } else {
        Zval::Long(r as i64)
    }
}

macro_rules! bool_method {
    ($name:ident, $test:expr) => {
        fn $name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
            super::error_reset(vm);
            let Some((cp, _)) = parse_cp(vm, a) else {
                return Zval::Null;
            };
            Zval::Bool(($test)(cp as u32))
        }
    };
}

fn category(cp: u32) -> Category {
    CodePointMapData::<Category>::new().get32(cp)
}

fn iso_control(cp: u32) -> bool {
    matches!(cp, 0..=0x1f | 0x7f..=0x9f)
}

fn java_control_space(cp: u32) -> bool {
    matches!(cp, 0x09..=0x0d | 0x1c..=0x1f)
}

fn id_ignorable(cp: u32) -> bool {
    (iso_control(cp) && !java_control_space(cp)) || category(cp) == Category::Format
}

fn java_id_start(category: Category) -> bool {
    Group::Letter.contains(category)
        || matches!(
            category,
            Category::CurrencySymbol | Category::ConnectorPunctuation
        )
}

bool_method!(is_alphabetic, |cp| CodePointSetData::new::<Alphabetic>()
    .contains32(cp));
bool_method!(is_lowercase, |cp| CodePointSetData::new::<Lowercase>()
    .contains32(cp));
bool_method!(is_uppercase, |cp| CodePointSetData::new::<Uppercase>()
    .contains32(cp));
bool_method!(is_white_space, |cp| CodePointSetData::new::<WhiteSpace>()
    .contains32(cp));
bool_method!(is_mirrored, |cp| CodePointSetData::new::<BidiMirrored>()
    .contains32(cp));
bool_method!(is_id_start, |cp| CodePointSetData::new::<IdStart>()
    .contains32(cp));
bool_method!(is_id_part, |cp| CodePointSetData::new::<IdContinue>()
    .contains32(cp));
bool_method!(is_lower, |cp| category(cp) == Category::LowercaseLetter);
bool_method!(is_upper, |cp| category(cp) == Category::UppercaseLetter);
bool_method!(is_title, |cp| category(cp) == Category::TitlecaseLetter);
bool_method!(is_digit, |cp| category(cp) == Category::DecimalNumber);
bool_method!(is_alpha, |cp| Group::Letter.contains(category(cp)));
bool_method!(is_alnum, |cp| {
    let cat = category(cp);
    Group::Letter.contains(cat) || cat == Category::DecimalNumber
});
bool_method!(is_xdigit, |cp| {
    matches!(cp, 0x41..=0x46 | 0x61..=0x66 | 0xff21..=0xff26 | 0xff41..=0xff46)
        || category(cp) == Category::DecimalNumber
});
bool_method!(is_punct, |cp| Group::Punctuation.contains(category(cp)));
bool_method!(is_graph, |cp| {
    let cat = category(cp);
    !Group::Separator.contains(cat)
        && !matches!(
            cat,
            Category::Control | Category::Format | Category::Surrogate | Category::Unassigned
        )
});
bool_method!(is_blank, |cp| cp == 0x09
    || category(cp) == Category::SpaceSeparator);
bool_method!(is_defined, |cp| category(cp) != Category::Unassigned);
bool_method!(is_space, |cp| {
    java_control_space(cp) || cp == 0x85 || Group::Separator.contains(category(cp))
});
bool_method!(is_java_space_char, |cp| Group::Separator
    .contains(category(cp)));
bool_method!(is_whitespace, |cp| {
    java_control_space(cp)
        || (!matches!(cp, 0xa0 | 0x2007 | 0x202f) && Group::Separator.contains(category(cp)))
});
bool_method!(is_cntrl, |cp| matches!(
    category(cp),
    Category::Control | Category::Format | Category::LineSeparator | Category::ParagraphSeparator
));
bool_method!(is_iso_control, iso_control);
bool_method!(is_print, |cp| !Group::Other.contains(category(cp)));
bool_method!(is_base, |cp| {
    let cat = category(cp);
    Group::Letter.contains(cat)
        || Group::Number.contains(cat)
        || matches!(cat, Category::SpacingMark | Category::EnclosingMark)
});
bool_method!(is_id_ignorable, id_ignorable);
bool_method!(is_java_id_start, |cp| java_id_start(category(cp)));
bool_method!(is_java_id_part, |cp| {
    let cat = category(cp);
    java_id_start(cat)
        || matches!(
            cat,
            Category::DecimalNumber
                | Category::LetterNumber
                | Category::SpacingMark
                | Category::NonspacingMark
        )
        || id_ignorable(cp)
});

fn chr(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Str(ZStr::new(utf8_of_cp(cp)))
}

fn ord(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(cp)
}

const PROPERTY_BLOCK: i32 = 0x1001;
const PROPERTY_GENERAL_CATEGORY: i32 = 0x1005;
const PROPERTY_GENERAL_CATEGORY_MASK: i32 = 0x2000;

fn block_code(cp: u32) -> u16 {
    let index = BLOCK_STARTS.partition_point(|&(start, _)| start <= cp);
    BLOCK_STARTS[index - 1].1
}

fn property_value(cp: u32, property: i32) -> i32 {
    if property == PROPERTY_BLOCK {
        return i32::from(block_code(cp));
    }
    if property == PROPERTY_GENERAL_CATEGORY_MASK {
        return 1 << property_value(cp, PROPERTY_GENERAL_CATEGORY);
    }
    let Ok(index) = PROPERTY_VALUE_STARTS.binary_search_by_key(&property, |&(id, _)| id) else {
        return 0;
    };
    const DATA: &[u8] = include_bytes!("uchar_property_values.bin");
    const CODEPOINT_MASK: u32 = (1 << 21) - 1;
    let start = PROPERTY_VALUE_STARTS[index].1;
    let end = PROPERTY_VALUE_STARTS
        .get(index + 1)
        .map_or(DATA.len(), |&(_, offset)| offset);
    let (records, _) = DATA[start..end].as_chunks::<4>();
    let index =
        records.partition_point(|&record| u32::from_le_bytes(record) & CODEPOINT_MASK <= cp);
    (u32::from_le_bytes(records[index - 1]) >> 21) as i32
}

fn has_binary_property(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let prop = to_long(&arg(a, 1)) as i32;
    Zval::Bool((0..0x1000).contains(&prop) && property_value(cp as u32, prop) != 0)
}

fn get_int_property_value(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let prop = to_long(&arg(a, 1)) as i32;
    Zval::Long(i64::from(property_value(cp as u32, prop)))
}

fn property_bounds(property: i32) -> (i32, i32) {
    PROPERTY_BOUNDS
        .binary_search_by_key(&property, |&(id, _, _)| id)
        .map_or((0, -1), |index| {
            let (_, min, max) = PROPERTY_BOUNDS[index];
            (min, max)
        })
}

fn get_int_property_min_value(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    Zval::Long(i64::from(property_bounds(to_long(&arg(a, 0)) as i32).0))
}

fn get_int_property_max_value(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    Zval::Long(i64::from(property_bounds(to_long(&arg(a, 0)) as i32).1))
}

fn get_numeric_value(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let value = NUMERIC_VALUES
        .binary_search_by_key(&(cp as u32), |&(codepoint, _)| codepoint)
        .map_or(-123456789.0, |index| NUMERIC_VALUES[index].1);
    Zval::Double(value)
}

fn get_block_code(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(i64::from(block_code(cp as u32)))
}

fn get_combining_class(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(
        CodePointMapData::<CanonicalCombiningClass>::new()
            .get32(cp as u32)
            .0 as i64,
    )
}

// PHP exposes the ICU4C bidi class numbers.
#[allow(deprecated)]
fn char_direction(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(
        CodePointMapData::<BidiClass>::new()
            .get32(cp as u32)
            .to_icu4c_value() as i64,
    )
}

fn char_type(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(category(cp as u32) as i64)
}

pub(super) fn decimal_digit(cp: u32) -> Option<u32> {
    let index = DECIMAL_ZEROS.partition_point(|&start| start <= cp);
    let start = DECIMAL_ZEROS.get(index.checked_sub(1)?)?;
    let value = cp - start;
    (value < 10).then_some(value)
}

fn char_digit_value(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(decimal_digit(cp as u32).map_or(-1, i64::from))
}

fn char_mirror(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    char_method(vm, a, |cp| {
        CodePointMapData::<BidiMirroringGlyph>::new()
            .get32(cp as u32)
            .mirroring_glyph
            .map_or(cp, |ch| ch as i32)
    })
}

fn map_scalar(cp: i32, map: impl FnOnce(char) -> char) -> i32 {
    char::from_u32(cp as u32).map_or(cp, |ch| map(ch) as i32)
}

fn to_lower(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    char_method(vm, a, |cp| {
        map_scalar(cp, |ch| CaseMapper::new().simple_lowercase(ch))
    })
}

fn to_upper(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    char_method(vm, a, |cp| {
        map_scalar(cp, |ch| CaseMapper::new().simple_uppercase(ch))
    })
}

fn to_title(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    char_method(vm, a, |cp| {
        map_scalar(cp, |ch| CaseMapper::new().simple_titlecase(ch))
    })
}

fn get_bidi_paired_bracket(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    char_method(vm, a, |cp| {
        let bidi = CodePointMapData::<BidiMirroringGlyph>::new().get32(cp as u32);
        if bidi.paired_bracket_type == BidiPairedBracketType::None {
            cp
        } else {
            bidi.mirroring_glyph.map_or(cp, |ch| ch as i32)
        }
    })
}

fn fold_case(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, from_string)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let options = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let r = map_scalar(cp as i32, |ch| {
        let mapper = CaseMapper::new();
        if options & 0xff == 0 {
            mapper.simple_fold(ch)
        } else {
            mapper.simple_fold_turkic(ch)
        }
    });
    if from_string {
        Zval::Str(ZStr::new(utf8_of_cp(r as i64)))
    } else {
        Zval::Long(r as i64)
    }
}

fn digit(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let radix = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        10
    };
    // PHP passes a zend_long to ICU's int8_t radix parameter.
    let radix = radix as i8;
    let cp = cp as u32;
    let value = match cp {
        0x41..=0x5a => Some(cp - 0x41 + 10),
        0x61..=0x7a => Some(cp - 0x61 + 10),
        0xff21..=0xff3a => Some(cp - 0xff21 + 10),
        0xff41..=0xff5a => Some(cp - 0xff41 + 10),
        _ => decimal_digit(cp),
    };
    let Some(value) = value.filter(|&value| (2..=36).contains(&radix) && value < radix as u32)
    else {
        super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, "Invalid digit");
        return Zval::Bool(false);
    };
    Zval::Long(i64::from(value))
}

fn for_digit(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let d = to_long(&arg(a, 0));
    let radix = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        10
    };
    let digit = d as i32;
    let radix = radix as i8;
    let result = if (2..=36).contains(&radix) && (0..i32::from(radix)).contains(&digit) {
        b"0123456789abcdefghijklmnopqrstuvwxyz"[digit as usize]
    } else {
        0
    };
    Zval::Long(i64::from(result))
}

fn unicode_version_array(major: u8, minor: u8) -> Zval {
    Zval::arr(
        [major, minor, 0, 0]
            .into_iter()
            .map(|value| Zval::Long(i64::from(value)))
            .collect::<ZArray>(),
    )
}

fn char_age(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let index = AGE_STARTS.partition_point(|&(start, _, _)| start <= cp as u32);
    let (_, major, minor) = AGE_STARTS[index - 1];
    unicode_version_array(major, minor)
}

fn get_unicode_version(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    unicode_version_array(18, 0)
}

fn stored_char_name(cp: u32, choice: u32) -> Option<&'static str> {
    // Each record has the code point and choice key, then the string offset.
    // The blob starts with the total record byte length.
    const DATA: &[u8] = include_bytes!("uchar_names.bin");
    let (header, body) = DATA.split_first_chunk::<4>()?;
    let (record_bytes, strings) = body.split_at(u32::from_le_bytes(*header) as usize);
    let (records, _) = record_bytes.as_chunks::<8>();
    let index = records
        .binary_search_by_key(&(cp * 4 + choice), |record| {
            u32::from_le_bytes(record[..4].try_into().unwrap())
        })
        .ok()?;
    let offset = |record: &[u8; 8]| u32::from_le_bytes(record[4..].try_into().unwrap()) as usize;
    let start = offset(&records[index]);
    let end = records.get(index + 1).map_or(strings.len(), offset);
    std::str::from_utf8(&strings[start..end]).ok()
}

const LEADS: &[&str] = &[
    "G", "GG", "N", "D", "DD", "R", "M", "B", "BB", "S", "SS", "", "J", "JJ", "C", "K", "T", "P",
    "H",
];
const VOWELS: &[&str] = &[
    "A", "AE", "YA", "YAE", "EO", "E", "YEO", "YE", "O", "WA", "WAE", "OE", "YO", "U", "WEO", "WE",
    "WI", "YU", "EU", "YI", "I",
];
const TAILS: &[&str] = &[
    "", "G", "GG", "GS", "N", "NJ", "NH", "D", "L", "LG", "LM", "LB", "LS", "LT", "LP", "LH", "M",
    "B", "BS", "S", "SS", "NG", "J", "C", "K", "T", "P", "H",
];

fn hangul_name(cp: u32) -> String {
    let syllable = (cp - 0xac00) as usize;
    let lead = LEADS[syllable / (VOWELS.len() * TAILS.len())];
    let vowel = VOWELS[syllable / TAILS.len() % VOWELS.len()];
    let tail = TAILS[syllable % TAILS.len()];
    format!("HANGUL SYLLABLE {lead}{vowel}{tail}")
}

fn extended_category(cp: u32) -> &'static str {
    const CATEGORIES: &[&str] = &[
        "unassigned",
        "uppercase letter",
        "lowercase letter",
        "titlecase letter",
        "modifier letter",
        "other letter",
        "non spacing mark",
        "enclosing mark",
        "combining spacing mark",
        "decimal digit number",
        "letter number",
        "other number",
        "space separator",
        "line separator",
        "paragraph separator",
        "control",
        "format",
        "private use area",
        "surrogate",
        "dash punctuation",
        "start punctuation",
        "end punctuation",
        "connector punctuation",
        "other punctuation",
        "math symbol",
        "currency symbol",
        "modifier symbol",
        "other symbol",
        "initial punctuation",
        "final punctuation",
    ];
    match cp {
        0xfdd0..=0xfdef => "noncharacter",
        cp if cp & 0xffff >= 0xfffe => "noncharacter",
        0xd800..=0xdbff => "lead surrogate",
        0xdc00..=0xdfff => "trail surrogate",
        _ => CATEGORIES[property_value(cp, PROPERTY_GENERAL_CATEGORY) as usize],
    }
}

pub(super) fn character_name(cp: u32, choice: i32) -> Cow<'static, str> {
    if matches!(choice, 0 | 2) {
        if (0xac00..=0xd7a3).contains(&cp) {
            return Cow::Owned(hangul_name(cp));
        }
        let index = HEX_NAME_RANGES.partition_point(|&(start, _, _)| start <= cp);
        if let Some(&(_, end, prefix)) = index.checked_sub(1).and_then(|i| HEX_NAME_RANGES.get(i)) {
            if cp <= end {
                return Cow::Owned(format!("{prefix}-{cp:04X}"));
            }
        }
        if let Some(name) = stored_char_name(cp, 0) {
            return Cow::Borrowed(name);
        }
        if choice == 2 {
            let category = extended_category(cp);
            return Cow::Owned(format!("<{category}-{cp:04X}>"));
        }
    } else if matches!(choice, 1 | 3) {
        return Cow::Borrowed(stored_char_name(cp, choice as u32).unwrap_or(""));
    }
    Cow::Borrowed("")
}

fn char_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let choice = to_long(&arg(a, 1)) as i32;
    if choice >= 4 {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "Failure getting character name",
        );
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(
        character_name(cp as u32, choice).as_bytes(),
    ))
}

fn character_name_key(name: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(name.len());
    for (index, &byte) in name.iter().enumerate() {
        if matches!(byte, b' ' | b'_') {
            continue;
        }
        let medial_hyphen = byte == b'-'
            && index > 0
            && index + 1 < name.len()
            && name[index - 1].is_ascii_alphanumeric()
            && name[index + 1].is_ascii_alphanumeric();
        // U+1180 retains its hyphen to distinguish it from U+116C.
        let hangul_exception = medial_hyphen
            && key == b"HANGULJUNGSEONGO"
            && name[index + 1].eq_ignore_ascii_case(&b'E')
            && name[index + 2..].iter().all(|b| matches!(b, b' ' | b'_'));
        if !medial_hyphen || hangul_exception {
            key.push(byte.to_ascii_uppercase());
        }
    }
    key
}

fn hex_codepoint(name: &[u8]) -> Option<u32> {
    if name.is_empty() {
        return None;
    }
    name.iter().try_fold(0u32, |cp, &digit| {
        let digit = char::from(digit).to_digit(16)?;
        Some((cp << 4) | digit)
    })
}

fn algorithmic_codepoint(key: &[u8]) -> Option<u32> {
    if let Some(suffix) = key.strip_prefix(b"HANGULSYLLABLE") {
        for (lead_index, lead) in LEADS.iter().enumerate() {
            let Some(rest) = suffix.strip_prefix(lead.as_bytes()) else {
                continue;
            };
            for (vowel_index, vowel) in VOWELS.iter().enumerate() {
                let Some(tail) = rest.strip_prefix(vowel.as_bytes()) else {
                    continue;
                };
                if let Some(tail_index) = TAILS.iter().position(|s| s.as_bytes() == tail) {
                    let syllable =
                        (lead_index * VOWELS.len() + vowel_index) * TAILS.len() + tail_index;
                    return Some(0xac00 + syllable as u32);
                }
            }
        }
        return None;
    }
    // Hexadecimal ranges include names that ICU stores explicitly. Only its
    // CJK unified and Tangut ranges accept non-canonical hex widths.
    for &(start, end, prefix) in HEX_NAME_RANGES {
        let prefix_key = character_name_key(prefix.as_bytes());
        if let Some(suffix) = key.strip_prefix(prefix_key.as_slice()) {
            if let Some(cp) = hex_codepoint(suffix) {
                if (start..=end).contains(&cp)
                    && (matches!(prefix, "CJK UNIFIED IDEOGRAPH" | "TANGUT IDEOGRAPH")
                        || suffix == format!("{cp:04X}").as_bytes())
                {
                    return Some(cp);
                }
            }
        }
    }
    None
}

fn extended_codepoint(name: &[u8]) -> Option<u32> {
    let body = name.strip_prefix(b"<")?.strip_suffix(b">")?;
    let separator = body.iter().rposition(|&byte| byte == b'-')?;
    let digits = &body[separator + 1..];
    if digits.len() > 8 {
        return None;
    }
    let cp = hex_codepoint(digits)?;
    (cp <= CP_MAX as u32
        && body[..separator].eq_ignore_ascii_case(extended_category(cp).as_bytes()))
    .then_some(cp)
}

fn stored_codepoint(key: &[u8], choice: u32) -> Option<u32> {
    const DATA: &[u8] = include_bytes!("uchar_names_reverse.bin");
    let (header, body) = DATA.split_first_chunk::<4>()?;
    let (record_bytes, strings) = body.split_at(u32::from_le_bytes(*header) as usize);
    let (records, _) = record_bytes.as_chunks::<8>();
    let encoded = |record: &[u8; 8]| u32::from_le_bytes(record[..4].try_into().unwrap());
    let index = records
        .binary_search_by(|record| {
            let offset = u32::from_le_bytes(record[4..].try_into().unwrap()) as usize;
            let name = icu::cstr_bytes(&strings[offset..]);
            (encoded(record) % 4, name).cmp(&(choice, key))
        })
        .ok()?;
    Some(encoded(&records[index]) / 4)
}

pub(super) fn codepoint_from_name(name: &[u8], choice: i32) -> Option<u32> {
    if name.len() >= 120 {
        None
    } else if name.starts_with(b"<") {
        (choice == 2).then(|| extended_codepoint(name)).flatten()
    } else {
        let key = character_name_key(name);
        match choice {
            0 | 2 => algorithmic_codepoint(&key).or_else(|| stored_codepoint(&key, 0)),
            1 | 3 => stored_codepoint(&key, choice as u32),
            _ => None,
        }
    }
}

fn char_from_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let bytes = vm.zval_to_bytes_silent(&arg(a, 0));
    let name = icu::cstr_bytes(&bytes);
    let choice = to_long(&arg(a, 1)) as i32;
    if name.is_empty() || choice >= 4 {
        super::set_error_code(vm, super::U_ILLEGAL_ARGUMENT_ERROR);
        return Zval::Null;
    }
    match codepoint_from_name(name, choice) {
        Some(cp) => Zval::Long(i64::from(cp)),
        None => {
            super::set_error_code(vm, 12); // U_ILLEGAL_CHAR_FOUND
            Zval::Null
        }
    }
}

fn property_name_result(vm: &mut Vm, group: &[&str], choice: i32) -> Zval {
    if let Some(name) = group.get(choice as usize).filter(|name| !name.is_empty()) {
        return Zval::Str(ZStr::from_slice(name.as_bytes()));
    }
    super::error_set(
        vm,
        super::U_ILLEGAL_ARGUMENT_ERROR,
        "Failed to get property name",
    );
    Zval::Bool(false)
}

fn normalize_property_alias(alias: &[u8]) -> Vec<u8> {
    // ICU's loose property matching ignores ASCII whitespace, '-' and '_'.
    icu::cstr_bytes(alias)
        .iter()
        .copied()
        .filter(|byte| !matches!(byte, b'-' | b'_' | b' ' | 0x09..=0x0d))
        .map(|byte| byte.to_ascii_lowercase())
        .collect()
}

fn get_property_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0)) as i32;
    let choice = if has_arg(a, 1) {
        to_long(&arg(a, 1)) as i32
    } else {
        1
    };
    let group = PROPERTY_NAMES
        .binary_search_by_key(&prop, |&(id, _)| id)
        .map_or(&[][..], |index| PROPERTY_NAMES[index].1);
    property_name_result(vm, group, choice)
}

fn get_property_enum(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let alias = normalize_property_alias(&vm.zval_to_bytes_silent(&arg(a, 0)));
    let value = PROPERTY_ALIASES
        .binary_search_by_key(&alias.as_slice(), |&(name, _)| name)
        .map_or(-1, |index| PROPERTY_ALIASES[index].1);
    Zval::Long(i64::from(value))
}

fn get_property_value_name(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0)) as i32;
    let value = to_long(&arg(a, 1)) as i32;
    let choice = if has_arg(a, 2) {
        to_long(&arg(a, 2)) as i32
    } else {
        1
    };
    let group = PROPERTY_VALUE_NAMES
        .binary_search_by_key(&(prop, value), |&(id, value, _)| (id, value))
        .map_or(&[][..], |index| PROPERTY_VALUE_NAMES[index].2);
    property_name_result(vm, group, choice)
}

fn get_property_value_enum(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let prop = to_long(&arg(a, 0)) as i32;
    let alias = normalize_property_alias(&vm.zval_to_bytes_silent(&arg(a, 1)));
    let value = PROPERTY_VALUE_ALIASES
        .binary_search_by_key(&(prop, alias.as_slice()), |&(id, name, _)| (id, name))
        .map_or(-1, |index| PROPERTY_VALUE_ALIASES[index].2);
    Zval::Long(i64::from(value))
}

fn get_fc_nfkc_closure(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((cp, _)) = parse_cp(vm, a) else {
        return Zval::Null;
    };
    let closure = FC_NFKC_CLOSURES
        .binary_search_by_key(&(cp as u32), |&(codepoint, _)| codepoint)
        .map_or("", |index| FC_NFKC_CLOSURES[index].1);
    Zval::Str(ZStr::from_slice(closure.as_bytes()))
}

/// `enumCharTypes`: the callback sees `(start, limit, type)` per contiguous
/// range, with an exclusive end and the ICU4C category number.
fn enum_char_types(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let cb = arg(a, 0);
    // Z_PARAM_FUNC resolves the callable once, before the walk starts; doing
    // it per range would repeat its deprecation warnings thousands of times
    let fi = vm.caller_frame_idx();
    let Some(call) = vm.callable_to_call(fi, &cb, false) else {
        return Zval::Null;
    };
    for entry in CodePointMapData::<Category>::new().iter_ranges() {
        let start = *entry.range.start();
        let end = *entry.range.end() + 1;
        let ty = entry.value;
        let r = vm.invoke_call(
            call.clone(),
            vec![
                Zval::Long(start as i64),
                Zval::Long(end as i64),
                Zval::Long(ty as i64),
            ],
        );
        if r.is_none() {
            super::error_set(
                vm,
                super::U_INTERNAL_PROGRAM_ERROR,
                "enumCharTypes callback failed",
            );
            return Zval::Null;
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Null
}

fn enum_char_names(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some((start, _)) = parse_cp(vm, &[arg(a, 0)]) else {
        return Zval::Bool(false);
    };
    let Some((limit, _)) = parse_cp(vm, &[arg(a, 1)]) else {
        return Zval::Bool(false);
    };
    let cb = arg(a, 2);
    let choice = to_long(&arg(a, 3)) as i32;
    if choice >= 4 {
        super::set_error_code(vm, super::U_ILLEGAL_ARGUMENT_ERROR);
        return Zval::Bool(false);
    }
    for cp in start..limit {
        let name = character_name(cp as u32, choice);
        if name.is_empty() {
            continue;
        }
        let result = vm.call_value(
            &cb,
            vec![
                Zval::Long(cp),
                Zval::Long(i64::from(choice)),
                Zval::Str(ZStr::from_slice(name.as_bytes())),
            ],
        );
        if result.is_none() {
            super::error_set(
                vm,
                super::U_INTERNAL_PROGRAM_ERROR,
                "enumCharNames callback failed",
            );
            return Zval::Bool(false);
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    Zval::Bool(true)
}

pub static METHODS: &[(&str, BuiltinFn)] = &[
    ("chr", chr),
    ("ord", ord),
    ("hasbinaryproperty", has_binary_property),
    ("getintpropertyvalue", get_int_property_value),
    ("getintpropertyminvalue", get_int_property_min_value),
    ("getintpropertymaxvalue", get_int_property_max_value),
    ("getnumericvalue", get_numeric_value),
    ("enumchartypes", enum_char_types),
    ("getblockcode", get_block_code),
    ("charname", char_name),
    ("charfromname", char_from_name),
    ("enumcharnames", enum_char_names),
    ("getpropertyname", get_property_name),
    ("getpropertyenum", get_property_enum),
    ("getpropertyvaluename", get_property_value_name),
    ("getpropertyvalueenum", get_property_value_enum),
    ("foldcase", fold_case),
    ("digit", digit),
    ("fordigit", for_digit),
    ("charage", char_age),
    ("getunicodeversion", get_unicode_version),
    ("getfc_nfkc_closure", get_fc_nfkc_closure),
    ("isualphabetic", is_alphabetic),
    ("isulowercase", is_lowercase),
    ("isuuppercase", is_uppercase),
    ("isuwhitespace", is_white_space),
    ("islower", is_lower),
    ("isupper", is_upper),
    ("istitle", is_title),
    ("isdigit", is_digit),
    ("isalpha", is_alpha),
    ("isalnum", is_alnum),
    ("isxdigit", is_xdigit),
    ("ispunct", is_punct),
    ("isgraph", is_graph),
    ("isblank", is_blank),
    ("isdefined", is_defined),
    ("isspace", is_space),
    ("isjavaspacechar", is_java_space_char),
    ("iswhitespace", is_whitespace),
    ("iscntrl", is_cntrl),
    ("isisocontrol", is_iso_control),
    ("isprint", is_print),
    ("isbase", is_base),
    ("ismirrored", is_mirrored),
    ("isidstart", is_id_start),
    ("isidpart", is_id_part),
    ("isidignorable", is_id_ignorable),
    ("isjavaidstart", is_java_id_start),
    ("isjavaidpart", is_java_id_part),
    ("chardirection", char_direction),
    ("chartype", char_type),
    ("getcombiningclass", get_combining_class),
    ("chardigitvalue", char_digit_value),
    ("charmirror", char_mirror),
    ("tolower", to_lower),
    ("toupper", to_upper),
    ("totitle", to_title),
    ("getbidipairedbracket", get_bidi_paired_bracket),
];

pub static INTL_CHAR: BuiltinClass = BuiltinClass {
    name: "intlchar",
    methods: METHODS,
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
