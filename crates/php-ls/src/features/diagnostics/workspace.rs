//! Pull diagnostics for indexed workspace files and current editor buffers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, RecvError, bounded};
use lsp_server::{ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    Diagnostic, FullDocumentDiagnosticReport, ProgressToken, UnchangedDocumentDiagnosticReport,
    WorkspaceDiagnosticParams, WorkspaceDiagnosticReport, WorkspaceDocumentDiagnosticReport,
    WorkspaceFullDocumentDiagnosticReport, WorkspaceUnchangedDocumentDiagnosticReport,
};
use serde::Serialize;

use crate::config::Diagnostics;
use crate::features::{cancelled, ok};
use crate::server::Server;
use crate::uri;

use super::ClosedSnapshot;

const CHUNK_SIZE: usize = 64;
const SNAPSHOT_CAPACITY: usize = 2;

#[derive(Default)]
pub(crate) struct Cache {
    generation: Option<Generation>,
    reports: HashMap<PathBuf, CachedReport>,
}

impl Cache {
    pub(crate) fn invalidate(&mut self, path: &std::path::Path) {
        self.reports.remove(path);
    }
}

struct CachedReport {
    id: String,
    items: Vec<Diagnostic>,
}

pub(super) fn result_id(items: &[Diagnostic]) -> String {
    if items.is_empty() {
        return "empty".to_owned();
    }
    let mut hash = DefaultHasher::new();
    serde_json::to_vec(items)
        .expect("diagnostics are JSON serializable")
        .hash(&mut hash);
    format!("{:016x}", hash.finish())
}

fn progress_message(token: &ProgressToken, value: impl Serialize) -> Message {
    Notification {
        method: "$/progress".to_owned(),
        params: serde_json::json!({"token": token, "value": value}),
    }
    .into()
}

fn progress(server: &Server, token: &ProgressToken, value: impl Serialize) {
    let _ = server
        .connection
        .sender
        .send(progress_message(token, value));
}

type Generation = (u64, Diagnostics, bool);

struct Scan {
    generation: Generation,
    indexed: std::vec::IntoIter<u32>,
    open: std::vec::IntoIter<PathBuf>,
    open_epoch: Option<u64>,
}

impl Scan {
    fn is_current(&self, server: &Server) -> bool {
        let (epoch, options, short_tags) = &self.generation;
        *epoch == server.workspace_diagnostic_epoch()
            && *options == server.config.diagnostics
            && *short_tags == server.config.short_open_tag
            && self
                .open_epoch
                .is_none_or(|epoch| epoch == server.index.epoch())
    }
}

pub(crate) struct ParsedFile {
    path: PathBuf,
    snapshot: Option<ClosedSnapshot>,
}

struct Parser {
    events: Receiver<ParsedFile>,
    remaining: usize,
}

pub(crate) struct Job {
    request: Request,
    done: Option<ProgressToken>,
    partial: Option<ProgressToken>,
    previous: BTreeMap<lsp_types::Uri, String>,
    report: WorkspaceDiagnosticReport,
    scan: Option<Scan>,
    background: bool,
    parser: Option<Parser>,
    parsed: Option<Result<ParsedFile, RecvError>>,
    pending_progress: Option<Message>,
}

impl Job {
    pub(crate) fn new(
        server: &mut Server,
        mut request: Request,
        background: bool,
    ) -> Result<Self, Response> {
        let Ok(params) = serde_json::from_value::<WorkspaceDiagnosticParams>(std::mem::take(
            &mut request.params,
        )) else {
            return Err(Response::new_err(
                request.id,
                ErrorCode::InvalidParams as i32,
                "invalid workspace diagnostic parameters".to_owned(),
            ));
        };
        server.track_workspace_diagnostics();
        Ok(Self {
            request,
            done: params.work_done_progress_params.work_done_token,
            partial: params.partial_result_params.partial_result_token,
            previous: params
                .previous_result_ids
                .into_iter()
                .map(|entry| (entry.uri, entry.value))
                .collect(),
            report: WorkspaceDiagnosticReport::default(),
            scan: None,
            background,
            parser: None,
            parsed: None,
            pending_progress: None,
        })
    }

    pub(crate) fn parser_events(&self, server: &Server) -> Option<&Receiver<ParsedFile>> {
        let parser = self.parser.as_ref()?;
        let scan = self.scan.as_ref()?;
        (self.parsed.is_none() && scan.indexed.len() == 0 && scan.is_current(server))
            .then_some(&parser.events)
    }

    pub(crate) fn receive_parsed(&mut self, parsed: Result<ParsedFile, RecvError>) {
        self.parsed = Some(parsed);
    }

