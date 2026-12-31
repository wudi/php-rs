//! `textDocument/definition`, `declaration`, `typeDefinition` and
//! `implementation`.
//!
//! Definition and declaration share one resolution path: the symbol under the
//! cursor is resolved to a declaration in the workspace or a builtin stub.
//! Type definition maps a value to the class of its declared type, and
//! implementation walks heritage edges and member overrides.

// lsp-types hashes and compares URI text. The underlying URI's interior
// mutability does not participate in either operation.
#![allow(clippy::mutable_key_type)]

use std::collections::{HashSet, VecDeque};
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{GotoDefinitionParams, GotoDefinitionResponse, Location, request as r};

use crate::analysis::index::{DeclLocation, FileIndex};
use crate::analysis::types;
use crate::analysis::{
    AnonymousConstructor, CallForm, CallTarget, DeclKind, FileAnalysis, MemberCallForm, MemberKind,
    Receiver,
};
use crate::features::references::{self, Hit, IndexedSymbol, Target};
use crate::features::{null, ok, params, util};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    let method = request.method.as_str();
    if !matches!(
        method,
        r::GotoDefinition::METHOD
            | r::GotoDeclaration::METHOD
            | r::GotoTypeDefinition::METHOD
            | r::GotoImplementation::METHOD
    ) {
        return None;
    }
    let Some(params) = params::<GotoDefinitionParams>(request) else {
        return Some(null(request));
    };
    let position = &params.text_document_position_params;
    let Some(path) = server.path_for(&position.text_document.uri) else {
        return Some(null(request));
    };
    let locations = if let Some(document) = server.documents.get(&path) {
        let offset = document.offset(position.position);
        match method {
            r::GotoDeclaration::METHOD => references::target_at(server, &path, offset)
                .and_then(|target| parent_methods(server, &target))
                .or_else(|| definition(server, &path, offset)),
            r::GotoImplementation::METHOD => implementation(server, &path, offset),
            r::GotoTypeDefinition::METHOD => type_definition(server, &path, offset),
            _ => definition(server, &path, offset),
        }
    } else {
        indexed_navigation(server, &path, position.position, method)
    };
    Some(locations_response(request, locations.unwrap_or_default()))
}

pub(crate) fn locations_response(request: &Request, mut locations: Vec<Location>) -> Response {
    locations.sort_by(|a, b| {
        a.uri
            .as_str()
            .cmp(b.uri.as_str())
            .then_with(|| references::range_key(&a.range).cmp(&references::range_key(&b.range)))
    });
    locations.dedup();
    if locations.is_empty() {
        return null(request);
    }
    let response = if locations.len() == 1 {
        GotoDefinitionResponse::Scalar(locations.remove(0))
    } else {
        GotoDefinitionResponse::Array(locations)
    };
    ok(request, response)
}

fn indexed_navigation(
    server: &Server,
    path: &Path,
    position: lsp_types::Position,
    method: &str,
) -> Option<Vec<Location>> {
    let file = server.index.file(path)?;
    if !file.matches_disk() {
        return None;
    }
    let symbol = references::indexed_symbol_at(file, position, false)?;
    let target = symbol.target(server, file, false);
    let mut locations = match method {
        r::GotoImplementation::METHOD => implementation_target(server, target?)?,
        r::GotoTypeDefinition::METHOD => indexed_type_definition(server, file, &symbol, target)?,
        _ => {
            let inherited = || parent_methods(server, target.as_ref()?);
            (method == r::GotoDeclaration::METHOD)
                .then(inherited)
                .flatten()
                .or_else(|| {
                    let locations = target.and_then(|target| target_locations(server, &target));
                    locations.or_else(|| match symbol {
                        IndexedSymbol::Member(reference)
                            if reference.kind == MemberKind::Method =>
                        {
                            let receiver = references::method_receiver_for_ref(server, reference)?;
                            receiver_method_locations(
                                server,
                                &receiver,
                                &reference.name,
                                reference.is_static,
                            )
                        }
                        IndexedSymbol::Member(reference)
                            if reference.kind == MemberKind::Property
                                && !reference.is_static
                                && !reference.name.is_empty() =>
                        {
                            property_annotation_locations(server, reference)
                        }
                        _ => None,
                    })
                })?
        }
    };
    retain_fresh_destinations(server, &mut locations);
    (!locations.is_empty()).then_some(locations)
}

fn retain_fresh_destinations(server: &Server, locations: &mut Vec<Location>) {
    let mut fresh = std::collections::HashMap::new();
    locations.retain(|location| {
        let Some(path) = server.path_for(&location.uri) else {
            return true;
        };
        *fresh.entry(path).or_insert_with_key(|path| {
            server.documents.contains_key(path)
                || server.index.file(path).is_none_or(FileIndex::matches_disk)
        })
    });
}

pub(crate) fn closed_type_response(
    server: &Server,
    request: &Request,
    snapshot: &crate::server::closed_navigation::Snapshot,
    offset: usize,
) -> Response {
    let mut locations =
        type_definition_in_analysis(server, &snapshot.analysis, offset).unwrap_or_default();
    retain_fresh_destinations(server, &mut locations);
    locations_response(request, locations)
}

fn indexed_type_definition(
    server: &Server,
    file: &FileIndex,
    symbol: &IndexedSymbol<'_>,
    target: Option<Target>,
) -> Option<Vec<Location>> {
    if let IndexedSymbol::Declaration(_, decl) = symbol {
        return declaration_type_locations(server, decl, &file.contexts);
    }
    let call_type = indexed_call_type(server, file, symbol).unwrap_or_default();
    if call_type != types::TypeRef::Unknown {
        return value_type_locations(server, &call_type);
    }
    if let IndexedSymbol::Member(reference) = symbol
        && reference.kind == MemberKind::Property
        && !reference.name.is_empty()
    {
        let access = if reference.is_static {
            types::PropertyAccess::Static
        } else {
            types::PropertyAccess::Instance
        };
        if let Some(ty) = util::property_read_type(server, reference, access)
            && let Some(locations) = value_type_locations(server, &ty)
        {
            return Some(locations);
        }
    }
    match target? {
        Target::Class(fqn) => class_locations(server, &fqn),
        Target::Member { location, .. } => {
            class_locations(server, &member_type(server, &location)?)
        }
        Target::Function(fqn) => {
            let locations: Vec<_> = server
                .index
                .function_decls(&fqn)
                .iter()
                .filter_map(|location| {
                    let declaration_file = server.index.file_for(location)?;
                    let decl = declaration_file.decls.get(location.index)?;
                    declaration_type_locations(server, decl, &declaration_file.contexts)
                })
                .flatten()
                .collect();
            (!locations.is_empty()).then_some(locations)
        }
        _ => None,
    }
}

fn indexed_call_type(
    server: &Server,
    file: &FileIndex,
    symbol: &IndexedSymbol<'_>,
) -> Option<types::TypeRef> {
    if let Some(ty) = indexed_argument_call_type(server, file, symbol) {
        return Some(ty);
    }
    match symbol {
        IndexedSymbol::Member(reference) if reference.kind == MemberKind::Method => {
            let form = reference.call_syntax.form();
            if !matches!(form, MemberCallForm::Ordinary | MemberCallForm::Nullsafe) {
                return None;
            }
            let args = types::CallArguments {
                method_static: reference.is_static,
                ..Default::default()
            };
            let receiver = if let Receiver::Value(receiver) = &reference.receiver {
                receiver.as_type()
            } else {
                std::borrow::Cow::Owned(references::method_receiver_for_ref(server, reference)?)
            };
            Some(types::chained_method_return(
                &server.index,
                &receiver,
                &reference.name,
                &args,
                form == MemberCallForm::Nullsafe,
                reference.call_syntax.continues_nullsafe(),
            ))
        }
        IndexedSymbol::Name(reference) if reference.call_form == CallForm::Empty => {
            let context = file.contexts.get(reference.ctx as usize)?;
            Some(types::function_return(
                &server.index,
                &context.function_candidates(&reference.name),
                &types::CallArguments::default(),
            ))
        }
        _ => None,
    }
}

/// Resolve a call with omitted argument facts only when the live contract
/// proves the return can be computed from the indexed information.
pub(crate) fn indexed_argument_call_type(
    server: &Server,
    file: &FileIndex,
    symbol: &IndexedSymbol<'_>,
) -> Option<types::TypeRef> {
    let ty = match symbol {
        IndexedSymbol::Name(reference) if reference.call_form == CallForm::Arguments => {
            let context = file.contexts.get(reference.ctx as usize)?;
            types::function_return_without_arguments(
                &server.index,
                &context.function_candidates(&reference.name),
            )?
        }
        IndexedSymbol::Member(reference)
            if reference.call_syntax.form() == MemberCallForm::Arguments
                && !reference.call_syntax.continues_nullsafe() =>
        {
            let receiver = references::method_receiver_for_ref(server, reference)?;
            // The helper accepts only a class receiver. A nullable or
            // ambiguous receiver still needs the full nullsafe call facts.
            types::method_return_without_arguments(
                &server.index,
                &receiver,
                &reference.name,
                reference.is_static,
            )?
        }
        _ => return None,
    };
    (ty != types::TypeRef::Unknown).then_some(ty)
}

