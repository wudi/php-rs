//! Namespace and `use` aware name resolution, following Zend's rules.
//!
//! References are stored as written (plus the namespace context they appear
//! in) and resolved against the index at query time, so indexing order does
//! not matter.

use std::collections::HashMap;

use php_ast::{Name, NameKind, UseKind};
use smallvec::SmallVec;

use super::{CallArg, CallSite, CallTarget, FileAnalysis, Scope, VarOccurrence};

/// One namespace block's imports. Index 0 of a file's context table is the
/// global namespace.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct NsContext {
    pub namespace: String,
    pub(crate) declaration: Option<php_ast::Span>,
    /// lowercase alias -> fully qualified name
    classes: HashMap<String, String>,
    functions: HashMap<String, String>,
    /// exact-case alias -> fully qualified name
    consts: HashMap<String, String>,
}

impl NsContext {
    pub fn new(namespace: String) -> Self {
        Self {
            namespace,
            ..Self::default()
        }
    }

    pub fn add_import(&mut self, kind: UseKind, fqn: String, alias: Option<&str>) {
        let alias = alias
            .map(str::to_owned)
            .unwrap_or_else(|| last_segment(&fqn).to_owned());
        match kind {
            UseKind::Class => {
                self.classes.insert(alias.to_lowercase(), fqn);
            }
            UseKind::Function => {
                self.functions.insert(alias.to_lowercase(), fqn);
            }
            UseKind::Const => {
                self.consts.insert(alias, fqn);
            }
        }
    }

    pub fn has_import(&self, kind: UseKind, name: &str) -> bool {
        match kind {
            UseKind::Class => self.classes.contains_key(&name.to_lowercase()),
            UseKind::Function => self.functions.contains_key(&name.to_lowercase()),
            UseKind::Const => self.consts.contains_key(name),
        }
    }

    pub(crate) fn remap_imports(
        &mut self,
        mut remap: impl FnMut(super::RefKind, &str) -> Option<String>,
    ) -> bool {
        use super::RefKind;
        let mut changed = false;
        for (kind, imports) in [
            (RefKind::Class, &mut self.classes),
            (RefKind::Function, &mut self.functions),
            (RefKind::Const, &mut self.consts),
        ] {
            for fqn in imports.values_mut() {
                if let Some(replacement) = remap(kind, fqn) {
                    changed |= *fqn != replacement;
                    *fqn = replacement;
                }
            }
        }
        changed
    }

    fn qualify(&self, text: &str) -> String {
        if self.namespace.is_empty() {
            text.to_owned()
        } else {
            format!("{}\\{text}", self.namespace)
        }
    }

    /// The single class name a written name denotes.
    pub fn class_name(&self, name: &Name<impl AsRef<[u8]>>) -> String {
        let text = name_text(name);
        match name.kind {
            NameKind::FullyQualified => text.to_owned(),
            NameKind::Relative => self.qualify(text),
            NameKind::Unqualified => {
                if let Some(fqn) = self.classes.get(&text.to_lowercase()) {
                    return fqn.clone();
                }
                match text.find('\\') {
                    Some(i) => {
                        let (first, rest) = (&text[..i], &text[i + 1..]);
                        match self.classes.get(&first.to_lowercase()) {
                            Some(fqn) => format!("{fqn}\\{rest}"),
                            None => self.qualify(text),
                        }
                    }
                    None => self.qualify(text),
                }
            }
        }
    }

    /// Candidate names for a function reference, in lookup order.
    pub fn function_candidates(&self, name: &Name<impl AsRef<[u8]>>) -> Vec<String> {
        self.candidates(name, &self.functions, false)
    }

