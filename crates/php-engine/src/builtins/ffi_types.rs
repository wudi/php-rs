//! C data layouts shared by allocation, views and CType reflection.
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    rc::Rc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Scalar {
    Void = 0,
    Float = 1,
    Double = 2,
    LongDouble = 3,
    U8 = 4,
    I8 = 5,
    U16 = 6,
    I16 = 7,
    U32 = 8,
    I32 = 9,
    U64 = 10,
    I64 = 11,
    Bool = 13,
    Char = 14,
}

impl Scalar {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Void => "void",
            Self::Float => "float",
            Self::Double => "double",
            Self::LongDouble => "long double",
            Self::U8 => "uint8_t",
            Self::I8 => "int8_t",
            Self::U16 => "uint16_t",
            Self::I16 => "int16_t",
            Self::U32 => "uint32_t",
            Self::I32 => "int32_t",
            Self::U64 => "uint64_t",
            Self::I64 => "int64_t",
            Self::Bool => "bool",
            Self::Char => "char",
        }
    }

    fn layout(self) -> (usize, usize) {
        match self {
            Self::Void => (0, 1),
            Self::I8 | Self::U8 | Self::Bool | Self::Char => (1, 1),
            Self::I16 | Self::U16 => (2, 2),
            Self::I32 | Self::U32 | Self::Float => (4, 4),
            Self::LongDouble if cfg!(not(all(target_arch = "aarch64", target_os = "macos"))) => {
                (16, 16)
            }
            Self::I64 | Self::U64 | Self::Double | Self::LongDouble => (8, 8),
        }
    }
}

#[derive(Clone)]
pub(super) struct Type(
    pub(super) Rc<Kind>,
    pub(super) bool,
    usize,
    Option<Rc<Records>>,
    LayoutMetadata,
);
crate::native_leaf!(Type, Type(_, _, _, _, _));

#[derive(Clone, Default)]
struct LayoutMetadata {
    attributes: i64,
    parameter_alignment: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArrayExtent {
    Fixed(usize),
    Incomplete,
    Variable,
}

impl ArrayExtent {
    pub(super) fn length(self) -> usize {
        match self {
            Self::Fixed(length) => length,
            Self::Incomplete | Self::Variable => 0,
        }
    }

    fn attributes(self) -> i64 {
        match self {
            Self::Fixed(_) => 0,
            Self::Incomplete => 8,
            Self::Variable => 16,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Kind {
    Scalar(Scalar),
    Pointer(Type),
    Array(Type, ArrayExtent),
    Record(RecordTag),
    Enum(Enumeration),
    Function(Signature),
}

#[derive(Clone)]
pub(super) struct RecordTag(Rc<RecordName>);

struct RecordName {
    name: String,
    alignment: usize,
    union: bool,
    packed: bool,
    stored: bool,
}

impl RecordTag {
    pub(super) fn new(
        keyword: &str,
        name: &str,
        alignment: usize,
        packed: bool,
        stored: bool,
    ) -> Self {
        Self(Rc::new(RecordName {
            name: format!("{keyword} {name}"),
            alignment: alignment.max(1),
            union: keyword == "union",
            packed,
            stored,
        }))
    }

    pub(super) fn name(&self) -> &str {
        &self.0.name
    }

    pub(super) fn alignment(&self) -> usize {
        self.0.alignment
    }

    pub(super) fn packed(&self) -> bool {
        self.0.packed
    }

    pub(super) fn incomplete_error(&self) -> String {
        let (kind, tag) = self
            .name()
            .split_once(' ')
            .expect("record name includes kind");
        format!("Incomplete {kind} \"{tag}\"")
    }

    pub(super) fn attributes(&self) -> i64 {
        2 | (i64::from(self.0.stored) * 1024)
            | (i64::from(self.0.union) * 32)
            | (i64::from(self.0.packed) * 64)
    }
}

impl PartialEq for RecordTag {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RecordTag {}

impl Hash for RecordTag {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state);
    }
}

/// Record definitions own the layouts. Types within a layout only carry tag
/// identities. Exported types keep the table alive without creating Rc cycles.
pub(super) type Records = HashMap<RecordTag, Record>;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Signature {
    pub result: Type,
    pub parameters: Vec<Type>,
    pub variadic: bool,
}

#[derive(PartialEq, Eq)]
pub(super) struct Enumeration {
    pub tag: Option<String>,
    pub scalar: Option<Scalar>,
    pub packed: bool,
    pub stored: bool,
}

impl Enumeration {
    pub(super) fn attributes(&self) -> i64 {
        (if self.scalar.is_none() { 2 } else { 0 })
            | (if self.packed { 64 } else { 0 })
            | (if self.stored { 1024 } else { 0 })
    }
}

#[derive(Clone)]
pub(super) struct Field {
    pub name: String,
    pub ty: Type,
    pub offset: usize,
    pub bits: Option<BitField>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BitField {
    pub start: usize,
    pub width: u8,
}

#[derive(Clone)]
pub(super) struct Record {
    pub fields: Vec<Field>,
    pub size: usize,
    pub alignment: usize,
    pub union: bool,
    pub packed: bool,
    pub stored: bool,
}

impl Record {
    pub(super) fn field<'a>(fields: &'a [Field], name: &[u8]) -> Option<&'a Field> {
        fields
            .iter()
            .find(|field| !field.name.is_empty() && field.name.as_bytes() == name)
    }

    pub(super) fn attributes(&self) -> i64 {
        (i64::from(self.stored) * 1024)
            | (i64::from(self.union) * 32)
            | (i64::from(self.packed) * 64)
    }
}

impl Type {
    pub(super) fn new(kind: Kind) -> Self {
        Self(Rc::new(kind), false, 0, None, LayoutMetadata::default())
    }

