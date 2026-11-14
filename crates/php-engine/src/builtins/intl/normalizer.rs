//! PHP's Unicode normalization API over ICU4X and Unicode 17 mappings.

use std::borrow::Cow;

use icu_normalizer::{
    ComposingNormalizer, DecomposingNormalizer,
    properties::{CanonicalComposition, CanonicalDecomposition, Decomposed},
};
use icu_properties::{CodePointMapData, props::CanonicalCombiningClass as Ccc};

use super::super::{BuiltinClass, arg, has_arg};
use super::icu::U_INVALID_CHAR_FOUND;
use super::normalizer_tables::{NFKC_CASEFOLD, RAW_COMPATIBILITY};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

#[derive(Clone, Copy)]
pub(super) enum Form {
    Nfd,
    Nfkd,
    Nfc,
    Nfkc,
    Fcd,
    Fcc,
    NfkcCasefold,
}

impl Form {
    fn from_arg(args: &[Zval]) -> Option<Self> {
        if !has_arg(args, 1) {
            return Some(Self::Nfc);
        }
        match to_long(&arg(args, 1)) {
            0x04 => Some(Self::Nfd),
            0x08 => Some(Self::Nfkd),
            0x10 => Some(Self::Nfc),
            0x20 => Some(Self::Nfkc),
            0x30 => Some(Self::NfkcCasefold),
            _ => None,
        }
    }

    pub(super) fn normalize(self, input: &str) -> Cow<'_, str> {
        match self {
            Self::Nfd => DecomposingNormalizer::new_nfd().normalize(input),
            Self::Nfkd => DecomposingNormalizer::new_nfkd().normalize(input),
            Self::Nfc => ComposingNormalizer::new_nfc().normalize(input),
            Self::Nfkc => ComposingNormalizer::new_nfkc().normalize(input),
            Self::Fcd => normalize_fcd(input),
            Self::Fcc => normalize_fcc(input),
            Self::NfkcCasefold => {
                // Unicode toNFKC_Casefold maps each scalar through NFKC_CF
                // and then applies NFC to the concatenation.
                let mapped = input.chars().flat_map(|ch| {
                    let (single, mapping) = match casefold_mapping(ch) {
                        Some(mapping) => (None, mapping),
                        None => (Some(ch), ""),
                    };
                    single.into_iter().chain(mapping.chars())
                });
                Cow::Owned(
                    ComposingNormalizer::new_nfc()
                        .normalize_iter(mapped)
                        .collect(),
                )
            }
        }
    }

    fn is_normalized(self, input: &str) -> bool {
        match self {
            Self::Nfd => DecomposingNormalizer::new_nfd().is_normalized(input),
            Self::Nfkd => DecomposingNormalizer::new_nfkd().is_normalized(input),
            Self::Nfc => ComposingNormalizer::new_nfc().is_normalized(input),
            Self::Nfkc => ComposingNormalizer::new_nfkc().is_normalized(input),
            Self::NfkcCasefold | Self::Fcd | Self::Fcc => self.normalize(input) == input,
        }
    }

    fn raw_decomposition(self, ch: char) -> Zval {
        if matches!(self, Self::NfkcCasefold)
            && let Some(mapping) = casefold_mapping(ch)
        {
            return Zval::Str(ZStr::from_slice(mapping.as_bytes()));
        }
        if matches!(self, Self::Nfkc | Self::Nfkd | Self::NfkcCasefold)
            && let Ok(index) = RAW_COMPATIBILITY.binary_search_by_key(&(ch as u32), |&(cp, _)| cp)
        {
            return Zval::Str(ZStr::from_slice(RAW_COMPATIBILITY[index].1.as_bytes()));
        }
        match CanonicalDecomposition::new().decompose(ch) {
            Decomposed::Singleton(first) => Zval::from(first.to_string()),
            Decomposed::Expansion(first, second) => {
                Zval::from([first, second].into_iter().collect::<String>())
            }
            _ => Zval::Null,
        }
    }
}

