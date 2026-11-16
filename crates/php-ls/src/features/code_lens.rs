//! Resolve navigation lenses on demand so listing a file's lenses does no
//! workspace reference search.

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{CodeLens, CodeLensParams, Command, Location, Uri, request as r};
use serde::{Deserialize, Serialize};

use crate::analysis::DeclKind;
use crate::features::{cancelled, definition, null, ok, params, references};
use crate::server::Server;

#[derive(Clone, Copy, Deserialize, Serialize)]
enum Kind {
    References,
    Implementations,
    Overrides,
    Parent,
    TraitUsers,
}

#[derive(Deserialize, Serialize)]
struct Anchor {
    uri: Uri,
    version: i32,
    offset: u32,
    kind: Kind,
}

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    match request.method.as_str() {
        r::CodeLensRequest::METHOD => {
            let Some(input) = params::<CodeLensParams>(request) else {
                return Some(null(request));
            };
            Some(ok(request, list(server, input.text_document.uri)))
        }
        r::CodeLensResolve::METHOD => {
            let Some(mut lens) = params::<CodeLens>(request) else {
                return Some(null(request));
            };
            lens.command = resolve(server, &lens);
            Some(if server.is_cancelled() {
                cancelled(request)
            } else {
                ok(request, lens)
            })
        }
        _ => None,
    }
}

fn list(server: &Server, uri: Uri) -> Vec<CodeLens> {
    if server.config.code_lens_command.is_none() {
        return Vec::new();
    }
    let Some(path) = server.path_for(&uri) else {
        return Vec::new();
    };
    let (Some(doc), Some(analysis)) = (server.documents.get(&path), server.analyses.get(&path))
    else {
        return Vec::new();
    };
    let mut lenses = Vec::new();
    for decl in &analysis.decls {
        let extra: &[Kind] = match decl.kind {
            DeclKind::Interface => &[Kind::Implementations],
            DeclKind::Trait => &[Kind::TraitUsers],
            DeclKind::Class if decl.detail.starts_with("abstract ") => &[Kind::Implementations],
            DeclKind::Method => &[Kind::Overrides, Kind::Parent],
            _ => &[],
        };
        for kind in std::iter::once(Kind::References).chain(extra.iter().copied()) {
            let range = server.range(&path, decl.name_span.start, decl.name_span.end);
            lenses.push(CodeLens {
                range: lsp_types::Range::new(range.start, range.start),
                command: None,
                data: serde_json::to_value(Anchor {
                    uri: uri.clone(),
                    version: doc.version,
                    offset: decl.name_span.start,
                    kind,
                })
                .ok(),
            });
        }
    }
    lenses
}

fn resolve(server: &Server, lens: &CodeLens) -> Option<Command> {
    let command = server.config.code_lens_command.as_ref()?;
    let anchor: Anchor = serde_json::from_value(lens.data.clone()?).ok()?;
    let path = server.path_for(&anchor.uri)?;
    let doc = server.documents.get(&path)?;
    if doc.version != anchor.version {
        return None;
    }
    let offset = anchor.offset as usize;
    let target = references::target_at(server, &path, offset)?;
    let locations: Vec<Location> = match anchor.kind {
        Kind::References => {
            references::locations(server, &references::find(server, &target, false, false))
        }
        Kind::Implementations | Kind::Overrides => {
            definition::implementation(server, &path, offset).unwrap_or_default()
        }
        Kind::Parent => definition::parent_methods(server, &target).unwrap_or_default(),
        Kind::TraitUsers => {
            let references::Target::Class(fqn) = target else {
                return None;
            };
            let mut users = Vec::new();
            let mut seen = std::collections::HashSet::from([fqn.to_lowercase()]);
            let mut traits = vec![fqn];
            while let Some(name) = traits.pop() {
                for location in server.index.subclass_locations(&name) {
                    let Some(edge) = server.index.heritage_at(&location) else {
                        continue;
                    };
                    if edge.kind != crate::analysis::HeritageKind::UsesTrait
                        || !seen.insert(edge.child.clone())
                    {
                        continue;
                    }
                    users.push(edge.child.clone());
                    if server
                        .index
                        .class_decls(&edge.child)
                        .iter()
                        .any(|location| {
                            server
                                .index
                                .decl(location)
                                .is_some_and(|decl| decl.kind == DeclKind::Trait)
                        })
                    {
                        traits.push(edge.child.clone());
                    }
                }
            }
            let hits = definition::child_decl_hits(server, &users);
            references::locations(server, &hits)
        }
    };
    let (singular, plural) = match anchor.kind {
        Kind::References => ("reference", "references"),
        Kind::Implementations => ("implementation", "implementations"),
        Kind::Overrides => ("override", "overrides"),
        Kind::Parent => ("parent method", "parent methods"),
        Kind::TraitUsers => ("trait user", "trait users"),
    };
    let count = locations.len();
    Some(Command::new(
        format!("{count} {}", if count == 1 { singular } else { plural }),
        command.clone(),
        Some(vec![
            serde_json::json!(anchor.uri),
            serde_json::json!(doc.position(offset)),
            serde_json::json!(locations),
        ]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_navigation_and_drops_stale_lenses() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("/lens.php");
        let source = "<?php\ninterface Task { function run(); }
trait Helper {}
trait Nested { use Helper; }
class Job implements Task { use Nested; function run() {} }
(new Job)->run();";
        server.open_document(path.clone(), 1, source.into());
        let uri = server.uri_for(&path).unwrap();
        assert!(list(&server, uri.clone()).is_empty());
        server.config.code_lens_command = Some("editor.action.showReferences".into());
        let lenses = list(&server, uri);
        assert!(lenses.iter().all(|lens| lens.command.is_none()));
        let titles: Vec<_> = lenses
            .iter()
            .filter_map(|lens| resolve(&server, lens))
            .map(|cmd| cmd.title)
            .collect();
        for expected in [
            "1 implementation",
            "1 override",
            "1 parent method",
            "2 trait users",
            "1 reference",
        ] {
            assert!(titles.iter().any(|title| title == expected), "{titles:?}");
        }
        server.open_document(path, 2, source.into());
        assert!(lenses.iter().all(|lens| resolve(&server, lens).is_none()));
    }
}