    pub(super) fn possible_builtin_function(
        &self,
        name: &Name,
        catalog: super::builtins::Catalog,
    ) -> Option<&'static super::builtins::BuiltinFunction> {
        let text = name_text(name);
        match name.kind {
            NameKind::FullyQualified => catalog.function(text),
            NameKind::Relative => None,
            NameKind::Unqualified => {
                if !self.functions.is_empty()
                    && !text.contains('\\')
                    && let Some(import) = self.functions.get(&text.to_lowercase())
                {
                    return catalog.function(import);
                }
                catalog.function(text)
            }
        }
    }

    fn may_call_extract(&self, name: &Name) -> bool {
        self.may_call_global_function(name, "extract")
    }

    pub(super) fn may_call_global_function(&self, name: &Name, function: &str) -> bool {
        (name_text(name).eq_ignore_ascii_case(function) || !self.functions.is_empty())
            && self
                .function_candidates(name)
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(function))
    }

    pub(super) fn forwarding_candidates(&self, name: &Name) -> Option<super::index::Forwarding> {
        use super::index::{Forwarding, ForwardingBuiltin};

        let text = name_text(name);
        let written = ForwardingBuiltin::from_name(text);
        if written.is_none()
            && (self.functions.is_empty()
                || name.kind != NameKind::Unqualified
                || !self
                    .functions
                    .get(&text.to_lowercase())
                    .is_some_and(|target| ForwardingBuiltin::from_name(target).is_some()))
        {
            return None;
        }
        let candidates = self.function_candidates(name).into_boxed_slice();
        let builtin = candidates
            .iter()
            .find_map(|name| ForwardingBuiltin::from_name(name))?;
        Some(Forwarding::named(builtin, candidates))
    }

    /// Candidate names for a constant reference, in lookup order.
    pub fn const_candidates(&self, name: &Name<impl AsRef<[u8]>>) -> Vec<String> {
        self.candidates(name, &self.consts, true)
    }

    fn candidates(
        &self,
        name: &Name<impl AsRef<[u8]>>,
        aliases: &HashMap<String, String>,
        case_sensitive: bool,
    ) -> Vec<String> {
        let text = name_text(name);
        let key = |s: &str| {
            if case_sensitive {
                s.to_owned()
            } else {
                s.to_lowercase()
            }
        };
        match name.kind {
            NameKind::FullyQualified => vec![text.to_owned()],
            NameKind::Relative => vec![self.qualify(text)],
            NameKind::Unqualified => {
                if let Some(i) = text.find('\\') {
                    // Qualified: imports or the current namespace, never global.
                    let (first, rest) = (&text[..i], &text[i + 1..]);
                    return match self.classes.get(&first.to_lowercase()) {
                        Some(fqn) => vec![format!("{fqn}\\{rest}")],
                        None => vec![self.qualify(text)],
                    };
                }
                if let Some(fqn) = aliases.get(&key(text)) {
                    return vec![fqn.clone()];
                }
                if self.namespace.is_empty() {
                    vec![text.to_owned()]
                } else {
                    vec![self.qualify(text), text.to_owned()]
                }
            }
        }
    }
}

/// The scope that owns `name` as seen from `scope`.
pub fn binding_scope(scopes: &[Scope], mut scope: usize, name: &str) -> usize {
    loop {
        let current = &scopes[scope];
        if scope == 0 || current.declared.iter().any(|decl| decl == name) {
            return scope;
        }
        let Some(parent) = current.parent else {
            return scope;
        };
        if !(current.implicit_parent || current.captures.iter().any(|capture| capture == name)) {
            return scope;
        }
        scope = parent;
    }
}

