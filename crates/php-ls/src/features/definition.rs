//! `textDocument/definition`, `declaration`, `typeDefinition` and
//! `implementation`.
//!
//! Definition and declaration share one resolution path: the symbol under the
//! cursor is resolved to a declaration (or reports nothing for builtins).
//! Type definition maps a value to the class of its declared type, and
//! implementation walks heritage edges and member overrides.

use std::collections::VecDeque;
use std::path::Path;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{GotoDefinitionParams, GotoDefinitionResponse, Location, request as r};

use crate::analysis::index::DeclLocation;
use crate::analysis::types;
use crate::analysis::{DeclKind, FileAnalysis, MemberKind, docblock};
use crate::features::references::{self, FileData, Hit, Target};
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
    let Some((path, offset)) = references::cursor(server, &params.text_document_position_params)
    else {
        return Some(null(request));
    };
    let locations = match method {
        r::GotoImplementation::METHOD => implementation(server, &path, offset),
        r::GotoTypeDefinition::METHOD => type_definition(server, &path, offset),
        _ => definition(server, &path, offset),
    };
    let Some(mut locations) = locations else {
        return Some(null(request));
    };
    locations.sort_by(|a, b| {
        a.uri
            .as_str()
            .cmp(b.uri.as_str())
            .then_with(|| references::range_key(&a.range).cmp(&references::range_key(&b.range)))
    });
    locations.dedup();
    if locations.is_empty() {
        return Some(null(request));
    }
    let response = if locations.len() == 1 {
        GotoDefinitionResponse::Scalar(locations.remove(0))
    } else {
        GotoDefinitionResponse::Array(locations)
    };
    Some(ok(request, response))
}

fn definition(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    let target = references::target_at(server, path, offset)?;
    let hits = references::declaration_hits(server, &target);
    Some(references::locations(server, &hits)).filter(|locations| !locations.is_empty())
}

/// The class of the value under the cursor.
fn type_definition(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    let analysis = server.analyses.get(path)?;
    if let Some(var) = util::var_at(analysis, offset) {
        let function = enclosing_function(analysis, offset);
        let class = infer_var_class(analysis, function, &var.name)?;
        return class_locations(server, &class);
    }
    if let Some(index) = util::decl_at(analysis, offset) {
        let decl = analysis.decls.get(index)?;
        let class = match decl.kind {
            DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
                return class_locations(server, &decl.fqn);
            }
            DeclKind::Function | DeclKind::Method => decl
                .return_type
                .as_deref()
                .and_then(|text| class_from_text(analysis, decl.ctx, text)),
            DeclKind::Property | DeclKind::ClassConst | DeclKind::EnumCase => decl
                .type_text
                .as_deref()
                .and_then(|text| class_from_text(analysis, decl.ctx, text)),
            DeclKind::Constant => None,
        };
        return class.and_then(|class| class_locations(server, &class));
    }
    if let Some(reference) = util::member_ref_at(analysis, offset) {
        let file = FileData::from_analysis(path, analysis);
        let target = references::resolve_member(server, &file, reference)?;
        if let Target::Member { location, .. } = target {
            let class = member_type(server, &location)?;
            return class_locations(server, &class);
        }
        return None;
    }
    if util::name_ref_at(analysis, offset).is_some() {
        if let Some(Target::Class(fqn)) = references::target_at(server, path, offset) {
            return class_locations(server, &fqn);
        }
    }
    None
}

fn implementation(server: &Server, path: &Path, offset: usize) -> Option<Vec<Location>> {
    let target = references::target_at(server, path, offset)?;
    match target {
        Target::Class(fqn) => {
            let children = descendants(server, &fqn.to_lowercase());
            let hits = child_decl_hits(server, &children);
            Some(references::locations(server, &hits)).filter(|locations| !locations.is_empty())
        }
        Target::Member { location, kind, .. } => {
            if kind != MemberKind::Method {
                return None;
            }
            let decl = server.index.decl(&location)?;
            let container = decl.container.clone()?;
            let name = decl.name.clone();
            let mut hits = Vec::new();
            for child in descendants(server, &container) {
                for location in server.index.member_decls(&child, MemberKind::Method, &name) {
                    if let Some(decl) = server.index.decl(&location) {
                        hits.push(Hit {
                            path: location.path.clone(),
                            span: decl.name_span,
                            write: false,
                            declaration: true,
                        });
                    }
                }
            }
            Some(references::locations(server, &hits)).filter(|locations| !locations.is_empty())
        }
        _ => None,
    }
}

/// Transitively declared subclasses/interfaces of `root` (lowercase FQNs).
fn descendants(server: &Server, root: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut queue = VecDeque::from([root.to_owned()]);
    while let Some(current) = queue.pop_front() {
        for location in server.index.subclass_locations(&current) {
            if let Some(edge) = server.index.heritage_at(&location) {
                if !result.contains(&edge.child) {
                    result.push(edge.child.clone());
                    queue.push_back(edge.child.clone());
                }
            }
        }
    }
    result.sort();
    result
}

fn child_decl_hits(server: &Server, children: &[String]) -> Vec<Hit> {
    children
        .iter()
        .flat_map(|child| server.index.class_decls(child))
        .filter_map(|location| {
            let decl = server.index.decl(&location)?;
            Some(Hit {
                path: location.path.clone(),
                span: decl.name_span,
                write: false,
                declaration: false,
            })
        })
        .collect()
}

fn class_locations(server: &Server, fqn: &str) -> Option<Vec<Location>> {
    let hits: Vec<Hit> = server
        .index
        .class_decls(fqn)
        .into_iter()
        .filter_map(|location| {
            let decl = server.index.decl(&location)?;
            Some(Hit {
                path: location.path.clone(),
                span: decl.name_span,
                write: false,
                declaration: true,
            })
        })
        .collect();
    Some(references::locations(server, &hits)).filter(|locations| !locations.is_empty())
}

fn class_from_text(analysis: &FileAnalysis, ctx: u32, text: &str) -> Option<String> {
    types::class_from_type_text(text, analysis.contexts.get(ctx as usize)?)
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

fn infer_var_class(analysis: &FileAnalysis, function: Option<usize>, name: &str) -> Option<String> {
    if let Some(class) = types::infer_var_class(analysis, function, name) {
        return Some(class);
    }
    let decl = function.and_then(|index| analysis.decls.get(index))?;
    let doc = docblock::parse(decl.doc.as_deref()?);
    let context = analysis.contexts.get(decl.ctx as usize)?;
    doc.params
        .iter()
        .find(|param| param.name == name)
        .and_then(|param| types::class_from_type_text(&param.type_text, context))
}

/// The innermost function-like declaration whose span contains `offset`.
fn enclosing_function(analysis: &FileAnalysis, offset: usize) -> Option<usize> {
    analysis
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| {
            matches!(decl.kind, DeclKind::Function | DeclKind::Method)
                && decl.span.start as usize <= offset
                && offset < decl.span.end as usize
        })
        .min_by_key(|(_, decl)| decl.span.end - decl.span.start)
        .map(|(index, _)| index)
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
    fn definition_of_member_use_points_at_the_declaration() {
        let source = "<?php\nclass Service {\n    public function run(): void {}\n}\nfunction call(Service $s) { $s->run(); }\n";
        let server = test_server(&[("/a.php", source)]);
        let offset = offset_of(source, "run", 1);
        let locations = definition(&server, Path::new("/a.php"), offset).expect("definition");
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].range.start.line, 2);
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
