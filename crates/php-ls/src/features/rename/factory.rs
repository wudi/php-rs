use std::path::Path;

use super::{
    DeclLocation, FileIndex, ForwardingBuiltin, ParameterEdits, Server, WorkspaceIndex,
    selected_function,
};
use crate::analysis::{symbols::callable_name_hash, types::selected_builtin_function};

pub(super) fn contains(index: &WorkspaceIndex, path: &Path, start: u32) -> bool {
    index
        .file(path)
        .and_then(|file| file.factories.factory(start))
        .is_some()
}

pub(super) fn parameter_uses(
    server: &Server,
    path: &Path,
    start: u32,
    old: &str,
    new: Option<&str>,
) -> Result<ParameterEdits, &'static str> {
    if !server.parameter_rename_index_ready() {
        return Err("factory closure rename requires a complete workspace index");
    }
    let index = &server.index;
    let file = index.file(path).ok_or("the factory file is unavailable")?;
    let ordinal = file
        .factories
        .factory(start)
        .ok_or("the factory is unavailable")?;
    let decl = &file.decls[ordinal];
    let location = DeclLocation {
        path: file.path.clone(),
        index: ordinal,
    };
    if file.vendor || selected_function(index, &[decl.fqn.as_str()]).as_ref() != Some(&location) {
        return Err("the factory is in a dependency or its declaration is ambiguous");
    }
    let hash = callable_name_hash(&decl.fqn);
    for (ordinal, file) in index.files().enumerate() {
        check_cancelled(server, ordinal)?;
        if file.factories.indirect || file.callable_string_hashes.binary_search(&hash).is_ok() {
            return Err("the factory may be invoked indirectly");
        }
        for include in &file.factories.includes {
            if index.file(include).is_none()
                && !include
                    .canonicalize()
                    .ok()
                    .and_then(|path| crate::uri::from_path(&path))
                    .and_then(|uri| server.path_for(&uri))
                    .is_some_and(|path| index.file(&path).is_some())
            {
                return Err("an include target is outside the index");
            }
        }
        // A syntactically immediate call can still invoke a function name
        // returned as a string. Its provider must construct a fresh closure.
        for (reference, invocation) in &file.factories.calls {
            let candidates = function_candidates(file, *reference as usize)?;
            let is_factory = selected_function(index, &candidates).is_some_and(|location| {
                index.file_for(&location).is_some_and(|provider| {
                    provider
                        .factories
                        .declarations
                        .iter()
                        .any(|entry| entry.1 as usize == location.index)
                })
            });
            if !is_factory {
                return Err("an immediate invocation may call the factory indirectly");
            }
            if invocation
                .forwarded_by
                .iter()
                .any(|hop| !hop.is_active(index))
            {
                return Err("a factory closure forwarder does not resolve to the native function");
            }
        }
    }
    check_current_files(server)?;

    let mut edits = ParameterEdits::new();
    for (ordinal, (file, reference)) in index.function_references(&decl.fqn).enumerate() {
        check_cancelled(server, ordinal)?;
        if file.name_refs[reference].is_import {
            continue;
        }
        let candidates = function_candidates(file, reference)?;
        match selected_function(index, &candidates) {
            Some(selected) if selected == location => {}
            Some(_) => continue,
            None if selected_builtin_function(index, &candidates).is_some() => continue,
            None => return Err("a possible factory reference is ambiguous"),
        }
        let invocation = file
            .factories
            .invocation(reference)
            .ok_or("a factory result can escape its call site")?;
        if invocation.opaque_unpack {
            return Err("a factory closure is invoked with opaque unpacked arguments");
        }
        if new.is_some_and(|name| {
            name != old && invocation.labels.iter().any(|label| label.name == name)
        }) {
            return Err("a factory closure call already uses the new parameter name");
        }
        let matching = invocation.labels.iter().filter(|label| label.name == old);
        if old != "callback"
            && new == Some("callback")
            && invocation
                .forwarded_by
                .last()
                .is_some_and(|hop| hop.builtin == ForwardingBuiltin::CallUserFunc)
            && matching.clone().next().is_some()
        {
            return Err("the new parameter name would bind the native forwarder's callback");
        }
        if matching
            .clone()
            .filter(|label| !label.repeated)
            .take(2)
            .count()
            > 1
        {
            return Err("a factory closure call supplies the same named argument more than once");
        }
        for label in matching {
            if file.vendor {
                return Err("a named factory closure call is in a dependency");
            }
            edits
                .entry(file.path.clone())
                .or_default()
                .push((label.span, label.written().to_owned()));
        }
    }
    Ok(edits)
}

pub(super) fn check_current_files(server: &Server) -> Result<(), &'static str> {
    for (ordinal, file) in server.index.files().enumerate() {
        check_cancelled(server, ordinal)?;
        if !file.complete_syntax || !file.is_current() {
            return Err("a workspace file has syntax errors or changed since indexing");
        }
    }
    Ok(())
}

fn function_candidates(file: &FileIndex, reference: usize) -> Result<Vec<String>, &'static str> {
    let reference = file
        .name_refs
        .get(reference)
        .ok_or("a factory reference is unavailable")?;
    let context = file
        .contexts
        .get(reference.ctx as usize)
        .ok_or("a factory reference has no namespace")?;
    Ok(context.function_candidates(&reference.name))
}

fn check_cancelled(server: &Server, ordinal: usize) -> Result<(), &'static str> {
    if ordinal.is_multiple_of(64) {
        server.check_cancelled();
        if server.is_cancelled() {
            return Err("rename cancelled");
        }
    }
    Ok(())
}