    pub(super) fn with_records(mut self, records: &Rc<Records>) -> Self {
        self.3 = (!records.is_empty()).then(|| records.clone());
        self
    }

    pub(super) fn child(&self, child: &Self) -> Self {
        let mut child = child.clone();
        child.3.clone_from(&self.3);
        child
    }

    pub(super) fn record(&self) -> Option<&Record> {
        let Kind::Record(tag) = &*self.0 else {
            return None;
        };
        self.3.as_ref()?.get(tag)
    }

    pub(super) fn scalar(&self) -> Option<Scalar> {
        match &*self.0 {
            Kind::Scalar(scalar) => Some(*scalar),
            Kind::Enum(enumeration) => enumeration.scalar,
            _ => None,
        }
    }

    pub(super) fn with_const(mut self, is_const: bool) -> Self {
        self.1 |= is_const;
        self
    }

    pub(super) fn with_alignment(mut self, alignment: usize) -> Self {
        self.2 = self.2.max(alignment);
        self
    }

    pub(super) fn readonly_element(&self) -> bool {
        matches!(&*self.0, Kind::Array(element, _) | Kind::Pointer(element) if element.1)
    }

    pub(super) fn pointer(mut self) -> Self {
        let records = self.3.take();
        let mut ty = Self::new(Kind::Pointer(self));
        ty.3 = records;
        ty
    }

    pub(super) fn array(mut self, extent: ArrayExtent, stored: bool) -> Option<Self> {
        self.size().checked_mul(extent.length())?;
        let records = self.3.take();
        let mut ty = Self::new(Kind::Array(self, extent));
        ty.3 = records;
        ty.4.attributes = extent.attributes() | (i64::from(stored) * 1024);
        Some(ty)
    }

    pub(super) fn array_parameter(&self, element: &Self, direct: bool, stored: bool) -> Self {
        let alignment = direct.then(|| self.alignment());
        let mut pointer = self.child(element).pointer();
        pointer.4.attributes = if direct {
            self.4.attributes
        } else {
            i64::from(stored) * 1024
        };
        pointer.4.parameter_alignment = alignment;
        pointer
    }

    pub(super) fn layout_attributes(&self) -> i64 {
        self.4.attributes
    }

    pub(super) fn detached(mut self) -> Self {
        self.3 = None;
        self
    }

    pub(super) fn size(&self) -> usize {
        self.size_in(self.3.as_deref())
    }

