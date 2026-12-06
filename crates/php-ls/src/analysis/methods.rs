//! Lookup of methods as composed into a PHP class.

use std::borrow::Cow;
use std::collections::HashSet;

use super::builtins::{self, BuiltinMember};
use super::index::{DeclLocation, FileIndex, WorkspaceIndex};
use super::{MemberKind, MemberVisibility, TraitAlias, TraitMethodRule};

pub(crate) enum MethodDeclaration<'a> {
    Project(&'a FileIndex, usize),
    Builtin(&'static BuiltinMember),
}

/// Whether this spelling can capture a static method in the supplied scope.
pub(super) fn static_callable(
    index: &WorkspaceIndex,
    class: &str,
    name: &str,
    scope: Option<&str>,
) -> bool {
    let MethodLookup::Found(owner, method, binding) = lookup(index, class, name) else {
        return false;
    };
    if !method.is_static() || abstract_method(&method) {
        return false;
    }
    let owner = binding.composed_in.as_deref().unwrap_or(&owner);
    match binding.visibility.unwrap_or_else(|| method.visibility()) {
        MemberVisibility::Public => true,
        MemberVisibility::Protected => scope.is_some_and(|scope| {
            super::types::class_is_a(index, scope, owner)
                || super::types::class_is_a(index, owner, scope)
        }),
        MemberVisibility::Private => {
            scope.is_some_and(|scope| index.canonical_class(scope).eq_ignore_ascii_case(owner))
        }
    }
}

impl MethodDeclaration<'_> {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Project(file, ordinal) => &file.decls[*ordinal].name,
            Self::Builtin(member) => member.name,
        }
    }

    pub(crate) fn native_return_type(&self) -> Option<&str> {
        match self {
            Self::Project(file, ordinal) => file.decls[*ordinal].return_type.as_deref(),
            Self::Builtin(member) => member.return_type,
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Project(file, ordinal) => &file.decls[*ordinal].detail,
            Self::Builtin(member) => member.detail,
        }
    }

    pub(crate) fn visibility(&self) -> MemberVisibility {
        self.detail()
            .split_ascii_whitespace()
            .take_while(|word| *word != "function")
            .find_map(|word| match word {
                "private" => Some(MemberVisibility::Private),
                "protected" => Some(MemberVisibility::Protected),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(crate) fn is_static(&self) -> bool {
        match self {
            Self::Builtin(member) => member.is_static,
            Self::Project(..) => self
                .detail()
                .split_ascii_whitespace()
                .take_while(|word| *word != "function")
                .any(|word| word == "static"),
        }
    }

    pub(crate) fn is_final(&self) -> bool {
        self.detail()
            .split_whitespace()
            .take_while(|word| *word != "function")
            .any(|word| word == "final")
    }
}

fn direct_method<'a>(index: &'a WorkspaceIndex, owner: &str, name: &str) -> MethodLookup<'a> {
    let mut entries = index.member_entries(owner, MemberKind::Method, name);
    if let Some((file, ordinal)) = entries.next() {
        if entries.next().is_some() {
            return MethodLookup::Conflict;
        }
        return MethodLookup::Found(
            owner.to_owned(),
            MethodDeclaration::Project(file, ordinal),
            MethodBinding::default(),
        );
    }
    index
        .builtins
        .class(owner)
        .and_then(|class| builtins::member(class, builtins::MemberKind::Method, name))
        .map_or(MethodLookup::Missing, |member| {
            MethodLookup::Found(
                owner.to_owned(),
                MethodDeclaration::Builtin(member),
                MethodBinding::default(),
            )
        })
}

/// A class declaration overrides its used traits, which in turn override
/// inherited methods. Interface declarations supply a fallback signature.
pub(crate) fn lookup<'a>(index: &'a WorkspaceIndex, class: &str, name: &str) -> MethodLookup<'a> {
    let class = index.canonical_class(class);
    let name = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    };
    let mut visiting = HashSet::new();
    let mut seen = HashSet::new();
    let mut current = Some(Cow::Borrowed(class));
    let mut requirement = MethodLookup::Missing;
    while let Some(owner) = current {
        let direct = direct_method(index, &owner, &name);
        if !matches!(direct, MethodLookup::Missing) {
            return direct;
        }
        if !seen.insert(owner.clone()) {
            break;
        }
        let traits = index.traits(&owner);
        if !traits.is_empty() {
            match composed_trait_method(
                index,
                &traits,
                index.trait_method_rules(&owner),
                &name,
                &mut visiting,
            ) {
                MethodLookup::Found(source, decl, mut binding) => {
                    binding.composed_in = Some(owner.to_string());
                    let concrete = !abstract_method(&decl);
                    let found = MethodLookup::Found(source, decl, binding);
                    if concrete {
                        return found;
                    }
                    if matches!(requirement, MethodLookup::Missing) {
                        requirement = found;
                    }
                }
                MethodLookup::Conflict => return MethodLookup::Conflict,
                _ => {}
            }
        }
        current = index.class_parent(&owner).map(Cow::Owned);
    }
    if !matches!(requirement, MethodLookup::Missing) {
        return requirement;
    }
    for parent in index.ancestors(class) {
        if seen.contains(parent.as_str()) {
            continue;
        }
        let direct = direct_method(index, &parent, &name);
        if !matches!(direct, MethodLookup::Missing) {
            return direct;
        }
    }
    MethodLookup::Missing
}

