//! Server state and the single-threaded message loop.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::Notification as _;
use lsp_types::request::Request as _;
use lsp_types::{
    DidChangeWatchedFilesRegistrationOptions, FileSystemWatcher, GlobPattern, Location,
    LogMessageParams, MessageType, NumberOrString, Position, ProgressParams, ProgressParamsValue,
    ProgressToken, Range, Registration, RegistrationParams, ShowMessageParams, Uri,
    WorkDoneProgress, WorkDoneProgressBegin, WorkDoneProgressCreateParams, WorkDoneProgressEnd,
    WorkDoneProgressReport,
};
use serde::Serialize;

use crate::analysis::index::{self, DeclLocation, WorkspaceIndex};
use crate::analysis::{FileAnalysis, analyze};
use crate::config::Config;
use crate::document::{Document, LineIndex};
use crate::features::semantic_tokens::RawToken;
use crate::protocol;
use crate::uri;

pub struct Server {
    pub connection: Connection,
    pub config: Config,
    pub roots: Vec<PathBuf>,
    pub documents: HashMap<PathBuf, Document>,
    pub analyses: HashMap<PathBuf, FileAnalysis>,
    pub index: WorkspaceIndex,
    pub pull_diagnostics: bool,
    pub work_done_progress: bool,
    /// The client accepts `client/registerCapability` for file watching.
    pub watcher_dynamic_registration: bool,
    /// `initialized` has arrived; requests may now be sent to the client.
    pub initialized: bool,
    shutdown_received: bool,
    /// Classified semantic tokens per document: `(version, index epoch, raw)`.
    pub semantic_cache: RefCell<HashMap<PathBuf, (i32, u64, Vec<RawToken>)>>,
    /// Messages read while a long request ran; the loop handles them first.
    parked: RefCell<VecDeque<Message>>,
    /// The in-flight request id, in JSON form, and its cancellation flag.
    current_request: Option<serde_json::Value>,
    cancelled: Cell<bool>,
    progress: Option<ProgressKind>,
    last_report: Instant,
    last_poll: Instant,
}

/// How the in-flight index announcement reaches the client.
#[derive(Clone)]
enum ProgressKind {
    WorkDone(ProgressToken),
    Log,
}

impl Server {
    pub fn new(connection: Connection, config: Config) -> Self {
        Self {
            connection,
            config,
            roots: Vec::new(),
            documents: HashMap::new(),
            analyses: HashMap::new(),
            index: WorkspaceIndex::new(),
            pull_diagnostics: false,
            work_done_progress: false,
            watcher_dynamic_registration: false,
            initialized: false,
            shutdown_received: false,
            semantic_cache: RefCell::new(HashMap::new()),
            parked: RefCell::new(VecDeque::new()),
            current_request: None,
            cancelled: Cell::new(false),
            progress: None,
            last_report: Instant::now(),
            last_poll: Instant::now(),
        }
    }

