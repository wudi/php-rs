//! Analyze local and argument-dependent type jumps on demand without holding call facts
//! for all workspace files or blocking the server's message loop.

use super::{Server, bounded};
use crate::analysis::{AnalysisOptions, FileAnalysis};
use crate::analysis::{CallForm, IndexedRecords, MemberCallForm, index::FileIndex};
use crate::document::LineIndex;
use crate::features::{definition, null, params, references, rename};
use crossbeam_channel::{Receiver, Sender};
use lsp_server::{ErrorCode, Request, RequestId, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    GotoDefinitionParams, Range, ReferenceParams, RenameParams, TextDocumentPositionParams,
    request as r,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::SystemTime;

const QUEUE_CAPACITY: usize = 16;
const CACHE_FILES: usize = 4;
const CACHE_SOURCE_BYTES: u64 = 1024 * 1024;

#[derive(Clone)]
struct Key {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
    options: AnalysisOptions,
    records: Weak<IndexedRecords>,
}

impl Key {
    fn new(file: &FileIndex, options: AnalysisOptions) -> Option<Self> {
        Some(Self {
            path: file.path.clone(),
            len: file.len,
            modified: file.modified?,
            options,
            records: file.records_identity(),
        })
    }

    fn matches(&self, other: &Self) -> bool {
        self.path == other.path
            && self.len == other.len
            && self.modified == other.modified
            && self.options == other.options
            && Weak::ptr_eq(&self.records, &other.records)
    }

    fn is_current(&self, server: &Server) -> bool {
        !server.documents.contains_key(&self.path)
            && self.options == AnalysisOptions::from(&server.config)
            && self.len <= server.config.max_file_size
            && server.index.file(&self.path).is_some_and(|file| {
                file.has_records(&self.records)
                    && !file.is_stale(self.len, Some(self.modified))
                    && file.matches_disk()
            })
    }
}

pub(crate) struct Snapshot {
    key: Key,
    pub(crate) text: String,
    pub(crate) lines: LineIndex,
    pub(crate) analysis: FileAnalysis,
}

impl Snapshot {
    pub(crate) fn range(&self, span: php_ast::Span) -> Range {
        Range::new(
            self.lines.position(&self.text, span.start as usize),
            self.lines.position(&self.text, span.end as usize),
        )
    }

    fn read(key: Key) -> Option<Self> {
        let matches_disk = || {
            std::fs::metadata(&key.path).is_ok_and(|metadata| {
                metadata.len() == key.len && metadata.modified().ok() == Some(key.modified)
            })
        };
        if !matches_disk() {
            return None;
        }
        // Bound reads even if an external writer replaces the file after stat.
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(&key.path)
            .ok()?
            .take(key.len.saturating_add(1))
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 != key.len || !matches_disk() {
            return None;
        }
        let analysis =
            crate::analysis::analyze_navigation_at(&key.path, text.as_bytes(), key.options);
        let lines = LineIndex::new(&text);
        matches_disk().then_some(Self {
            key,
            text,
            lines,
            analysis,
        })
    }
}

fn position(request: &Request) -> Option<TextDocumentPositionParams> {
    match request.method.as_str() {
        r::GotoTypeDefinition::METHOD | r::GotoDefinition::METHOD | r::GotoDeclaration::METHOD => {
            Some(params::<GotoDefinitionParams>(request)?.text_document_position_params)
        }
        r::References::METHOD => Some(params::<ReferenceParams>(request)?.text_document_position),
        r::PrepareRenameRequest::METHOD => params(request),
        r::Rename::METHOD => Some(params::<RenameParams>(request)?.text_document_position),
        _ => None,
    }
}

pub(super) fn origin(server: &Server, request: &Request) -> Option<PathBuf> {
    use references::IndexedSymbol;
    let position = position(request)?;
    let path = server.path_for(&position.text_document.uri)?;
    if server.documents.contains_key(&path) {
        return None;
    }
    let file = server.index.file(&path)?;
    if file.vendor {
        return None;
    }
    let promoted = rename::is_rename(request)
        && references::indexed_target_at(server, &path, position.position).is_some_and(
            |(target, _)| rename::promoted_property_parameter(server, &target).is_some(),
        );
    let needs_analysis = promoted
        || match references::indexed_symbol_at(file, position.position, false) {
            None => true,
            Some(symbol) if request.method == r::GotoTypeDefinition::METHOD => {
                let needs_arguments = match &symbol {
                    IndexedSymbol::Member(reference) => {
                        reference.call_syntax.form() == MemberCallForm::Arguments
                            || reference.name.is_empty()
                    }
                    IndexedSymbol::Name(reference) => reference.call_form == CallForm::Arguments,
                    _ => false,
                };
                needs_arguments
                    && definition::indexed_argument_call_type(server, file, &symbol).is_none()
            }
            Some(_) => false,
        };
    (needs_analysis && file.matches_disk()).then_some(path)
}

fn snapshot_response(server: &Server, request: &Request, snapshot: &Snapshot) -> Option<Response> {
    let position = position(request)?.position;
    if position.line as usize >= snapshot.lines.line_count() {
        return Some(null(request));
    }
    let offset = snapshot.lines.offset(&snapshot.text, position);
    if request.method == r::GotoTypeDefinition::METHOD {
        return Some(definition::closed_type_response(
            server, request, snapshot, offset,
        ));
    }
    if matches!(
        request.method.as_str(),
        r::GotoDefinition::METHOD | r::GotoDeclaration::METHOD
    ) && let Some(locations) = definition::named_argument_definition(
        server,
        &snapshot.key.path,
        &snapshot.analysis,
        offset,
    ) {
        return Some(definition::locations_response(request, locations));
    }
    references::closed_local_response(server, request, snapshot, &snapshot.key.path, offset)
}

pub(super) struct ClosedNavigation {
    sender: Sender<Option<Snapshot>>,
    pub(super) events: Receiver<Option<Snapshot>>,
    running: bool,
    active: Option<PendingNavigation>,
    queued: VecDeque<PendingNavigation>,
    cached: VecDeque<Snapshot>,
}

struct PendingNavigation {
    key: Key,
    request: Request,
    argument: Option<DeferredArgumentNavigation>,
}

struct DeferredArgumentNavigation {
    parameter: rename::ArgumentParameter,
    caller: Option<Key>,
    index_epoch: u64,
}

fn argument_navigation(request: &Request) -> bool {
    rename::is_rename(request) || request.method == r::References::METHOD
}

impl Default for ClosedNavigation {
    fn default() -> Self {
        let (sender, events) = bounded(1);
        Self {
            sender,
            events,
            running: false,
            active: None,
            queued: VecDeque::new(),
            cached: VecDeque::new(),
        }
    }
}

impl ClosedNavigation {
    pub(super) fn discard_snapshot(&mut self, path: &Path) {
        self.cached.retain(|snapshot| snapshot.key.path != path);
    }

    fn promote_snapshot(&mut self, key: &Key) -> bool {
        let Some(index) = self
            .cached
            .iter()
            .position(|snapshot| snapshot.key.matches(key))
        else {
            return false;
        };
        if index != 0 {
            let snapshot = self.cached.remove(index).expect("cached snapshot");
            self.cached.push_front(snapshot);
        }
        true
    }

    fn make_snapshot_room(&mut self, len: u64) {
        // Budget source bytes and file count. A single large file can still
        // be reused, subject to the existing workspace file-size limit.
        while !self.cached.is_empty()
            && (self.cached.len() >= CACHE_FILES
                || self
                    .cached
                    .iter()
                    .map(|entry| entry.key.len)
                    .fold(len, u64::saturating_add)
                    > CACHE_SOURCE_BYTES)
        {
            self.cached.pop_back();
        }
    }

    fn cache_snapshot(&mut self, snapshot: Snapshot) {
        self.discard_snapshot(&snapshot.key.path);
        self.make_snapshot_room(snapshot.key.len);
        self.cached.push_front(snapshot);
    }
}

impl Server {
    pub(super) fn dispatch_navigation(&mut self, request: Request) -> crate::Result<()> {
        if argument_navigation(&request)
            && let Some(position) = position(&request)
            && let Some((path, offset)) = references::cursor(self, &position)
            && let (Some(analysis), Some(document)) =
                (self.analyses.get(&path), self.documents.get(&path))
            && let Some(parameter) = rename::ArgumentParameter::resolve(
                self,
                &request,
                &path,
                analysis,
                offset,
                |span| {
                    Range::new(
                        document.position(span.start as usize),
                        document.position(span.end as usize),
                    )
                },
            )
        {
            return self.route_argument_navigation(request, parameter, None);
        }
        if let Some(path) = origin(self, &request) {
            return self.enqueue_closed_navigation(path, request);
        }
        let response = self.dispatch_request(request);
        self.connection.sender.send(response.into())?;
        Ok(())
    }

    pub(super) fn enqueue_closed_navigation(
        &mut self,
        path: PathBuf,
        request: Request,
    ) -> crate::Result<()> {
        self.enqueue_navigation(path, request, None)
    }

    fn enqueue_navigation(
        &mut self,
        path: PathBuf,
        request: Request,
        argument: Option<DeferredArgumentNavigation>,
    ) -> crate::Result<()> {
        let key = self
            .index
            .file(&path)
            .and_then(|file| Key::new(file, (&self.config).into()));
        let Some(key) = key else {
            let response = if argument.is_some() {
                rename::argument_parameter_failure(
                    &request,
                    "the parameter's file is unavailable".into(),
                )
            } else {
                self.dispatch_request(request)
            };
            self.connection.sender.send(response.into())?;
            return Ok(());
        };
        let pending = PendingNavigation {
            key,
            request,
            argument,
        };
        if self.closed_navigation.promote_snapshot(&pending.key) {
            return self.send_closed_navigation(pending);
        }
        if self.closed_navigation.queued.len() >= QUEUE_CAPACITY {
            let response = Response::new_err(
                pending.request.id,
                ErrorCode::RequestFailed as i32,
                "too many pending navigation requests".to_owned(),
            );
            self.connection.sender.send(response.into())?;
            return Ok(());
        }
        self.closed_navigation.queued.push_back(pending);
        self.start_next_closed_navigation()
    }

    fn start_next_closed_navigation(&mut self) -> crate::Result<()> {
        while !self.closed_navigation.running
            && let Some(pending) = self.closed_navigation.queued.pop_front()
        {
            if !pending.key.is_current(self)
                || self.closed_navigation.promote_snapshot(&pending.key)
            {
                self.send_closed_navigation(pending)?;
                continue;
            }
            let sender = self.closed_navigation.sender.clone();
            // Evict entries that cannot coexist with the incoming snapshot
            // before the worker allocates its analysis.
            self.closed_navigation.discard_snapshot(&pending.key.path);
            self.closed_navigation.make_snapshot_room(pending.key.len);
            let worker_key = pending.key.clone();
            let started = std::thread::Builder::new()
                .name("php-analyzer-closed-navigation".to_owned())
                .stack_size(64 * 1024 * 1024)
                .spawn(move || {
                    let snapshot = std::panic::catch_unwind(|| Snapshot::read(worker_key))
                        .ok()
                        .flatten();
                    let _ = sender.send(snapshot);
                });
            if started.is_ok() {
                self.closed_navigation.running = true;
                self.closed_navigation.active = Some(pending);
            } else {
                self.send_closed_navigation(pending)?;
            }
        }
        Ok(())
    }

    pub(super) fn receive_closed_navigation(
        &mut self,
        snapshot: Option<Snapshot>,
    ) -> crate::Result<()> {
        self.closed_navigation.running = false;
        if let Some(snapshot) =
            snapshot.filter(|snapshot| !self.shutdown_received && snapshot.key.is_current(self))
        {
            self.closed_navigation.cache_snapshot(snapshot);
        }
        if let Some(pending) = self.closed_navigation.active.take() {
            self.send_closed_navigation(pending)?;
        }
        self.start_next_closed_navigation()
    }

    fn send_closed_navigation(&mut self, pending: PendingNavigation) -> crate::Result<()> {
        let PendingNavigation {
            key,
            request,
            argument,
        } = pending;
        if let Some(argument) = argument {
            return self.send_argument_navigation(request, argument, Some(&key));
        }
        let response = if !key.is_current(self) {
            if self.documents.contains_key(&key.path) {
                self.dispatch_request(request)
            } else {
                crate::features::null(&request)
            }
        } else {
            if argument_navigation(&request)
                && let Some(pos) = position(&request)
                && let Some(snapshot) = self
                    .closed_navigation
                    .cached
                    .iter()
                    .find(|snapshot| snapshot.key.matches(&key))
                && let Some(parameter) = rename::ArgumentParameter::resolve(
                    self,
                    &request,
                    &key.path,
                    &snapshot.analysis,
                    snapshot.lines.offset(&snapshot.text, pos.position),
                    |span| snapshot.range(span),
                )
            {
                return self.route_argument_navigation(request, parameter, Some(key));
            }
            self.begin_request(&request.id);
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.closed_navigation
                    .cached
                    .iter()
                    .find(|snapshot| snapshot.key.matches(&key))
                    .and_then(|snapshot| snapshot_response(self, &request, snapshot))
            }));
            let cancelled = self.is_cancelled();
            self.end_request();
            match answer {
                _ if cancelled => crate::features::cancelled(&request),
                Ok(Some(response)) => response,
                Ok(None) => self.dispatch_request(request),
                Err(_) => Response::new_err(
                    request.id,
                    ErrorCode::InternalError as i32,
                    "internal error: closed navigation handler panicked".to_owned(),
                ),
            }
        };
        self.connection.sender.send(response.into())?;
        Ok(())
    }

    fn route_argument_navigation(
        &mut self,
        request: Request,
        parameter: rename::ArgumentParameter,
        caller: Option<Key>,
    ) -> crate::Result<()> {
        let target = parameter.path().to_owned();
        let argument = DeferredArgumentNavigation {
            parameter,
            caller,
            index_epoch: self.index.epoch(),
        };
        if self.documents.contains_key(&target) {
            self.send_argument_navigation(request, argument, None)
        } else {
            self.enqueue_navigation(target, request, Some(argument))
        }
    }

    fn send_argument_navigation(
        &mut self,
        request: Request,
        argument: DeferredArgumentNavigation,
        target: Option<&Key>,
    ) -> crate::Result<()> {
        self.begin_request(&request.id);
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.index.epoch() != argument.index_epoch
                || argument
                    .caller
                    .as_ref()
                    .is_some_and(|key| !key.is_current(self))
            {
                return None;
            }
            let parameter = &argument.parameter;
            let (analysis, source) = if let Some(key) = target {
                let snapshot = self
                    .closed_navigation
                    .cached
                    .iter()
                    .find(|snapshot| snapshot.key.matches(key) && key.is_current(self))?;
                (
                    &snapshot.analysis,
                    (snapshot.text.as_str(), &snapshot.lines),
                )
            } else {
                let path = parameter.path();
                let document = self.documents.get(path)?;
                (
                    self.analyses.get(path)?,
                    (document.text.as_str(), &document.lines),
                )
            };
            let answer = parameter.respond(self, &request, analysis, source);
            // Disk sources may change while the result is collected.
            (target.is_none_or(|key| key.is_current(self))
                && argument
                    .caller
                    .as_ref()
                    .is_none_or(|key| key.is_current(self)))
            .then_some(answer)
        }));
        let cancelled = self.is_cancelled();
        self.end_request();
        let response = match answer {
            _ if cancelled => crate::features::cancelled(&request),
            Ok(Some(response)) => response,
            Ok(None) => rename::argument_parameter_failure(
                &request,
                "the named argument or its declaration changed; retry rename".into(),
            ),
            Err(_) => Response::new_err(
                request.id,
                ErrorCode::InternalError as i32,
                "internal error: argument navigation panicked".into(),
            ),
        };
        self.connection.sender.send(response.into())?;
        Ok(())
    }

    pub(super) fn cancel_closed_navigation(&mut self, id: Option<&RequestId>) -> crate::Result<()> {
        let matches = |request: &Request| id.is_none_or(|id| *id == request.id);
        let mut cancelled = Vec::new();
        if self
            .closed_navigation
            .active
            .as_ref()
            .is_some_and(|pending| matches(&pending.request))
        {
            cancelled.extend(
                self.closed_navigation
                    .active
                    .take()
                    .map(|pending| pending.request.id),
            );
        }
        self.closed_navigation.queued.retain(|pending| {
            if matches(&pending.request) {
                cancelled.push(pending.request.id.clone());
                false
            } else {
                true
            }
        });
        for id in cancelled {
            let response = Response::new_err(
                id,
                ErrorCode::RequestCanceled as i32,
                "request cancelled".to_owned(),
            );
            self.connection.sender.send(response.into())?;
        }
        if id.is_none() {
            self.closed_navigation.cached.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::index::PreparedFile;
    use lsp_server::{Connection, Message};
    use std::time::Duration;

    #[test]
    fn snapshot_cache_evicts_least_recent_files_and_bounds_source_bytes() {
        let mut navigation = ClosedNavigation::default();
        let snapshot = |name: &str, len| {
            let text = "<?php".to_owned();
            let path = PathBuf::from(name);
            let analysis = crate::analysis::analyze_at(
                &path,
                text.as_bytes(),
                AnalysisOptions::default_version(false),
            );
            let file = FileIndex::new(path, false, len, Some(SystemTime::UNIX_EPOCH), &analysis);
            Snapshot {
                key: Key::new(&file, AnalysisOptions::default_version(false)).unwrap(),
                lines: LineIndex::new(&text),
                text,
                analysis,
            }
        };
        let first = snapshot("/first.php", 200_000);
        let key = first.key.clone();
        navigation.cache_snapshot(first);
        for name in ["/second.php", "/third.php", "/fourth.php"] {
            navigation.cache_snapshot(snapshot(name, 200_000));
        }
        assert!(navigation.promote_snapshot(&key));
        navigation.cache_snapshot(snapshot("/fifth.php", 200_000));
        let paths = |cache: &ClosedNavigation| {
            cache
                .cached
                .iter()
                .map(|item| item.key.path.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(&navigation),
            ["/fifth.php", "/first.php", "/fourth.php", "/third.php"].map(PathBuf::from)
        );
        navigation.cache_snapshot(snapshot("/large.php", 750_000));
        assert_eq!(
            paths(&navigation),
            ["/large.php", "/fifth.php"].map(PathBuf::from)
        );
        navigation.cache_snapshot(snapshot("/over-budget.php", CACHE_SOURCE_BYTES + 1));
        assert_eq!(paths(&navigation), [PathBuf::from("/over-budget.php")]);
        navigation.make_snapshot_room(1);
        assert!(navigation.cached.is_empty());
    }

    #[test]
    fn cached_navigation_bypasses_pending_work_and_checks_the_index_revision() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-closed-navigation-cache-{}.php",
            std::process::id()
        ));
        let source = "<?php function demo() { $value = 1; return $value; }";
        std::fs::write(&path, source).unwrap();
        let prepared = || PreparedFile::read(path.clone(), false, &Default::default()).unwrap();
        server.index.insert_prepared(prepared());
        let key = Key::new(server.index.file(&path).unwrap(), (&server.config).into()).unwrap();
        server
            .closed_navigation
            .cache_snapshot(Snapshot::read(key.clone()).unwrap());
        let stale_result = Snapshot::read(key.clone()).unwrap();
        server.closed_navigation.running = true;

        let uri = server.uri_for(&path).unwrap();
        let query = Request::new(
            1i32.into(),
            r::GotoDefinition::METHOD.to_owned(),
            serde_json::json!({
                "textDocument": {"uri": uri},
                "position": { "line": 0, "character": source.rfind("$value").unwrap() + 1 },
            }),
        );
        server
            .enqueue_closed_navigation(path.clone(), query)
            .unwrap();
        let Message::Response(response) = client.receiver.try_recv().unwrap() else {
            panic!("expected a cached definition response");
        };
        let result = response.response_result.unwrap();
        assert_eq!(result["uri"], uri.as_str());
        assert_eq!(
            result["range"]["start"]["character"],
            source.find("$value").unwrap()
        );
        assert!(server.closed_navigation.queued.is_empty());
        assert!(server.closed_navigation.running);

        // Replacing the published analysis invalidates the old request even
        // when disk length and mtime happen to be unchanged.
        server.index.insert_prepared(prepared());
        let current = Key::new(server.index.file(&path).unwrap(), (&server.config).into()).unwrap();
        assert!(!key.is_current(&server));
        assert!(current.is_current(&server));
        assert!(!server.closed_navigation.promote_snapshot(&current));
        server.closed_navigation.discard_snapshot(&path);
        server
            .receive_closed_navigation(Some(stale_result))
            .unwrap();
        assert!(server.closed_navigation.cached.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn argument_calls_use_the_index_only_when_their_result_is_independent() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-closed-type-contracts-{}.php",
            std::process::id()
        ));
        let source = r"<?php