pub(crate) enum MethodLookup<'a> {
    Missing,
    Found(String, MethodDeclaration<'a>, MethodBinding<'a>),
    Conflict,
}

#[derive(Default)]
pub(crate) struct MethodBinding<'a> {
    pub alias: Option<&'a TraitAlias>,
    pub visibility: Option<MemberVisibility>,
    pub composed_in: Option<String>,
}

pub(crate) fn abstract_method<'a>(member: &MethodDeclaration<'a>) -> bool {
    member
        .detail()
        .split_whitespace()
        .take_while(|word| *word != "function")
        .any(|word| word == "abstract")
}

/// Imported abstract methods remain constraints when a concrete method wins lookup.
pub(crate) fn abstract_trait_requirements(
    index: &WorkspaceIndex,
    owner: &str,
    name: &str,
) -> HashSet<DeclLocation> {
    let name = name.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut requirements = HashSet::new();
    let mut pending = vec![owner.to_ascii_lowercase()];
    while let Some(current) = pending.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        let mut add = |method| {
            if let MethodLookup::Found(
                _,
                declaration @ MethodDeclaration::Project(file, ordinal),
                _,
            ) = method
                && abstract_method(&declaration)
            {
                requirements.insert(DeclLocation {
                    path: file.path.clone(),
                    index: ordinal,
                });
            }
        };
        let rules = index.trait_method_rules(&current);
        for used in index.traits(&current) {
            // A directly imported abstract method still constrains the
            // implementation when insteadof selects a different provider.
            // A used trait with a concrete method has discharged its own
            // nested requirements for this name.
            let method = trait_method(index, &used, &name, &mut HashSet::new());
            if matches!(&method, MethodLookup::Found(_, declaration, _) if abstract_method(declaration))
            {
                add(method);
                pending.push(used);
            }
        }
        for rule in rules {
            if let TraitMethodRule::Alias(alias) = rule
                && alias.name.eq_ignore_ascii_case(&name)
            {
                add(lookup_trait_source(
                    index,
                    &current,
                    alias.source.as_deref(),
                    &alias.method,
                ));
            }
        }
    }
    requirements
}

pub(crate) fn concrete_method(
    index: &WorkspaceIndex,
    owner: &str,
    member: &MethodDeclaration<'_>,
) -> bool {
    !abstract_method(member)
        && !index
            .class_entries(owner)
            .any(|(file, ordinal)| file.decls[ordinal].kind == super::DeclKind::Interface)
        && !index
            .builtins
            .class(owner)
            .is_some_and(|class| class.kind == "interface")
}

pub(crate) fn composed_trait_method<'a>(
    index: &'a WorkspaceIndex,
    traits: &[String],
    adaptations: &'a [crate::analysis::TraitMethodRule],
    name: &str,
    visiting: &mut HashSet<(String, String)>,
) -> MethodLookup<'a> {
    let unqualified_visibility = adaptations.iter().any(|rule| {
        matches!(rule, TraitMethodRule::Visibility { source: None, method, .. }
            if method.eq_ignore_ascii_case(name))
    });
    let mut unqualified_source = false;
    let mut selected = MethodLookup::Missing;
    for source in traits {
        let excluded = adaptations.iter().any(|rule| {
            matches!(rule,
                TraitMethodRule::Precedence { method, excluded, .. }
                    if method.eq_ignore_ascii_case(name) && excluded.contains(source)
            )
        });
        if excluded && !unqualified_visibility {
            continue;
        }
        let mut method = trait_method(index, source, name, visiting);
        if unqualified_visibility {
            match method {
                MethodLookup::Found(..) if !unqualified_source => unqualified_source = true,
                MethodLookup::Missing => {}
                _ => return MethodLookup::Conflict,
            }
        }
        if excluded {
            continue;
        }
        if matches!(method, MethodLookup::Missing)
            && adaptations.iter().any(|rule| {
                matches!(rule,
                    TraitMethodRule::Precedence { source: preferred, method, .. }
                        if method.eq_ignore_ascii_case(name) && preferred == source
                )
            })
        {
            // The preferred trait may still be waiting to be indexed.
            return MethodLookup::Conflict;
        }
        if let MethodLookup::Found(_, _, binding) = &mut method {
            for rule in adaptations {
                if let TraitMethodRule::Visibility {
                    source: rule_source,
                    method,
                    visibility,
                    ..
                } = rule
                    && method.eq_ignore_ascii_case(name)
                    && rule_source.as_ref().is_none_or(|target| target == source)
                {
                    binding.visibility = Some(*visibility);
                }
            }
        }
        selected = combine_trait_methods(selected, method);
    }
    if unqualified_visibility && !unqualified_source {
        return MethodLookup::Conflict;
    }
    for rule in adaptations {
        let TraitMethodRule::Alias(alias) = rule else {
            continue;
        };
        if !alias.name.eq_ignore_ascii_case(name) {
            continue;
        }
        match trait_source(
            index,
            traits,
            alias.source.as_deref(),
            &alias.method,
            visiting,
        ) {
            MethodLookup::Found(owner, method, mut binding) => {
                binding.alias = Some(alias);
                binding.visibility = alias.visibility.or(binding.visibility);
                selected =
                    combine_trait_methods(selected, MethodLookup::Found(owner, method, binding));
            }
            _ => return MethodLookup::Conflict,
        }
    }
    selected
}