fn definition(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    if let Some(analysis) = server.analyses.get(path) {
        if let Some(locations) = named_argument_definition(server, path, analysis, offset) {
            return Some(locations);
        }
        let tokens = &analysis.tokens;
        let index = tokens.partition_point(|token| token.end <= offset);
        if let Some(token) = tokens.get(index).filter(|token| token.start <= offset) {
            if token.kind == php_lexer::TokenKind::New
                && let Some(locations) = constructor_definition(server, path, analysis, index)
            {
                return Some(locations);
            }
            if token.kind == php_lexer::TokenKind::InlineHtml
                && let (Some(document), Some(uri)) =
                    (server.documents.get(path), server.uri_for(path))
            {
                let ranges = match super::links::html_completion(&document.text, analysis, offset) {
                    Some(super::links::HtmlCompletion::Style(start)) => {
                        super::css::definition(document, analysis, start, offset)
                    }
                    Some(super::links::HtmlCompletion::Script(start)) => {
                        super::javascript::definition(document, analysis, start, offset)
                    }
                    _ => Vec::new(),
                };
                return (!ranges.is_empty()).then(|| {
                    ranges
                        .into_iter()
                        .map(|range| Location::new(uri.clone(), range))
                        .collect()
                });
            }
        }
    }
    let target = match references::target_at(server, path, offset) {
        Some(target) => target,
        None => {
            let analysis = server.analyses.get(path)?;
            let reference = util::member_ref_at(analysis, offset)?;
            if reference.kind == MemberKind::Method {
                return method_definition(server, analysis, reference);
            }
            if let Some(locations) = documented_property_definition(server, path, reference) {
                return Some(locations);
            }
            let method = util::incomplete_tail_method(analysis, reference)?;
            if let Some(target) = references::resolve_member(server, &method) {
                target
            } else {
                return method_definition(server, analysis, &method);
            }
        }
    };
    target_locations(server, &target)
}

