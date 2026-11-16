//! Suggest variable lookups for the debugger's stopped stack frame.

use std::collections::HashSet;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{InlineValue, InlineValueParams, InlineValueVariableLookup, request as r};

use crate::features::{null, ok, params};
use crate::server::Server;

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::InlineValueRequest::METHOD {
        return None;
    }
    let Some(input) = params::<InlineValueParams>(request) else {
        return Some(null(request));
    };
    Some(ok(request, values(server, &input)))
}

fn values(server: &Server, input: &InlineValueParams) -> Vec<InlineValue> {
    let Some(path) = server.path_for(&input.text_document.uri) else {
        return Vec::new();
    };
    let (Some(document), Some(analysis)) =
        (server.documents.get(&path), server.analyses.get(&path))
    else {
        return Vec::new();
    };
    let stop = document.offset(input.context.stopped_location.end) as u32;
    let frame = analysis
        .scopes
        .iter()
        .rposition(|scope| scope.span.start <= stop && stop < scope.span.end)
        .unwrap_or(0);
    let start = document.offset(input.range.start) as u32;
    let end = document.offset(input.range.end) as u32;
    let mut occurrences: Vec<_> = analysis
        .vars
        .iter()
        .filter(|var| {
            var.scope == frame && var.span.start >= start && var.span.end <= end && var.at <= stop
        })
        .collect();
    occurrences.sort_unstable_by_key(|var| var.span.start);
    let mut seen = HashSet::new();
    let mut lookups = Vec::new();
    for var in occurrences.into_iter().rev() {
        if seen.insert(&var.name) {
            lookups.push(
                InlineValueVariableLookup {
                    range: server.range(&path, var.span.start, var.span.end),
                    variable_name: Some(format!("${}", var.name)),
                    case_sensitive_lookup: true,
                }
                .into(),
            );
        }
    }
    lookups.reverse();
    lookups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_variables_in_the_stopped_frame_are_suggested() {
        let (connection, _) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::path::PathBuf::from("/inline.php");
        let source = "<?php\n$global = 1;\nfunction run($param) {\n  $local = $param;\n  $fn = fn ($other) => $other;\n  echo $local;\n  $future = 1;\n}";
        server.open_document(path.clone(), 1, source.into());
        let params = serde_json::from_value(serde_json::json!({
            "textDocument": {"uri": server.uri_for(&path).unwrap()},
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 7, "character": 1}},
            "context": {"frameId": 1, "stoppedLocation": {
                "start": {"line": 5, "character": 2}, "end": {"line": 5, "character": 14}
            }}
        }))
        .unwrap();
        let result = values(&server, &params);
        let names: Vec<_> = result
            .iter()
            .map(|value| match value {
                InlineValue::VariableLookup(value) => value.variable_name.as_deref().unwrap(),
                _ => panic!("expected variable lookup"),
            })
            .collect();
        assert_eq!(names, ["$param", "$fn", "$local"]);
    }
}