    /// Replaces the workspace roots and rescans them.
    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        self.index.clear();
        for root in &roots {
            self.index.add_root(root, &self.config);
        }
        self.roots = roots;
        self.refresh_open_documents();
        self.progress = None;
        if self.initialized {
            self.announce_indexing();
        }
    }

    pub fn add_root(&mut self, root: PathBuf) {
        if self.roots.contains(&root) {
            return;
        }
        self.index.add_root(&root, &self.config);
        self.roots.push(root);
        self.refresh_open_documents();
        if self.initialized && self.progress.is_none() {
            self.announce_indexing();
        }
    }

    pub fn remove_root(&mut self, root: &Path) {
        self.roots.retain(|known| known != root);
        self.index.remove_root(root);
        self.refresh_open_documents();
    }

    /// Open buffers outlive a rescan: re-index them from their text so the
    /// index keeps their unsaved contents.
    fn refresh_open_documents(&mut self) {
        let paths: Vec<PathBuf> = self.documents.keys().cloned().collect();
        for path in paths {
            self.analyze_path(&path);
        }
    }

    /// Starts (or restarts) progress reporting for the files queued by the
    /// last root scan, and warns when the file cap hid part of the workspace.
    pub fn announce_indexing(&mut self) {
        // A rescan replaces the previous progress; end it before reusing the
        // token so a strict client does not reject the second begin.
        if let Some(ProgressKind::WorkDone(token)) = self.progress.take() {
            self.send_progress(
                &token,
                WorkDoneProgress::End(WorkDoneProgressEnd { message: None }),
            );
        }
        self.last_report = Instant::now();
        if self.index.overflowed {
            self.send_notification::<lsp_types::notification::ShowMessage>(ShowMessageParams {
                typ: MessageType::WARNING,
                message: format!(
                    "php-ls: indexing stopped at {} files; raise phpLs.maxIndexFiles to include the rest",
                    self.config.max_index_files
                ),
            });
        }
        let total = self.index.pending_count();
        if total == 0 {
            return;
        }
        if self.work_done_progress {
            let token = NumberOrString::String("php-ls-index".to_owned());
            let request = Request::new(
                RequestId::from("php-ls-index-progress".to_owned()),
                lsp_types::request::WorkDoneProgressCreate::METHOD.to_owned(),
                WorkDoneProgressCreateParams {
                    token: token.clone(),
                },
            );
            let _ = self.connection.sender.send(request.into());
            self.send_progress(
                &token,
                WorkDoneProgress::Begin(WorkDoneProgressBegin {
                    title: "php-ls: indexing workspace".to_owned(),
                    cancellable: Some(false),
                    message: Some(format!("0/{total} files")),
                    percentage: Some(0),
                }),
            );
            self.progress = Some(ProgressKind::WorkDone(token));
        } else {
            self.log_message(MessageType::INFO, format!("php-ls: indexing {total} files"));
            self.progress = Some(ProgressKind::Log);
        }
    }

    /// Reports or ends indexing progress. Called after each index batch.
    fn report_indexing(&mut self) {
        let Some(kind) = self.progress.clone() else {
            return;
        };
        let pending = self.index.pending_count();
        if pending > 0 {
            if self.last_report.elapsed() < Duration::from_millis(100) {
                return;
            }
            self.last_report = Instant::now();
            if let ProgressKind::WorkDone(token) = &kind {
                let total = self.index.files().count() + pending;
                let done = total - pending;
                self.send_progress(
                    token,
                    WorkDoneProgress::Report(WorkDoneProgressReport {
                        cancellable: Some(false),
                        message: Some(format!("{done}/{total} files")),
                        percentage: Some((done * 100 / total.max(1)) as u32),
                    }),
                );
            }
            return;
        }
        match kind {
            ProgressKind::WorkDone(token) => self.send_progress(
                &token,
                WorkDoneProgress::End(WorkDoneProgressEnd {
                    message: Some("done".to_owned()),
                }),
            ),
            ProgressKind::Log => {
                self.log_message(MessageType::INFO, "php-ls: indexing complete".to_owned());
            }
        }
        self.progress = None;
    }

    fn send_progress(&self, token: &ProgressToken, value: WorkDoneProgress) {
        let params = ProgressParams {
            token: token.clone(),
            value: ProgressParamsValue::WorkDone(value),
        };
        let _ = self
            .connection
            .sender
            .send(Notification::new("$/progress".to_owned(), params).into());
    }

    fn log_message(&self, typ: MessageType, message: String) {
        self.send_notification::<lsp_types::notification::LogMessage>(LogMessageParams {
            typ,
            message,
        });
    }

    pub fn main_loop(&mut self) -> crate::Result<()> {
        loop {
            let parked = self.parked.borrow_mut().pop_front();
            if let Some(message) = parked {
                if self.handle_message(message)? {
                    return Ok(());
                }
                continue;
            }
            match self
                .connection
                .receiver
                .recv_timeout(Duration::from_millis(10))
            {
                Ok(message) => {
                    if self.handle_message(message)? {
                        return Ok(());
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if self.index.pending_count() > 0 {
                        self.index
                            .index_batch(Duration::from_millis(8), &self.config);
                        self.report_indexing();
                    }
                    self.poll_stale();
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Handles one message. Returns `true` when the loop should exit cleanly.
    fn handle_message(&mut self, message: Message) -> crate::Result<bool> {
        match message {
            Message::Request(request) => {
                if request.method == lsp_types::request::Shutdown::METHOD {
                    self.shutdown_received = true;
                    let response = Response::new_ok(request.id, ());
                    self.connection.sender.send(response.into())?;
                    return Ok(false);
                }
                if self.shutdown_received {
                    let response = Response::new_err(
                        request.id,
                        ErrorCode::InvalidRequest as i32,
                        "the server is shutting down".to_owned(),
                    );
                    self.connection.sender.send(response.into())?;
                    return Ok(false);
                }
                // A cross-file query needs the workspace index; spend a
                // bounded slice finishing it rather than answering from a
                // half-built index.
                if self.index.pending_count() > 0 {
                    self.index
                        .index_batch(Duration::from_millis(75), &self.config);
                    self.report_indexing();
                }
                let id = request.id.clone();
                // A handler panic must not take the whole server down.
                let response = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    protocol::handle_request(self, request)
                })) {
                    Ok(response) => response,
                    Err(_) => Response::new_err(
                        id,
                        ErrorCode::InternalError as i32,
                        "internal error: request handler panicked".to_owned(),
                    ),
                };
                self.connection.sender.send(response.into())?;
            }
            Message::Notification(notification) => {
                if notification.method == lsp_types::notification::Exit::METHOD {
                    return if self.shutdown_received {
                        Ok(true)
                    } else {
                        // LSP asks for a non-zero exit when `exit` arrives
                        // without a preceding `shutdown`.
                        Err("exit without shutdown".into())
                    };
                }
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    protocol::handle_notification(self, notification);
                }))
                .is_err()
                {
                    eprintln!("php-ls: notification handler panicked");
                }
            }
            Message::Response(_) => {}
        }
        Ok(false)
    }

    /// Marks the start of the request the loop is about to run.
    pub fn begin_request(&mut self, id: &RequestId) {
        self.current_request = serde_json::to_value(id).ok();
        self.cancelled.set(false);
    }

    pub fn end_request(&mut self) {
        self.current_request = None;
    }

    /// Whether the in-flight request was cancelled while a scan ran.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.get()
    }

    /// Drains messages that arrived while a long scan ran. A `$/cancelRequest`
    /// for the in-flight request sets the flag; everything else is parked and
    /// handled by the main loop right after this response.
    pub fn check_cancelled(&self) {
        while let Ok(message) = self.connection.receiver.try_recv() {
            if let Message::Notification(notification) = &message
                && notification.method == lsp_types::notification::Cancel::METHOD
            {
                let cancel: Option<lsp_types::CancelParams> =
                    serde_json::from_value(notification.params.clone()).ok();
                if cancel.is_some_and(|cancel| {
                    serde_json::to_value(cancel.id).ok() == self.current_request
                }) {
                    self.cancelled.set(true);
                    continue;
                }
            }
            self.parked.borrow_mut().push_back(message);
        }
    }

    pub fn send_notification<N: lsp_types::notification::Notification>(&self, params: N::Params) {
        let notification = Notification::new(N::METHOD.to_owned(), params);
        let _ = self.connection.sender.send(notification.into());
    }

    pub fn analyze_path(&mut self, path: &Path) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let analysis = analyze(document.text.as_bytes(), self.config.short_open_tag);
        self.index.index_file(
            path.to_path_buf(),
            index::is_vendor(path),
            document.text.len() as u64,
            None,
            analysis.clone(),
        );
        self.analyses.insert(path.to_path_buf(), analysis);
    }

    pub fn open_document(&mut self, path: PathBuf, version: i32, text: String) {
        self.documents
            .insert(path.clone(), Document::new(path.clone(), version, text));
        self.analyze_path(&path);
    }

    pub fn close_document(&mut self, path: &Path) {
        self.documents.remove(path);
        self.analyses.remove(path);
        self.semantic_cache.borrow_mut().remove(path);
        // The file is still part of the workspace: reload the last saved
        // contents so cross-file navigation keeps seeing it.
        self.index.remove(path);
        self.index_from_disk(path);
    }

    /// Replaces the index entry for `path` with what is on disk now. A path
    /// that no longer exists (or is no longer indexable) is dropped instead.
    pub fn index_from_disk(&mut self, path: &Path) {
        let Ok(metadata) = std::fs::metadata(path) else {
            self.index.remove(path);
            return;
        };
        if metadata.len() > self.config.max_file_size
            || !index::is_php_file(path, &self.config.extensions)
        {
            self.index.remove(path);
            return;
        }
        let Ok(source) = std::fs::read(path) else {
            return;
        };
        let analysis = analyze(&source, self.config.short_open_tag);
        self.index.index_file(
            path.to_path_buf(),
            index::is_vendor(path),
            metadata.len(),
            metadata.modified().ok(),
            analysis,
        );
    }

    /// Asks the client to watch PHP files. Clients without dynamic
    /// registration are served by [`Self::poll_stale`] instead.
    pub fn register_watchers(&mut self) {
        if !self.watcher_dynamic_registration {
            return;
        }
        let watchers = self
            .config
            .extensions
            .iter()
            .map(|extension| FileSystemWatcher {
                glob_pattern: GlobPattern::String(format!("**/*.{extension}")),
                kind: None,
            })
            .collect();
        let params = RegistrationParams {
            registrations: vec![Registration {
                id: "php-ls-watched-files".to_owned(),
                method: lsp_types::notification::DidChangeWatchedFiles::METHOD.to_owned(),
                register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                    watchers,
                })
                .ok(),
            }],
        };
        let request = Request::new(
            RequestId::from("php-ls-register-watchers".to_owned()),
            "client/registerCapability".to_owned(),
            params,
        );
        let _ = self.connection.sender.send(request.into());
    }

    /// Fallback for clients without file watching: every few seconds re-stat
    /// indexed closed files and re-index the changed ones. Open documents are
    /// authoritative, so they are skipped.
    fn poll_stale(&mut self) {
        if self.watcher_dynamic_registration || self.last_poll.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.last_poll = Instant::now();
        let stale: Vec<PathBuf> = self
            .index
            .files()
            .filter(|file| !self.documents.contains_key(&file.path))
            .filter(|file| match std::fs::metadata(&file.path) {
                Ok(metadata) => file.is_stale(metadata.len(), metadata.modified().ok()),
                Err(_) => true,
            })
            .map(|file| file.path.clone())
            .collect();
        for path in stale {
            self.index_from_disk(&path);
        }
    }

    /// Classified semantic tokens for an open document, cached by document
    /// version and index epoch so range and full requests share the work.
    pub fn semantic_raw(
        &self,
        path: &Path,
        version: i32,
        build: impl FnOnce() -> Vec<RawToken>,
    ) -> Vec<RawToken> {
        let epoch = self.index.epoch();
        let mut cache = self.semantic_cache.borrow_mut();
        if let Some((cached_version, cached_epoch, raw)) = cache.get(path)
            && *cached_version == version
            && *cached_epoch == epoch
        {
            return raw.clone();
        }
        let raw = build();
        cache.insert(path.to_path_buf(), (version, epoch, raw.clone()));
        raw
    }

    pub fn text(&self, path: &Path) -> Option<String> {
        if let Some(document) = self.documents.get(path) {
            return Some(document.text.clone());
        }
        let metadata = std::fs::metadata(path).ok()?;
        if metadata.len() > self.config.max_file_size {
            return None;
        }
        std::fs::read_to_string(path).ok()
    }

    pub fn line_index(&self, path: &Path) -> Option<(String, LineIndex)> {
        let text = self.text(path)?;
        let lines = LineIndex::new(&text);
        Some((text, lines))
    }

    pub fn range(&self, path: &Path, start: u32, end: u32) -> Range {
        if let Some(document) = self.documents.get(path) {
            return Range::new(
                document.position(start as usize),
                document.position(end as usize),
            );
        }
        match self.line_index(path) {
            Some((text, lines)) => Range::new(
                lines.position(&text, start as usize),
                lines.position(&text, end as usize),
            ),
            None => Range::new(Position::new(0, 0), Position::new(0, 0)),
        }
    }

    pub fn decl_range(&self, location: &DeclLocation) -> Option<Range> {
        let decl = self.index.decl(location)?;
        Some(self.range(&location.path, decl.name_span.start, decl.name_span.end))
    }

    pub fn location(&self, location: &DeclLocation) -> Option<Location> {
        let uri = uri::from_path(&location.path)?;
        Some(Location::new(uri, self.decl_range(location)?))
    }

    pub fn uri_for(&self, path: &Path) -> Option<Uri> {
        uri::from_path(path)
    }

    pub fn path_for(&self, uri: &Uri) -> Option<PathBuf> {
        uri::to_path(uri)
    }

    pub fn position(&self, path: &Path, offset: u32) -> Option<Position> {
        let document = self.documents.get(path)?;
        Some(document.position(offset as usize))
    }
}

