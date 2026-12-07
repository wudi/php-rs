//! Indexable constant expressions, resolved against the current workspace.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use super::index::disk_cache::shared_arc;
use super::index::{DeclLocation, FileIndex, WorkspaceIndex};
use super::types::{
    ArrayShapeField, CallbackResult, ConstantLiteral, ConstantReference, TypeRef,
    class_constant_location,
};
use super::{DeclKind, methods};
use crate::php_version::Minor;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Value {
    Known(TypeRef),
    Reference(ConstantReference),
    Array(Box<[Entry]>),
    Offset(Box<[Self; 2]>),
    IntegerSign(Box<Self>, bool),
    Binary(Operation, Box<[Self; 2]>),
    Callable(#[serde(with = "shared_arc")] Arc<IndexedCallable>),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct IndexedCallable {
    pub(super) source: Arc<PathBuf>,
    #[serde(with = "shared_arc")]
    pub(super) expression: Arc<CallbackResult>,
    pub(super) trait_receiver: Option<TraitReceiver>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum TraitReceiver {
    SelfType,
    Parent,
    Named,
}

pub(super) enum ResolvedValue {
    Known(TypeRef),
    Array(Vec<(String, Self)>),
    Callable(Arc<IndexedCallable>),
}

impl ResolvedValue {
    fn into_type(self) -> TypeRef {
        match self {
            Self::Known(ty) => ty,
            Self::Array(fields) => TypeRef::ArrayShape(
                fields
                    .into_iter()
                    .map(|(key, value)| ArrayShapeField::required(key, value.into_type()))
                    .collect(),
                false,
            ),
            Self::Callable(_) => TypeRef::Class("Closure".into()),
        }
    }

    fn literal(self) -> Option<ConstantLiteral> {
        match self {
            Self::Known(ty) => literal(ty),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Entry {
    Element { key: Option<Value>, value: Value },
    Spread(Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Operation {
    Add,
    Subtract,
    Multiply,
    Modulo,
    Concatenate,
}

pub(super) enum Binding<'a> {
    Declaration(DeclLocation),
    Literal(ConstantLiteral, &'a FileIndex),
}

pub(super) fn resolve(index: &WorkspaceIndex, reference: &ConstantReference) -> Option<TypeRef> {
    resolver(index)
        .reference(reference, 0)
        .map(ResolvedValue::into_type)
}

pub(super) fn resolve_expression(
    index: &WorkspaceIndex,
    expression: &Value,
) -> Option<ResolvedValue> {
    resolver(index).value(expression, 0, None)
}

pub(super) fn resolve_current_expression(
    index: &WorkspaceIndex,
    expression: &Value,
) -> Option<ResolvedValue> {
    let mut resolver = resolver(index);
    resolver.verify_disk = true;
    resolver.value(expression, 0, None)
}

fn resolver(index: &WorkspaceIndex) -> Resolver<'_> {
    Resolver {
        index,
        pending: Vec::new(),
        budget: 1024,
        verify_disk: false,
    }
}

pub(super) fn literal(ty: TypeRef) -> Option<ConstantLiteral> {
    Some(match ty {
        TypeRef::IntegerArgument(value) => ConstantLiteral::Integer(value),
        TypeRef::StringLiteral(value) => ConstantLiteral::String(value),
        TypeRef::ClassString(value) => ConstantLiteral::String(value.into()),
        TypeRef::Scalar("true") => ConstantLiteral::True,
        TypeRef::Scalar("false") => ConstantLiteral::False,
        TypeRef::Scalar("null") => ConstantLiteral::Null,
        _ => return None,
    })
}

struct Resolver<'a> {
    index: &'a WorkspaceIndex,
    pending: Vec<DeclLocation>,
    budget: usize,
    verify_disk: bool,
}

impl Resolver<'_> {
    fn reference(&mut self, reference: &ConstantReference, depth: u8) -> Option<ResolvedValue> {
        let (location, class) = match reference {
            ConstantReference::Class { class, name, scope } => (
                class_constant_location(self.index, class, name, scope.as_deref())?,
                Some(class.as_str()),
            ),
            ConstantReference::Global(candidates) => {
                match self.index.global_constant(candidates)? {
                    Binding::Declaration(location) => (location, None),
                    Binding::Literal(value, file) => {
                        return self
                            .file_is_current(file)
                            .then(|| ResolvedValue::Known(value.into_type()));
                    }
                }
            }
        };
        let file = self.index.file_for(&location)?;
        if !self.file_is_current(file) {
            return None;
        }
        if let Some(value) = self.index.constant_literal(&location) {
            return Some(ResolvedValue::Known(value.into_type()));
        }
        if self.pending.contains(&location) {
            return None;
        }
        let position = file
            .constant_values
            .binary_search_by_key(&location.index, |(ordinal, _)| *ordinal)
            .ok()?;
        self.pending.push(location);
        let result = self.value(&file.constant_values[position].1, depth, class);
        self.pending.pop();
        result
    }

    fn file_is_current(&self, file: &FileIndex) -> bool {
        !self.verify_disk || file.is_current()
    }

    fn value(&mut self, value: &Value, depth: u8, class: Option<&str>) -> Option<ResolvedValue> {
        if depth >= 32 {
            return None;
        }
        let depth = depth + 1;
        self.budget = self.budget.checked_sub(1)?;
        match value {
            Value::Known(ty) => Some(ResolvedValue::Known(ty.clone())),
            Value::Reference(reference) => self.reference(reference, depth),
            Value::Array(entries) => self.array(entries, depth, class),
            Value::Offset(pair) => {
                let [base, key] = pair.as_ref();
                let ResolvedValue::Array(fields) = self.value(base, depth, class)? else {
                    return None;
                };
                let key = self.value(key, depth, class)?.literal()?;
                fields
                    .into_iter()
                    .find_map(|(name, value)| (name == key.map_key()).then_some(value))
            }
            Value::IntegerSign(value, minus) => {
                let ResolvedValue::Known(TypeRef::IntegerArgument(value)) =
                    self.value(value, depth, class)?
                else {
                    return None;
                };
                let value = if *minus { value.checked_neg()? } else { value };
                Some(ResolvedValue::Known(TypeRef::IntegerArgument(value)))
            }
            Value::Binary(operation, pair) => {
                let [left, right] = pair.as_ref();
                let left = self.value(left, depth, class)?;
                let right = self.value(right, depth, class)?;
                self.binary(*operation, left, right)
            }
            Value::Callable(callable) => {
                self.callable(callable, class).map(ResolvedValue::Callable)
            }
        }
    }

    fn array(
        &mut self,
        entries: &[Entry],
        depth: u8,
        class: Option<&str>,
    ) -> Option<ResolvedValue> {
        let mut fields = Vec::with_capacity(entries.len());
        let target = self.index.builtins.version().minor();
        let mut keys = LiteralArrayKeys::new(target);
        for entry in entries {
            match entry {
                Entry::Element { key, value } => {
                    let key = match key {
                        Some(key) => Some(
                            self.value(key, depth, class)?
                                .literal()?
                                .map_key()
                                .into_owned(),
                        ),
                        None => None,
                    };
                    let key = keys.element(key)?;
                    let value = self.value(value, depth, class)?;
                    insert(&mut fields, key, value);
                }
                Entry::Spread(value) => {
                    if target < (7, 4) {
                        return None;
                    }
                    let ResolvedValue::Array(items) = self.value(value, depth, class)? else {
                        return None;
                    };
                    self.budget = self.budget.checked_sub(items.len())?;
                    for (key, value) in items {
                        insert(&mut fields, keys.spread(key)?, value);
                    }
                }
            }
        }
        Some(ResolvedValue::Array(fields))
    }

    fn binary(
        &mut self,
        operation: Operation,
        left: ResolvedValue,
        right: ResolvedValue,
    ) -> Option<ResolvedValue> {
        match (operation, left, right) {
            (Operation::Add, ResolvedValue::Array(mut left), ResolvedValue::Array(right)) => {
                self.budget = self.budget.checked_sub(right.len())?;
                for field in right {
                    if !left.iter().any(|existing| existing.0 == field.0) {
                        left.push(field);
                    }
                }
                Some(ResolvedValue::Array(left))
            }
            (Operation::Concatenate, left, right) => {
                let mut result = literal_text(left.literal()?);
                result.push_str(&literal_text(right.literal()?));
                // Bound assembled strings just as we bound array expansion.
                (result.len() <= 4096)
                    .then(|| ResolvedValue::Known(TypeRef::StringLiteral(result.into())))
            }
            (
                op,
                ResolvedValue::Known(TypeRef::IntegerArgument(left)),
                ResolvedValue::Known(TypeRef::IntegerArgument(right)),
            ) => {
                let value = match op {
                    Operation::Add => left.checked_add(right),
                    Operation::Subtract => left.checked_sub(right),
                    Operation::Multiply => left.checked_mul(right),
                    Operation::Modulo => left.checked_rem(right),
                    Operation::Concatenate => unreachable!(),
                }?;
                Some(ResolvedValue::Known(TypeRef::IntegerArgument(value)))
            }
            _ => None,
        }
    }

    fn callable(
        &mut self,
        callable: &Arc<IndexedCallable>,
        class: Option<&str>,
    ) -> Option<Arc<IndexedCallable>> {
        let CallbackResult::MethodCallable {
            receiver,
            name,
            method_scope,
            ..
        } = callable.expression.as_ref()
        else {
            return Some(Arc::clone(callable));
        };
        let mut host = None;
        let receiver = if let Some(trait_receiver) = callable.trait_receiver {
            let owner = self.trait_host(class?, method_scope.as_deref()?)?;
            let resolved = match trait_receiver {
                TraitReceiver::SelfType => owner.clone(),
                TraitReceiver::Parent => self.index.class_parent(&owner)?,
                TraitReceiver::Named => super::types::class_of(receiver)?,
            };
            host = Some(owner);
            resolved
        } else {
            super::types::class_of(receiver)?
        };
        let scope = host.as_deref().or(method_scope.as_deref());
        if !methods::static_callable(self.index, &receiver, name, scope) {
            return None;
        }
        if let Some(host) = host {
            Some(Arc::new(IndexedCallable {
                source: Arc::clone(&callable.source),
                trait_receiver: None,
                expression: Arc::new(CallbackResult::MethodCallable {
                    receiver: TypeRef::Class(receiver),
                    name: name.clone(),
                    method_scope: Some(host.into()),
                    method_static: true,
                    first_class: true,
                    late_static: false,
                }),
            }))
        } else {
            Some(Arc::clone(callable))
        }
    }

    fn trait_host(&mut self, class: &str, trait_name: &str) -> Option<String> {
        let mut current = self.index.canonical_class(class).to_owned();
        let mut visited = HashSet::new();
        loop {
            self.budget = self.budget.checked_sub(1)?;
            let mut traits = self.index.traits(&current);
            while let Some(used) = traits.pop() {
                self.budget = self.budget.checked_sub(1)?;
                if !visited.insert(used.clone()) {
                    continue;
                }
                if used.eq_ignore_ascii_case(trait_name) {
                    // Nested traits also have use edges. The first class in
                    // the inheritance chain composing this trait binds self.
                    if self
                        .index
                        .class_entries(&current)
                        .any(|(file, ordinal)| file.decls[ordinal].kind == DeclKind::Trait)
                    {
                        return None;
                    }
                    return Some(current);
                }
                traits.extend(self.index.traits(&used));
            }
            let parent = self.index.class_parent(&current)?;
            current = parent;
        }
    }
}

fn literal_text(value: ConstantLiteral) -> String {
    match value {
        ConstantLiteral::False | ConstantLiteral::Null => String::new(),
        value => value.map_key().into_owned(),
    }
}

pub(super) fn integer_key(key: &str) -> Option<i64> {
    let index: i64 = key.parse().ok()?;
    (index.to_string() == key).then_some(index)
}

pub(super) fn unpack_argument_name(key: String, target: Minor) -> Option<Option<String>> {
    if integer_key(&key).is_some() {
        Some(None)
    } else {
        (target >= (8, 0)).then_some(Some(key))
    }
}

/// Tracks the keys assigned while PHP constructs an array literal.
pub(super) struct LiteralArrayKeys {
    target: Minor,
    largest: Option<i64>,
}

impl LiteralArrayKeys {
    pub(super) fn new(target: Minor) -> Self {
        Self {
            target,
            largest: (target < (8, 0)).then_some(-1),
        }
    }

    pub(super) fn element(&mut self, key: Option<String>) -> Option<String> {
        let key = match key {
            Some(key) => key,
            None => self
                .largest
                .map_or(Some(0), |key| key.checked_add(1))?
                .to_string(),
        };
        if let Some(index) = integer_key(&key) {
            self.largest = Some(self.largest.map_or(index, |previous| previous.max(index)));
        }
        Some(key)
    }

    pub(super) fn spread(&mut self, key: String) -> Option<String> {
        if integer_key(&key).is_some() {
            self.element(None)
        } else {
            (self.target >= (8, 1)).then_some(key)
        }
    }
}

fn insert(fields: &mut Vec<(String, ResolvedValue)>, key: String, value: ResolvedValue) {
    if let Some((_, current)) = fields.iter_mut().find(|field| field.0 == key) {
        *current = value;
    } else {
        fields.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, server::Server};
    use lsp_server::Connection;
    use serde_json::json;

    #[test]
    fn matches_versioned_literal_array_keys_and_merge_order() {
        let source = r#"<?php
const KEYS = [-5 => 'negative', 'auto', '01' => 'string', '8' => 'integer'];
const NUMERIC = [7 => 'first'];
const MIXED = ['flag' => 'old', ...NUMERIC, ...['flag' => 'new'], false => 'overwrite', 'next'];
"#;
        let constant = |index: &WorkspaceIndex, name: &str| {
            resolve(index, &ConstantReference::Global(vec![name.to_owned()]))
        };
        let entries = |value| {
            let TypeRef::ArrayShape(fields, false) = value else {
                panic!("expected a closed shape, got {value:?}");
            };
            fields
                .into_iter()
                .map(|field| (field.key, literal_text(literal(field.ty).unwrap())))
                .collect::<Vec<_>>()
        };
        for (version, key, spread) in [
            ("7.4", "0", false),
            ("8.0", "-4", false),
            ("8.1", "-4", true),
            ("8.5", "-4", true),
        ] {
            let (connection, _client) = Connection::memory();
            let config = Config::from_value(&json!({"phpVersion": version}));
            let mut server = Server::new(connection, config);
            server.open_document("/array-keys.php".into(), 1, source.to_owned());
            let actual = entries(constant(&server.index, "KEYS").unwrap());
            assert_eq!(
                actual,
                [
                    ("-5", "negative"),
                    (key, "auto"),
                    ("01", "string"),
                    ("8", "integer")
                ]
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
            );
            let actual = constant(&server.index, "MIXED");
            if spread {
                assert_eq!(
                    entries(actual.unwrap()),
                    [("flag", "new"), ("0", "overwrite"), ("1", "next")]
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                );
                let reference =
                    TypeRef::Constant(std::sync::Arc::new(ConstantReference::Global(vec![
                        "MIXED".to_owned(),
                    ])));
                let types = super::super::types::resolve_value(
                    &server.index,
                    &TypeRef::ValueOf(Box::new(reference)),
                );
                assert_eq!(
                    types
                        .alternatives()
                        .iter()
                        .cloned()
                        .map(|ty| literal_text(literal(ty).unwrap()))
                        .collect::<Vec<_>>(),
                    ["new", "overwrite", "next"],
                );
            } else {
                assert!(actual.is_none(), "{version}: {actual:?}");
            }
        }
    }
}
