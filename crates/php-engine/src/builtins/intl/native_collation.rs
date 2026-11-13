//! ICU4X collation with ICU locale keyword options.

use icu_collator::{
    Collator, CollatorBorrowed,
    options::{AlternateHandling, CaseLevel, CollatorOptions, MaxVariable, Strength},
};
use icu_locale_core::extensions::unicode::{Key, key};

use std::ffi::CStr;

use super::icu::{self, cstring};
use super::{U_ILLEGAL_ARGUMENT_ERROR, locale::locale_from_icu_id};

pub(super) enum GraphemeCollator {
    Native(CollatorBorrowed<'static>),
    Compatibility(LegacyCollator),
}

pub(super) struct LegacyCollator(*mut icu::UCollator);

impl Drop for LegacyCollator {
    fn drop(&mut self) {
        unsafe { icu::ucol_close(self.0) };
    }
}

impl GraphemeCollator {
    pub(super) fn open(locale_id: &[u8]) -> Result<Self, i32> {
        let id = cstring(locale_id);
        if let Some(collator) = open_native(&id) {
            return Ok(Self::Native(collator));
        }

        let mut status = icu::U_ZERO_ERROR;
        let collator = unsafe { icu::ucol_open(id.as_ptr(), &mut status) };
        if icu::u_failure(status) || collator.is_null() {
            return Err(if icu::u_failure(status) {
                status
            } else {
                U_ILLEGAL_ARGUMENT_ERROR
            });
        }
        Ok(Self::Compatibility(LegacyCollator(collator)))
    }

    pub(super) fn equal(&self, left: &[u16], right: &[u16]) -> bool {
        match self {
            Self::Native(collator) => collator.compare_utf16(left, right).is_eq(),
            Self::Compatibility(collator) => unsafe {
                icu::ucol_strcoll(
                    collator.0,
                    left.as_ptr(),
                    left.len() as i32,
                    right.as_ptr(),
                    right.len() as i32,
                ) == 0
            },
        }
    }
}

fn open_native(id: &CStr) -> Option<CollatorBorrowed<'static>> {
    let locale = locale_from_icu_id(id, true)?;
    let keywords = &locale.extensions.unicode.keywords;
    // ICU4X compiled data omits search collations, and its options API
    // cannot express these ICU locale overrides.
    if [key!("kb"), key!("kh"), key!("kk"), key!("kr"), key!("vt")]
        .iter()
        .any(|key| keywords.get(key).is_some())
        || keywords
            .get(&key!("co"))
            .and_then(|value| value.get_subtag(0))
            .is_some_and(|subtag| subtag.as_str().starts_with("search"))
        || keywords.iter().any(|(key, value)| {
            matches!(key.as_str(), "ks" | "ka" | "kc" | "kv" | "kf" | "kn")
                && value.get_subtag(1).is_some()
        })
    {
        return None;
    }
    let keyword = |key: Key| {
        keywords
            .get(&key)
            .map(|value| value.get_subtag(0).map_or("true", |subtag| subtag.as_str()))
    };
    let mut options = CollatorOptions::default();
    options.strength = match keyword(key!("ks")) {
        Some("level1") => Some(Strength::Primary),
        Some("level2") => Some(Strength::Secondary),
        Some("level3") => Some(Strength::Tertiary),
        Some("level4") => Some(Strength::Quaternary),
        Some("identic") => Some(Strength::Identical),
        Some(_) => return None,
        None => None,
    };
    options.alternate_handling = match keyword(key!("ka")) {
        Some("shifted") => Some(AlternateHandling::Shifted),
        Some("noignore") => Some(AlternateHandling::NonIgnorable),
        Some(_) => return None,
        None => None,
    };
    options.case_level = match keyword(key!("kc")) {
        Some("true") => Some(CaseLevel::On),
        Some("false") => Some(CaseLevel::Off),
        Some(_) => return None,
        None => None,
    };
    options.max_variable = match keyword(key!("kv")) {
        Some("space") => Some(MaxVariable::Space),
        Some("punct") => Some(MaxVariable::Punctuation),
        Some("symbol") => Some(MaxVariable::Symbol),
        Some("currency") => Some(MaxVariable::Currency),
        Some(_) => return None,
        None => None,
    };
    if keyword(key!("kf")).is_some_and(|value| !matches!(value, "false" | "lower" | "upper"))
        || keyword(key!("kn")).is_some_and(|value| !matches!(value, "true" | "false"))
    {
        return None;
    }
    Collator::try_new(locale.into(), options).ok()
}