/// Sends a request error; the caller has already matched the method.
pub fn method_not_found(request: Request) -> Response {
    Response::new_err(
        request.id,
        ErrorCode::MethodNotFound as i32,
        format!("unknown request: {}", request.method),
    )
}

/// Serializes a handler result, turning errors into internal errors.
pub fn respond<T: Serialize>(request: Request, result: crate::Result<T>) -> Response {
    match result {
        Ok(value) => match serde_json::to_value(value) {
            Ok(value) => Response::new_ok(request.id, value),
            Err(error) => Response::new_err(
                request.id,
                ErrorCode::InternalError as i32,
                error.to_string(),
            ),
        },
        Err(error) => Response::new_err(
            request.id,
            ErrorCode::InternalError as i32,
            error.to_string(),
        ),
    }
}

pub fn respond_option<T: Serialize>(request: Request, value: Option<T>) -> Response {
    match value {
        Some(value) => respond(request, Ok(value)),
        None => Response::new_ok(request.id, serde_json::Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_server::Connection;

    #[test]
    fn closing_a_document_reloads_it_from_disk() {
        let dir = std::env::temp_dir().join(format!("php-ls-close-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.php");
        std::fs::write(&path, "<?php\nclass Kept {}\n").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.open_document(path.clone(), 1, "<?php\nclass Edited {}\n".to_owned());
        server.close_document(&path);
        assert!(!server.documents.contains_key(&path));
        let file = server.index.file(&path).expect("re-indexed from disk");
        assert_eq!(file.decls[0].name, "Kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registers_watched_files_when_the_client_supports_it() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.register_watchers();
        assert!(
            client.receiver.try_recv().is_err(),
            "nothing without support"
        );

        server.watcher_dynamic_registration = true;
        server.register_watchers();
        let message = client
            .receiver
            .recv_timeout(Duration::from_millis(500))
            .unwrap();
        let Message::Request(request) = message else {
            panic!("expected a request");
        };
        assert_eq!(request.method, "client/registerCapability");
        assert_eq!(
            request.params["registrations"][0]["method"],
            "workspace/didChangeWatchedFiles"
        );
        let watchers = request.params["registrations"][0]["registerOptions"]["watchers"]
            .as_array()
            .unwrap();
        assert!(
            watchers
                .iter()
                .any(|watcher| watcher["globPattern"] == "**/*.php")
        );
    }

    #[test]
    fn polling_reindexes_a_changed_closed_file() {
        let dir = std::env::temp_dir().join(format!("php-ls-poll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.php");
        std::fs::write(&path, "<?php\nclass One {}\n").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.index_from_disk(&path);
        assert_eq!(server.index.file(&path).unwrap().decls[0].name, "One");

        std::fs::write(&path, "<?php\nclass Renamed {}\n").unwrap();
        server.last_poll = Instant::now() - Duration::from_secs(6);
        server.poll_stale();
        assert_eq!(server.index.file(&path).unwrap().decls[0].name, "Renamed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_indexing_progress() {
        let dir = std::env::temp_dir().join(format!("php-ls-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.php"), "<?php class A {}").unwrap();
        std::fs::write(dir.join("b.php"), "<?php class B {}").unwrap();
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.work_done_progress = true;
        server.initialized = true;
        server.set_roots(vec![dir.clone()]);

        let message = client
            .receiver
            .recv_timeout(Duration::from_millis(500))
            .unwrap();
        let Message::Request(request) = message else {
            panic!("expected the create request");
        };
        assert_eq!(request.method, "window/workDoneProgress/create");
        let message = client
            .receiver
            .recv_timeout(Duration::from_millis(500))
            .unwrap();
        let Message::Notification(begin) = message else {
            panic!("expected the begin progress notification");
        };
        assert_eq!(begin.method, "$/progress");
        assert_eq!(begin.params["value"]["kind"], "begin");

        while server.index.pending_count() > 0 {
            server
                .index
                .index_batch(Duration::from_secs(1), &server.config);
        }
        server.report_indexing();
        let message = client
            .receiver
            .recv_timeout(Duration::from_millis(500))
            .unwrap();
        let Message::Notification(end) = message else {
            panic!("expected the end progress notification");
        };
        assert_eq!(end.params["value"]["kind"], "end");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warns_when_the_index_file_cap_is_hit() {
        let dir = std::env::temp_dir().join(format!("php-ls-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.php"), "<?php class A {}").unwrap();
        let (connection, client) = Connection::memory();
        let mut config = Config::default();
        config.max_index_files = 0;
        let mut server = Server::new(connection, config);
        server.initialized = true;
        server.set_roots(vec![dir.clone()]);
        let message = client
            .receiver
            .recv_timeout(Duration::from_millis(500))
            .unwrap();
        let Message::Notification(show) = message else {
            panic!("expected showMessage");
        };
        assert_eq!(show.method, "window/showMessage");
        assert!(
            show.params["message"]
                .as_str()
                .unwrap()
                .contains("maxIndexFiles")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_cancelled_flags_only_the_in_flight_request() {
        let (connection, client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.begin_request(&RequestId::from(7i32));
        let cancel = |id| {
            Message::Notification(Notification::new(
                "$/cancelRequest".to_owned(),
                lsp_types::CancelParams {
                    id: lsp_types::NumberOrString::Number(id),
                },
            ))
        };
        client.sender.send(cancel(8)).unwrap();
        server.check_cancelled();
        assert!(!server.is_cancelled());
        assert_eq!(
            server.parked.borrow().len(),
            1,
            "another request's cancel is parked"
        );

        client.sender.send(cancel(7)).unwrap();
        server.check_cancelled();
        assert!(server.is_cancelled());
        assert_eq!(
            server.parked.borrow().len(),
            1,
            "the matching cancel is consumed"
        );
    }

    #[test]
    fn malformed_params_do_not_answer_method_not_found() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        for method in [
            "textDocument/hover",
            "textDocument/completion",
            "textDocument/signatureHelp",
            "textDocument/foldingRange",
            "textDocument/selectionRange",
            "textDocument/documentSymbol",
            "workspace/symbol",
            "textDocument/semanticTokens/full",
            "textDocument/inlayHint",
            "textDocument/documentLink",
            "textDocument/codeAction",
            "textDocument/prepareCallHierarchy",
            "textDocument/prepareTypeHierarchy",
            "textDocument/diagnostic",
        ] {
            let request = Request::new(
                RequestId::from(1i32),
                method.to_owned(),
                serde_json::json!({ "bogus": true }),
            );
            let response = protocol::handle_request(&mut server, request);
            assert!(
                response.response_result.is_ok(),
                "{method} answered MethodNotFound: {:?}",
                response.response_result
            );
        }
    }

    #[test]
    fn indexes_multiple_roots_and_drops_removed_ones() {
        let base = std::env::temp_dir().join(format!("php-ls-roots-{}", std::process::id()));
        let first = base.join("first");
        let second = base.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(first.join("a.php"), "<?php class Alpha {}").unwrap();
        std::fs::write(second.join("b.php"), "<?php class Beta {}").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.set_roots(vec![first.clone(), second.clone()]);
        while server.index.pending_count() > 0 {
            server
                .index
                .index_batch(Duration::from_secs(1), &server.config);
        }
        assert_eq!(server.index.class_decls("alpha").len(), 1);
        assert_eq!(server.index.class_decls("beta").len(), 1);

        server.remove_root(&second);
        assert!(server.index.class_decls("beta").is_empty());
        assert_eq!(server.index.class_decls("alpha").len(), 1);

        server.add_root(second.clone());
        while server.index.pending_count() > 0 {
            server
                .index
                .index_batch(Duration::from_secs(1), &server.config);
        }
        assert_eq!(server.index.class_decls("beta").len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