    pub(crate) fn progress_pending(&self, server: &Server) -> bool {
        self.pending_progress.is_some()
            && self
                .scan
                .as_ref()
                .is_some_and(|scan| scan.is_current(server))
    }

    pub(crate) fn take_progress(&mut self) -> Option<Message> {
        self.pending_progress.take()
    }

    pub(crate) fn request_id(&self) -> &lsp_server::RequestId {
        &self.request.id
    }

    pub(crate) fn cancel(self, server: &Server) -> Response {
        self.end_progress(server);
        cancelled(&self.request)
    }

    pub(crate) fn fail(self, server: &Server, code: ErrorCode, message: &str) -> Response {
        self.end_progress(server);
        Response::new_err(self.request.id, code as i32, message.to_owned())
    }
    fn end_progress(&self, server: &Server) {
        if self.scan.is_some()
            && let Some(token) = &self.done
        {
            progress(server, token, serde_json::json!({"kind": "end"}));
        }
    }

    pub(crate) fn step(&mut self, server: &mut Server) -> Option<Response> {
        let generation = (
            server.workspace_diagnostic_epoch(),
            server.config.diagnostics.clone(),
            server.config.short_open_tag,
        );
        let cache = &mut server.workspace_diagnostic_cache;
        if cache.generation.as_ref() != Some(&generation) {
            cache.generation = Some(generation.clone());
            cache.reports.clear();
        }
        if self.scan.is_none() {
            // Keep disk work reusable during local edits. Open buffers are
            // checked at the end against their latest versions.
            let indexed = server.index.files_by_id();
            let mut files = Vec::with_capacity(indexed.size_hint().0);
            let open: Vec<_> = server.documents.keys().cloned().collect();
            let open_ids: HashSet<_> = open
                .iter()
                .filter_map(|path| server.index.file_id(path))
                .collect();
            let mut pending = Vec::new();
            for (id, file) in indexed {
                if file.vendor || open_ids.contains(&id) {
                    continue;
                }
                let parse = self.background
                    && super::needs_closed_snapshot(server, file, true)
                    && !server
                        .workspace_diagnostic_cache
                        .reports
                        .contains_key(&file.path);
                if parse {
                    pending.push(file.path.clone());
                } else {
                    files.push(id);
                }
            }
            if !pending.is_empty() {
                match start_parser(
                    pending,
                    server.config.max_file_size,
                    server.config.short_open_tag,
                    server.config.diagnostics.return_types
                        || server.config.diagnostics.unreachable_code,
                ) {
                    Ok(parser) => self.parser = Some(parser),
                    Err(error) => {
                        return Some(Response::new_err(
                            self.request.id.clone(),
                            ErrorCode::InternalError as i32,
                            format!("cannot start diagnostics worker: {error}"),
                        ));
                    }
                }
            }
            self.scan = Some(Scan {
                generation: generation.clone(),
                indexed: files.into_iter(),
                open: open.into_iter(),
                open_epoch: None,
            });
            if let Some(token) = &self.done {
                progress(
                    server,
                    token,
                    serde_json::json!({
                        "kind": "begin", "title": "Checking PHP diagnostics"
                    }),
                );
            }
        }
        let scan = self.scan.as_mut().expect("diagnostic scan started");
        if !scan.is_current(server) {
            self.end_progress(server);
            return Some(Response {
                id: self.request.id.clone(),
                response_result: Err(lsp_server::ResponseError {
                    code: ErrorCode::ServerCancelled as i32,
                    message: "workspace changed during diagnostics".to_owned(),
                    data: Some(serde_json::json!({"retriggerRequest": true})),
                }),
            });
        }
        let (path, diagnostics) = if let Some(id) = scan.indexed.next() {
            let path = server
                .index
                .file_by_id(id)
                .expect("diagnostic file in current index")
                .path
                .clone();
            (Some(path), None)
        } else if let Some(parser) = &mut self.parser {
            let Ok(parsed) = self.parsed.take()? else {
                self.end_progress(server);
                return Some(Response::new_err(
                    self.request.id.clone(),
                    ErrorCode::InternalError as i32,
                    "diagnostics worker stopped early".to_owned(),
                ));
            };
            parser.remaining -= 1;
            if parser.remaining == 0 {
                self.parser = None;
            }
            let diagnostics = parsed
                .snapshot
                .map_or_else(Vec::new, |snapshot| snapshot.diagnostics(server));
            (Some(parsed.path), Some(diagnostics))
        } else {
            let path = scan.open.next().inspect(|_| {
                scan.open_epoch.get_or_insert_with(|| server.index.epoch());
            });
            (path, None)
        };
        let item = if let Some(path) = path {
            let uri = uri::from_path(&path)?;
            let prior = self.previous.remove(&uri);
            report_for_file(server, path, uri, prior.as_deref(), diagnostics)
        } else if let Some((uri, _)) = self.previous.pop_first() {
            // Clear diagnostics owned by a removed file or workspace root.
            full_report(uri, None, None, Vec::new())
        } else {
            self.end_progress(server);
            return Some(ok(&self.request, std::mem::take(&mut self.report)));
        };
        self.report.items.push(item);
        // Send the last report with the response. Yielding here would let
        // an edit cancel a pull that already checked its final buffer.
        if scan.indexed.len() == 0
            && self.parser.is_none()
            && scan.open.len() == 0
            && self.previous.is_empty()
        {
            self.end_progress(server);
            return Some(ok(&self.request, std::mem::take(&mut self.report)));
        }
        if let Some(token) = &self.partial
            && self.report.items.len() >= CHUNK_SIZE
        {
            let message = progress_message(token, std::mem::take(&mut self.report));
            if self.background {
                self.pending_progress = Some(message);
            } else {
                let _ = server.connection.sender.send(message);
            }
        }
        None
    }
}