/// Reads that lack a preceding local write. Calls with by-reference
/// parameters can suppress these candidates after workspace resolution.
fn unbound_variable_reads(
    analysis: &FileAnalysis,
    source_len: usize,
) -> impl Iterator<Item = UnboundVariableRead<'_>> {
    let mut dynamic_scopes: Vec<_> = analysis
        .scopes
        .iter()
        .map(|scope| scope.dynamic_locals)
        .collect();
    for call in &analysis.calls {
        if !dynamic_scopes[call.scope]
            && let CallTarget::Function(name) = &call.target
            && analysis.contexts[call.ctx as usize].may_call_extract(name)
        {
            dynamic_scopes[call.scope] = true;
        }
    }
    let mut writes = HashMap::new();
    for occurrence in analysis.vars.iter().filter(|occurrence| occurrence.write) {
        first_variable_write(
            &mut writes,
            (occurrence.scope, &occurrence.name),
            occurrence.at,
        );
    }
    analysis.vars.iter().filter_map(move |occurrence| {
        if (occurrence.write && occurrence.origin != super::VariableOrigin::ValueCapture)
            || occurrence.guarded
            || is_superglobal(&occurrence.name)
            || occurrence.span.start as usize >= source_len
        {
            return None;
        }
        let name = occurrence.name.as_str();
        let mut sites = VariableReadSites::new();
        let (mut scope, mut at) = if occurrence.origin == super::VariableOrigin::ValueCapture {
            let closure = &analysis.scopes[occurrence.scope];
            (
                closure.parent.expect("closure has an enclosing scope"),
                closure.span.start,
            )
        } else {
            (occurrence.scope, occurrence.at)
        };
        loop {
            let current = &analysis.scopes[scope];
            if dynamic_scopes[scope]
                || writes.get(&(scope, name)).is_some_and(|write| *write <= at)
                || current
                    .guarded_captures
                    .iter()
                    .any(|captured| captured == name)
            {
                return None;
            }
            sites.push((scope, at));
            if !current.implicit_parent {
                return Some(UnboundVariableRead { occurrence, sites });
            }
            // Each arrow captures by value when that particular closure is
            // created. A later write in its parent cannot initialize it.
            scope = current
                .parent
                .expect("arrow function has an enclosing scope");
            at = current.span.start;
        }
    })
}

/// Local read position followed by each enclosing arrow's capture cutoff.
pub(crate) type VariableReadSites = SmallVec<[(usize, u32); 1]>;

pub(crate) struct UnboundVariableRead<'a> {
    pub(crate) occurrence: &'a VarOccurrence,
    pub(crate) sites: VariableReadSites,
}

pub(crate) struct UnboundVariableReads<'a> {
    pub(crate) reads: Vec<UnboundVariableRead<'a>>,
    last_reads: HashMap<(usize, &'a str), u32>,
}

impl<'a> UnboundVariableReads<'a> {
    pub(crate) fn new(analysis: &'a FileAnalysis, source_len: usize) -> Self {
        let reads: Vec<_> = unbound_variable_reads(analysis, source_len).collect();
        let mut last_reads = HashMap::new();
        for read in &reads {
            for &(scope, at) in &read.sites {
                last_reads
                    .entry((scope, read.occurrence.name.as_str()))
                    .and_modify(|last: &mut u32| *last = (*last).max(at))
                    .or_insert(at);
            }
        }
        Self { reads, last_reads }
    }

    /// Arguments that could supply a write before a candidate read.
    pub(crate) fn possible_outputs<'b>(
        &'b self,
        call: &'b CallSite,
    ) -> impl Iterator<Item = (usize, &'b CallArg, usize)> + 'b {
        call.args
            .iter()
            .enumerate()
            .filter_map(move |(index, arg)| {
                let name = arg.var.as_deref()?;
                let scope = call.scope;
                let last = *self.last_reads.get(&(scope, name))?;
                (arg.span.start <= last).then_some((index, arg, scope))
            })
    }
}

pub(crate) fn first_variable_write<'a>(
    writes: &mut HashMap<(usize, &'a str), u32>,
    key: (usize, &'a str),
    at: u32,
) {
    writes
        .entry(key)
        .and_modify(|first| *first = (*first).min(at))
        .or_insert(at);
}

pub(super) fn is_superglobal(name: &str) -> bool {
    matches!(
        name,
        "this"
            | "GLOBALS"
            | "_SERVER"
            | "_GET"
            | "_POST"
            | "_FILES"
            | "_COOKIE"
            | "_SESSION"
            | "_REQUEST"
            | "_ENV"
            | "http_response_header"
            | "argc"
            | "argv"
    )
}

/// Names visible from `scope`, innermost first, without duplicates.
pub fn visible_vars(scopes: &[Scope], mut scope: usize) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    loop {
        let current = &scopes[scope];
        for name in &current.declared {
            if !names.iter().any(|existing| existing == name) {
                names.push(name.clone());
            }
        }
        let Some(parent) = current.parent else {
            return names;
        };
        if current.implicit_parent {
            scope = parent;
        } else if !current.captures.is_empty() {
            for name in &current.captures {
                if !names.iter().any(|existing| existing == name) {
                    names.push(name.clone());
                }
            }
            return names;
        } else {
            return names;
        }
    }
}

