//! Declared types (`zend_type`): a builtin type mask plus class names /
//! intersection groups.

#![forbid(unsafe_code)]

use crate::zval::ZStr;

pub mod mask {
    pub const NULL: u32 = 1 << 0;
    pub const FALSE: u32 = 1 << 1;
    pub const TRUE: u32 = 1 << 2;
    pub const BOOL: u32 = FALSE | TRUE;
    pub const LONG: u32 = 1 << 3;
    pub const DOUBLE: u32 = 1 << 4;
    pub const STRING: u32 = 1 << 5;
    pub const ARRAY: u32 = 1 << 6;
    pub const OBJECT: u32 = 1 << 7;
    pub const CALLABLE: u32 = 1 << 8;
    pub const VOID: u32 = 1 << 9;
    pub const STATIC: u32 = 1 << 10;
    pub const NEVER: u32 = 1 << 11;
    /// `iterable` was written (it means Traversable|array)
    pub const ITERABLE: u32 = 1 << 12;
    pub const ANY: u32 = NULL | BOOL | LONG | DOUBLE | STRING | ARRAY | OBJECT;
    pub const MIXED: u32 = 1 << 13;
    pub const RESOURCE: u32 = 1 << 14;
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeClass {
    /// a resolved class name (`self`/`parent` stay symbolic, resolved
    /// against the scope when checking)
    Name(ZStr),
    Inter(Vec<ZStr>),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct TypeDecl {
    pub mask: u32,
    pub classes: Vec<TypeClass>,
}

impl TypeDecl {
    pub fn simple(mask: u32) -> TypeDecl {
        TypeDecl {
            mask,
            classes: Vec::new(),
        }
    }
    /// A single class-name type (`zend_type` holding one `ZEND_TYPE_NAME`).
    pub fn with_class(name: ZStr) -> TypeDecl {
        TypeDecl {
            mask: 0,
            classes: vec![TypeClass::Name(name)],
        }
    }
    pub fn allows_null(&self) -> bool {
        self.mask & (mask::NULL | mask::MIXED) != 0
    }
    pub fn is_mixed(&self) -> bool {
        self.mask & mask::MIXED != 0
    }
    pub fn is_void(&self) -> bool {
        self.mask & mask::VOID != 0
    }
    pub fn is_never(&self) -> bool {
        self.mask & mask::NEVER != 0
    }
    pub fn has_classes(&self) -> bool {
        !self.classes.is_empty() || self.mask & (mask::ITERABLE | mask::STATIC) != 0
    }

    /// Does a value of type `ty` satisfy this declaration without coercion?
    /// Only for class-free declarations; `callable` is not handled here
    /// (the caller's `is_callable` check decides it).
    pub fn accepts_scalar(&self, ty: crate::zval::Ty) -> bool {
        use crate::zval::Ty;
        if !self.classes.is_empty() {
            return false;
        }
        let m = self.mask;
        if m & mask::MIXED != 0 {
            return true;
        }
        match ty {
            Ty::Null | Ty::Undef => m & mask::NULL != 0,
            Ty::False => m & mask::FALSE != 0,
            Ty::True => m & mask::TRUE != 0,
            Ty::Long => m & mask::LONG != 0,
            Ty::Double => m & mask::DOUBLE != 0,
            Ty::String => m & mask::STRING != 0,
            Ty::Array => m & mask::ARRAY != 0,
            Ty::Object => m & mask::OBJECT != 0,
            Ty::Resource => m & mask::RESOURCE != 0,
            Ty::Indirect => false,
        }
    }

    /// `zend_type_to_string_resolved`. `self_name`/`parent_name` resolve
    /// `self`/`parent`; `static_name` replaces `static` (runtime messages).
    pub fn to_string_resolved(
        &self,
        self_name: Option<&[u8]>,
        parent_name: Option<&[u8]>,
        static_name: Option<&[u8]>,
        reflection: bool,
    ) -> String {
        let resolve = |n: &ZStr| -> String {
            let lc = n.to_ascii_lowercase();
            if lc.as_bytes() == b"self" {
                if let Some(s) = self_name {
                    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                    return String::from_utf8_lossy(&s[..end]).into_owned();
                }
            } else if lc.as_bytes() == b"parent"
                && let Some(s) = parent_name
            {
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                return String::from_utf8_lossy(&s[..end]).into_owned();
            }
            n.c_str()
        };
        let mut parts: Vec<String> = Vec::new();
        for c in &self.classes {
            match c {
                TypeClass::Name(n) => parts.push(resolve(n)),
                TypeClass::Inter(ns) => {
                    let s = ns.iter().map(resolve).collect::<Vec<_>>().join("&");
                    if self.classes.len() > 1
                        || self.mask & !mask::NULL != 0
                        || self.mask & mask::NULL != 0
                    {
                        parts.push(format!("({s})"));
                    } else {
                        parts.push(s);
                    }
                }
            }
        }
        let m = self.mask;
        if m & mask::MIXED != 0 {
            parts.push("mixed".into());
            return parts.join("|");
        }
        if m & mask::ITERABLE != 0 {
            // The compiled type is Traversable|array; only Reflection folds
            // that representation back to the iterable alias.
            if reflection {
                parts.push("iterable".into());
            } else {
                parts.push("Traversable".into());
            }
        }
        if m & mask::STATIC != 0 {
            parts.push(match static_name {
                Some(s) => String::from_utf8_lossy(s).into_owned(),
                None => "static".into(),
            });
        }
        if m & mask::CALLABLE != 0 {
            parts.push("callable".into());
        }
        if m & mask::RESOURCE != 0 {
            parts.push("resource".into());
        }
        if m & mask::OBJECT != 0 {
            parts.push("object".into());
        }
        if m & mask::ARRAY != 0 && !(reflection && m & mask::ITERABLE != 0) {
            parts.push("array".into());
        }
        if m & mask::STRING != 0 {
            parts.push("string".into());
        }
        if m & mask::LONG != 0 {
            parts.push("int".into());
        }
        if m & mask::DOUBLE != 0 {
            parts.push("float".into());
        }
        if m & mask::BOOL == mask::BOOL {
            parts.push("bool".into());
        } else if m & mask::FALSE != 0 {
            parts.push("false".into());
        } else if m & mask::TRUE != 0 {
            parts.push("true".into());
        }
        if m & mask::VOID != 0 {
            parts.push("void".into());
        }
        if m & mask::NEVER != 0 {
            parts.push("never".into());
        }
        let s = parts.join("|");
        if m & mask::NULL != 0 {
            if parts.len() == 1 && !s.contains('&') && !s.starts_with('(') {
                return format!("?{s}");
            }
            if parts.is_empty() {
                return "null".into();
            }
            return format!("{s}|null");
        }
        s
    }

    pub fn to_string_plain(&self) -> String {
        self.to_string_resolved(None, None, None, false)
    }
}