    fn size_in(&self, records: Option<&Records>) -> usize {
        match &*self.0 {
            Kind::Scalar(scalar) => scalar.layout().0,
            Kind::Pointer(_) => size_of::<usize>(),
            Kind::Array(element, extent) => element.size_in(records) * extent.length(),
            Kind::Record(tag) => records
                .and_then(|records| records.get(tag))
                .map_or(0, |record| record.size),
            Kind::Function(_) => 0,
            Kind::Enum(enumeration) => enumeration.scalar.map_or(0, |scalar| scalar.layout().0),
        }
    }

    pub(super) fn alignment(&self) -> usize {
        self.alignment_in(self.3.as_deref())
    }

    fn alignment_in(&self, records: Option<&Records>) -> usize {
        self.2.max(match &*self.0 {
            Kind::Scalar(scalar) => scalar.layout().1,
            Kind::Pointer(_) => self.4.parameter_alignment.unwrap_or(align_of::<usize>()),
            Kind::Array(element, _) => element.alignment_in(records),
            Kind::Record(tag) => records
                .and_then(|records| records.get(tag))
                .map_or_else(|| tag.alignment(), |record| record.alignment),
            Kind::Function(_) => 1,
            Kind::Enum(enumeration) => enumeration.scalar.map_or(1, |scalar| scalar.layout().1),
        })
    }

    pub(super) fn id(&self) -> i64 {
        match &*self.0 {
            Kind::Scalar(scalar) => *scalar as i64,
            Kind::Pointer(_) => 15,
            Kind::Array(_, _) => 17,
            Kind::Record(_) => 18,
            Kind::Enum(_) => 12,
            Kind::Function(_) => 16,
        }
    }

    pub(super) fn name(&self) -> String {
        self.declaration(String::new())
    }

    fn declaration(&self, suffix: String) -> String {
        match &*self.0 {
            Kind::Scalar(scalar) => format!("{}{suffix}", scalar.name()),
            Kind::Record(tag) => format!("{}{suffix}", tag.name()),
            Kind::Enum(enumeration) => format!(
                "enum {}{suffix}",
                enumeration.tag.as_deref().unwrap_or("<anonymous>")
            ),
            Kind::Pointer(inner) if matches!(&*inner.0, Kind::Array(..) | Kind::Function(_)) => {
                inner.declaration(format!("(*{suffix})"))
            }
            Kind::Pointer(inner) => inner.declaration(format!("*{suffix}")),
            Kind::Function(signature) => signature.result.declaration(format!("{suffix}()")),
            Kind::Array(inner, extent) => {
                let suffix = match extent {
                    ArrayExtent::Fixed(count) => format!("{suffix}[{count}]"),
                    ArrayExtent::Incomplete => format!("{suffix}[]"),
                    ArrayExtent::Variable => format!("{suffix}[*]"),
                };
                inner.declaration(suffix)
            }
        }
    }
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        self.1 == other.1 && self.2 == other.2 && self.0 == other.0
    }
}

impl Eq for Type {}

impl Type {
    pub(super) fn same_typedef(&self, other: &Self) -> bool {
        self.1 == other.1 && self.same_declaration_type(other)
    }

    pub(super) fn same_declaration_type(&self, other: &Self) -> bool {
        let (mut first, mut second) = (self, other);
        loop {
            if Rc::ptr_eq(&first.0, &second.0) {
                return true;
            }
            match (&*first.0, &*second.0) {
                (Kind::Scalar(a), Kind::Scalar(b)) => return a == b,
                (Kind::Enum(_), Kind::Enum(_)) => return true,
                (Kind::Record(a), Kind::Record(b)) => return a == b,
                (Kind::Pointer(a), Kind::Pointer(b)) => {
                    if a.scalar() == Some(Scalar::Void) || b.scalar() == Some(Scalar::Void) {
                        return true;
                    }
                    (first, second) = (a, b);
                }
                (Kind::Array(a, alen), Kind::Array(b, blen)) if alen.length() == blen.length() => {
                    (first, second) = (a, b);
                }
                _ => return false,
            }
        }
    }