pub fn name_text(name: &Name<impl AsRef<[u8]>>) -> &str {
    std::str::from_utf8(name.text.as_ref()).unwrap_or("")
}

/// Splits at the last `\` into (leading, last). No separator gives ("", text).
pub fn split_last(text: &str) -> (&str, &str) {
    match text.rfind('\\') {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => ("", text),
    }
}

/// PHP folds the namespace portion of a global constant name, and preserves
/// the spelling of its final identifier.
pub(crate) fn constant_key(name: &str) -> String {
    let (namespace, short) = split_last(name);
    if namespace.is_empty() {
        short.to_owned()
    } else {
        format!("{}\\{short}", namespace.to_ascii_lowercase())
    }
}

fn last_segment(text: &str) -> &str {
    split_last(text).1
}

/// True for names that denote language builtin types, not classes.
pub fn is_builtin_type(text: &str) -> bool {
    matches!(
        text.to_lowercase().as_str(),
        "int"
            | "integer"
            | "float"
            | "double"
            | "string"
            | "bool"
            | "boolean"
            | "array"
            | "object"
            | "mixed"
            | "void"
            | "never"
            | "null"
            | "false"
            | "true"
            | "callable"
            | "iterable"
            | "self"
            | "static"
            | "parent"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use php_ast::Bytes;

    fn name(kind: NameKind, text: &str) -> Name {
        Name {
            kind,
            text: text.as_bytes().to_vec() as Bytes,
            span: php_ast::Span::default(),
        }
    }

    fn ctx(namespace: &str) -> NsContext {
        NsContext::new(namespace.to_owned())
    }

    #[test]
    fn class_resolution() {
        let mut c = ctx("App");
        c.add_import(UseKind::Class, "Vendor\\Pkg\\Thing".into(), Some("T"));
        assert_eq!(
            c.class_name(&name(NameKind::Unqualified, "Foo")),
            "App\\Foo"
        );
        assert_eq!(c.class_name(&name(NameKind::FullyQualified, "Foo")), "Foo");
        assert_eq!(c.class_name(&name(NameKind::Relative, "Foo")), "App\\Foo");
        assert_eq!(
            c.class_name(&name(NameKind::Unqualified, "T")),
            "Vendor\\Pkg\\Thing"
        );
        assert_eq!(
            c.class_name(&name(NameKind::Unqualified, "T\\Sub")),
            "Vendor\\Pkg\\Thing\\Sub"
        );
        assert_eq!(
            c.class_name(&name(NameKind::Unqualified, "Other\\X")),
            "App\\Other\\X"
        );
    }

    #[test]
    fn function_falls_back_to_global() {
        let mut c = ctx("App");
        c.add_import(UseKind::Function, "Vendor\\fn_a".into(), Some("a"));
        assert_eq!(
            c.function_candidates(&name(NameKind::Unqualified, "strlen")),
            ["App\\strlen", "strlen"]
        );
        assert_eq!(
            c.function_candidates(&name(NameKind::Unqualified, "a")),
            ["Vendor\\fn_a"]
        );
        assert_eq!(
            c.function_candidates(&name(NameKind::FullyQualified, "strlen")),
            ["strlen"]
        );
    }

    #[test]
    fn constant_aliases_are_case_sensitive() {
        let mut c = ctx("App");
        c.add_import(UseKind::Const, "Vendor\\C".into(), Some("K"));
        assert_eq!(
            c.const_candidates(&name(NameKind::Unqualified, "k")),
            ["App\\k", "k"]
        );
        assert_eq!(
            c.const_candidates(&name(NameKind::Unqualified, "K")),
            ["Vendor\\C"]
        );
    }

    #[test]
    fn global_namespace_has_no_duplicate_fallback() {
        let c = ctx("");
        assert_eq!(
            c.function_candidates(&name(NameKind::Unqualified, "f")),
            ["f"]
        );
        assert_eq!(c.class_name(&name(NameKind::Unqualified, "C")), "C");
    }
}