class Result {}
class Other extends Result {}
function fixed($value): Result { return new Result(); }
/** @template T
 * @param T $value
 * @return T
 */
function identity($value) { return $value; }
class ParentFactory {
    public function method($value): Result { return new Result(); }
    /** @return ($choose is true ? Other : Result) */
    public function select(bool $choose) {}
}
class Factory extends ParentFactory {
    public function select(bool $choose) {}
}
function probe(Factory $factory, ?Factory $nullable) {
    fixed(value: new Other());
    $factory->method(new Other());
    identity(new Other());
    $factory->select(true);
    $nullable?->method(42);
}
";
        std::fs::write(&path, source).unwrap();
        server
            .index
            .insert_prepared(PreparedFile::read(path.clone(), false, &server.config).unwrap());
        let uri = server.uri_for(&path).unwrap();
        let lines = LineIndex::new(source);
        let at =
            |needle: &str, within| lines.position(source, source.find(needle).unwrap() + within);
        let snapshot = Snapshot::read(
            Key::new(server.index.file(&path).unwrap(), (&server.config).into()).unwrap(),
        )
        .unwrap();
        for (needle, within, needs_snapshot, class) in [
            ("fixed(value:", 0, false, "class Result"),
            ("->method(new", 2, false, "class Result"),
            ("identity(new", 0, true, "class Other"),
            ("->select(true)", 2, true, "class Other"),
            ("?->method(42)", 3, true, "class Result"),
        ] {
            let request = Request::new(
                1i32.into(),
                r::GotoTypeDefinition::METHOD.to_owned(),
                serde_json::json!({ "textDocument": { "uri": uri }, "position": at(needle, within) }),
            );
            assert_eq!(
                origin(&server, &request).is_some(),
                needs_snapshot,
                "{needle}"
            );
            let reference = snapshot_response(&server, &request, &snapshot).unwrap();
            let reference = reference.response_result.unwrap();
            assert_eq!(
                reference["range"]["start"],
                serde_json::to_value(at(class, 6)).unwrap(),
                "{needle}: {reference}"
            );
            if !needs_snapshot {
                assert_eq!(
                    definition::handle(&mut server, &request)
                        .unwrap()
                        .response_result
                        .unwrap(),
                    reference
                );
            }
        }
        let colon = Request::new(
            2i32.into(),
            r::GotoDefinition::METHOD.to_owned(),
            serde_json::json!({ "textDocument": { "uri": uri }, "position": at("fixed(value:", 11) }),
        );
        assert!(origin(&server, &colon).is_some());
        let result = snapshot_response(&server, &colon, &snapshot)
            .unwrap()
            .response_result
            .unwrap();
        assert_eq!(
            result["range"]["start"],
            serde_json::to_value(at("fixed($value)", 6)).unwrap()
        );

        let metadata = path.join(".phpstorm.meta.php");
        server.open_document(
            metadata,
            1,
            r"<?php namespace PHPSTORM_META;
override(\fixed(), type(0));
override(\ParentFactory::method(), type(0));"
                .to_owned(),
        );
        for (needle, within) in [("fixed(value:", 0), ("->method(new", 2)] {
            let request = Request::new(
                3i32.into(),
                r::GotoTypeDefinition::METHOD.to_owned(),
                serde_json::json!({ "textDocument": { "uri": uri }, "position": at(needle, within) }),
            );
            assert!(origin(&server, &request).is_some(), "{needle}");
            let result = snapshot_response(&server, &request, &snapshot)
                .unwrap()
                .response_result
                .unwrap();
            assert_eq!(
                result["range"]["start"],
                serde_json::to_value(at("class Other", 6)).unwrap(),
                "{needle}: {result}"
            );
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn closed_local_operations_respect_captures_and_refuse_unsafe_renames() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-closed-local-operations-{}.php",
            std::process::id()
        ));
        let source = r"<?php