/// The label of a named argument is not part of the value expression.
pub(crate) fn named_argument_definition(
    server: &Server,
    path: &Path,
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<Vec<Location>> {
    if let Some((target, range, _, _)) =
        super::rename::forwarded_argument_parameter(server, path, analysis, offset, false)
    {
        return Some(vec![Location::new(server.uri_for(&target.path)?, range)]);
    }
    if let Some((source, _, range, _, _)) =
        super::rename::forwarded_closure_argument(server, path, analysis, offset, true)
    {
        return Some(vec![Location::new(server.uri_for(&source)?, range)]);
    }
    let (call, name, _) = util::named_argument_at(analysis, offset)?;
    let mut locations = Vec::new();
    let project_param = |location: DeclLocation| {
        let decl = server.index.decl(&location)?;
        parameter_location(server, &location.path, &decl.params, name)
    };
    let builtin_method_param = |class: &str, method: &str| {
        builtin_parameter_location(
            server,
            &format!("method:{class}::{}", method.to_lowercase()),
            name,
        )
    };
    let constructor_param = |(owner, member): (String, util::MemberTarget)| match member {
        util::MemberTarget::Project(location) => project_param(location),
        util::MemberTarget::Builtin(member) => builtin_method_param(&owner, member.name),
    };
    let function_params = |candidates: &[String], locations: &mut Vec<_>| {
        for candidate in candidates {
            let declarations = server.index.function_decls(candidate);
            if !declarations.is_empty() {
                locations.extend(declarations.into_iter().filter_map(project_param));
                break;
            }
            if let Some(builtin) = server.index.builtins.function(candidate) {
                locations.extend(builtin_parameter_location(
                    server,
                    &format!("function:{}", builtin.fqn.to_lowercase()),
                    name,
                ));
                break;
            }
        }
    };
    let method_params = |receiver: &types::TypeRef, method: &str, locations: &mut Vec<_>| {
        for part in receiver.alternatives() {
            let location =
                match references::member_on_receiver(server, part, MemberKind::Method, method) {
                    Some(Target::Member { location, .. }) => project_param(location),
                    Some(Target::BuiltinMember { class, name, .. }) => {
                        builtin_method_param(&class, &name)
                    }
                    _ => None,
                };
            if let Some(location) = location
                && !locations.contains(&location)
            {
                locations.push(location);
            }
        }
    };
    match &call.target {
        CallTarget::Function(function) => {
            let context = analysis.contexts.get(call.ctx as usize)?;
            function_params(&context.function_candidates(function), &mut locations);
        }
        CallTarget::Constructor { class } => {
            locations.extend(constructor_param(util::constructor_target(server, class)?));
        }
        CallTarget::AnonymousConstructor { target, .. } => match target {
            AnonymousConstructor::Declared(index) => {
                locations.extend(parameter_location(
                    server,
                    path,
                    &analysis.decls.get(*index)?.params,
                    name,
                ));
            }
            _ => locations.extend(constructor_param(util::anonymous_constructor_target(
                server, target,
            )?)),
        },
        CallTarget::Method {
            receiver,
            name: method,
            ..
        } => {
            let ty = types::resolve_value(&server.index, &call.receiver_type);
            let ty = if ty == types::TypeRef::Unknown {
                references::receiver_type(server, receiver, call.enclosing_class.as_deref())?
            } else {
                ty
            };
            method_params(&ty, method, &mut locations);
        }
        CallTarget::Callable(target) => {
            let target = target.resolve_current_call_target(&server.index)?;
            target.visit_call_targets(&mut |target| match target {
                types::CallbackResult::ClosureCallable { signature, .. } => {
                    let source = signature.source_path(path);
                    locations.extend(parameter_location(server, source, &signature.params, name));
                }
                types::CallbackResult::FunctionCallable { candidates, .. } => {
                    function_params(candidates, &mut locations);
                }
                types::CallbackResult::MethodCallable {
                    receiver,
                    name: method,
                    ..
                } => {
                    let ty = types::resolve_value(&server.index, receiver);
                    method_params(&ty, method, &mut locations);
                }
                _ => {}
            });
            if locations.len() > 1 {
                let mut seen = std::collections::HashSet::new();
                locations.retain(|location| seen.insert((location.uri.clone(), location.range)));
            }
        }
    }
    retain_fresh_destinations(server, &mut locations);
    (!locations.is_empty()).then_some(locations)
}

fn parameter_location(
    server: &Server,
    path: &Path,
    params: &[crate::analysis::ParamInfo],
    name: &str,
) -> Option<Location> {
    let param = params.iter().find(|param| param.name == name)?;
    Some(Location::new(server.uri_for(path)?, param.name_range?))
}

fn builtin_parameter_location(server: &Server, key: &str, name: &str) -> Option<Location> {
    let (stub, range) = server.index.builtins.parameter_source_location(key, name)?;
    let path = server.stub_files.source(stub)?;
    Some(Location::new(server.uri_for(&path)?, range))
}

fn target_locations(server: &Server, target: &Target) -> Option<Vec<Location>> {
    let locations: Vec<_> = match references::indexed_declarations(server, target) {
        Some(locations) => locations
            .iter()
            .filter_map(|location| server.location(location))
            .collect(),
        None => references::locations(server, &references::declaration_hits(server, target)),
    };
    if !locations.is_empty() {
        return Some(locations);
    }
    let key = match target {
        Target::Class(name) => format!(
            "class:{}",
            server.index.canonical_class(name).to_lowercase()
        ),
        Target::Function(name) => {
            let builtin = server.index.builtins.function(name)?;
            format!("function:{}", builtin.fqn.to_lowercase())
        }
        Target::Const(name) => {
            let builtin = server.index.builtins.constant(name)?;
            format!("const:{}", builtin.fqn)
        }
        Target::BuiltinMember { class, name, kind } => match kind {
            MemberKind::Method => format!("method:{class}::{}", name.to_lowercase()),
            MemberKind::Property => format!("property:{class}::{name}"),
            MemberKind::ClassConst => format!("member-const:{class}::{name}"),
        },
        _ => return None,
    };
    Some(vec![builtin_location(server, &key)?])
}

fn constructor_definition(
    server: &Server,
    path: &Path,
    analysis: &FileAnalysis,
    keyword: usize,
) -> Option<Vec<Location>> {
    let tokens = &analysis.tokens;
    let class_token = tokens.get(util::next_significant(tokens, keyword + 1)?)?;
    if matches!(
        class_token.kind,
        php_lexer::TokenKind::Class
            | php_lexer::TokenKind::Attribute
            | php_lexer::TokenKind::Readonly
    ) {
        let target = analysis.calls.iter().find_map(|call| match &call.target {
            CallTarget::AnonymousConstructor { target, new_at }
                if *new_at as usize == tokens[keyword].start =>
            {
                Some(target)
            }
            _ => None,
        })?;
        let location = match target {
            AnonymousConstructor::Declared(index) => server.location(&DeclLocation {
                path: path.to_owned(),
                index: *index,
            })?,
            AnonymousConstructor::Inherited { .. }
            | crate::analysis::AnonymousConstructor::Composed(_) => {
                let (owner, member) = util::anonymous_constructor_target(server, target)?;
                constructor_location(server, &owner, member)?
            }
        };
        return Some(vec![location]);
    }
    let call = util::call_at(analysis, class_token.start)
        .filter(|call| call.span.start as usize == class_token.start)?;
    let CallTarget::Constructor { class } = &call.target else {
        return None;
    };
    match util::constructor_target(server, class) {
        Some((owner, member)) => Some(vec![constructor_location(server, &owner, member)?]),
        None => class_locations(server, class),
    }
}

fn constructor_location(
    server: &Server,
    owner: &str,
    member: util::MemberTarget,
) -> Option<Location> {
    match member {
        util::MemberTarget::Project(location) => server.location(&location),
        util::MemberTarget::Builtin(_) => {
            builtin_location(server, &format!("method:{owner}::__construct"))
        }
    }
}

fn builtin_location(server: &Server, key: &str) -> Option<Location> {
    let (path, line) = server.index.builtins.source_location(key)?;
    let path = server.stub_files.source(path)?;
    let position = lsp_types::Position::new(line, 0);
    Some(Location::new(
        server.uri_for(&path)?,
        lsp_types::Range::new(position, position),
    ))
}

fn method_definition(
    server: &Server,
    analysis: &FileAnalysis,
    reference: &crate::analysis::MemberRef,
) -> Option<Vec<Location>> {
    let receiver = util::member_call_receiver(server, analysis, reference)?;
    let name = &reference.name;
    let is_static = util::method_is_static(analysis, reference);
    receiver_method_locations(server, &receiver, name, is_static)
}

fn receiver_method_locations(
    server: &Server,
    receiver: &types::TypeRef,
    name: &str,
    is_static: bool,
) -> Option<Vec<Location>> {
    let mut locations = Vec::new();
    for part in receiver.alternatives() {
        match references::member_on_receiver(server, part, MemberKind::Method, name) {
            Some(Target::Member { location, .. }) => locations.extend(server.location(&location)),
            Some(Target::BuiltinMember { class, name, .. }) => {
                locations.extend(builtin_location(
                    server,
                    &format!("method:{class}::{}", name.to_lowercase()),
                ));
            }
            _ => {
                let sources = types::member_sources(&server.index, part);
                if let Some(target) =
                    types::documented_method(&server.index, &sources, name, is_static)
                    && let Some(uri) = server.uri_for(target.path)
                {
                    locations.push(Location::new(uri, target.method.range));
                }
            }
        }
    }
    (!locations.is_empty()).then_some(locations)
}

fn documented_property_definition(
    server: &Server,
    path: &Path,
    reference: &crate::analysis::MemberRef,
) -> Option<Vec<Location>> {
    let text = &server.documents.get(path)?.text;
    if !util::is_named_instance_property(reference, text) {
        return None;
    }
    property_annotation_locations(server, reference)
}

fn property_annotation_locations(
    server: &Server,
    reference: &crate::analysis::MemberRef,
) -> Option<Vec<Location>> {
    let receiver = references::receiver_type(
        server,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
    )?;
    for (owner, _) in types::member_sources(&server.index, &receiver) {
        let Some((file, _, _, properties)) = server.index.documented_properties(&owner) else {
            continue;
        };
        let uri = server.uri_for(&file.path)?;
        let locations: Vec<_> = properties
            .iter()
            .filter(|property| property.param.name.as_str() == reference.name.as_ref())
            .map(|property| Location::new(uri.clone(), property.range))
            .collect();
        if !locations.is_empty() {
            return Some(locations);
        }
    }
    None
}

/// The class of the value under the cursor.
fn type_definition(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    type_definition_in_analysis(server, server.analyses.get(path)?, offset)
}

fn type_definition_in_analysis(
    server: &Server,
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<Vec<Location>> {
    if let Some(var) = util::var_at(analysis, offset) {
        if var.name == "this" {
            if var.unbound_this {
                return None;
            }
            let index = super::hover::enclosing_class_index(analysis, offset)?;
            return class_locations(server, &analysis.decls[index].fqn);
        }
        return value_type_locations(server, &util::variable_type(server, analysis, var)?);
    }
    if let Some(index) = util::decl_at(analysis, offset) {
        return declaration_type_locations(server, analysis.decls.get(index)?, &analysis.contexts);
    }
    if let Some(call) = util::call_at(analysis, offset)
        && let Some(ty) = super::completion::call_return_type(server, analysis, call)
        && ty != types::TypeRef::Unknown
    {
        return value_type_locations(server, &ty);
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        if let Some(access) = util::property_access(analysis, reference)
            && let Some(ty) = util::property_read_type(server, reference, access)
            && ty != types::TypeRef::Unknown
        {
            return value_type_locations(server, &ty);
        }
        let target = references::resolve_member(server, reference)?;
        if let Target::Member { location, .. } = target {
            let class = member_type(server, &location)?;
            return class_locations(server, &class);
        }
        return None;
    }
    if let Some(reference) = util::name_ref_at(analysis, offset)
        && reference.kind == crate::analysis::RefKind::Class
    {
        let context = analysis.contexts.get(reference.ctx as usize)?;
        return class_locations(server, &context.class_name(&reference.name));
    }
    None
}

fn value_type_locations(server: &Server, ty: &types::TypeRef) -> Option<Vec<Location>> {
    match ty {
        types::TypeRef::Union(parts) | types::TypeRef::Intersection(parts) => {
            let locations: Vec<_> = parts
                .iter()
                .filter_map(|part| value_type_locations(server, part))
                .flatten()
                .collect();
            (!locations.is_empty()).then_some(locations)
        }
        _ => class_locations(server, &types::class_of(ty)?),
    }
}

/// Nearest inherited declarations on each parent branch.
pub(crate) fn parent_methods(server: &Server, target: &Target) -> Option<Vec<Location>> {
    let Target::Member {
        location,
        kind: MemberKind::Method,
    } = target
    else {
        return None;
    };
    let method = server.index.decl(location)?;
    if util::is_private_method(method) {
        return None;
    }
    let owner = method.container.as_deref()?;
    let locations: Vec<_> = parent_method_declarations(server, owner, &method.name)
        .iter()
        .filter_map(|method| match method {
            MethodDeclaration::Project(location) => server.location(location),
            MethodDeclaration::Builtin { class, name } => builtin_location(
                server,
                &format!("method:{}::{}", class.to_lowercase(), name.to_lowercase()),
            ),
        })
        .collect();
    (!locations.is_empty()).then_some(locations)
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum MethodDeclaration {
    Project(DeclLocation),
    Builtin {
        class: &'static str,
        name: &'static str,
    },
}

pub(super) fn method_declarations(
    server: &Server,
    owner: &str,
    name: &str,
) -> Vec<MethodDeclaration> {
    use crate::analysis::builtins;
    let mut methods: Vec<_> = server
        .index
        .member_decls(owner, MemberKind::Method, name)
        .into_iter()
        .filter(|location| {
            server
                .index
                .decl(location)
                .is_some_and(|decl| !util::is_private_method(decl))
        })
        .map(MethodDeclaration::Project)
        .collect();
    if let Some(class) = server.index.builtins.class(owner)
        && let Some(member) = builtins::member(class, builtins::MemberKind::Method, name)
        && !util::has_private_modifier(member.detail)
    {
        methods.push(MethodDeclaration::Builtin {
            class: class.fqn,
            name: member.name,
        });
    }
    methods
}

pub(super) fn parent_method_declarations(
    server: &Server,
    owner: &str,
    name: &str,
) -> Vec<MethodDeclaration> {
    parent_method_declarations_with(server, owner, name, method_declarations)
}

pub(super) fn parent_method_declarations_with(
    server: &Server,
    owner: &str,
    name: &str,
    local_methods: fn(&Server, &str, &str) -> Vec<MethodDeclaration>,
) -> Vec<MethodDeclaration> {
    let mut visited = std::collections::HashSet::from([owner.to_lowercase()]);
    let mut queue = VecDeque::from(server.index.parents(owner));
    let mut hits = Vec::new();
    while let Some(parent) = queue.pop_front() {
        if !visited.insert(parent.clone()) {
            continue;
        }
        let declarations = local_methods(server, &parent, name);
        if declarations.is_empty() {
            queue.extend(server.index.parents(&parent));
        }
        hits.extend(declarations);
    }
    hits
}

pub(crate) fn implementation(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    let target = references::target_at(server, path, offset)?;
    implementation_target(server, target)
}

fn implementation_target(server: &Server, target: Target) -> Option<Vec<Location>> {
    match target {
        Target::Class(fqn) => {
            let children = descendants(server, &fqn.to_lowercase());
            let hits = child_decl_hits(server, &children);
            Some(references::locations(server, &hits)).filter(|locations| !locations.is_empty())
        }
        Target::Member { location, kind, .. } => {
            use crate::analysis::methods::{self, MethodDeclaration, MethodLookup};

            if kind != MemberKind::Method {
                return None;
            }
            let decl = server.index.decl(&location)?;
            let container = decl.container.clone()?;
            let name = decl.name.clone();
            let mut seen = HashSet::from([location]);
            let mut locations = Vec::new();
            for child in descendants(server, &container) {
                let mut declarations = server.index.member_decls(&child, MemberKind::Method, &name);
                if declarations.is_empty()
                    && let MethodLookup::Found(owner, method, binding) =
                        methods::lookup(&server.index, &child, &name)
                    && methods::concrete_method(&server.index, &owner, &method)
                    && binding.visibility.unwrap_or_else(|| method.visibility())
                        != crate::analysis::MemberVisibility::Private
                    && let MethodDeclaration::Project(file, index) = method
                {
                    declarations.push(DeclLocation {
                        path: file.path.clone(),
                        index,
                    });
                }
                locations.extend(
                    declarations
                        .into_iter()
                        .filter(|location| seen.insert(location.clone()))
                        .filter_map(|location| server.location(&location)),
                );
            }
            (!locations.is_empty()).then_some(locations)
        }
        _ => None,
    }
}

/// Transitively declared subclasses/interfaces of `root` (lowercase FQNs).
pub(crate) fn descendants(server: &Server, root: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut queue = VecDeque::from([root.to_owned()]);
    while let Some(current) = queue.pop_front() {
        for location in server.index.subclass_locations(&current) {
            if let Some(edge) = server.index.heritage_at(&location)
                && !result.contains(&edge.child)
            {
                result.push(edge.child.clone());
                queue.push_back(edge.child.clone());
            }
        }
    }
    result.sort();
    result
}

pub(crate) fn child_decl_hits(server: &Server, children: &[String]) -> Vec<Hit> {
    children
        .iter()
        .flat_map(|child| server.index.class_decls(child))
        .filter_map(|location| {
            let decl = server.index.decl(&location)?;
            Some(Hit {
                path: location.path.clone(),
                span: decl.name_span,
                range: server
                    .index
                    .file_for(&location)
                    .and_then(|file| file.decl_range(location.index)),
                write: false,
                declaration: false,
            })
        })
        .collect()
}

fn class_locations(server: &Server, fqn: &str) -> Option<Vec<Location>> {
    let fqn = server.index.canonical_class(fqn);
    let locations: Vec<_> = server
        .index
        .class_decls(fqn)
        .iter()
        .filter_map(|location| server.location(location))
        .collect();
    if !locations.is_empty() {
        return Some(locations);
    }
    let (file, line) = server
        .index
        .builtins
        .source_location(&format!("class:{}", fqn.to_lowercase()))?;
    let path = server.stub_files.source(file)?;
    let position = lsp_types::Position::new(line, 0);
    Some(vec![Location::new(
        server.uri_for(&path)?,
        lsp_types::Range::new(position, position),
    )])
}

fn declaration_type_locations(
    server: &Server,
    decl: &crate::analysis::Decl,
    contexts: &[crate::analysis::resolve::NsContext],
) -> Option<Vec<Location>> {
    let ty = match decl.kind {
        DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
            return class_locations(server, &decl.fqn);
        }
        DeclKind::Function | DeclKind::Method => decl.return_type.as_deref()?,
        DeclKind::Property | DeclKind::ClassConst | DeclKind::EnumCase => {
            decl.type_text.as_deref()?
        }
        DeclKind::Constant => return None,
    };
    let class = types::class_from_type_text(ty, contexts.get(decl.ctx as usize)?)?;
    class_locations(server, &class)
}

fn member_type(server: &Server, location: &DeclLocation) -> Option<String> {
    let decl = server.index.decl(location)?;
    let file = server.index.file_for(location)?;
    let context = file.contexts.get(decl.ctx as usize)?;
    decl.type_text
        .as_deref()
        .or(decl.return_type.as_deref())
        .and_then(|text| types::class_from_type_text(text, context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

    fn test_server(files: &[(&str, &str)]) -> Server {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Config::default());
        for (name, source) in files {
            server.open_document(PathBuf::from(name), 1, (*source).to_owned());
        }
        server
    }

    fn offset_of(source: &str, needle: &str, nth: usize) -> usize {
        source
            .match_indices(needle)
            .nth(nth)
            .unwrap_or_else(|| panic!("missing {needle} #{}", nth + 1))
            .0
    }

    #[test]
    fn named_argument_definitions_follow_exact_parameters_and_union_receivers() {
        let provider = r"<?php namespace Api;
function work(/* 😀 */ $payload) {}
class A { function run($task) {} }
class B { function run($task) {} }
class C { function __construct($item) {} }";
        let caller = r#"<?php
use Api\{A, B, C};
use function Api\work as execute;
function test(A|B $receiver) {
    execute(payload: 42);
    execute(Payload: 42);
    execute(...[...(["pa\x79load" => 42])]);
    execute(...['payload' => 4, 'payload' => 2]);
    $receiver->run(task: 42);
    $receiver->run(...['task' => 42]);
    new C(item: 42);
    new C(...['item' => 42]);
    $closure = function ($callbackArg) {};
    $alias = $closure;
    $alias(callbackArg: 42);
    $alias(...['callbackArg' => 42]);
}"#;
        let server = test_server(&[("/provider.php", provider), ("/caller.php", caller)]);
        let caller_path = Path::new("/caller.php");
        let provider_path = Path::new("/provider.php");
        let expected = |path: &Path, text: &str, name: &str| {
            let lines = crate::document::LineIndex::new(text);
            text.match_indices(name)
                .map(|(start, _)| {
                    Location::new(
                        server.uri_for(path).unwrap(),
                        lsp_types::Range::new(
                            lines.position(text, start),
                            lines.position(text, start + name.len()),
                        ),
                    )
                })
                .collect::<Vec<_>>()
        };
        for (label, within, mut expected) in [
            ("payload:", 0, expected(provider_path, provider, "$payload")),
            ("Payload:", 0, Vec::new()),
            (
                r#""pa\x79load""#,
                4,
                expected(provider_path, provider, "$payload"),
            ),
            (
                "'payload' => 4",
                1,
                expected(provider_path, provider, "$payload"),
            ),
            ("task:", 0, expected(provider_path, provider, "$task")),
            ("'task'", 1, expected(provider_path, provider, "$task")),
            ("item:", 0, expected(provider_path, provider, "$item")),
            ("'item'", 1, expected(provider_path, provider, "$item")),
            (
                "callbackArg:",
                0,
                expected(caller_path, caller, "$callbackArg"),
            ),
            (
                "'callbackArg'",
                1,
                expected(caller_path, caller, "$callbackArg"),
            ),
        ] {
            let mut locations =
                definition(&server, caller_path, caller.find(label).unwrap() + within)
                    .unwrap_or_default();
            locations.sort_by_key(|location| references::range_key(&location.range));
            expected.sort_by_key(|location| references::range_key(&location.range));
            assert_eq!(locations, expected, "{label}");
        }
    }

    #[test]
    fn named_argument_definitions_locate_builtin_parameter_tokens() {
        let source = r"<?php
namespace App;
use function array_map as transform;
class CustomDate extends \DateTime {}
function sizeof($shadow) {}
function run() {
    array_map(callback: null, array: []);
    transform(callback: null, array: []);
    array_map(Callback: null, array: []);
    $callable = array_map(...);
    $callable(callback: null, array: []);
    sizeof(value: []);
    \sizeof(value: []);
    new CustomDate(datetime: 'now');
    CustomDate::createFromFormat(format: 'Y', datetime: '2026');
}";
        let path = Path::new("/caller.php");
        let server = test_server(&[("/caller.php", source)]);
        let assert_token = |location: &Location, declaration: &str, parameter: &str| {
            let destination = server.path_for(&location.uri).unwrap();
            let text = std::fs::read_to_string(destination).unwrap();
            let lines = crate::document::LineIndex::new(&text);
            let start = lines.offset(&text, location.range.start);
            let end = lines.offset(&text, location.range.end);
            assert_eq!(&text[start..end], parameter);
            let (prefix, _) = text[..start].rsplit_once(declaration).unwrap();
            let declaration_start = prefix.len();
            assert!(!text[declaration_start..start].contains('{'));
        };
        for (label, nth, declaration, parameter) in [
            ("callback:", 0, "function array_map(", "$callback"),
            ("callback:", 1, "function array_map(", "$callback"),
            ("callback:", 2, "function array_map(", "$callback"),
            ("value:", 1, "function sizeof(", "$value"),
            ("datetime:", 0, "function __construct(", "$datetime"),
            ("format:", 0, "function createFromFormat(", "$format"),
        ] {
            let locations = definition(&server, path, offset_of(source, label, nth)).unwrap();
            let [location] = locations.as_slice() else {
                panic!("expected one destination for {label}, got {locations:?}");
            };
            assert_token(location, declaration, parameter);
        }
        for label in ["Callback:", "value:"] {
            assert!(definition(&server, path, offset_of(source, label, 0)).is_none());
        }
        let sentinel = builtin_parameter_location(&server, "function:exit", "status").unwrap();
        assert_token(&sentinel, "function exit(", "$status");
    }

    #[test]
    fn closed_type_definition_uses_current_call_and_local_types() {
        let root = std::env::temp_dir().join(format!(
            "php-analyzer-closed-generic-return-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let provider = root.join("provider.php");
        let consumer = root.join("consumer.php");
        let source = r"<?php
namespace Store;
class Item {}
class Other {}
/** @template T */
class Box {
    /** @return T */
    public function first() {}
    /** @return static */
    public function keep() { return $this; }
    /** @return ($takeItem is true ? Item : Other) */
    public function choose(bool $takeItem = false) {}
}
/** @return Item */
function produce() {}
/**
 * @template T
 * @param callable():T $project
 * @return T
 */
function invoke(callable $project) { return $project(); }
";
        let calls = r"<?php
namespace App;
use Store\Box;
use Store\Item;
use function Store\produce;
use function Store\invoke;
/** @param Box<Item>|null $box */
function inspect($box, $flags) {
    $box?->keep()->first();
    $box->first(...);
    $box?->choose();
    $box?->choose(takeItem: true);
    $box?->choose(...$flags);
    produce();
    invoke(project: fn () => new Item());
    $item = $box?->keep()->first();
    echo /* 😀 */ $item;
    $callback = fn () => new Item();
    $constructed = $callback();
    echo $constructed;
    $selected = $flags ? produce(...) : fn () => new \Store\Other();
    $branched = $selected();
    echo $branched;
    echo $flags;
}
class Holder {
    function instance() {
        echo $this;
    }
    static function staticContext() {
        echo /* unbound */ $this;
    }
}
";
        let (connection, client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let origin = server.uri_for(&consumer).unwrap();
        let destination = server.uri_for(&provider).unwrap();
        for (path, text) in [(&provider, source), (&consumer, calls)] {
            std::fs::write(path, text).unwrap();
            server.index.insert_prepared(
                crate::analysis::index::PreparedFile::read(
                    path.to_path_buf(),
                    false,
                    &server.config,
                )
                .unwrap(),
            );
        }
        let worker = std::thread::spawn(move || server.main_loop());
        let caller_lines = crate::document::LineIndex::new(calls);
        let decl_lines = crate::document::LineIndex::new(source);
        for (needle, within, expected) in [
            ("->first()", 2, Some("class Item")),
            ("->first(...)", 2, None),
            ("->choose()", 2, Some("class Other")),
            ("->choose(takeItem: true)", 2, Some("class Item")),
            ("produce()", 0, Some("class Item")),
            ("invoke(project:", 0, Some("class Item")),
            ("/* 😀 */ $item;", "/* 😀 */ $".len(), Some("class Item")),
            ("echo $constructed;", "echo $".len(), Some("class Item")),
            (
                "echo $branched;",
                "echo $".len(),
                Some("class Item|class Other"),
            ),
            ("echo $flags;", "echo $".len(), None),
            ("echo $this;", "echo $".len(), Some("class Holder")),
            ("/* unbound */ $this;", "/* unbound */ $".len(), None),
        ] {
            let position = caller_lines.position(calls, calls.find(needle).unwrap() + within);
            let request = Request::new(
                1i32.into(),
                r::GotoTypeDefinition::METHOD.into(),
                serde_json::json!({
                    "textDocument": {"uri": origin}, "position": position,
                }),
            );
            client.sender.send(request.into()).unwrap();
            let lsp_server::Message::Response(response) = client
                .receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
            else {
                panic!("expected a type definition response");
            };
            let result = response.response_result.unwrap();
            if let Some(expected) = expected {
                if expected.contains('|') {
                    let locations = result.as_array().expect("multiple return types");
                    let classes: Vec<_> = expected.split('|').collect();
                    assert_eq!(locations.len(), classes.len());
                    for class in classes {
                        let position = decl_lines
                            .position(source, source.find(class).unwrap() + "class ".len());
                        assert!(
                            locations.iter().any(|location| {
                                location["uri"] == destination.as_str()
                                    && location["range"]["start"]
                                        == serde_json::to_value(position).unwrap()
                            }),
                            "{class}: {result}"
                        );
                    }
                    continue;
                }
                let (uri, lines, text) = if expected == "class Holder" {
                    (&origin, &caller_lines, calls)
                } else {
                    (&destination, &decl_lines, source)
                };
                assert_eq!(result["uri"], uri.as_str(), "{needle}: {result}");
                let position = lines.position(text, text.find(expected).unwrap() + "class ".len());
                assert_eq!(
                    result["range"]["start"],
                    serde_json::to_value(position).unwrap(),
                    "{needle}: {result}"
                );
            } else {
                assert!(result.is_null(), "{needle}: {result}");
            }
        }
        drop(client);
        assert!(worker.join().unwrap().is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn indexed_navigation_handles_closed_origins_and_refuses_stale_locations() {
        let root = std::env::temp_dir().join(format!(
            "php-analyzer-closed-navigation-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let provider = root.join("provider.php");
        let consumer = root.join("consumer.php");
        let provider_source = r"<?php /* 😀 */ class Item {}
interface Contract { public function build(): Item; }
trait Recipe { public function make(): Item { return new Item(); } }";
        let consumer_source = r"<?php
class Worker implements Contract {
    use Recipe { make as alias; }
    public function build(): Item { return new Item(); }
}
(new Worker())->build();
(new Worker())->alias();";
        let mut server = test_server(&[]);
        for (path, source) in [(&provider, provider_source), (&consumer, consumer_source)] {
            std::fs::write(path, source).unwrap();
            server.index.insert_prepared(
                crate::analysis::index::PreparedFile::read(
                    path.to_path_buf(),
                    false,
                    &server.config,
                )
                .unwrap(),
            );
        }
        let point = |source: &str, needle: &str, within: usize| {
            crate::document::LineIndex::new(source)
                .position(source, source.find(needle).unwrap() + within)
        };
        let send = |server: &mut Server, method: &str, path: &Path, position| {
            let params = serde_json::json!({
                "textDocument": {"uri": server.uri_for(path).unwrap()}, "position": position,
            });
            handle(server, &Request::new(1i32.into(), method.into(), params))
                .unwrap()
                .response_result
                .unwrap()
        };
        let build = point(consumer_source, "function build", "function ".len());
        let method = point(provider_source, "function build", "function ".len());
        let item = point(provider_source, "class Item", "class ".len());
        let call = point(consumer_source, "->build", 2);
        let alias = point(consumer_source, "->alias", 2);
        let make = point(provider_source, "function make", "function ".len());
        for (request, origin, position, destination, expected) in [
            (r::GotoDefinition::METHOD, &consumer, call, &consumer, build),
            (
                r::GotoDeclaration::METHOD,
                &consumer,
                build,
                &provider,
                method,
            ),
            (
                r::GotoImplementation::METHOD,
                &provider,
                method,
                &consumer,
                build,
            ),
            (
                r::GotoTypeDefinition::METHOD,
                &consumer,
                call,
                &provider,
                item,
            ),
            (r::GotoDefinition::METHOD, &consumer, alias, &provider, make),
        ] {
            let result = send(&mut server, request, origin, position);
            assert_eq!(
                result["uri"],
                server.uri_for(destination).unwrap().as_str(),
                "{request}"
            );
            assert_eq!(
                result["range"]["start"],
                serde_json::to_value(expected).unwrap(),
                "{request}"
            );
        }
        std::fs::write(&provider, "<?php // changed destination").unwrap();
        assert!(send(&mut server, r::GotoTypeDefinition::METHOD, &consumer, call).is_null());
        assert!(
            send(
                &mut server,
                r::GotoImplementation::METHOD,
                &provider,
                method
            )
            .is_null()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_keyword_navigates_to_the_effective_constructor() {
        let providers = r"<?php
namespace Vendor;
class Base { function __construct(int $base) {} }
class Child extends Base {}
trait Factory { function __construct(string $fromTrait) {} }
class WithTrait extends Base { use Factory; }
trait NeedsFactory { abstract function __construct(int $required); }
class WithRequirement extends Base { use NeedsFactory; }
class EmptyClass {}
class DateChild extends \DateTime {}
/** @mixin Base */
class MixinOnly {}
class KeywordMethod { public static function new(): void {} }
class Context extends Base {
    function __construct(bool $context) {}
    function build() { new \selfDoesNotExist; new Self(true); new parent(1); new static(true); }
}
";
        let source = r"<?php
use Vendor\Child as Alias;
new /* retained comment */ Alias(1);
new \Vendor\WithTrait(fromTrait: 'value');
new \Vendor\WithRequirement(1);
new \Vendor\EmptyClass;
new \Vendor\DateChild('2020-01-01');
new \Vendor\MixinOnly;
$type = Alias::class;
new $type(2);
\Vendor\KeywordMethod::new();
";
        let provider = Path::new("/types.php");
        let caller = Path::new("/caller.php");
        let server = test_server(&[("/types.php", providers), ("/caller.php", source)]);
        for (path, written, needle, expected) in [
            (caller, source, "new /*", "__construct(int"),
            (
                caller,
                source,
                "new \\Vendor\\WithTrait",
                "__construct(string",
            ),
            (caller, source, "new \\Vendor\\EmptyClass", "EmptyClass"),
            (
                caller,
                source,
                "new \\Vendor\\WithRequirement",
                "__construct(int",
            ),
            (caller, source, "new \\Vendor\\MixinOnly", "MixinOnly"),
            (caller, source, "new $type", "__construct(int"),
            (provider, providers, "new Self", "__construct(bool"),
            (provider, providers, "new static", "__construct(bool"),
            (provider, providers, "new parent", "__construct(int"),
            (caller, source, "new();", "new(): void"),
        ] {
            let hits = definition(&server, path, written.find(needle).unwrap() + 1).unwrap();
            let [hit] = hits.as_slice() else {
                panic!("{hits:?}")
            };
            assert_eq!(hit.uri, server.uri_for(provider).unwrap());
            assert_eq!(
                hit.range.start,
                server.documents[provider].position(providers.find(expected).unwrap())
            );
        }
        let alias = source.find("Alias(1)").unwrap();
        let selected = definition(&server, caller, alias).unwrap();
        assert_eq!(
            selected[0].range.start,
            server.documents[provider].position(providers.find("Child extends").unwrap())
        );
        let builtin = definition(
            &server,
            caller,
            source.find("new \\Vendor\\DateChild").unwrap(),
        )
        .unwrap();
        assert_eq!(
            builtin,
            vec![builtin_location(&server, "method:datetime::__construct").unwrap()]
        );
        assert!(
            definition(
                &server,
                provider,
                providers.find("new \\selfDoesNotExist").unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn trailing_members_resolve_during_edits_and_prefer_existing_properties() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let provider = Path::new("/recovery-provider.php");
        let caller = Path::new("/recovery-caller.php");
        let declarations = r"<?php namespace Demo;
class Service {
    public string $name;
    public function name(): string {}
    public function start(): void {}
    public static function create(): Service {}
}";
        server.open_document(provider.to_owned(), 1, declarations.into());
        for (index, (tail, written, declaration)) in [
            ("$service->name", "name", "$name"),
            ("$service->start", "start", "start("),
            ("$service->start(", "start", "start("),
            ("Service::create", "create", "create("),
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!(
                r"<?php namespace Demo; class Controller {{
    function edit(Service $service) {{ {tail}"
            );
            let offset = source.rfind(written).unwrap();
            server.open_document(caller.to_owned(), index as i32 + 1, source);
            let targets = definition(&server, caller, offset).unwrap();
            assert_eq!(targets.len(), 1);
            assert_eq!(server.path_for(&targets[0].uri).as_deref(), Some(provider));
            let document = &server.documents[provider];
            assert_eq!(
                document.offset(targets[0].range.start),
                declarations.find(declaration).unwrap(),
            );
        }

        let complete =
            r"<?php namespace Demo; function edit(Service $service) { $service->start; }";
        server.open_document(caller.to_owned(), 6, complete.into());
        assert!(definition(&server, caller, complete.find("start").unwrap()).is_none());
    }

    #[test]
    fn literal_class_aliases_share_declarations_without_merging_rename_identity() {
        let library = r"<?php
namespace Library;
class Result {}
class Original {
    public static function make(): Result {}
    public static int $counter;
}
";
        let registrations = r"<?php
namespace Bootstrap;
use Library\Original;
class_alias(Original::class, 'PublicApi');
\class_alias(alias: \SecondApi::class, class: 'PublicApi');
\class_alias('Library\\Original', 'StringApi');
\class_alias(\ArrayIterator::class, 'IteratorApi');
if ($flag) { \class_alias(Original::class, 'ConditionalApi'); }
\class_alias(Original::class, 'AmbiguousApi');
\class_alias(\ArrayIterator::class, 'AmbiguousApi');
\class_alias(LoopTwo::class, 'Bootstrap\LoopOne');
\class_alias(LoopOne::class, 'Bootstrap\LoopTwo');
return;
\class_alias(Original::class, 'UnreachableApi');
";
        let source = r"<?php
use PublicApi as Service;
class Child extends SecondApi {}
$first = Service::make();
$second = SecondApi::make();
$third = StringApi::make();
$inherited = Child::make();
echo Service::$counter;
new IteratorApi();
echo $first;
";
        let caller = Path::new("/consumer.php");
        let registration_path = Path::new("/aliases.php");
        let library_path = Path::new("/library.php");
        let mut server = test_server(&[("/library.php", library), ("/consumer.php", source)]);
        let analysis = crate::analysis::analyze(registrations.as_bytes(), true);
        server.index.index_file(
            registration_path.to_owned(),
            false,
            registrations.len() as u64,
            None,
            analysis,
        );

        let location = |server: &Server, marker: &str, within| {
            definition(server, caller, source.find(marker).unwrap() + within)
                .unwrap()
                .remove(0)
        };
        let class = location(&server, "PublicApi as", 0);
        assert_eq!(server.path_for(&class.uri).as_deref(), Some(library_path));
        for (prefix, pos) in [
            ("Service::make", 9),
            ("SecondApi::make", 11),
            ("StringApi::make", 11),
            ("Child::make", 7),
        ] {
            let member = location(&server, prefix, pos);
            assert_eq!(server.path_for(&member.uri).as_deref(), Some(library_path));
            assert_eq!(member.range.start.line, 4);
        }
        let found = type_definition(&server, caller, source.rfind("$first").unwrap() + 1).unwrap();
        assert_eq!(found[0].range.start.line, 2);
        assert_eq!(location(&server, "::$counter", 3).range.start.line, 5);
        let children = server.index.subclass_locations("Library\\Original");
        assert_eq!(children.len(), 1);
        assert_eq!(
            server.index.heritage_at(&children[0]).unwrap().child,
            "child"
        );
        assert_eq!(
            location(&server, "IteratorApi", 0),
            builtin_location(&server, "class:arrayiterator").unwrap()
        );
        for missing in [
            "ConditionalApi",
            "AmbiguousApi",
            "Bootstrap\\LoopOne",
            "UnreachableApi",
        ] {
            assert!(server.index.class_decls(missing).is_empty(), "{missing}");
        }

        server.open_document(registration_path.to_owned(), 1, registrations.to_owned());
        let parameters = |path: &Path, text: &str, marker: &str, name: &str| {
            let document = &server.documents[path];
            serde_json::json!({
                "textDocument": {"uri": server.uri_for(path).unwrap()},
                "position": document.position(text.find(marker).unwrap()),
                "newName": name
            })
        };
        let request = Request::new(
            1i32.into(),
            "textDocument/rename".into(),
            parameters(library_path, library, "Original {", "Updated"),
        );
        let alias_request = Request::new(
            2i32.into(),
            "textDocument/rename".into(),
            parameters(caller, source, "PublicApi as", "Updated"),
        );
        let edit = crate::protocol::handle_request(&mut server, request)
            .response_result
            .unwrap();
        let alias_uri = server.uri_for(registration_path).unwrap();
        let edits = edit["changes"][alias_uri.as_str()].as_array().unwrap();
        assert_eq!(edits.len(), 6, "{edit}");
        assert!(
            edits
                .iter()
                .any(|edit| edit["range"]["start"]["line"] == 5 && edit["newText"] == "Updated")
        );
        assert!(
            crate::protocol::handle_request(&mut server, alias_request)
                .response_result
                .is_err()
        );

        server.open_document(
            "/shadow.php".into(),
            1,
            "<?php namespace Bootstrap; function class_alias($class, $alias) {}".into(),
        );
        assert!(server.index.class_decls("PublicApi").is_empty());
        assert!(server.index.class_decls("SecondApi").is_empty());
        assert_eq!(server.index.class_decls("StringApi").len(), 1);
        server.index.remove(registration_path);
        assert!(server.index.class_decls("StringApi").is_empty());
    }

    #[test]
    fn an_undeclared_runtime_alias_requires_an_explicit_declaration() {
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = Path::new("/consumer.php");
        let service = Path::new("/billing.php");
        let base = Path::new("/facade.php");
        let source = r"<?php
use Facades\App\Billing as Realtime;
Realtime::charge(42);
Realtime::swap(null);
Realtime::hidden();
";
        server.open_document(path.to_owned(), 1, source.into());
        server.open_document(
            service.to_owned(),
            1,
            r"<?php namespace App; class Billing {
                public function charge(int $invoice): int {}
                public function swap() {}
                protected function hidden() {}
            }"
            .into(),
        );
        let targets = |server: &Server, call: &str| {
            let at = source.find(call).unwrap() + "Realtime::".len();
            definition(server, path, at)
                .unwrap_or_default()
                .into_iter()
                .map(|location| server.path_for(&location.uri).unwrap())
                .collect::<Vec<_>>()
        };
        assert!(targets(&server, "Realtime::charge").is_empty());
        server.open_document(
            base.to_owned(),
            1,
            r"<?php namespace Illuminate\Support\Facades; abstract class Facade {
                public static function swap($instance) {}
            }"
            .into(),
        );
        server.open_document(
            "/loader.php".into(),
            1,
            r"<?php namespace Illuminate\Foundation; class AliasLoader {}".into(),
        );
        assert!(targets(&server, "Realtime::charge").is_empty());
        assert!(targets(&server, "Realtime::swap").is_empty());
        assert!(targets(&server, "Realtime::hidden").is_empty());

        let explicit = Path::new("/explicit.php");
        server.open_document(
            explicit.to_owned(),
            1,
            r"<?php namespace Facades\App; class Billing { public static function charge() {} }"
                .into(),
        );
        assert_eq!(targets(&server, "Realtime::charge"), [explicit]);
        assert!(targets(&server, "Realtime::swap").is_empty());
    }

    #[test]
    fn parent_declaration_can_jump_to_an_internal_method() {
        let source = r"<?php
class Bag implements \Countable { public function count(): int { return 0; } }
";
        let path = Path::new("/count.php");
        let server = test_server(&[("/count.php", source)]);
        let target = references::target_at(&server, path, source.find("count(").unwrap()).unwrap();
        let location = parent_methods(&server, &target).unwrap().pop().unwrap();
        let path = server.path_for(&location.uri).unwrap();
        let stub = std::fs::read_to_string(path).unwrap();
        assert!(
            stub.lines()
                .nth(location.range.start.line as usize)
                .unwrap()
                .contains("function count(")
        );
    }

    #[test]
    fn closed_file_definition_uses_its_indexed_range() {
        let project = crate::fixtures::project();
        let root = project.path().canonicalize().unwrap();
        let target = root.join("src/Controller/UserController.php");
        let source = "<?php new \\App\\Controller\\UserController();";
        let caller = Path::new("/caller.php");
        let mut server = test_server(&[("/caller.php", source)]);
        server.index_from_disk(&target);
        let location = server
            .index
            .class_decls("App\\Controller\\UserController")
            .pop()
            .unwrap();
        let expected = server.location(&location).unwrap();
        assert!(expected.range.start.line > 0);
        server.config.max_file_size = 0;
        assert!(server.text(&target).is_none());
        let offset = source.find("UserController").unwrap();
        assert_eq!(
            definition(&server, caller, offset).unwrap().as_slice(),
            std::slice::from_ref(&expected)
        );
        assert_eq!(
            type_definition(&server, caller, offset).unwrap(),
            [expected]
        );
    }

    #[test]
    fn builtin_definitions_open_original_stub_lines() {
        let source = r"<?php namespace App; strlen('x'); new \ArrayIterator(); new \Swoole\Coroutine\Http\Client();";
        let server = test_server(&[("/builtin.php", source)]);
        let mut files = Vec::new();
        for (name, expected) in [
            ("strlen", "function strlen"),
            ("ArrayIterator", "class ArrayIterator"),
            ("Client", "class Client"),
        ] {
            let locations = definition(
                &server,
                Path::new("/builtin.php"),
                source.find(name).unwrap(),
            )
            .unwrap();
            let target = &locations[0];
            let path = server.path_for(&target.uri).unwrap();
            let stub = std::fs::read_to_string(&path).unwrap();
            assert!(
                stub.lines()
                    .nth(target.range.start.line as usize)
                    .unwrap()
                    .contains(expected)
            );
            files.push(path);
        }
        drop(server);
        assert!(files.iter().all(|path| !path.exists()));
    }

    #[test]
    fn css_definition_links_selectors_but_not_hex_colors() {
        let source = r#"<div id="panel" class="card <?= $extra ?> card-<?= $suffix ?>"></div>
<div class="card"></div><i id="face"></i>
<style>@media screen {
  .before { color: <?= $color ?? '}); /*' ?>; }
  #panel .card { color: #face; }
}</style>"#;
        let server = test_server(&[("/template.php", source)]);
        let path = Path::new("/template.php");
        let doc = &server.documents[path];
        for (needle, name, count) in [("#panel", "panel", 1), (".card", "card", 2)] {
            let targets = definition(&server, path, source.find(needle).unwrap() + 3).unwrap();
            assert_eq!(targets.len(), count);
            for target in targets {
                assert_eq!(
                    &source[doc.offset(target.range.start)..doc.offset(target.range.end)],
                    name
                );
            }
        }
        assert!(definition(&server, path, source.find("#face").unwrap() + 3).is_none());
    }

    #[test]
    fn dom_definition_links_to_static_template_attributes() {
        let source = r#"<div id="panel" class="other card"></div>
<?php echo 1; ?>
<div class="card"></div><div class="card <?= $dynamic ?>"></div>
<script>
const data = <?= $data ?? "'/*" ?>;
document.getElementById('panel');
document.querySelectorAll('div.card');
document.querySelectorAll('div.<?= $dynamic ?>card');
const ignored = "document.getElementById('panel')";
</script>"#;
        let server = test_server(&[("/template.php", source)]);
        let path = Path::new("/template.php");
        let doc = &server.documents[path];
        for (needle, expected, count) in [("'panel'", "panel", 1), ("div.card", "card", 3)] {
            let offset = source.find(needle).unwrap() + 5;
            let targets = definition(&server, path, offset).unwrap();
            assert_eq!(targets.len(), count);
            for target in targets {
                assert_eq!(
                    &source[doc.offset(target.range.start)..doc.offset(target.range.end)],
                    expected
                );
            }
        }
        assert!(definition(&server, path, source.find("?>card").unwrap() + 3).is_none());
        assert!(definition(&server, path, source.rfind("'panel'").unwrap() + 2).is_none());
    }

    #[test]
    fn embedded_selector_definition_follows_known_echoes_on_either_side() {
        let source = r#"<div id="panel" class="card">🚀</div>
<style>#pa<?= 'n' ?>el .c<?= 'a' ?>rd { color: #fa<?= 'ce' ?>; }</style>
<script>
document.getElementById('pa<?= 'n' ?>el');
document.querySelector('div.ca<?= 'r' ?>d');
document.getElementById('pa<?= $part ?>el');
</script>"#;
        let server = test_server(&[("/template.php", source)]);
        let path = Path::new("/template.php");
        let doc = &server.documents[path];
        for (needle, delta, expected) in [
            ("#pa<?=", 2, "panel"),
            ("'n' ?>el .", 7, "panel"),
            (".c<?=", 1, "card"),
            ("'a' ?>rd {", 7, "card"),
            ("getElementById('pa<?= 'n' ?>el", 17, "panel"),
            ("'n' ?>el');", 7, "panel"),
            ("div.ca<?=", 5, "card"),
            ("'r' ?>d');", 6, "card"),
        ] {
            let locations = definition(&server, path, source.find(needle).unwrap() + delta)
                .unwrap_or_else(|| panic!("no selector definition for {needle}"));
            assert_eq!(locations.len(), 1, "{needle}");
            let range = locations[0].range;
            assert_eq!(
                &source[doc.offset(range.start)..doc.offset(range.end)],
                expected,
                "{needle}"
            );
        }
        for needle in ["#fa<?=", "pa<?= $part", "$part ?>el"] {
            let cursor = source.find(needle).unwrap() + if needle.starts_with('$') { 9 } else { 2 };
            assert!(definition(&server, path, cursor).is_none(), "{needle}");
        }
    }

    #[test]
    fn embedded_selector_definitions_map_rendered_html_attribute_names() {
        let source = r#"<div>🚀</div><div id="pa<?= 'n' ?>el" class="ca<?= 'r' ?>d <?= 'alpha beta' ?> s<?= '' ?>olo blind-<?= $part ?> keep"></div>
<div id=un<?= 'quoted ' ?>class="avatar"></div>
<div id="<?= ('accent' . (1 + 2)) ?>" ID="ignored"></div>
<style>#panel .card, #unquoted .beta, .solo .keep { color: blue; } #ignored, .blind-guess { color: red; }</style>
<script>
document.getElementById('accent3');
document.querySelector('.alpha');
document.querySelector('.avatar');
document.querySelector('.ca<?= 'r' ?>d');
</script>"#;
        let server = test_server(&[("/template.php", source)]);
        let path = Path::new("/template.php");
        let document = &server.documents[path];
        for (query, within, expected) in [
            ("#panel", 2, "pa<?= 'n' ?>el"),
            (".card", 2, "ca<?= 'r' ?>d"),
            ("#unquoted", 2, "un<?= 'quoted"),
            (".beta", 2, "beta"),
            (".solo", 2, "s<?= '' ?>olo"),
            (".keep", 2, "keep"),
            ("'accent3'", 2, "<?= ('accent' . (1 + 2)) ?>"),
            (".alpha", 2, "alpha"),
            (".avatar", 2, "avatar"),
            ("'.ca<?=", 3, "ca<?= 'r' ?>d"),
        ] {
            let locations = definition(&server, path, source.find(query).unwrap() + within)
                .unwrap_or_else(|| panic!("no selector definition for {query}"));
            assert_eq!(locations.len(), 1, "{query}: {locations:?}");
            let range = locations[0].range;
            assert_eq!(
                &source[document.offset(range.start)..document.offset(range.end)],
                expected,
                "{query}"
            );
        }
        for query in ["#ignored", ".blind-guess"] {
            let offset = source.find(query).unwrap() + 2;
            assert!(definition(&server, path, offset).is_none(), "{query}");
        }
    }

    #[test]
    fn definition_of_member_use_points_at_the_declaration() {
        let source = "<?php\nclass Service {\n    public function run(): void {}\n}\nfunction call(Service $s) { $s->run(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "run", 1);
        let locations = definition(&server, Path::new("/a.php"), offset).expect("definition");
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].range.start.line, 2);
    }

    #[test]
    fn variable_type_definition_tracks_unions_and_scope() {
        let source = r"<?php
class User {}
class Guest {}
function read(User|Guest $item) {
    $capture = function () use ($item) { return $item; };
    $shadow = fn (Guest $item) => $item;
    $item = new User();
    return $item;
}
";
        let path = Path::new("/variables.php");
        let server = test_server(&[("/variables.php", source)]);
        for (needle, expected) in [
            ("return $item; };", vec![1, 2]),
            ("=> $item;", vec![2]),
            ("return $item;\n", vec![1]),
        ] {
            let offset = source.find(needle).unwrap() + needle.find("$item").unwrap() + 1;
            let hits = type_definition(&server, path, offset).unwrap();
            assert_eq!(
                hits.iter()
                    .map(|hit| hit.range.start.line)
                    .collect::<Vec<_>>(),
                expected,
                "{needle}"
            );
        }
    }

    #[test]
    fn type_definition_uses_inferred_call_returns() {
        let library = r"<?php
namespace Lib;
class User {}
class Guest {}
/** @template T */
class Box {
    /** @return T|Guest */
    public function pick() {}
}
/** @return Box<User> */
function users() { return new Box(); }
";
        let source = r"<?php
namespace App;
use function Lib\users;
$box = users();
$box->pick();
";
        let path = Path::new("/caller.php");
        let server = test_server(&[("/caller.php", source), ("/library.php", library)]);
        for (call, expected) in [("users()", vec![5]), ("pick()", vec![2, 3])] {
            let hits = type_definition(&server, path, source.find(call).unwrap()).unwrap();
            assert_eq!(
                hits.iter()
                    .map(|hit| hit.range.start.line)
                    .collect::<Vec<_>>(),
                expected
            );
            assert!(
                hits.iter()
                    .all(|hit| server.path_for(&hit.uri).as_deref()
                        == Some(Path::new("/library.php")))
            );
        }
    }

    #[test]
    fn type_definition_projects_native_and_magic_properties() {
        let source = r"<?php
class User {}
class Guest {}
/**
 * @template T
 * @property-read T|Guest $selected
 */
class Box {
    /** @var T */
    public static object $shared;
    public DateTime $date;
}
/** @extends Box<User> */
class UserBox extends Box {}
function run(?UserBox $box) {
    $box?->selected;
    UserBox::$shared;
    $box?->date;
}
";
        let path = Path::new("/box.php");
        let server = test_server(&[("/box.php", source)]);
        let selected = type_definition(&server, path, source.rfind("selected").unwrap()).unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|hit| hit.range.start.line)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        let shared = type_definition(&server, path, source.rfind("$shared").unwrap() + 1).unwrap();
        assert_eq!(shared[0].range.start.line, 1);
        let date = type_definition(&server, path, source.rfind("date").unwrap()).unwrap();
        let stub = std::fs::read_to_string(server.path_for(&date[0].uri).unwrap()).unwrap();
        assert!(
            stub.lines()
                .nth(date[0].range.start.line as usize)
                .unwrap()
                .contains("class DateTime ")
        );
    }

    #[test]
    fn definition_projects_a_template_mixin() {
        let source = r"<?php
class Item { public function label(): string {} }
/**
 * @template T
 * @mixin T
 */
class Proxy {}
/** @param Proxy<Item> $proxy */
function run(Proxy $proxy) { $proxy->label(); }
";
        let path = Path::new("/proxy.php");
        let server = test_server(&[("/proxy.php", source)]);
        let locations = definition(&server, path, source.rfind("label").unwrap()).unwrap();
        assert_eq!(locations.len(), 1);
        let document = &server.documents[path];
        assert_eq!(
            locations[0].range.start,
            document.position(source.find("label").unwrap())
        );
    }

    #[test]
    fn definition_of_a_chained_call_points_to_its_phpdoc_method() {
        let library = r"<?php
/**
 * @method static self make()
 * @method bool check()
 */
class Box {}
";
        let source = "<?php Box::make()->check();";
        let path = Path::new("/caller.php");
        let server = test_server(&[("/caller.php", source), ("/library.php", library)]);
        let locations = definition(&server, path, source.find("check").unwrap()).unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(
            server.path_for(&locations[0].uri).as_deref(),
            Some(Path::new("/library.php"))
        );
        assert_eq!(locations[0].range.start.line, 3);
        assert_eq!(
            locations[0].range.end.character - locations[0].range.start.character,
            5
        );
    }

    #[test]
    fn callback_members_resolve_from_live_inherited_phpdoc_types() {
        let library = r"<?php
class User { public function name(): string { return ''; } }
class Other { public function name(): string { return ''; } }
/** @template T */
class Collection {
    /** @param callable(T): string $callback */
    public function map(callable $callback) {}
}
/** @extends Collection<User> */
class Users extends Collection {}
";
        let source = r"<?php
function labels(Users $users) {
    $users->map(callback: fn ($item) => $item->name());
    $users->map(function ($item) {
        $alias = $item;
        $alias->name();
        $alias = new Other();
        $alias->name();
    });
}
";
        let path = Path::new("/caller.php");
        let mut server = test_server(&[("/caller.php", source)]);
        let first = offset_of(source, "->name", 0) + 2;
        assert!(definition(&server, path, first).is_none());
        server.open_document(PathBuf::from("/library.php"), 1, library.to_owned());
        for (call, declaration_line) in [(0, 1), (1, 1), (2, 2)] {
            let offset = offset_of(source, "->name", call) + 2;
            let hits = definition(&server, path, offset).expect("callback member definition");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].range.start.line, declaration_line);
        }
    }

    #[test]
    fn definition_of_magic_property_points_at_inherited_phpdoc_name() {
        let source = "<?php\nclass Child extends Base {}\nfunction read(?Child $x) { $x?->label; Child::$label; $x->native; }\n";
        let library = "<?php\n/**\n * @property-read 形状<😀> $label description\n * @property string $native\n */\nclass Base { public int $native; }\n";
        let path = Path::new("/consumer.php");
        let mut server = test_server(&[("/consumer.php", source), ("/library.php", library)]);
        let library_path = Path::new("/library.php");
        let document = &server.documents[library_path];
        let start = library.find("$label").unwrap();
        let expected = Location::new(
            server.uri_for(library_path).unwrap(),
            lsp_types::Range::new(
                document.position(start),
                document.position(start + "$label".len()),
            ),
        );
        let native = definition(&server, path, source.find("->native").unwrap() + 2).unwrap();
        assert_eq!(
            native[0].range.start,
            document.position(library.rfind("$native").unwrap())
        );
        // Navigation uses the stored UTF-16 range even without access to the target source.
        server.documents.remove(library_path);
        let magic = definition(&server, path, source.find("->label").unwrap() + 2).unwrap();
        assert_eq!(magic, [expected]);
        assert!(definition(&server, path, source.find("$label").unwrap()).is_none());
    }

    #[test]
    fn definition_of_class_parameter_points_at_its_class() {
        let source = "<?php\nclass Service {}\nfunction call(Service $s) {}\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "Service", 1);
        let locations = definition(&server, Path::new("/a.php"), offset).expect("definition");
        assert_eq!(locations[0].range.start.line, 1);
    }

    #[test]
    fn type_definition_of_a_parameter_points_at_the_class() {
        let source = "<?php\nclass Service {}\nfunction call(Service $s) { $s = $s; }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "$s", 1) + 1;
        let locations = type_definition(&server, Path::new("/a.php"), offset).expect("type");
        assert_eq!(locations[0].range.start.line, 1);
    }

    #[test]
    fn handle_answers_definition_requests() {
        use lsp_server::RequestId;

        let source = "<?php\nclass Service {}\nfunction f(Service $s) {}\n";
        let mut server = test_server(&[("/a.php", source)]);
        let uri = server.uri_for(Path::new("/a.php")).unwrap();
        let request = Request {
            id: RequestId::from(3),
            method: r::GotoDefinition::METHOD.to_owned(),
            params: serde_json::json!({
                "textDocument": {"uri": uri.as_str()},
                "position": {"line": 2, "character": 11}
            }),
        };
        let response = handle(&mut server, &request).expect("definition handled");
        let value = response.response_result.expect("result");
        assert!(value.get("uri").is_some());
        assert_eq!(value["range"]["start"]["line"], 1);
    }

    #[test]
    fn implementation_lists_subclasses() {
        let source = "<?php\ninterface Runner {}\nclass Fast implements Runner {}\nclass Slow implements Runner {}\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "Runner", 0);
        let locations =
            implementation(&server, Path::new("/a.php"), offset).expect("implementation");
        assert_eq!(locations.len(), 2);
    }

    #[test]
    fn implementation_lists_method_overrides() {
        let source = "<?php\nclass Base { public function run() {} }\nclass Child extends Base { public function run() {} }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "run", 0);
        let locations =
            implementation(&server, Path::new("/a.php"), offset).expect("implementation");
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].range.start.line, 2);
    }
}
