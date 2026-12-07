//! Reports deprecated symbols resolved against the published workspace.

use std::collections::HashSet;

use lsp_types::{Diagnostic, DiagnosticSeverity, DiagnosticTag, NumberOrString, Range};

use crate::analysis::deprecation::{self, Notice};
use crate::analysis::types::{TypeRef, class_of};
use crate::analysis::{FileAnalysis, MemberRef, NameRef, RefKind, resolve::name_text};
use crate::features::{references, util};
use crate::server::Server;

pub(super) fn check(
    server: &Server,
    range: &impl Fn(u32, u32) -> Range,
    analysis: &FileAnalysis,
    out: &mut Vec<Diagnostic>,
) {
    let mut seen = HashSet::new();
    let names = analysis
        .name_refs
        .iter()
        .filter(|reference| !reference.is_import)
        .filter_map(|reference| {
            Some((
                reference.name.span,
                name_text(&reference.name),
                named(server, analysis, reference)?,
            ))
        });
    let members = analysis.member_refs.iter().filter_map(|reference| {
        Some((
            reference.span,
            reference.name.as_ref(),
            member(server, reference)?,
        ))
    });
    for (span, name, notice) in names.chain(members) {
        if span.start == span.end || !seen.insert((span.start, span.end)) {
            continue;
        }
        let mut message = format!("{name} is deprecated");
        if let Some(since) = notice.since {
            message.push_str(" since ");
            message.push_str(since);
        }
        if let Some(detail) = notice.message {
            message.push_str(". ");
            message.push_str(detail);
        }
        out.push(Diagnostic {
            range: range(span.start, span.end),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(NumberOrString::String("deprecated-symbol".to_owned())),
            source: Some("php-analyzer".to_owned()),
            message,
            tags: Some(vec![DiagnosticTag::DEPRECATED]),
            ..Diagnostic::default()
        });
    }
}

fn named<'a>(
    server: &'a Server,
    analysis: &FileAnalysis,
    reference: &NameRef,
) -> Option<Notice<'a>> {
    let context = analysis.contexts.get(reference.ctx as usize)?;
    let candidates = match reference.kind {
        RefKind::Class => vec![context.class_name(&reference.name)],
        RefKind::Function => context.function_candidates(&reference.name),
        RefKind::Const => context.const_candidates(&reference.name),
    };
    for name in candidates {
        let declarations = match reference.kind {
            RefKind::Class => server.index.class_decls(&name),
            RefKind::Function => server.index.function_decls(&name),
            RefKind::Const => server.index.constant_decls(&name),
        };
        if let [location] = declarations.as_slice() {
            return server.index.file_for(location)?.deprecation(location.index);
        }
        if !declarations.is_empty() {
            return None;
        }
        match reference.kind {
            RefKind::Class => {
                if let Some(class) = server
                    .index
                    .builtins
                    .class(server.index.canonical_class(&name))
                {
                    return deprecation::builtin(class.deprecated, None);
                }
            }
            RefKind::Function => {
                if let Some(function) = server.index.builtins.function(&name) {
                    return deprecation::builtin(function.deprecated, function.doc);
                }
            }
            RefKind::Const => {
                if let Some(constant) = server.index.builtins.constant(&name) {
                    return deprecation::builtin(constant.deprecated, constant.doc);
                }
            }
        }
    }
    None
}

fn member<'a>(server: &'a Server, reference: &MemberRef) -> Option<Notice<'a>> {
    let receiver = references::receiver_type(
        server,
        &reference.receiver,
        reference.enclosing_class.as_deref(),
    )?;
    let mut notice = None;
    for branch in receiver.alternatives() {
        if *branch == TypeRef::Scalar("null") {
            continue;
        }
        let class = class_of(branch)?;
        let candidate = match util::member_target(server, &class, reference.kind, &reference.name)?
        {
            util::MemberTarget::Project(location) => server
                .index
                .file_for(&location)?
                .deprecation(location.index),
            util::MemberTarget::Builtin(member) => {
                deprecation::builtin(member.deprecated, member.doc)
            }
        }?;
        notice = notice.or(Some(candidate));
    }
    notice
}
