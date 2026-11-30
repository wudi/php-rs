//! Type declarations and ABI layout for C aggregates.
use super::types::{
    ArrayExtent, BitField, Enumeration, Field, Kind, Record, RecordTag, Records, Scalar, Signature,
    Type, scalar_type,
};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

pub(crate) const BIGGEST_ALIGNMENT: usize =
    if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        8
    } else {
        16
    };

#[derive(Clone, Default)]
pub(super) struct Scope {
    names: HashMap<String, Type>,
    constants: HashMap<String, i128>,
    records: Rc<Records>,
    pub symbols: Vec<(String, Type)>,
}

impl Scope {
    pub(super) fn merge(&mut self, other: Self) {
        for (name, ty) in other.names {
            self.names.entry(name).or_insert(ty);
        }
        for (name, value) in other.constants {
            self.constants.entry(name).or_insert(value);
        }
        Rc::make_mut(&mut self.records).extend(Rc::unwrap_or_clone(other.records));
        self.symbols.extend(other.symbols);
    }

    pub(super) fn resolve(&self, ty: Type) -> Type {
        ty.with_records(&self.records)
    }

    pub(super) fn resolve_signature(&self, signature: &Signature) -> Signature {
        Signature {
            result: self.resolve(signature.result.clone()),
            parameters: signature
                .parameters
                .iter()
                .cloned()
                .map(|ty| self.resolve(ty))
                .collect(),
            variadic: signature.variadic,
        }
    }

    pub(super) fn constant(&self, name: &str) -> Option<i64> {
        self.constants.get(name).map(|value| *value as i64)
    }

    fn resolve_enum(&self, ty: Type) -> Type {
        match &*ty.0 {
            Kind::Enum(enumeration) if enumeration.scalar.is_none() => self
                .names
                .get(&ty.name())
                .cloned()
                .unwrap_or_else(|| ty.clone())
                .with_const(ty.1),
            _ => ty,
        }
    }
}

pub(super) fn parse_type(text: &str, scope: Scope) -> Result<Type, String> {
    let mut parser = Parser::new(text, scope)?;
    let base = parser.base()?;
    let (declaration, name) = parser.declarator(base, 0)?;
    if name.is_some() || parser.peek().is_some() {
        return Err(parser.error("Unexpected token"));
    }
    if matches!(&*declaration.0, Kind::Scalar(Scalar::Void)) {
        return Err(parser.error("void type is not allowed"));
    }
    if matches!(&*declaration.0, Kind::Function(_)) {
        return Err(parser.error("function type is not allowed"));
    }
    if matches!(&*declaration.0, Kind::Array(_, ArrayExtent::Incomplete)) {
        return Err(parser.error("\"[]\" is not allowed"));
    }
    parser.require_complete(&declaration)?;
    Ok(parser.scope.resolve(declaration))
}

pub(super) fn parse_declarations(text: &str) -> Result<Scope, String> {
    let mut parser = Parser::new(text, Scope::default())?;
    parser.stored = true;
    while parser.peek().is_some() {
        if parser.eat(";") {
            continue;
        }
        let mut storage = Some(StorageClass::Default);
        let base = parser.base_with_storage(&mut storage)?;
        let storage = storage.expect("declaration accepts storage class specifiers");
        if parser.eat(";") {
            continue;
        }
        loop {
            let (ty, name) = parser.declarator(base.clone(), 0)?;
            let name = name.ok_or_else(|| parser.error("Expected identifier"))?;
            let mut attributes = Attributes::default();
            parser.attributes(&mut attributes)?;
            let ty = parser.apply_attributes(ty, &attributes)?;
            parser.declare(name, ty, storage)?;

            if !parser.eat(",") {
                break;
            }
        }
        parser.expect(";")?;
    }
    Ok(parser.scope)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StorageClass {
    Default,
    Typedef,
    Extern,
    Local,
}

#[derive(Default)]
struct Attributes {
    packed: bool,
    alignment: usize,
    mode: Option<Mode>,
}

#[derive(Clone, Copy)]
enum Mode {
    Integer(Scalar, Scalar),
    Float(Scalar),
}
struct Token<'a> {
    text: &'a str,
    line: usize,
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    position: usize,
    scope: Scope,
    nesting: usize,
    stored: bool,
    allow_vla: bool,
}