pub(crate) fn lookup_trait_source<'a>(
    index: &'a WorkspaceIndex,
    owner: &str,
    source: Option<&str>,
    method: &str,
) -> MethodLookup<'a> {
    trait_source(
        index,
        &index.traits(owner),
        source,
        method,
        &mut HashSet::new(),
    )
}

fn trait_source<'a>(
    index: &'a WorkspaceIndex,
    traits: &[String],
    source: Option<&str>,
    name: &str,
    visiting: &mut HashSet<(String, String)>,
) -> MethodLookup<'a> {
    // The original method remains available to alias clauses even when
    // insteadof excludes it from the consuming class's method table.
    let mut found = MethodLookup::Missing;
    for used in traits
        .iter()
        .filter(|used| source.is_none_or(|source| *used == source))
    {
        match trait_method(index, used, name, visiting) {
            MethodLookup::Missing => {}
            method @ MethodLookup::Found(..) if matches!(found, MethodLookup::Missing) => {
                found = method
            }
            _ => return MethodLookup::Conflict,
        }
    }
    found
}

pub(crate) fn method_detail(
    decl: &super::Decl,
    written: &str,
    visibility: Option<MemberVisibility>,
) -> String {
    let mut detail = decl.detail.to_string();
    if !written.eq_ignore_ascii_case(&decl.name)
        && let Some((prefix, _)) = detail.split_once('(')
        && let Some(start) = prefix.rfind(&decl.name)
    {
        detail.replace_range(start..start + decl.name.len(), written);
    }
    if let Some(visibility) = visibility {
        let label = match visibility {
            MemberVisibility::Public => "public",
            MemberVisibility::Protected => "protected",
            MemberVisibility::Private => "private",
        };
        let mut start = 0;
        let mut replaced = false;
        for word in detail.split_ascii_whitespace() {
            match word {
                "public" | "protected" | "private" => {
                    detail.replace_range(start..start + word.len(), label);
                    replaced = true;
                    break;
                }
                "static" | "abstract" | "final" => start += word.len() + 1,
                _ => break,
            }
        }
        if !replaced {
            detail.insert(start, ' ');
            detail.insert_str(start, label);
        }
    }
    detail
}

fn trait_method<'a>(
    index: &'a WorkspaceIndex,
    owner: &str,
    name: &str,
    visiting: &mut HashSet<(String, String)>,
) -> MethodLookup<'a> {
    let direct = direct_method(index, owner, name);
    if !matches!(direct, MethodLookup::Missing) {
        return direct;
    }
    let traits = index.traits(owner);
    if traits.is_empty() {
        return MethodLookup::Missing;
    }
    let key = (owner.to_owned(), name.to_owned());
    if visiting.len() >= 64 || !visiting.insert(key.clone()) {
        return MethodLookup::Conflict;
    }
    let resolved = composed_trait_method(
        index,
        &traits,
        index.trait_method_rules(owner),
        name,
        visiting,
    );
    visiting.remove(&key);
    resolved
}

fn combine_trait_methods<'a>(left: MethodLookup<'a>, right: MethodLookup<'a>) -> MethodLookup<'a> {
    match (left, right) {
        (MethodLookup::Conflict, _) | (_, MethodLookup::Conflict) => MethodLookup::Conflict,
        (MethodLookup::Missing, other) | (other, MethodLookup::Missing) => other,
        (MethodLookup::Found(a_owner, a, a_alias), MethodLookup::Found(b_owner, b, b_alias)) => {
            let same = match (&a, &b) {
                (MethodDeclaration::Project(a, ai), MethodDeclaration::Project(b, bi)) => {
                    std::ptr::eq(*a, *b) && ai == bi
                }
                (MethodDeclaration::Builtin(a), MethodDeclaration::Builtin(b)) => {
                    std::ptr::eq(*a, *b)
                }
                _ => false,
            };
            let same_visibility = || {
                a_alias.visibility == b_alias.visibility
                    || a_alias.visibility.unwrap_or_else(|| a.visibility())
                        == b_alias.visibility.unwrap_or_else(|| b.visibility())
            };
            if same && same_visibility() || abstract_method(&b) {
                MethodLookup::Found(a_owner, a, a_alias)
            } else if abstract_method(&a) {
                MethodLookup::Found(b_owner, b, b_alias)
            } else {
                MethodLookup::Conflict
            }
        }
    }
}