pub(super) fn handle(server: &mut Server, request: &Request) -> Response {
    let mut job = match Job::new(server, request.clone(), false) {
        Ok(job) => job,
        Err(response) => return response,
    };
    loop {
        server.check_cancelled();
        if server.is_cancelled() {
            return job.cancel(server);
        }
        if let Some(response) = job.step(server) {
            return response;
        }
    }
}

fn start_parser(
    paths: Vec<PathBuf>,
    max_file_size: u64,
    short_open_tag: bool,
    body_diagnostics: bool,
) -> std::io::Result<Parser> {
    let remaining = paths.len();
    // Keep a core available for interactive analysis and bound live snapshots.
    let workers = std::thread::available_parallelism()
        .map_or(1, |cores| cores.get().saturating_sub(1).clamp(1, 2))
        .min(remaining);
    let work = Arc::new(Mutex::new(paths.into_iter()));
    let (sender, events) = bounded(SNAPSHOT_CAPACITY);
    for _ in 0..workers {
        let work = Arc::clone(&work);
        let sender = sender.clone();
        std::thread::Builder::new()
            .name("php-ls-workspace-diagnostics".to_owned())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                loop {
                    let path = work.lock().expect("diagnostic paths").next();
                    let Some(path) = path else { break };
                    let snapshot = ClosedSnapshot::read(
                        &path,
                        max_file_size,
                        short_open_tag,
                        body_diagnostics,
                    );
                    if sender.send(ParsedFile { path, snapshot }).is_err() {
                        break;
                    }
                }
            })?;
    }
    Ok(Parser { events, remaining })
}

fn report_for_file(
    server: &mut Server,
    path: PathBuf,
    uri: lsp_types::Uri,
    prior: Option<&str>,
    diagnostics: Option<Vec<Diagnostic>>,
) -> WorkspaceDocumentDiagnosticReport {
    let version = server
        .documents
        .get(&path)
        .map(|doc| i64::from(doc.version));
    if !server
        .workspace_diagnostic_cache
        .reports
        .contains_key(&path)
    {
        let items =
            diagnostics.unwrap_or_else(|| super::diagnostics_for_document(server, &path, true));
        let id = result_id(&items);
        server
            .workspace_diagnostic_cache
            .reports
            .insert(path.clone(), CachedReport { id, items });
    }
    let cached = &server.workspace_diagnostic_cache.reports[&path];
    if prior == Some(cached.id.as_str()) {
        WorkspaceUnchangedDocumentDiagnosticReport {
            uri,
            version,
            unchanged_document_diagnostic_report: UnchangedDocumentDiagnosticReport {
                result_id: cached.id.clone(),
            },
        }
        .into()
    } else {
        full_report(uri, version, Some(cached.id.clone()), cached.items.clone())
    }
}