    /// Header merging compares the layouts from independently parsed scopes.
    /// Live CData assignments use the identity of the record tag.
    pub(super) fn same_definition(&self, other: &Self) -> bool {
        let left_records = self.3.as_deref();
        let right_records = other.3.as_deref();
        let mut pending = vec![(self, other)];
        let mut visited = HashSet::new();
        while let Some((left, right)) = pending.pop() {
            if left.1 != right.1 || left.2 != right.2 {
                return false;
            }
            match (&*left.0, &*right.0) {
                (Kind::Scalar(a), Kind::Scalar(b)) if a == b => {}
                (Kind::Enum(a), Kind::Enum(b)) if a == b => {}
                (Kind::Pointer(a), Kind::Pointer(b)) => pending.push((a, b)),
                (Kind::Array(a, alen), Kind::Array(b, blen)) if alen == blen => {
                    pending.push((a, b));
                }
                (Kind::Function(a), Kind::Function(b))
                    if a.variadic == b.variadic && a.parameters.len() == b.parameters.len() =>
                {
                    pending.push((&a.result, &b.result));
                    pending.extend(a.parameters.iter().zip(&b.parameters));
                }
                (Kind::Record(a), Kind::Record(b)) if a.name() == b.name() => {
                    if !visited.insert((a, b)) {
                        continue;
                    }
                    match (
                        left_records.and_then(|records| records.get(a)),
                        right_records.and_then(|records| records.get(b)),
                    ) {
                        (Some(a), Some(b))
                            if a.size == b.size
                                && a.alignment == b.alignment
                                && a.attributes() == b.attributes()
                                && a.fields.len() == b.fields.len() =>
                        {
                            for (a, b) in a.fields.iter().zip(&b.fields) {
                                if a.name != b.name || a.offset != b.offset || a.bits != b.bits {
                                    return false;
                                }
                                pending.push((&a.ty, &b.ty));
                            }
                        }
                        (None, None) if a.attributes() == b.attributes() => {}
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

pub(super) fn scalar_type(words: &[&str]) -> Option<Type> {
    let long_kind = if size_of::<libc::c_long>() == 8 {
        Scalar::I64
    } else {
        Scalar::I32
    };
    let ulong_kind = if size_of::<libc::c_ulong>() == 8 {
        Scalar::U64
    } else {
        Scalar::U32
    };
    if words == ["__builtin_va_list"] {
        return Some(Type::new(Kind::Pointer(Type::new(Kind::Scalar(
            Scalar::Void,
        )))));
    }
    let scalar = match words {
        ["void"] => Scalar::Void,
        ["bool"] => Scalar::Bool,
        ["char"] => Scalar::Char,
        ["signed", "char"] | ["int8_t"] => Scalar::I8,
        ["unsigned", "char"] | ["uint8_t"] | ["_Bool"] => Scalar::U8,
        ["short" | "int16_t"]
        | ["short", "int"]
        | ["signed", "short"]
        | ["signed", "short", "int"] => Scalar::I16,
        ["uint16_t"] | ["unsigned", "short"] | ["unsigned", "short", "int"] => Scalar::U16,
        ["int" | "signed" | "int32_t"] | ["signed", "int"] => Scalar::I32,
        ["uint32_t" | "unsigned"] | ["unsigned", "int"] => Scalar::U32,
        ["long"] | ["long", "int"] | ["signed", "long"] | ["signed", "long", "int"] => long_kind,
        ["unsigned", "long"] | ["unsigned", "long", "int"] => ulong_kind,
        ["int64_t"]
        | ["long", "long"]
        | ["long", "long", "int"]
        | ["signed", "long", "long"]
        | ["signed", "long", "long", "int"] => Scalar::I64,
        ["uint64_t"] | ["unsigned", "long", "long"] | ["unsigned", "long", "long", "int"] => {
            Scalar::U64
        }
        ["intptr_t" | "ssize_t" | "ptrdiff_t"] => long_kind,
        ["uintptr_t" | "size_t"] => ulong_kind,
        ["float"] => Scalar::Float,
        ["double"] => Scalar::Double,
        ["long", "double"] => Scalar::LongDouble,
        _ => return None,
    };
    Some(Type::new(Kind::Scalar(scalar)))
}