function demo($parameter) {
    $value = new Item();
    $collision = null;
    $arrow = fn () => $value;
    $closure = function () use ($value) { return $value; };
    echo /* 😀 */ $value;
}
function unrelated() { $value = 2; return $value; }
function variadic(...$rest) {}
function dynamic() { $key = 'other'; $item = 1; echo $$key; echo $item; }
";
        std::fs::write(&path, source).unwrap();
        server
            .index
            .insert_prepared(PreparedFile::read(path.clone(), false, &server.config).unwrap());
        let uri = server.uri_for(&path).unwrap();
        let worker = std::thread::spawn(move || server.main_loop());
        let lines = LineIndex::new(source);
        let at = |needle: &str, within: usize| {
            lines.position(source, source.find(needle).unwrap() + within)
        };
        let cursor = at("/* 😀 */ $value;", "/* 😀 */ $".len());
        let request = |method: &str, position, extra: serde_json::Value| {
            let mut params = serde_json::json!({
                "textDocument": {"uri": uri}, "position": position,
            });
            for (key, value) in extra.as_object().unwrap() {
                params[key] = value.clone();
            }
            client
                .sender
                .send(Request::new(1i32.into(), method.to_owned(), params).into())
                .unwrap();
            let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
            else {
                panic!("expected a response");
            };
            response.response_result
        };
        let empty = || serde_json::json!({});
        let declaration = at("$value = new", 0);
        for method in ["textDocument/definition", "textDocument/declaration"] {
            let result = request(method, cursor, empty()).unwrap();
            assert_eq!(result["uri"], uri.as_str());
            assert_eq!(
                result["range"]["start"],
                serde_json::to_value(declaration).unwrap()
            );
        }
        let references = request(
            "textDocument/references",
            cursor,
            serde_json::json!({
                "context": {"includeDeclaration": false},
            }),
        )
        .unwrap();
        assert_eq!(references.as_array().unwrap().len(), 4, "{references}");
        let prepared = request("textDocument/prepareRename", cursor, empty()).unwrap();
        assert_eq!(prepared["placeholder"], "value");
        let renamed = request(
            "textDocument/rename",
            cursor,
            serde_json::json!({"newName": "replacement"}),
        )
        .unwrap();
        let edits = renamed["changes"][uri.as_str()].as_array().unwrap();
        let spans: Vec<_> = source
            .match_indices("$value")
            .take(5)
            .map(|(offset, _)| lines.position(source, offset + 1))
            .collect();
        for (edit, position) in edits.iter().zip(&spans) {
            assert_eq!(
                edit["range"]["start"],
                serde_json::to_value(position).unwrap()
            );
            assert_eq!(edit["newText"], "replacement");
        }
        assert_eq!(edits.len(), spans.len());
        assert!(
            request(
                "textDocument/rename",
                cursor,
                serde_json::json!({"newName": "collision"})
            )
            .is_err()
        );
        let prepared = request("textDocument/prepareRename", at("$parameter", 1), empty()).unwrap();
        assert_eq!(prepared["placeholder"], "parameter");
        for position in [at("$rest", 1), at("echo $item;", "echo $".len())] {
            assert!(
                request("textDocument/prepareRename", position, empty())
                    .unwrap()
                    .is_null()
            );
        }
        std::fs::write(&path, "<?php // replaced").unwrap();
        assert!(
            request(
                "textDocument/rename",
                cursor,
                serde_json::json!({"newName": "replacement"})
            )
            .is_err()
        );
        drop(client);
        assert!(worker.join().unwrap().is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn deferred_argument_rename_rejects_a_changed_caller() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let root = std::env::temp_dir().join(format!(
            "php-analyzer-deferred-argument-rename-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let caller = root.join("caller.php");
        let target = root.join("function.php");
        let call = "<?php capture(amount: 1);";
        std::fs::write(&caller, call).unwrap();
        std::fs::write(
            &target,
            "<?php function capture($amount) { return $amount; }",
        )
        .unwrap();
        for path in [&caller, &target] {
            server
                .index
                .insert_prepared(PreparedFile::read(path.clone(), false, &server.config).unwrap());
        }
        let key = Key::new(server.index.file(&caller).unwrap(), (&server.config).into()).unwrap();
        server
            .closed_navigation
            .cache_snapshot(Snapshot::read(key).unwrap());
        let request = Request::new(
            RequestId::from(1),
            r::Rename::METHOD.to_owned(),
            serde_json::json!({
                "textDocument": {"uri": server.uri_for(&caller).unwrap()},
                "position": {"line": 0, "character": call.find("amount").unwrap()},
                "newName": "quantity",
            }),
        );
        server.dispatch_navigation(request).unwrap();
        let pending = server.closed_navigation.active.as_ref().unwrap();
        assert_eq!(pending.key.path, target);
        assert!(pending.argument.is_some());
        std::fs::write(&caller, "<?php capture(2);").unwrap();
        let snapshot = server
            .closed_navigation
            .events
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        server.receive_closed_navigation(snapshot).unwrap();
        let Message::Response(response) = client
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
        else {
            panic!("expected a response");
        };
        let error = response.response_result.unwrap_err();
        assert!(
            error
                .message
                .contains("the named argument or its declaration changed")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn concurrent_requests_can_run_and_pending_type_jumps_reject_stale_files() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        let path = std::env::temp_dir().join(format!(
            "php-analyzer-closed-navigation-snapshot-{}.php",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "<?php class Item {} function produce($value): Item { return new Item(); } produce(1);",
        )
        .unwrap();
        server
            .index
            .insert_prepared(PreparedFile::read(path.clone(), false, &server.config).unwrap());
        let uri = server.uri_for(&path).unwrap();
        let request = |id| {
            Request::new(
                RequestId::from(id),
                "textDocument/typeDefinition".to_owned(),
                serde_json::json!({
                    "textDocument": {"uri": uri},
                    "position": {"line": 0, "character": 72},
                }),
            )
        };
        let receive = || {
            let Message::Response(response) = client
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
            else {
                panic!("expected a response");
            };
            response
        };
        server
            .enqueue_closed_navigation(path.clone(), request(1))
            .unwrap();
        server
            .enqueue_closed_navigation(path.clone(), request(2))
            .unwrap();
        server
            .handle_message(
                Request::new(
                    RequestId::from(3),
                    "workspace/symbol".to_owned(),
                    serde_json::json!({"query": "Item"}),
                )
                .into(),
            )
            .unwrap();
        let symbols = receive();
        assert_eq!(symbols.id, RequestId::from(3));
        assert!(symbols.response_result.is_ok());
        server
            .cancel_closed_navigation(Some(&RequestId::from(2)))
            .unwrap();
        let cancelled = receive();
        assert_eq!(cancelled.id, RequestId::from(2));
        assert_eq!(
            cancelled.response_result.unwrap_err().code,
            ErrorCode::RequestCanceled as i32
        );
        let snapshot = server
            .closed_navigation
            .events
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(snapshot.is_some());
        std::fs::write(&path, "<?php // replaced during navigation").unwrap();
        server.receive_closed_navigation(snapshot).unwrap();
        let stale = receive();
        assert_eq!(stale.id, RequestId::from(1));
        assert!(stale.response_result.unwrap().is_null());
        std::fs::remove_file(path).unwrap();
    }
}