fn full_report(
    uri: lsp_types::Uri,
    version: Option<i64>,
    result_id: Option<String>,
    items: Vec<Diagnostic>,
) -> WorkspaceDocumentDiagnosticReport {
    WorkspaceFullDocumentDiagnosticReport {
        uri,
        version,
        full_document_diagnostic_report: FullDocumentDiagnosticReport { result_id, items },
    }
    .into()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use lsp_server::Connection;

    use super::*;

    #[test]
    fn local_edits_reuse_closed_reports_and_publish_the_latest_buffer() {
        let path = std::env::temp_dir().join(format!(
            "php-ls-workspace-local-edit-{}.php",
            std::process::id()
        ));
        std::fs::write(&path, "<?php new ClosedMissing();").unwrap();
        let open = path.with_extension("open.php");
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.undefined_class = true;
        server.index_from_disk(&path);
        let request = Request::new(
            1i32.into(),
            "workspace/diagnostic".to_owned(),
            serde_json::json!({"previousResultIds": []}),
        );
        server.open_document(
            open.clone(),
            1,
            "<?php function example() { new OldMissing(); }".to_owned(),
        );
        // Seed both cache entries, including a report for the old buffer.
        assert!(handle(&mut server, &request).response_result.is_ok());
        let closed_id = server.workspace_diagnostic_cache.reports[&path].id.clone();

        let mut job = Job::new(&mut server, request.clone(), true).unwrap();
        assert!(job.step(&mut server).is_none()); // closed file
        let edit = |server: &mut Server, version, missing| {
            let doc = server.documents.get_mut(&open).unwrap();
            doc.version = version;
            doc.text = format!("<?php function example() {{ new {missing}(); }}");
            server.analyze_path(&open);
        };
        edit(&mut server, 2, "NewMissing");
        let result = job.step(&mut server).unwrap().response_result.unwrap();
        assert_eq!(result["items"][0]["resultId"], closed_id);
        assert_eq!(result["items"][1]["version"], 2);
        assert!(
            result["items"][1]["items"][0]["message"]
                .as_str()
                .unwrap()
                .contains("NewMissing")
        );

        // A removed file still has to be cleared after the open report.
        let mut pending_clear = request.clone();
        pending_clear.params["previousResultIds"] = serde_json::json!([{
            "uri": uri::from_path(&path.with_extension("removed.php")).unwrap(),
            "value": "previous"
        }]);
        let mut job = Job::new(&mut server, pending_clear, true).unwrap();
        assert!(job.step(&mut server).is_none());
        assert!(job.step(&mut server).is_none());
        edit(&mut server, 3, "LaterMissing");
        let error = job.step(&mut server).unwrap().response_result.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerCancelled as i32);
        assert_eq!(error.data.unwrap()["retriggerRequest"], true);
        assert_eq!(
            server.workspace_diagnostic_cache.reports[&path].id,
            closed_id
        );

        let mut job = Job::new(&mut server, request.clone(), true).unwrap();
        assert!(job.step(&mut server).is_none());
        let doc = server.documents.get_mut(&open).unwrap();
        doc.version = 4;
        doc.text.push_str(" class ClosedMissing {}");
        server.analyze_path(&open);
        let error = job.step(&mut server).unwrap().response_result.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerCancelled as i32);
        let result = handle(&mut server, &request).response_result.unwrap();
        assert_eq!(result["items"][0]["items"], serde_json::json!([]));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_worker_snapshot_cannot_replace_a_new_open_buffer() {
        let path = std::env::temp_dir().join(format!(
            "php-ls-workspace-worker-{}.php",
            std::process::id()
        ));
        std::fs::write(&path, "<?php new UnknownOnDisk();").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.config.diagnostics.undefined_class = true;
        server.config.diagnostics.type_errors = true;
        server.index_from_disk(&path);
        let request = Request::new(
            1i32.into(),
            "workspace/diagnostic".to_owned(),
            serde_json::json!({"previousResultIds": []}),
        );
        let mut job = Job::new(&mut server, request.clone(), true).unwrap();
        assert!(job.step(&mut server).is_none());
        let parsed = job
            .parser_events(&server)
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        // The workspace can accept buffer changes while the worker is in flight.
        server.open_document(path.clone(), 7, "<?php class Buffer {}".to_owned());
        job.receive_parsed(Ok(parsed));
        let error = job.step(&mut server).unwrap().response_result.unwrap_err();
        assert_eq!(error.code, ErrorCode::ServerCancelled as i32);
        assert_eq!(error.data.unwrap()["retriggerRequest"], true);
        assert!(
            !server
                .workspace_diagnostic_cache
                .reports
                .contains_key(&path)
        );

        let mut retry = Job::new(&mut server, request, true).unwrap();
        assert!(retry.parser_events(&server).is_none());
        let result = retry.step(&mut server).unwrap().response_result.unwrap();
        assert_eq!(result["items"][0]["version"], 7);
        assert_eq!(result["items"][0]["items"], serde_json::json!([]));
        std::fs::remove_file(path).unwrap();
    }
}