fn normalize_fcd(input: &str) -> Cow<'_, str> {
    let nfd = DecomposingNormalizer::new_nfd();
    let ccc = CodePointMapData::<Ccc>::new();
    let mut output = String::new();
    let mut copied = 0;
    let mut boundary = 0;
    let mut previous_trail = Ccc::NotReordered;
    let mut disordered = false;
    for (offset, ch) in input.char_indices() {
        let mut decomposition = nfd.normalize_iter(std::iter::once(ch));
        let first = decomposition.next().unwrap_or(ch);
        let last = decomposition.last().unwrap_or(first);
        let lead = ccc.get(first);
        let trail = ccc.get(last);
        if lead == Ccc::NotReordered {
            if disordered {
                output.push_str(&input[copied..boundary]);
                output.push_str(&nfd.normalize(&input[boundary..offset]));
                copied = offset;
                disordered = false;
            }
            boundary = offset;
        } else if previous_trail > lead {
            disordered = true;
        }
        previous_trail = trail;
        // Class 1 is a safe prefix boundary while scanning ordered input.
        // Once repair begins, include marks through the next starter.
        if !disordered && trail <= Ccc::Overlay {
            boundary = offset + ch.len_utf8();
        }
    }
    if disordered {
        output.push_str(&input[copied..boundary]);
        output.push_str(&nfd.normalize(&input[boundary..]));
        copied = input.len();
    }
    if copied == 0 {
        Cow::Borrowed(input)
    } else {
        output.push_str(&input[copied..]);
        Cow::Owned(output)
    }
}

fn normalize_fcc(input: &str) -> Cow<'_, str> {
    let nfd = DecomposingNormalizer::new_nfd();
    let composition = CanonicalComposition::new();
    let mut output = String::with_capacity(input.len());
    let mut pending = None;
    for ch in nfd.normalize_iter(input.chars()) {
        if let Some(previous) = pending {
            if let Some(composed) = composition.compose(previous, ch) {
                pending = Some(composed);
                continue;
            }
            output.push(previous);
        }
        pending = Some(ch);
    }
    output.extend(pending);
    Cow::Owned(output)
}

fn casefold_mapping(ch: char) -> Option<&'static str> {
    let cp = ch as u32;
    let index = NFKC_CASEFOLD.partition_point(|&(_, last, _)| last < cp);
    let &(first, _, mapping) = NFKC_CASEFOLD.get(index)?;
    (first <= cp).then_some(mapping)
}

fn normalize(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let Some(input) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(form) = Form::from_arg(args) else {
        vm.arg_value_error(2, "must be a a valid normalization form");
        return Zval::Null;
    };
    let Ok(input) = std::str::from_utf8(input.as_bytes()) else {
        super::error_set(
            vm,
            U_INVALID_CHAR_FOUND,
            "Error converting input string to UTF-16",
        );
        return Zval::Bool(false);
    };
    // PHP preflights a NUL-terminated UTF-16 buffer before normalizing.
    // Preserve its allocation limit even though ICU4X accepts UTF-8.
    let units = input.encode_utf16().count();
    if crate::mem::demand_raw((units + 1).saturating_mul(2)) {
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(form.normalize(input).as_bytes()))
}

fn is_normalized(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let input = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(form) = Form::from_arg(args) else {
        vm.arg_value_error(2, "must be a a valid normalization form");
        return Zval::Null;
    };
    let Ok(input) = std::str::from_utf8(&input) else {
        super::error_set(
            vm,
            U_INVALID_CHAR_FOUND,
            "Error converting string to UTF-16.",
        );
        return Zval::Bool(false);
    };
    Zval::Bool(form.is_normalized(input))
}

fn get_raw_decomposition(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let input = vm.zval_to_bytes_silent(&arg(args, 0));
    let Some(form) = Form::from_arg(args) else {
        vm.arg_value_error(2, "must be a a valid normalizer form");
        return Zval::Null;
    };
    let message = match std::str::from_utf8(&input) {
        Ok(text) => {
            if let Some(ch) = text.chars().next()
                && ch.len_utf8() == input.len()
            {
                return form.raw_decomposition(ch);
            }
            "Input string must be exactly one UTF-8 encoded code point long."
        }
        Err(error)
            if error.valid_up_to() == 0
                && error.error_len().unwrap_or(input.len()) == input.len() =>
        {
            "Code point out of range"
        }
        Err(_) => "Input string must be exactly one UTF-8 encoded code point long.",
    };
    super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, message);
    Zval::Null
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("normalizer_normalize", normalize),
    ("normalizer_is_normalized", is_normalized),
    ("normalizer_get_raw_decomposition", get_raw_decomposition),
];

pub static NORMALIZER_METHODS: &[(&str, BuiltinFn)] = &[
    ("normalize", normalize),
    ("isnormalized", is_normalized),
    ("getrawdecomposition", get_raw_decomposition),
];

pub static NORMALIZER: BuiltinClass = BuiltinClass {
    name: "normalizer",
    methods: NORMALIZER_METHODS,
    create: None,
    no_new: true,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
