//! ext/mbstring (UTF-8 subset).

use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::arg;

fn mb_strlen(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let count = std::str::from_utf8(s.as_bytes())
            .map(|t| t.chars().count() as i64)
            .unwrap_or(s.as_bytes().len() as i64);
        Zval::Long(count)
    } else {
        Zval::Long(0)
    }
}

fn mb_strtoupper(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let upper = std::str::from_utf8(s.as_bytes())
            .map(|t| t.to_uppercase().into_bytes())
            .unwrap_or_else(|_| s.as_bytes().to_vec());
        Zval::Str(ZStr::new(upper))
    } else {
        Zval::Str(ZStr::empty())
    }
}

fn mb_strtolower(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let lower = std::str::from_utf8(s.as_bytes())
            .map(|t| t.to_lowercase().into_bytes())
            .unwrap_or_else(|_| s.as_bytes().to_vec());
        Zval::Str(ZStr::new(lower))
    } else {
        Zval::Str(ZStr::empty())
    }
}

fn mb_substr(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if let Zval::Str(s) = &arg(a, 0) {
        let chars: Vec<char> = std::str::from_utf8(s.as_bytes())
            .map(|t| t.chars().collect())
            .unwrap_or_default();
        let len = chars.len() as i64;
        let start = to_long(&arg(a, 1));
        let start = if start < 0 {
            (start + len).max(0)
        } else {
            start
        };
        let end = match a.get(2) {
            Some(v) => {
                let l = to_long(v);
                if l < 0 {
                    (len + l).max(start)
                } else {
                    (start + l).min(len)
                }
            }
            None => len,
        };
        let sub: String = chars[start as usize..end as usize].iter().collect();
        Zval::Str(ZStr::new(sub.into_bytes()))
    } else {
        Zval::Str(ZStr::empty())
    }
}

pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("mb_strlen", mb_strlen),
    ("mb_strtoupper", mb_strtoupper),
    ("mb_strtolower", mb_strtolower),
    ("mb_substr", mb_substr),
];