enum Modifier {
    Pointer(bool),
    Array(ArrayExtent),
    Function(Vec<Type>, bool),
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, scope: Scope) -> Result<Self, String> {
        let mut tokens = Vec::new();
        let mut input = text;
        let mut line = 1;
        while let Some(ch) = input.chars().next() {
            let length = if let Some(comment) = input.strip_prefix("/*") {
                comment
                    .find("*/")
                    .ok_or_else(|| format!("Unterminated comment at line {line}"))?
                    + 4
            } else if input.starts_with("//") {
                input.find('\n').unwrap_or(input.len())
            } else if ch.is_whitespace() {
                ch.len_utf8()
            } else {
                let length = if input.starts_with("...") {
                    3
                } else if ch == '\'' {
                    let mut escaped = false;
                    let mut close = None;
                    for (index, next) in input.char_indices().skip(1) {
                        if next == '\'' && !escaped {
                            close = Some(index + 1);
                            break;
                        }
                        escaped = next == '\\' && !escaped;
                    }
                    close.ok_or_else(|| format!("Unterminated character literal at line {line}"))?
                } else if ["<<", ">>", "<=", ">=", "==", "!=", "&&", "||"]
                    .iter()
                    .any(|op| input.starts_with(op))
                {
                    2
                } else if word_char(ch) {
                    input.find(|ch| !word_char(ch)).unwrap_or(input.len())
                } else {
                    ch.len_utf8()
                };
                tokens.push(Token {
                    text: &input[..length],
                    line,
                });
                length
            };
            line += input[..length].bytes().filter(|b| *b == b'\n').count();
            input = &input[length..];
        }
        Ok(Self {
            tokens,
            position: 0,
            scope,
            nesting: 0,
            stored: false,
            allow_vla: false,
        })
    }

    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.position).map(|token| token.text)
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.peek() == Some(text) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, text: &str) -> Result<(), String> {
        self.eat(text)
            .then_some(())
            .ok_or_else(|| self.error(&format!("Expected '{text}'")))
    }

    fn identifier(&mut self) -> Option<&'a str> {
        let text = self.peek()?;
        if !text.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_') {
            return None;
        }
        self.position += 1;
        Some(text)
    }

    fn error(&self, message: &str) -> String {
        let line = self
            .tokens
            .get(self.position)
            .or_else(|| self.tokens.last())
            .map_or(1, |token| token.line);
        format!("{message} at line {line}")
    }

    fn qualifiers(&mut self) -> bool {
        let mut is_const = false;
        while let Some(token) = self.peek().filter(|&token| qualifier(token)) {
            is_const |= matches!(token, "const" | "__const" | "__const__");
            self.position += 1;
        }
        is_const
    }

    fn base(&mut self) -> Result<Type, String> {
        self.base_with_storage(&mut None)
    }

    fn declaration_specifiers(
        &mut self,
        attributes: &mut Attributes,
        storage: &mut Option<StorageClass>,
    ) -> Result<bool, String> {
        let mut is_const = false;
        loop {
            let position = self.position;
            self.attributes(attributes)?;
            is_const |= self.qualifiers();
            if let Some(current) = storage.as_mut() {
                match self.peek() {
                    Some("inline" | "__inline" | "__inline__" | "_Noreturn") => {
                        self.position += 1;
                    }
                    Some(
                        "__cdecl" | "__stdcall" | "__fastcall" | "__thiscall" | "__vectorcall"
                        | "__pascal",
                    ) => {
                        self.position += 1;
                    }
                    Some(token @ ("typedef" | "extern" | "static" | "auto" | "register")) => {
                        if *current != StorageClass::Default {
                            return Err(self.error(&format!("unexpected '{token}'")));
                        }
                        *current = match token {
                            "typedef" => StorageClass::Typedef,
                            "extern" => StorageClass::Extern,
                            _ => StorageClass::Local,
                        };
                        self.position += 1;
                    }
                    _ => {}
                }
            }
            if self.position == position {
                return Ok(is_const);
            }
        }
    }

    fn base_with_storage(&mut self, storage: &mut Option<StorageClass>) -> Result<Type, String> {
        let mut attributes = Attributes::default();
        self.eat("__extension__");
        let mut is_const = self.declaration_specifiers(&mut attributes, storage)?;
        let ty = match self.peek() {
            Some("struct" | "union") => self.record()?,
            Some("enum") => self.enumeration()?,
            _ => self.base_scalar_or_alias(&mut attributes, storage, &mut is_const)?,
        };
        is_const |= self.declaration_specifiers(&mut attributes, storage)?;
        self.apply_attributes(ty.with_const(is_const), &attributes)
    }

    fn base_scalar_or_alias(
        &mut self,
        attributes: &mut Attributes,
        storage: &mut Option<StorageClass>,
        is_const: &mut bool,
    ) -> Result<Type, String> {
        let start = self.position;
        let name = self
            .identifier()
            .ok_or_else(|| self.error("Expected C type"))?;
        if let Some(ty) = self.scope.names.get(name) {
            return Ok(self.scope.resolve_enum(ty.clone()));
        }
        let mut words = vec![name];
        if scalar_type(&words).is_none() {
            self.position = start;
            return Err(self.error(&format!("Undefined C type \"{name}\"")));
        }
        while words.len() < 4 {
            *is_const |= self.declaration_specifiers(attributes, storage)?;
            if !matches!(
                self.peek(),
                Some("short" | "long" | "int" | "char" | "double" | "signed" | "unsigned")
            ) {
                break;
            }
            words.push(self.identifier().unwrap());
        }
        if matches!(self.peek(), Some("_Complex" | "__complex" | "__complex__")) {
            return Err(self.error("Unsupported type _Complex"));
        }
        // C permits integer specifiers in any order. Normalize their
        // spelling before resolving the ABI type.
        words.sort_unstable_by_key(|word| match *word {
            "signed" | "unsigned" => 0,
            "short" | "long" => 1,
            _ => 2,
        });
        scalar_type(&words).ok_or_else(|| self.error("Invalid combination of C type specifiers"))
    }

    fn declare(&mut self, name: &str, ty: Type, storage: StorageClass) -> Result<(), String> {
        let redeclaration = || self.error(&format!("Redeclaration of \"{name}\""));
        if let Some(previous) = self.scope.names.get(name) {
            return if storage == StorageClass::Typedef && previous.same_typedef(&ty) {
                Ok(())
            } else {
                Err(redeclaration())
            };
        }
        if self.scope.constants.contains_key(name) {
            return Err(redeclaration());
        }
        if let Some((_, previous)) = self.scope.symbols.iter().find(|(symbol, _)| symbol == name) {
            return if matches!(storage, StorageClass::Default | StorageClass::Extern)
                && match (&*previous.0, &*ty.0) {
                    (Kind::Function(a), Kind::Function(b)) => a == b,
                    (Kind::Function(_), _) | (_, Kind::Function(_)) => false,
                    _ => previous.same_typedef(&ty),
                } {
                Ok(())
            } else {
                Err(redeclaration())
            };
        }
        match storage {
            StorageClass::Typedef => {
                self.scope.names.insert(name.to_owned(), ty);
            }
            StorageClass::Local => {
                if ty.scalar() == Some(Scalar::Void) {
                    return Err(self.error("void type is not allowed"));
                }
                self.require_complete(&ty)?;
            }
            StorageClass::Default | StorageClass::Extern => {
                if ty.scalar() == Some(Scalar::Void) {
                    return Err(self.error("void type is not allowed"));
                }
                if storage == StorageClass::Default {
                    self.require_complete(&ty)?;
                }
                self.scope.symbols.push((name.to_owned(), ty));
            }
        }
        Ok(())
    }

    fn declarator(&mut self, base: Type, depth: usize) -> Result<(Type, Option<&'a str>), String> {
        self.typed_declarator(base, depth, false)
    }

    fn typed_declarator(
        &mut self,
        mut base: Type,
        depth: usize,
        parameter: bool,
    ) -> Result<(Type, Option<&'a str>), String> {
        let (modifiers, name) = self.modifiers(depth)?;
        let direct_array = matches!(modifiers.first(), Some(Modifier::Array(_)));
        for modifier in modifiers.into_iter().rev() {
            base = match modifier {
                Modifier::Pointer(is_const) => {
                    self.validate_vla(&base)?;
                    base.pointer().with_const(is_const)
                }
                Modifier::Function(parameters, variadic) => {
                    match &*base.0 {
                        Kind::Array(..) => {
                            return Err(self.error("Function returning array is not allowed"));
                        }
                        Kind::Function(_) => {
                            return Err(self.error("Function returning function is not allowed"));
                        }
                        _ => {}
                    }
                    Type::new(Kind::Function(Signature {
                        result: base,
                        parameters,
                        variadic,
                    }))
                }

                Modifier::Array(extent) => {
                    match &*base.0 {
                        Kind::Array(_, ArrayExtent::Incomplete) => {
                            return Err(self.error("Only the leftmost array can be undimensioned"));
                        }
                        Kind::Function(_) => {
                            return Err(self.error("Array of functions is not allowed"));
                        }
                        Kind::Scalar(Scalar::Void) => {
                            return Err(self.error("void type is not allowed"));
                        }
                        _ => {}
                    }
                    self.validate_vla(&base)?;
                    self.require_complete(&base)?;
                    self.scope
                        .resolve(base)
                        .array(extent, self.stored)
                        .ok_or_else(|| self.error("Array type is too large"))?
                        .detached()
                }
            };
        }
        self.validate_vla(&base)?;
        if parameter && let Kind::Array(element, _) = &*base.0 {
            base = self
                .scope
                .resolve(base.clone())
                .array_parameter(element, direct_array, self.stored)
                .detached();
        }
        Ok((base, name))
    }

    fn modifiers(&mut self, depth: usize) -> Result<(Vec<Modifier>, Option<&'a str>), String> {
        if depth >= 64 {
            return Err(self.error("C type nesting is too deep"));
        }
        let mut pointers = Vec::new();
        while self.eat("*") {
            pointers.push(Modifier::Pointer(self.qualifiers()));
        }
        while matches!(
            self.peek(),
            Some(
                "__cdecl" | "__stdcall" | "__fastcall" | "__thiscall" | "__vectorcall" | "__pascal"
            )
        ) {
            self.position += 1;
        }
        let grouping = self.peek() == Some("(")
            && !self.tokens.get(self.position + 1).is_some_and(|token| {
                matches!(token.text, ")" | "..." | "struct" | "union" | "enum")
                    || qualifier(token.text)
                    || scalar_type(&[token.text]).is_some()
                    || self.scope.names.contains_key(token.text)
            });
        let (mut modifiers, name) = if grouping && self.eat("(") {
            let declaration = self.modifiers(depth + 1)?;
            self.expect(")")?;
            declaration
        } else {
            let name = if matches!(self.peek(), Some("__attribute__" | "__declspec")) {
                None
            } else {
                self.identifier()
            };
            (Vec::new(), name)
        };
        loop {
            if self.eat("(") {
                let (parameters, variadic) = self.parameter_list(depth + 1)?;
                modifiers.push(Modifier::Function(parameters, variadic));
                continue;
            }
            if !self.eat("[") {
                break;
            }
            let leading_static = self.eat("static");
            self.qualifiers();
            let static_bound = leading_static || self.eat("static");
            if static_bound
                && let Some(invalid) = self
                    .peek()
                    .filter(|&token| token == "static" || qualifier(token))
            {
                return Err(self.error(&format!("unexpected '{invalid}'")));
            }
            if static_bound && self.peek() == Some("]") {
                return Err(self.error("unexpected ']'"));
            }
            if self.eat("]") {
                modifiers.push(Modifier::Array(ArrayExtent::Incomplete));
                continue;
            }
            if self.peek() == Some("*")
                && self
                    .tokens
                    .get(self.position + 1)
                    .is_some_and(|token| token.text == "]")
            {
                if static_bound {
                    self.position += 1;
                    return Err(self.error("unexpected ']'"));
                }
                self.position += 2;
                modifiers.push(Modifier::Array(ArrayExtent::Variable));
                continue;
            }
            let value = self
                .integer_expression(0, 0)
                .map_err(|_| self.error("Unsupported array index type"))?;
            if self.peek() == Some(".") {
                return Err(self.error("Unsupported array index type"));
            }
            if value < 0 {
                return Err(self.error("Negative array index"));
            }
            let length =
                usize::try_from(value).map_err(|_| self.error("Array type is too large"))?;
            modifiers.push(Modifier::Array(ArrayExtent::Fixed(length)));
            self.expect("]")?;
        }
        if modifiers.len() + pointers.len() > 128 {
            return Err(self.error("C type nesting is too deep"));
        }
        modifiers.extend(pointers.into_iter().rev());
        Ok((modifiers, name))
    }

    fn parameter_list(&mut self, depth: usize) -> Result<(Vec<Type>, bool), String> {
        let mut parameters = Vec::new();
        if self.eat(")") {
            return Ok((parameters, false));
        }
        loop {
            if self.eat("...") {
                self.expect(")")?;
                return Ok((parameters, true));
            }
            let old_allow_vla = std::mem::replace(&mut self.allow_vla, true);
            let base = self.base()?;
            let (ty, name) = self.typed_declarator(base, depth, true)?;
            self.allow_vla = old_allow_vla;
            let ty = match &*ty.0 {
                Kind::Scalar(Scalar::Void)
                    if parameters.is_empty() && name.is_none() && self.eat(")") =>
                {
                    return Ok((parameters, false));
                }
                Kind::Scalar(Scalar::Void) => return Err(self.error("void type is not allowed")),
                Kind::Function(_) => ty.pointer(),
                _ => ty,
            };
            parameters.push(ty);
            if self.eat(")") {
                return Ok((parameters, false));
            }
            self.expect(",")?;
        }
    }

    fn number(&mut self) -> Result<usize, String> {
        let token = self.peek().ok_or_else(|| self.error("Expected integer"))?;
        let value = if let Some(digits) = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
        {
            usize::from_str_radix(digits, 16)
        } else {
            token.parse()
        };
        let value = value.map_err(|_| self.error("Expected integer"))?;
        self.position += 1;
        Ok(value)
    }

    fn attributes(&mut self, attrs: &mut Attributes) -> Result<(), String> {
        loop {
            if self.eat("_Alignas") {
                self.nesting += 1;
                if self.nesting > 64 {
                    return Err(self.error("C type nesting is too deep"));
                }
                self.expect("(")?;
                let alignment = if self
                    .peek()
                    .is_some_and(|token| token.starts_with(|ch: char| ch.is_ascii_digit()))
                {
                    self.number()?
                } else {
                    let ty = self.base()?;
                    let ty = self.declarator(ty, 0)?.0;
                    self.scope.resolve(ty).alignment()
                };
                self.expect(")")?;
                if alignment != 0 && !alignment.is_power_of_two() {
                    return Err(self.error("Alignment must be a positive power of two"));
                }
                attrs.alignment = attrs.alignment.max(alignment);
                self.nesting -= 1;
                continue;
            }
            let gnu = self.eat("__attribute__");
            if !gnu && !self.eat("__declspec") {
                return Ok(());
            }
            self.expect("(")?;
            if gnu {
                self.expect("(")?;
            }
            loop {
                let name = self
                    .identifier()
                    .ok_or_else(|| self.error("Expected attribute name"))?;
                match name.trim_matches('_') {
                    "packed" => attrs.packed = true,
                    "aligned" | "align" => {
                        let alignment = if self.eat("(") {
                            let n = self.number()?;
                            self.expect(")")?;
                            n
                        } else {
                            BIGGEST_ALIGNMENT
                        };
                        if !alignment.is_power_of_two() {
                            return Err(self.error("Alignment must be a positive power of two"));
                        }
                        attrs.alignment = attrs.alignment.max(alignment);
                    }
                    "mode" => {
                        self.expect("(")?;
                        let name = self
                            .identifier()
                            .ok_or_else(|| self.error("Expected mode name"))?;
                        attrs.mode = Some(match name.trim_matches('_') {
                            "QI" => Mode::Integer(Scalar::I8, Scalar::U8),
                            "HI" => Mode::Integer(Scalar::I16, Scalar::U16),
                            "SI" => Mode::Integer(Scalar::I32, Scalar::U32),
                            "DI" => Mode::Integer(Scalar::I64, Scalar::U64),
                            "SF" => Mode::Float(Scalar::Float),
                            "DF" => Mode::Float(Scalar::Double),
                            _ => return Err(self.error(&format!("Unsupported C mode '{name}'"))),
                        });
                        self.expect(")")?;
                    }
                    _ => return Err(self.error(&format!("Unsupported C attribute '{name}'"))),
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(")")?;
            if gnu {
                self.expect(")")?;
            }
        }
    }

    fn apply_attributes(&self, ty: Type, attrs: &Attributes) -> Result<Type, String> {
        let Some(mode) = attrs.mode else {
            return Ok(ty.with_alignment(attrs.alignment));
        };
        let scalar = match (mode, ty.scalar()) {
            (
                Mode::Integer(signed, _),
                Some(Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64),
            ) => signed,
            (
                Mode::Integer(_, unsigned),
                Some(Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64),
            ) => unsigned,
            (Mode::Float(scalar), Some(Scalar::Float | Scalar::Double)) => scalar,
            _ => return Err(self.error("Invalid C type for mode attribute")),
        };
        Ok(Type::new(Kind::Scalar(scalar))
            .with_const(ty.1)
            .with_alignment(attrs.alignment))
    }

    fn require_complete(&self, ty: &Type) -> Result<(), String> {
        match &*ty.0 {
            Kind::Array(element, _) => self.require_complete(element),
            Kind::Record(tag) if !self.scope.records.contains_key(tag) => {
                Err(self.error(&tag.incomplete_error()))
            }
            Kind::Enum(Enumeration {
                scalar: None, tag, ..
            }) => Err(self.error(&format!(
                "Incomplete enum \"{}\"",
                tag.as_deref().unwrap_or("<anonymous>")
            ))),
            _ => Ok(()),
        }
    }

    fn validate_vla(&self, ty: &Type) -> Result<(), String> {
        if !self.allow_vla && matches!(&*ty.0, Kind::Array(_, ArrayExtent::Variable)) {
            return Err(self.error("\"[*]\" is not allowed in other than function prototype scope"));
        }
        Ok(())
    }

    fn enumeration(&mut self) -> Result<Type, String> {
        self.expect("enum")?;
        let mut attrs = Attributes::default();
        self.attributes(&mut attrs)?;
        let tag = if matches!(self.peek(), Some("__attribute__" | "__declspec")) {
            None
        } else {
            self.identifier().map(str::to_owned)
        };
        self.attributes(&mut attrs)?;
        let key = tag.as_ref().map(|name| format!("enum {name}"));
        if !self.eat("{") {
            let key = key.ok_or_else(|| self.error("Expected enum tag"))?;
            if let Some(ty) = self.scope.names.get(&key) {
                return Ok(ty.clone());
            }
            let ty = Type::new(Kind::Enum(Enumeration {
                tag,
                scalar: None,
                packed: attrs.packed,
                stored: self.stored,
            }));
            self.scope.names.insert(key, ty.clone());
            return Ok(ty);
        }
        let packed = match key.as_ref().and_then(|key| self.scope.names.get(key)) {
            Some(ty) => match &*ty.0 {
                Kind::Enum(existing) if existing.scalar.is_none() => existing.packed,
                _ => return Err(self.error(&format!("Redefinition of \"{}\"", ty.name()))),
            },
            None => attrs.packed,
        };
        let mut min = 0;
        let mut max = 0;
        let mut last = -1;
        loop {
            let name = self
                .identifier()
                .ok_or_else(|| self.error("<ID> expected, got '}'"))?;
            let value = if self.eat("=") {
                let value = self.integer_expression(0, 0).map_err(|_| {
                    self.error(&format!("Enumerator value \"{name}\" must be an integer"))
                })?;
                if self.peek() == Some(".") {
                    return Err(
                        self.error(&format!("Enumerator value \"{name}\" must be an integer"))
                    );
                }
                value
            } else {
                last + 1
            };
            min = min.min(value);
            max = max.max(value);
            if min < i64::MIN as i128
                || max > u64::MAX as i128
                || (min < 0 && max > i64::MAX as i128)
            {
                return Err(self.error(&format!("Overflow in enumeration values \"{name}\"")));
            }
            if self
                .scope
                .constants
                .insert(name.to_owned(), value)
                .is_some()
                || self.scope.names.contains_key(name)
            {
                return Err(self.error(&format!("Redeclaration of \"{name}\"")));
            }
            last = value;
            if self.eat("}") {
                break;
            }
            self.expect(",")?;
            if self.eat("}") {
                break;
            }
        }
        let scalar = enum_scalar(min, max, packed);
        let ty = Type::new(Kind::Enum(Enumeration {
            tag,
            scalar: Some(scalar),
            packed,
            stored: self.stored,
        }));
        if let Some(key) = key {
            self.scope.names.insert(key, ty.clone());
        }
        Ok(ty)
    }

    fn integer_expression(&mut self, priority: u8, depth: usize) -> Result<i128, String> {
        if depth >= 128 {
            return Err(self.error("Integer expression nesting is too deep"));
        }
        let operation = self.peek().ok_or_else(|| self.error("Expected integer"))?;
        let mut value = if self.eat("(") {
            let value = self.integer_expression(0, depth + 1)?;
            self.expect(")")?;
            value
        } else if matches!(operation, "+" | "-" | "~" | "!") {
            self.position += 1;
            let value = self.integer_expression(11, depth + 1)?;
            match operation {
                "+" => value,
                "-" => value
                    .checked_neg()
                    .ok_or_else(|| self.error("Integer overflow"))?,
                "~" => !value,
                _ => i128::from(value == 0),
            }
        } else {
            let value = self
                .scope
                .constants
                .get(operation)
                .copied()
                .or_else(|| integer_literal(operation))
                .ok_or_else(|| self.error("Expected integer"))?;
            self.position += 1;
            value
        };
        while let Some(operator) = self.peek() {
            let level = match operator {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | "<=" | ">" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if level < priority {
                break;
            }
            self.position += 1;
            let right = self.integer_expression(level + 1, depth + 1)?;
            value = integer_operation(operator, value, right)
                .ok_or_else(|| self.error("Invalid integer operation"))?;
        }
        Ok(value)
    }

    fn record(&mut self) -> Result<Type, String> {
        let keyword = self.peek().unwrap();
        self.position += 1;
        let mut attrs = Attributes::default();
        self.attributes(&mut attrs)?;
        let name = if matches!(self.peek(), Some("__attribute__" | "__declspec")) {
            None
        } else {
            self.identifier()
        };
        self.attributes(&mut attrs)?;
        let key = name.map(|name| format!("{keyword} {name}"));
        if let Some(name) = name
            && ["struct", "union", "enum"].iter().any(|&kind| {
                kind != keyword && self.scope.names.contains_key(&format!("{kind} {name}"))
            })
        {
            return Err(self.error(&format!("\"{name}\" defined as wrong kind of tag")));
        }
        let tag = key
            .as_ref()
            .and_then(|key| self.scope.names.get(key))
            .map(|ty| {
                let Kind::Record(tag) = &*ty.0 else {
                    unreachable!("record tag binding")
                };
                tag.clone()
            })
            .unwrap_or_else(|| {
                RecordTag::new(
                    keyword,
                    name.unwrap_or("<anonymous>"),
                    attrs.alignment,
                    attrs.packed,
                    self.stored,
                )
            });
        let ty = Type::new(Kind::Record(tag.clone()));
        if !self.eat("{") {
            let key = key.ok_or_else(|| self.error("Expected record tag"))?;
            self.scope.names.entry(key).or_insert_with(|| ty.clone());
            return Ok(ty);
        }
        if self.scope.records.contains_key(&tag) {
            return Err(self.error(&format!("Redefinition of \"{}\"", tag.name())));
        }
        if let Some(key) = key {
            self.scope.names.entry(key).or_insert_with(|| ty.clone());
        }
        self.nesting += 1;
        if self.nesting > 64 {
            return Err(self.error("C type nesting is too deep"));
        }
        let mut declarations = Vec::new();
        let mut field_names = HashSet::new();
        let union = keyword == "union";
        let mut previous_flexible = false;
        while !self.eat("}") {
            let base = self.base()?;
            loop {
                let (field_ty, member) = self.declarator(base.clone(), 0)?;
                if matches!(&*field_ty.0, Kind::Record(field_tag) if field_tag == &tag) {
                    return Err(self.error("Struct/union can't contain an instance of itself"));
                }
                self.require_complete(&field_ty)?;
                let mut field_attrs = Attributes::default();
                self.attributes(&mut field_attrs)?;
                let field_ty = self.apply_attributes(
                    field_ty,
                    &Attributes {
                        alignment: 0,
                        ..field_attrs
                    },
                )?;
                let width = if self.eat(":") {
                    Some(self.bit_width(&field_ty, member)?)
                } else {
                    None
                };
                match &*field_ty.0 {
                    Kind::Scalar(Scalar::Void) => {
                        return Err(self.error("void type is not allowed"));
                    }
                    Kind::Function(_) => return Err(self.error("function type is not allowed")),
                    Kind::Record(_) => {}
                    _ if member.is_none() && width.is_none() => {
                        return Err(self.error("Invalid field declaration"));
                    }
                    _ => {}
                }
                let flexible = matches!(&*field_ty.0, Kind::Array(_, ArrayExtent::Incomplete));
                if flexible && union {
                    return Err(self.error("Flexible array member in union"));
                }
                if previous_flexible && (!union || member.is_some() || width.is_some()) {
                    return Err(self.error("Flexible array member not at end of struct"));
                }
                if width != Some(0) {
                    let anonymous = (member.is_none() && width.is_none())
                        .then(|| self.scope.resolve(field_ty.clone()));
                    let nested = anonymous
                        .as_ref()
                        .and_then(Type::record)
                        .map_or(&[][..], |record| record.fields.as_slice());
                    let names = member.into_iter().chain(
                        nested
                            .iter()
                            .map(|field| field.name.as_str())
                            .filter(|name| !name.is_empty()),
                    );
                    for name in names {
                        if !field_names.insert(name.to_owned()) {
                            return Err(self.error(&format!("Duplicate field name \"{name}\"")));
                        }
                    }
                    previous_flexible = flexible
                        || nested.last().is_some_and(|field| {
                            matches!(&*field.ty.0, Kind::Array(_, ArrayExtent::Incomplete))
                        });
                    declarations.push((member, field_ty, field_attrs, width));
                }
                if !self.eat(",") {
                    break;
                }
            }
            if !self.eat(";") {
                self.expect("}")?;
                break;
            }
        }
        self.nesting -= 1;
        self.attributes(&mut attrs)?;
        let packed = tag.packed();
        let mut alignment = attrs.alignment.max(tag.alignment());
        let mut size = 0;
        let mut fields: Vec<Field> = Vec::new();
        for (member, field_ty, field_attrs, width) in declarations {
            if let Some(width) = width {
                let (offset, start) = if union {
                    (0, 0)
                } else {
                    fields
                        .last()
                        .and_then(|field| {
                            field
                                .bits
                                .map(|bits| (field.offset, bits.start + usize::from(bits.width)))
                        })
                        .unwrap_or((size, 0))
                };
                let unit = if packed { 1 } else { 4 };
                alignment = alignment.max(unit);
                let end_bit = start
                    .checked_add(usize::from(width))
                    .ok_or_else(|| self.error("C type is too large"))?;
                let end = offset
                    .checked_add(end_bit.div_ceil(unit * 8) * unit)
                    .ok_or_else(|| self.error("C type is too large"))?;
                size = if union { size.max(end) } else { end };
                fields.push(Field {
                    name: member.unwrap_or("").to_owned(),
                    ty: field_ty,
                    offset,
                    bits: Some(BitField { start, width }),
                });
                continue;
            }
            let field_ty = self.scope.resolve(field_ty);
            let align = if packed || field_attrs.packed {
                1
            } else {
                field_ty.alignment().max(field_attrs.alignment)
            };
            alignment = alignment.max(align);
            let offset = if union {
                0
            } else {
                align_up(size, align).ok_or_else(|| self.error("C type is too large"))?
            };
            let end = offset
                .checked_add(field_ty.size())
                .ok_or_else(|| self.error("C type is too large"))?;
            size = size.max(end);
            if let Some(member) = member {
                fields.push(Field {
                    name: member.to_owned(),
                    ty: field_ty.detached(),
                    offset,
                    bits: None,
                });
            } else if let Some(record) = field_ty.record() {
                fields.extend(record.fields.iter().map(|field| Field {
                    offset: offset + field.offset,
                    ..field.clone()
                }));
            }
        }
        let size = if packed {
            size
        } else {
            align_up(size, alignment).ok_or_else(|| self.error("C type is too large"))?
        };
        Rc::make_mut(&mut self.scope.records).insert(
            tag,
            Record {
                fields,
                size,
                alignment,
                union,
                packed,
                stored: self.stored,
            },
        );
        Ok(ty)
    }

    fn bit_width(&mut self, ty: &Type, member: Option<&str>) -> Result<u8, String> {
        let name = member.unwrap_or("<anonymous>");
        let not_integer = |parser: &Self| {
            parser.error(&format!(
                "Bit field \"{name}\" width not an integer constant"
            ))
        };
        let width = self
            .integer_expression(0, 0)
            .map_err(|_| not_integer(self))?;
        if self.peek() == Some(".") {
            return Err(not_integer(self));
        }
        if !matches!(
            &*ty.0,
            Kind::Scalar(
                Scalar::Bool
                    | Scalar::I8
                    | Scalar::U8
                    | Scalar::I16
                    | Scalar::U16
                    | Scalar::I32
                    | Scalar::U32
                    | Scalar::I64
                    | Scalar::U64
            ) | Kind::Enum(_)
        ) {
            return Err(self.error(&format!("Wrong type of bit field \"{name}\"")));
        }
        if width < 0 {
            return Err(self.error(&format!("Negative width in bit-field \"{name}\"")));
        }
        if width == 0 && member.is_some() {
            return Err(self.error(&format!("Zero width in bit-field \"{name}\"")));
        }
        if width > (ty.size() * 8) as i128 {
            return Err(self.error(&format!("Width of \"{name}\" exceeds its type")));
        }
        Ok(width as u8)
    }
}

fn align_up(value: usize, alignment: usize) -> Option<usize> {
    Some(value.checked_add(alignment - 1)? & !(alignment - 1))
}

fn qualifier(token: &str) -> bool {
    matches!(
        token,
        "const"
            | "__const"
            | "__const__"
            | "volatile"
            | "__volatile__"
            | "restrict"
            | "__restrict__"
            | "_Atomic"
    )
}

fn word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn enum_scalar(min: i128, max: i128, packed: bool) -> Scalar {
    if min < 0 {
        if packed && i8::try_from(min).is_ok() && i8::try_from(max).is_ok() {
            Scalar::I8
        } else if packed && i16::try_from(min).is_ok() && i16::try_from(max).is_ok() {
            Scalar::I16
        } else if i32::try_from(min).is_ok() && i32::try_from(max).is_ok() {
            Scalar::I32
        } else {
            Scalar::I64
        }
    } else if packed && u8::try_from(max).is_ok() {
        Scalar::U8
    } else if packed && u16::try_from(max).is_ok() {
        Scalar::U16
    } else if u32::try_from(max).is_ok() {
        Scalar::U32
    } else {
        Scalar::U64
    }
}

fn integer_literal(text: &str) -> Option<i128> {
    if let Some(character) = text
        .strip_prefix('\'')
        .and_then(|text| text.strip_suffix('\''))
    {
        return Some(match character.as_bytes() {
            [byte] => *byte as i128,
            b"\\n" => 10,
            b"\\r" => 13,
            b"\\t" => 9,
            b"\\0" => 0,
            [b'\\', byte @ (b'\'' | b'"' | b'\\' | b'?')] => *byte as i128,
            _ => return None,
        });
    }
    let digits_end = text.trim_end_matches(['u', 'U', 'l', 'L']).len();
    let (text, suffix) = text.split_at(digits_end);
    let (digits, radix) =
        if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (hex, 16)
        } else if let Some(binary) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
            (binary, 2)
        } else if text.starts_with('0') {
            (text, 8)
        } else {
            (text, 10)
        };
    let max = if suffix.contains(['u', 'U']) {
        u64::MAX as i128
    } else {
        i64::MAX as i128
    };
    i128::from_str_radix(digits, radix)
        .ok()
        .map(|value| value.min(max))
}

fn integer_operation(operator: &str, left: i128, right: i128) -> Option<i128> {
    Some(match operator {
        "+" => left.checked_add(right)?,
        "-" => left.checked_sub(right)?,
        "*" => left.checked_mul(right)?,
        "/" => left.checked_div(right)?,
        "%" => left.checked_rem(right)?,
        "<<" => left.checked_shl(u32::try_from(right).ok()?)?,
        ">>" => left.checked_shr(u32::try_from(right).ok()?)?,
        "&" => left & right,
        "|" => left | right,
        "^" => left ^ right,
        "==" => i128::from(left == right),
        "!=" => i128::from(left != right),
        "<" => i128::from(left < right),
        "<=" => i128::from(left <= right),
        ">" => i128::from(left > right),
        ">=" => i128::from(left >= right),
        "&&" => i128::from(left != 0 && right != 0),
        "||" => i128::from(left != 0 || right != 0),
        _ => return None,
    })
}
