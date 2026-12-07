//! Server state and the single-threaded message loop.

use crossbeam_channel::{Receiver, Sender, bounded, select_biased};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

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

use crate::analysis::composer::ComposerHints;
use crate::analysis::index::disk_cache::{DiskCache, DiskWriter};
use crate::analysis::index::{self, DeclLocation, PreparedFile, ScanParseBudget, WorkspaceIndex};
use crate::analysis::index_strings::ScanStrings;
use crate::analysis::resolve::split_last;
use crate::analysis::{AnalysisOptions, FileAnalysis, RefKind, analyze_open_at};
use crate::config::Config;
use crate::document::{Document, LineIndex};
use crate::features::semantic_tokens::RawToken;
use crate::protocol;
use crate::uri;

pub(crate) mod closed_navigation;
mod diagnostic_updates;
mod scan_queue;
mod workspace_paths;
use scan_queue::{Rank, ScanQueue, class_filename_alias, file_stem};

pub type SemanticCacheEntry = (i32, u64, Vec<RawToken>);

pub struct Server {
    pub(crate) stub_files: crate::analysis::builtins::StubFiles,
    pub connection: Connection,
    pub config: Config,
    pub roots: Vec<PathBuf>,
    root_aliases: Vec<workspace_paths::RootAlias>,
    pub documents: HashMap<PathBuf, Document>,
    pub analyses: HashMap<PathBuf, FileAnalysis>,
    pub index: WorkspaceIndex,
    pub pull_diagnostics: bool,
    pub(crate) diagnostic_refresh_support: bool,
    pub(crate) diagnostic_version_support: bool,
    diagnostic_updates: diagnostic_updates::DiagnosticUpdates,
    closed_navigation: closed_navigation::ClosedNavigation,
    pub(crate) workspace_diagnostic_cache: crate::features::diagnostics::workspace::Cache,
    pub(crate) deferred_call_index: RefCell<Option<crate::features::references::DeferredCallIndex>>,
    pub rename_file_support: bool,
    pub work_done_progress: bool,
    /// The client accepts `client/registerCapability` for file watching.
    pub watcher_dynamic_registration: bool,
    /// `initialized` has arrived; requests may now be sent to the client.
    pub initialized: bool,
    shutdown_received: bool,
    /// Classified semantic tokens per document: `(version, index epoch, raw)`.
    pub semantic_cache: RefCell<HashMap<PathBuf, SemanticCacheEntry>>,
    /// Messages read while a long request ran; the loop handles them first.
    parked: RefCell<VecDeque<Message>>,
    /// The in-flight request id, in JSON form, and its cancellation flag.
    current_request: Option<serde_json::Value>,
    cancelled: Cell<bool>,
    progress: Option<ProgressKind>,
    last_report: Instant,
    last_poll: Instant,
    background: bool,
    pub(crate) storage_path: Option<PathBuf>,
    cache_writer: Option<DiskWriter>,
    index_events: (Sender<IndexEvent>, Receiver<IndexEvent>),
    scan_priorities: Option<SharedScanPriorities>,
    scan_pending: usize,
    scan_superseded: HashSet<PathBuf>,
    staging_scan: bool,
    refresh_pending: HashSet<PathBuf>,
    refreshing: bool,
    refresh_events: (Sender<RefreshEvent>, Receiver<RefreshEvent>),
}

struct DiskUpdate {
    path: PathBuf,
    file: Option<PreparedFile>,
}

// Bound the number of prepared files that can wait to enter the live index.
const INDEX_EVENT_CAPACITY: usize = 4;
const REFRESH_EVENT_CAPACITY: usize = 1;
const PUBLICATION_POSTINGS: usize = 512;
const SCAN_CLASS_LIMIT: usize = 512;

enum IndexEvent {
    Started { files: usize, truncated: bool },
    File(Option<Box<PreparedFile>>),
    Finished { cache_hits: Option<usize> },
}

enum RefreshEvent {
    Update(Box<DiskUpdate>),
    Finished,
}

#[derive(Default)]
struct ScanPriorities {
    classes: HashSet<String>,
    composer_files: bool,
}

type SharedScanPriorities = Arc<Mutex<ScanPriorities>>;

impl ScanPriorities {
    fn merge(&mut self, update: Self) {
        for class in update.classes {
            if self.classes.len() == SCAN_CLASS_LIMIT {
                break;
            }
            self.classes.insert(class);
        }
        self.composer_files |= update.composer_files;
    }
}

struct ScanWork {
    files: ScanQueue,
    priorities: SharedScanPriorities,
    focused_classes: HashSet<String>,
    composer: ComposerHints,
    prioritize_composer_files: bool,
    new_classes: Vec<String>,
}

impl ScanWork {
    fn focus(&mut self, class: String) {
        if self.focused_classes.len() < SCAN_CLASS_LIMIT
            && self.focused_classes.insert(class.clone())
        {
            self.new_classes.push(class);
        }
    }

    fn follow_heritage(&mut self, file: &PreparedFile) {
        for edge in &file.file.heritage {
            if self.focused_classes.len() == SCAN_CLASS_LIMIT {
                break;
            }
            if self.focused_classes.contains(&edge.child) {
                self.focus(edge.parent.clone());
            }
        }
        for alias in &file.file.class_aliases {
            if self.focused_classes.contains(&alias.name) {
                self.focus(alias.target.to_lowercase());
            }
        }
    }

    fn next(&mut self) -> Option<(PathBuf, bool)> {
        // Take only the accumulated hints under this lock. The editor can
        // submit more hints while workers reorder the remaining files.
        let update = std::mem::take(&mut *self.priorities.lock().expect("scan priorities"));
        for class in update.classes {
            if self.focused_classes.len() == SCAN_CLASS_LIMIT {
                break;
            }
            self.focus(class);
        }
        let enable_autoload_files = update.composer_files
            && !self.prioritize_composer_files
            && !self.composer.files.is_empty();
        self.prioritize_composer_files |= enable_autoload_files;
        let new_classes = std::mem::take(&mut self.new_classes);
        if enable_autoload_files || !new_classes.is_empty() {
            self.reprioritize(&new_classes, enable_autoload_files);
        }
        self.files.pop_front()
    }

    fn reprioritize(&mut self, new_classes: &[String], flags_changed: bool) {
        let mut priorities: HashMap<&str, HashSet<&str>> = HashMap::new();
        for class in &self.focused_classes {
            let (namespace, stem) = split_last(class);
            let (_, directory) = split_last(namespace);
            priorities.entry(stem).or_default().insert(directory);
        }
        let composer = self.composer.priority(&self.focused_classes);
        let autoload_files = &self.composer.files;
        let prioritize_composer_files = self.prioritize_composer_files;
        let rank = |path: &Path| {
            if composer.classmap(path) {
                return Rank::Classmap;
            }
            let fallback = if prioritize_composer_files && autoload_files.contains(path) {
                Rank::Secondary
            } else {
                Rank::Normal
            };
            let Some(stem) = file_stem(path) else {
                return fallback;
            };
            if composer.prefix(path, &stem) {
                return Rank::AutoloadPath;
            }
            let Some(namespaces) = priorities.get(stem.as_str()) else {
                return if fallback == Rank::Normal
                    && class_filename_alias(&stem)
                        .is_some_and(|alias| priorities.contains_key(alias.as_str()))
                {
                    Rank::FilenameAlias
                } else {
                    fallback
                };
            };
            let directory = path
                .parent()
                .and_then(Path::file_name)
                .and_then(|directory| directory.to_str())
                .unwrap_or_default();
            if namespaces.contains(directory.to_ascii_lowercase().as_str()) {
                Rank::Preferred
            } else {
                Rank::Secondary
            }
        };
        if flags_changed {
            // These flags affect paths even when their stems match no class.
            self.files.reprioritize_all(rank);
        } else {
            let added_composer = self.composer.priority(new_classes);
            let composer_stems: Vec<_> = added_composer.stems().collect();
            let stems = new_classes
                .iter()
                .map(|class| split_last(class).1)
                .chain(composer_stems.iter().map(|stem| stem.as_ref()));
            self.files.reprioritize_stems(stems, rank);
        }
    }
}

fn parse_index_files(
    work: &Mutex<ScanWork>,
    config: &Config,
    events: &Sender<IndexEvent>,
    cache: Option<&DiskCache>,
    parse_budget: &ScanParseBudget,
    strings: &Arc<ScanStrings>,
) {
    let _strings = strings.install();
    loop {
        let next = work.lock().expect("index work queue").next();
        let Some((path, vendor)) = next else { break };
        let file = PreparedFile::read_cached(path, vendor, config, cache, Some(parse_budget));
        if let Some(file) = &file
            && (!file.file.heritage.is_empty() || !file.file.class_aliases.is_empty())
        {
            work.lock().expect("index work queue").follow_heritage(file);
        }
        if events.send(IndexEvent::File(file.map(Box::new))).is_err() {
            break;
        }
    }
}

fn read_disk_update(path: PathBuf, config: &Config, cache: Option<&DiskCache>) -> DiskUpdate {
    let file = index::is_php_file(&path, &config.extensions)
        .then(|| {
            PreparedFile::read_cached(path.clone(), index::is_vendor(&path), config, cache, None)
        })
        .flatten();
    DiskUpdate { path, file }
}

/// How the in-flight index announcement reaches the client.
#[derive(Clone)]
enum ProgressKind {
    WorkDone(ProgressToken),
    Log,
}

impl Server {
    pub fn new(connection: Connection, config: Config) -> Self {
        let mut index = WorkspaceIndex::new();
        index.builtins = AnalysisOptions::from(&config).builtins;
        Self {
            connection,
            stub_files: Default::default(),
            config,
            roots: Vec::new(),
            root_aliases: Vec::new(),
            documents: HashMap::new(),
            analyses: HashMap::new(),
            index,
            pull_diagnostics: false,
            diagnostic_refresh_support: false,
            diagnostic_version_support: false,
            diagnostic_updates: Default::default(),
            closed_navigation: Default::default(),
            workspace_diagnostic_cache: Default::default(),
            deferred_call_index: RefCell::new(None),
            rename_file_support: false,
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
            background: false,
            storage_path: None,
            cache_writer: None,
            index_events: bounded(INDEX_EVENT_CAPACITY),
            scan_priorities: None,
            scan_pending: 0,
            scan_superseded: HashSet::new(),
            staging_scan: false,
            refresh_pending: HashSet::new(),
            refreshing: false,
            refresh_events: bounded(REFRESH_EVENT_CAPACITY),
        }
    }

    pub(crate) fn enable_background_indexing(&mut self) {
        self.background = true;
    }

    fn start_scan(&mut self, retired: Option<WorkspaceIndex>) {
        // Dropping the old receiver also stops workers whose scan was replaced.
        self.index_events = bounded(INDEX_EVENT_CAPACITY);
        self.refresh_events = bounded(REFRESH_EVENT_CAPACITY);
        self.scan_priorities = None;
        self.refreshing = false;
        self.refresh_pending.clear();
        self.scan_pending = 0;
        self.scan_superseded.clear();
        self.staging_scan = false;
        self.announce_indexing();
        if self.roots.is_empty() && retired.is_none() {
            return;
        }
        let roots = self.roots.clone();
        let config = self.config.clone();
        let cache = self.disk_cache();
        let open_paths: HashSet<_> = self.documents.keys().cloned().collect();
        let events = self.index_events.0.clone();
        let priorities = SharedScanPriorities::default();
        self.scan_priorities = Some(Arc::clone(&priorities));
        for analysis in self.analyses.values() {
            self.prioritize_references(analysis);
        }
        std::thread::Builder::new()
            .name("php-analyzer-index".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                drop(retired);
                let available = std::thread::available_parallelism().map_or(1, |count| count.get());
                let workers = available.min(4);
                let (files, truncated, composer) = std::thread::scope(|scope| {
                    // A manifest-only workspace has no generated PHP maps
                    // to parse, so startup need not launch a second worker.
                    let parallel_metadata = workers > 1
                        && config.index_vendor
                        && roots
                            .iter()
                            .any(|root| root.join("vendor/composer").is_dir());
                    let metadata = parallel_metadata.then(|| {
                        std::thread::Builder::new()
                            .name("php-analyzer-composer".into())
                            .stack_size(64 * 1024 * 1024)
                            .spawn_scoped(scope, || ComposerHints::load(&roots, &config))
                            .expect("start Composer metadata worker")
                    });
                    let mut paths = (roots.len() > 1).then(HashSet::new);
                    let mut files = Vec::new();
                    let mut truncated = false;
                    for root in &roots {
                        let (entries, overflowed) =
                            index::collect_files_with_workers(root, &config, workers);
                        truncated |= overflowed;
                        files.extend(
                            entries
                                .into_iter()
                                // An open buffer already has a live entry. A
                                // later close queues a fresh read of its file.
                                .filter(|(path, _)| {
                                    paths
                                        .as_mut()
                                        .is_none_or(|paths| paths.insert(path.clone()))
                                        && !open_paths.contains(path)
                                }),
                        );
                    }
                    let composer = metadata.map_or_else(
                        || ComposerHints::load(&roots, &config),
                        |worker| worker.join().expect("read Composer metadata"),
                    );
                    (files, truncated, composer)
                });
                if events
                    .send(IndexEvent::Started {
                        files: files.len(),
                        truncated,
                    })
                    .is_err()
                {
                    return;
                }
                // Library declarations are generally more useful during
                // startup than test fixtures.
                let (mut sources, fixtures): (Vec<_>, Vec<_>) =
                    files.into_iter().partition(|(path, _)| {
                        !path.components().any(|component| {
                            matches!(
                                component.as_os_str().to_str(),
                                Some("test" | "tests" | "Tests")
                            )
                        })
                    });
                let restoring = cache.as_ref().is_some_and(DiskCache::has_snapshots);
                let fixtures = if restoring {
                    fixtures
                } else {
                    let (large, small): (Vec<_>, Vec<_>) =
                        fixtures.into_iter().partition(|(path, _)| {
                            std::fs::metadata(path).is_ok_and(|file| {
                                (index::LARGE_SOURCE_BYTES..=config.max_file_size)
                                    .contains(&file.len())
                            })
                        });
                    if !large.is_empty() {
                        // Let discovery and navigation lead with library
                        // files, then parse the large fixtures while the
                        // live index is still small.
                        let initial_sources = sources.len().min(128);
                        sources.splice(initial_sources..initial_sources, large);
                    }
                    small
                };
                let work = Mutex::new(ScanWork {
                    files: sources.into_iter().chain(fixtures).collect(),
                    priorities,
                    focused_classes: HashSet::new(),
                    composer,
                    prioritize_composer_files: false,
                    new_classes: Vec::new(),
                });
                let parse_budget = ScanParseBudget::new(workers);
                let strings = Arc::new(ScanStrings::default());
                // Restoring snapshots spends time opening and verifying
                // source files. Overlap those reads without opening more
                // parse slots when a snapshot is stale or missing.
                let readers = if restoring { available.min(8) } else { workers };
                std::thread::scope(|scope| {
                    for _ in 1..readers {
                        let work = &work;
                        let config = &config;
                        let events = &events;
                        let cache = cache.as_ref();
                        let parse_budget = &parse_budget;
                        let strings = &strings;
                        std::thread::Builder::new()
                            .stack_size(64 * 1024 * 1024)
                            .spawn_scoped(scope, move || {
                                parse_index_files(
                                    work,
                                    config,
                                    events,
                                    cache,
                                    parse_budget,
                                    strings,
                                );
                            })
                            .expect("start index parser");
                    }
                    parse_index_files(
                        &work,
                        &config,
                        &events,
                        cache.as_ref(),
                        &parse_budget,
                        &strings,
                    );
                });
                let _ = events.send(IndexEvent::Finished {
                    cache_hits: cache.as_ref().map(DiskCache::hits),
                });
            })
            .expect("start workspace index worker");
    }

    fn apply_index_event(&mut self, event: IndexEvent) {
        if self.shutdown_received {
            return;
        }
        match event {
            IndexEvent::Started { files, truncated } => {
                self.scan_pending = files;
                self.index.overflowed = truncated;
                self.announce_indexing();
            }
            IndexEvent::File(file) => self.insert_scan_file(file.map(|file| *file)),
            IndexEvent::Finished { cache_hits } => {
                self.scan_priorities = None;
                self.scan_superseded.clear();
                if let Some(hits) = cache_hits {
                    self.log_message(
                        MessageType::INFO,
                        format!("php-analyzer: reused {hits} cached files"),
                    );
                }
                self.report_indexing();
                self.semantic_index_changed();
            }
        }
    }

    fn apply_refresh_event(&mut self, event: RefreshEvent) {
        if self.shutdown_received {
            return;
        }
        match event {
            RefreshEvent::Update(update) => self.apply_disk_update(*update),
            RefreshEvent::Finished => self.refreshing = false,
        }
    }

    fn poll_refresh_during_cleanup(&mut self) -> bool {
        if self.index.staged_path().is_some() {
            return false;
        }
        if let Ok(event) = self.refresh_events.1.try_recv() {
            self.apply_refresh_event(event);
            true
        } else {
            false
        }
    }

    fn scan_file_is_current(&self, path: &Path) -> bool {
        !self.documents.contains_key(path)
            && !self.scan_superseded.contains(path)
            && !self.index.is_indexed(path)
    }

    fn insert_scan_file(&mut self, file: Option<PreparedFile>) {
        if let Some(file) = file
            && self.scan_file_is_current(&file.file.path)
        {
            if file.posting_count() > PUBLICATION_POSTINGS {
                self.index.stage_prepared(file);
                self.staging_scan = true;
                return;
            }
            self.index.insert_prepared(file);
        }
        self.finish_scan_file();
    }

    fn advance_publication(&mut self) {
        let discard = self.index.staged_path().is_some_and(|path| {
            if self.staging_scan {
                !self.scan_file_is_current(path)
            } else {
                self.documents.contains_key(path) || self.refresh_pending.contains(path)
            }
        });
        let epoch = self.index.epoch();
        let scanning = self.staging_scan;
        if self.index.advance_staged(PUBLICATION_POSTINGS, discard) && self.staging_scan {
            self.staging_scan = false;
            self.finish_scan_file();
        }
        if !scanning && self.index.epoch() != epoch {
            self.semantic_index_changed();
        }
    }

    fn finish_scan_file(&mut self) {
        self.scan_pending = self.scan_pending.saturating_sub(1);
        self.report_indexing();
    }

    fn pending_index_files(&self) -> usize {
        if self.background {
            self.scan_pending
        } else {
            self.index.pending_count()
        }
    }

    pub(crate) fn parameter_rename_index_ready(&self) -> bool {
        !self.index.overflowed
            && self.scan_priorities.is_none()
            && self.pending_index_files() == 0
            && self.index.staged_path().is_none()
            && !self.refreshing
            && self.refresh_pending.is_empty()
    }

    /// Replaces the workspace roots and rescans them.
    pub fn set_roots(&mut self, roots: Vec<PathBuf>) {
        let retired = if self.background {
            Some(self.index.replace_with_empty())
        } else {
            self.index.clear();
            None
        };
        self.update_workspace_roots(roots);
        if !self.background {
            for root in &self.roots {
                self.index.add_root(root, &self.config);
            }
        }
        self.index.builtins = AnalysisOptions::from(&self.config).builtins;
        self.refresh_open_documents();
        if self.background {
            self.start_scan(retired);
        } else if self.initialized {
            self.announce_indexing();
        }
    }

    pub fn add_root(&mut self, root: PathBuf) {
        if self.roots.contains(&root) {
            return;
        }
        let mut roots = self.roots.clone();
        roots.push(root.clone());
        if self.background {
            self.set_roots(roots);
            return;
        }
        self.update_workspace_roots(roots);
        self.index.add_root(&root, &self.config);
        self.refresh_open_documents();
        if self.initialized && self.progress.is_none() {
            self.announce_indexing();
        }
    }

    pub fn remove_root(&mut self, root: &Path) {
        let roots = self
            .roots
            .iter()
            .filter(|known| *known != root)
            .cloned()
            .collect();
        if self.background {
            self.set_roots(roots);
            return;
        }
        self.index.remove_root(root);
        self.update_workspace_roots(roots);
        self.refresh_open_documents();
    }

    /// Restore the open buffers after a root or index settings change. Only a
    /// change to the lexer mode or PHP target invalidates unchanged buffers.
    fn refresh_open_documents(&mut self) {
        let paths: Vec<PathBuf> = self.documents.keys().cloned().collect();
        for path in paths {
            match self.analyses.get(&path) {
                Some(analysis) if analysis.options == AnalysisOptions::from(&self.config) => {
                    if !self.index.is_indexed(&path) {
                        let document = &self.documents[&path];
                        self.index.index_file(
                            path.clone(),
                            index::is_vendor(&path),
                            document.text.len() as u64,
                            None,
                            analysis,
                        );
                    }
                }
                _ => self.analyze_path(&path),
            }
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
                    "php-analyzer: indexing stopped at {} files; raise phpAnalyzer.maxIndexFiles to include the rest",
                    self.config.max_index_files
                ),
            });
        }
        let total = self.pending_index_files();
        if total == 0 {
            return;
        }
        if self.work_done_progress {
            let token = NumberOrString::String("php-analyzer-index".to_owned());
            let request = Request::new(
                RequestId::from("php-analyzer-index-progress".to_owned()),
                lsp_types::request::WorkDoneProgressCreate::METHOD.to_owned(),
                WorkDoneProgressCreateParams {
                    token: token.clone(),
                },
            );
            let _ = self.connection.sender.send(request.into());
            self.send_progress(
                &token,
                WorkDoneProgress::Begin(WorkDoneProgressBegin {
                    title: "php-analyzer: indexing workspace".to_owned(),
                    cancellable: Some(false),
                    message: Some(format!("0/{total} files")),
                    percentage: Some(0),
                }),
            );
            self.progress = Some(ProgressKind::WorkDone(token));
        } else {
            self.log_message(
                MessageType::INFO,
                format!("php-analyzer: indexing {total} files"),
            );
            self.progress = Some(ProgressKind::Log);
        }
    }

    /// Reports or ends indexing progress. Called after each index batch.
    fn report_indexing(&mut self) {
        let Some(kind) = self.progress.clone() else {
            return;
        };
        let pending = self.pending_index_files();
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
        if self.scan_priorities.is_some() {
            // The final worker message also makes the index ready for
            // operations that require all postings.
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
                let indexed = self
                    .index
                    .files()
                    .filter(|file| file.modified.is_some())
                    .count();
                self.log_message(
                    MessageType::INFO,
                    format!("php-analyzer: indexing complete ({indexed} files indexed)"),
                );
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

    pub fn main_loop(mut self) -> crate::Result<()> {
        let messages = self.connection.receiver.clone();
        let no_index_events = crossbeam_channel::never();
        let no_refresh_events = crossbeam_channel::never();
        let no_diagnostic_events = crossbeam_channel::never();
        let (no_progress_sender, _no_progress_receiver) = bounded(0);
        let client_sender = self.connection.sender.clone();
        let mut cleanup_turn = false;
        if self.background {
            self.cache_writer = self.storage_path.as_deref().and_then(DiskWriter::start);
            self.start_scan(None);
        }
        loop {
            let parked = self.parked.get_mut().pop_front();
            if let Some(message) = parked {
                if self.handle_message(message)? {
                    return Ok(());
                }
            } else {
                // Keep one file in flight. A large file gets another slice
                // only after already queued LSP messages have run.
                let staging = !self.shutdown_received && self.index.has_pending_publication();
                let workspace_active = !staging && self.workspace_diagnostics_active();
                let workspace_events = if workspace_active {
                    self.workspace_diagnostic_events().cloned()
                } else {
                    None
                };
                let workspace_progress = workspace_active && self.workspace_progress_pending();
                let workspace_ready =
                    workspace_active && workspace_events.is_none() && !workspace_progress;
                let progress_sender = if workspace_progress {
                    &client_sender
                } else {
                    &no_progress_sender
                };
                let diagnostic_events = workspace_events.as_ref().unwrap_or(&no_diagnostic_events);
                let (index_events, refresh_events, idle) = if staging {
                    (&no_index_events, &no_refresh_events, Duration::ZERO)
                } else {
                    (
                        &self.index_events.1,
                        &self.refresh_events.1,
                        if workspace_ready {
                            Duration::ZERO
                        } else {
                            Duration::from_millis(10)
                        },
                    )
                };
                select_biased! {
                    recv(messages) -> message => match message {
                        Ok(message) => {
                            if self.handle_message(message)? {
                                return Ok(());
                            }
                        }
                        Err(_) => return Ok(()),
                    },
                    recv(self.closed_navigation.events) -> snapshot => {
                        self.receive_closed_navigation(snapshot.expect("server owns a navigation sender"))?;
                    },
                    recv(refresh_events) -> event => {
                        self.apply_refresh_event(event.expect("server owns a refresh event sender"));
                    },
                    recv(index_events) -> event => {
                        self.apply_index_event(event.expect("server owns an index event sender"));
                    },
                    recv(diagnostic_events) -> event => {
                        self.receive_workspace_diagnostic(event);
                    },
                    // Stdio's writer uses a rendezvous channel. A slow reader
                    // must not stall the request loop while progress is queued.
                    send(progress_sender, self.take_workspace_progress().expect("pending progress")) -> sent => {
                        sent?;
                    },
                    default(idle) => {
                        if staging {
                            // A ready disk version may publish while old
                            // records are hidden. Alternate with cleanup so
                            // a stream of updates cannot starve retirement.
                            if !cleanup_turn && self.poll_refresh_during_cleanup() {
                                cleanup_turn = true;
                            } else {
                                self.advance_publication();
                                cleanup_turn = false;
                            }
                        } else if workspace_ready {
                            self.advance_workspace_diagnostics()?;
                        } else {
                            self.poll_stale();
                            self.refresh_diagnostics_when_idle();
                        }
                    }
                }
            }
            self.refresh_if_pending();
        }
    }

    /// Handles one message. Returns `true` when the loop should exit cleanly.
    fn handle_message(&mut self, message: Message) -> crate::Result<bool> {
        match message {
            Message::Request(request) => {
                if request.method == lsp_types::request::Shutdown::METHOD {
                    self.shutdown_received = true;
                    self.cancel_workspace_diagnostics(None)?;
                    self.cancel_closed_navigation(None)?;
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
                if request.method == lsp_types::request::WorkspaceDiagnosticRequest::METHOD {
                    self.enqueue_workspace_diagnostics(request)?;
                    return Ok(false);
                }
                self.dispatch_navigation(request)?;
            }
            Message::Notification(notification) => {
                if notification.method == lsp_types::notification::Cancel::METHOD
                    && let Ok(id) = serde_json::from_value(notification.params["id"].clone())
                {
                    self.cancel_workspace_diagnostics(Some(&id))?;
                    self.cancel_closed_navigation(Some(&id))?;
                    return Ok(false);
                }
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
                    eprintln!("php-analyzer: notification handler panicked");
                }
            }
            Message::Response(response) => self.acknowledge_diagnostic_refresh(&response.id),
        }
        Ok(false)
    }

    /// Marks the start of the request the loop is about to run.
    fn dispatch_request(&mut self, request: Request) -> Response {
        let id = request.id.clone();
        // A handler panic must not take the whole server down.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            protocol::handle_request(self, request)
        })) {
            Ok(response) => response,
            Err(_) => {
                self.end_request();
                Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    "internal error: request handler panicked".to_owned(),
                )
            }
        }
    }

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

    /// Planning a deferred request can also consult the workspace. Only poll
    /// cancellation when the caller has installed a request ID.
    pub(crate) fn poll_request_cancellation(&self) -> bool {
        if self.current_request.is_none() {
            return false;
        }
        self.check_cancelled();
        self.is_cancelled()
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

    /// References can promote files without changing symbol identity.
    fn prioritize_references(&self, analysis: &FileAnalysis) {
        let Some(pending) = &self.scan_priorities else {
            return;
        };
        let mut priorities = ScanPriorities::default();
        for reference in analysis
            .name_refs
            .iter()
            .filter(|r| r.kind == RefKind::Class)
            .take(128)
        {
            let Some(ctx) = analysis.contexts.get(reference.ctx as usize) else {
                continue;
            };
            let class = ctx.class_name(&reference.name);
            priorities.classes.insert(class.to_lowercase());
        }
        priorities.composer_files = analysis.name_refs.iter().any(|reference| {
            reference.kind == RefKind::Function
                && analysis
                    .contexts
                    .get(reference.ctx as usize)
                    .is_some_and(|context| {
                        context
                            .function_candidates(&reference.name)
                            .iter()
                            .all(|candidate| {
                                self.index.builtins.function(candidate).is_none()
                                    && !self
                                        .index
                                        .has_named_declaration(RefKind::Function, candidate)
                            })
                    })
        });
        if !priorities.classes.is_empty() || priorities.composer_files {
            pending.lock().expect("scan priorities").merge(priorities);
        }
    }

    pub fn analyze_path(&mut self, path: &Path) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let analysis = analyze_open_at(path, document.text.as_bytes(), (&self.config).into());
        let workspace_requested = self.diagnostic_updates.workspace_requested;
        let refresh_enabled = self.config.diagnostics.any_enabled()
            && (self.documents.len() > 1 || workspace_requested);
        let previous = self.index.file(path);
        let cross_file_changed = (refresh_enabled || workspace_requested)
            && (crate::analysis::metadata::is_metadata_file(path)
                || diagnostic_updates::declarations_changed(
                    previous.map(|file| &**file),
                    &analysis.records,
                ));
        let local_epoch = (workspace_requested
            && self.analyses.contains_key(path)
            && previous.is_some()
            && !cross_file_changed
            && !self.index.has_competing_declarations(path))
        .then(|| self.workspace_diagnostic_epoch());
        let prepared = PreparedFile::new(
            path.to_path_buf(),
            index::is_vendor(path),
            document.text.len() as u64,
            None,
            &analysis,
        );
        // The new buffer must be visible to the next request. Retiring the
        // old version does not have to scan its shared posting lists now.
        if self.background
            && self
                .index
                .update_exceeds_budget(path, 0, PUBLICATION_POSTINGS)
        {
            self.index.stage_removal(path);
        }
        self.index.insert_prepared(prepared);
        self.analyses.insert(path.to_path_buf(), analysis);
        if let Some(epoch) = local_epoch {
            self.record_local_diagnostic_edit(path, epoch);
        }
        if refresh_enabled && cross_file_changed {
            self.queue_diagnostic_refresh();
        }
    }

    pub fn open_document(&mut self, path: PathBuf, version: i32, text: String) {
        // A displayed catalog source can contain signatures for other PHP
        // versions. It must not become a project declaration.
        if self.stub_files.contains(&path) {
            return;
        }
        self.closed_navigation.discard_snapshot(&path);
        self.documents
            .insert(path.clone(), Document::new(path.clone(), version, text));
        self.analyze_path(&path);
        if let Some(analysis) = self.analyses.get(&path) {
            self.prioritize_references(analysis);
        }
    }

    pub fn close_document(&mut self, path: &Path) {
        if self.stub_files.contains(path) {
            return;
        }
        self.documents.remove(path);
        self.forget_document_analysis(path);
        // The file is still part of the workspace: reload the last saved
        // contents so cross-file navigation keeps seeing it.
        if self.background
            && self
                .index
                .update_exceeds_budget(path, 0, PUBLICATION_POSTINGS)
        {
            self.index.stage_removal(path);
        } else {
            self.index.remove(path);
        }
        if !self.restore_other_buffer(path) {
            self.index_from_disk(path);
        }
        self.semantic_index_changed();
    }

    fn forget_document_analysis(&mut self, path: &Path) {
        self.analyses.remove(path);
        self.semantic_cache.borrow_mut().remove(path);
        self.forget_published_diagnostics(path);
    }

    /// Replaces the index entry for `path` with what is on disk now. A path
    /// that no longer exists (or is no longer indexable) is dropped instead.
    pub fn index_from_disk(&mut self, path: &Path) {
        if self.stub_files.contains(path) {
            return;
        }
        self.closed_navigation.discard_snapshot(path);
        if self.scan_priorities.is_some() {
            self.scan_superseded.insert(path.to_owned());
        }
        if self.background {
            self.refresh_pending.insert(path.to_owned());
        } else {
            self.apply_disk_update(read_disk_update(path.to_owned(), &self.config, None));
        }
    }

    pub(crate) fn refresh_watched_file(&mut self, path: &Path, deleted: bool) {
        if self.background {
            // Supersede older prepared results and hide the published
            // snapshot before another request can use its outdated ranges.
            // The worker checks the current disk state even after a delete.
            self.index_from_disk(path);
            self.remove_indexed_disk_file(path);
        } else if deleted {
            self.remove_indexed_disk_file(path);
        } else {
            self.index_from_disk(path);
        }
    }

    fn remove_indexed_disk_file(&mut self, path: &Path) {
        self.closed_navigation.discard_snapshot(path);
        if !self.index.is_indexed(path) {
            return;
        }
        if self.background {
            self.index.stage_removal(path);
        } else {
            self.index.remove(path);
        }
        self.semantic_index_changed();
    }

    fn refresh_if_pending(&mut self) {
        if !self.shutdown_received && !self.refreshing && !self.refresh_pending.is_empty() {
            self.start_refresh(Vec::new());
        }
    }

    fn start_refresh(&mut self, poll: Vec<(PathBuf, u64, Option<SystemTime>)>) {
        let paths = std::mem::take(&mut self.refresh_pending);
        let config = self.config.clone();
        let cache = self.disk_cache();
        let events = self.refresh_events.0.clone();
        self.refreshing = true;
        std::thread::Builder::new()
            .name("php-analyzer-refresh".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let apply = |path| {
                    let update = read_disk_update(path, &config, cache.as_ref());
                    events.send(RefreshEvent::Update(Box::new(update))).is_ok()
                };
                for path in &paths {
                    if !apply(path.clone()) {
                        return;
                    }
                }
                for (path, len, modified) in poll {
                    if paths.contains(&path)
                        || std::fs::metadata(&path).is_ok_and(|metadata| {
                            len == metadata.len() && modified == metadata.modified().ok()
                        })
                    {
                        continue;
                    }
                    if !apply(path) {
                        return;
                    }
                }
                let _ = events.send(RefreshEvent::Finished);
            })
            .expect("start disk index refresh");
    }

    fn disk_cache(&self) -> Option<DiskCache> {
        self.storage_path
            .as_deref()
            .map(|storage| DiskCache::new(storage, self.cache_writer.as_ref()))
    }

    fn apply_disk_update(&mut self, update: DiskUpdate) {
        if self.documents.contains_key(&update.path) || self.refresh_pending.contains(&update.path)
        {
            return;
        }
        if self.scan_priorities.is_some() {
            self.scan_superseded.insert(update.path.clone());
        }
        let Some(file) = update.file else {
            self.remove_indexed_disk_file(&update.path);
            return;
        };
        if self.background
            && self.index.update_exceeds_budget(
                &update.path,
                file.posting_count(),
                PUBLICATION_POSTINGS,
            )
        {
            self.index.stage_prepared(file);
            return;
        }
        let epoch = self.index.epoch();
        self.index.insert_prepared(file);
        if self.index.epoch() != epoch {
            self.semantic_index_changed();
        }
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
                id: "php-analyzer-watched-files".to_owned(),
                method: lsp_types::notification::DidChangeWatchedFiles::METHOD.to_owned(),
                register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                    watchers,
                })
                .ok(),
            }],
        };
        let request = Request::new(
            RequestId::from("php-analyzer-register-watchers".to_owned()),
            "client/registerCapability".to_owned(),
            params,
        );
        let _ = self.connection.sender.send(request.into());
    }

    /// Fallback for clients without file watching: every few seconds re-stat
    /// indexed closed files and re-index the changed ones. Open documents are
    /// authoritative, so they are skipped.
    fn poll_stale(&mut self) {
        if self.watcher_dynamic_registration
            || self.refreshing
            || self.shutdown_received
            || self.last_poll.elapsed() < Duration::from_secs(5)
        {
            return;
        }
        self.last_poll = Instant::now();
        if self.background {
            let files = self
                .index
                .files()
                .filter(|file| !self.documents.contains_key(&file.path))
                .map(|file| (file.path.clone(), file.len, file.modified))
                .collect();
            self.start_refresh(files);
            return;
        }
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
        let file = self.index.file_for(location)?;
        if let Some(range) = file.decl_range(location.index) {
            return Some(range);
        }
        let decl = file.decls.get(location.index)?;
        Some(self.range(&location.path, decl.name_span.start, decl.name_span.end))
    }

    pub fn location(&self, location: &DeclLocation) -> Option<Location> {
        let uri = self.uri_for(&location.path)?;
        Some(Location::new(uri, self.decl_range(location)?))
    }

    pub fn uri_for(&self, path: &Path) -> Option<Uri> {
        self.documents
            .get(path)
            .and_then(|document| document.client_uri.clone())
            .or_else(|| uri::from_path(path))
    }

    pub fn path_for(&self, uri: &Uri) -> Option<PathBuf> {
        self.client_path(uri)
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
    use crate::analysis::analyze;
    use lsp_server::Connection;

    #[test]
    fn scan_promotes_referenced_classes_without_dropping_other_files() {
        let priorities = SharedScanPriorities::default();
        let paths = [
            "src/Unrelated.php",
            "other/Request.php",
            "tests/RequestTest.php",
            "src/Http/Request.php",
            "src/Query.php",
            "src/class-task-list.php",
            "src/Row_Reader.php",
            "other/row-reader.php",
            "src/class-other.php",
        ];
        let mut work = ScanWork {
            files: paths.into_iter().map(|path| (path.into(), false)).collect(),
            priorities: Arc::clone(&priorities),
            focused_classes: HashSet::new(),
            composer: ComposerHints::default(),
            prioritize_composer_files: false,
            new_classes: Vec::new(),
        };
        priorities.lock().unwrap().merge(ScanPriorities {
            classes: HashSet::from([
                "http\\request".into(),
                "query".into(),
                "task_list".into(),
                "row_reader".into(),
            ]),
            ..ScanPriorities::default()
        });
        let order: Vec<_> = std::iter::from_fn(|| work.next())
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            order,
            [
                paths[3], paths[1], paths[4], paths[6], paths[5], paths[7], paths[0], paths[2],
                paths[8]
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn scan_coalesces_priority_hints_from_many_open_documents() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        let priorities = SharedScanPriorities::default();
        server.scan_priorities = Some(Arc::clone(&priorities));
        let mut files = VecDeque::from([("Unrelated.php".into(), false)]);
        for number in 0..12 {
            server.open_document(
                PathBuf::from(format!("/open{number}.php")),
                1,
                format!("<?php new Dependency{number}();"),
            );
            files.push_back((PathBuf::from(format!("src/Dependency{number}.php")), false));
        }
        let mut work = ScanWork {
            files: files.into_iter().collect(),
            priorities,
            focused_classes: HashSet::new(),
            composer: ComposerHints::default(),
            prioritize_composer_files: false,
            new_classes: Vec::new(),
        };
        for number in 0..12 {
            assert_eq!(
                work.next().unwrap().0,
                PathBuf::from(format!("src/Dependency{number}.php"))
            );
        }
        assert_eq!(work.next().unwrap().0, Path::new("Unrelated.php"));
        assert!(work.next().is_none());
    }

    #[test]
    fn composer_priorities_reorder_only_discovered_paths() {
        let root =
            std::env::temp_dir().join(format!("php-analyzer-composer-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for directory in [
            "vendor/composer",
            "vendor/library",
            "src/App",
            "tests/App",
            "node_modules",
        ] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        std::fs::write(
            root.join("composer.json"),
            r#"{
            "autoload": { "psr-4": { "App\\": "src/App", "Excluded\\": "node_modules" } }
        }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("vendor/composer/autoload_classmap.php"),
            br"<?php
$vendorDir = dirname(__DIR__);
return ['Library\\Failure' => $vendorDir . '/library/exceptions.php'];
",
        )
        .unwrap();
        for path in [
            "vendor/library/exceptions.php",
            "src/App/Widget.php",
            "tests/App/Widget.php",
            "node_modules/Hidden.php",
        ] {
            std::fs::write(root.join(path), "<?php").unwrap();
        }
        for include_vendor in [true, false] {
            let config = Config {
                index_vendor: include_vendor,
                ..Config::default()
            };
            let (files, _) = index::collect_files(&root, &config);
            let priorities = SharedScanPriorities::default();
            priorities.lock().unwrap().merge(ScanPriorities {
                classes: HashSet::from([
                    r"app\widget".into(),
                    r"library\failure".into(),
                    r"excluded\hidden".into(),
                ]),
                ..ScanPriorities::default()
            });
            let mut work = ScanWork {
                files: files.into_iter().collect(),
                priorities,
                focused_classes: HashSet::new(),
                composer: ComposerHints::load(std::slice::from_ref(&root), &config),
                prioritize_composer_files: false,
                new_classes: Vec::new(),
            };
            let paths: Vec<_> = std::iter::from_fn(|| work.next())
                .map(|(path, _)| path)
                .collect();
            let expected = if include_vendor {
                vec![
                    "vendor/library/exceptions.php",
                    "src/App/Widget.php",
                    "tests/App/Widget.php",
                    "vendor/composer/autoload_classmap.php",
                ]
            } else {
                vec!["src/App/Widget.php", "tests/App/Widget.php"]
            };
            assert_eq!(
                paths,
                expected
                    .into_iter()
                    .map(|path| root.join(path))
                    .collect::<Vec<_>>()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn later_priority_updates_preserve_already_promoted_files() {
        let priorities = SharedScanPriorities::default();
        let early_file = PathBuf::from("src/Http/Early.php");
        let mut work = ScanWork {
            files: [
                ("src/Unrelated.php".into(), false),
                ("src/Http/Child.php".into(), false),
                (early_file.clone(), false),
                ("src/Http/Base.php".into(), false),
            ]
            .into_iter()
            .collect(),
            priorities: Arc::clone(&priorities),
            focused_classes: HashSet::new(),
            composer: ComposerHints::default(),
            prioritize_composer_files: false,
            new_classes: Vec::new(),
        };
        priorities.lock().unwrap().merge(ScanPriorities {
            classes: HashSet::from(["http\\child".into(), "http\\early".into()]),
            ..ScanPriorities::default()
        });
        let (path, _) = work.next().unwrap();
        assert_eq!(path, Path::new("src/Http/Child.php"));
        let source = b"<?php namespace Http; class Child extends Base {}";
        work.follow_heritage(&PreparedFile::new(
            path,
            false,
            source.len() as u64,
            None,
            analyze(source, false),
        ));
        assert_eq!(work.next().unwrap().0, early_file);
        assert_eq!(work.next().unwrap().0, Path::new("src/Http/Base.php"));
        assert_eq!(work.next().unwrap().0, Path::new("src/Unrelated.php"));
    }

    #[test]
    fn focused_scan_promotes_transitive_heritage() {
        let priorities = SharedScanPriorities::default();
        let paths = [
            "src/Unrelated.php",
            "src/JsonResponse.php",
            "src/Response.php",
            "src/Message.php",
        ];
        let mut work = ScanWork {
            files: paths.into_iter().map(|path| (path.into(), false)).collect(),
            priorities: Arc::clone(&priorities),
            focused_classes: HashSet::new(),
            composer: ComposerHints::default(),
            prioritize_composer_files: false,
            new_classes: Vec::new(),
        };
        priorities.lock().unwrap().merge(ScanPriorities {
            classes: HashSet::from(["app\\jsonresponse".into()]),
            ..ScanPriorities::default()
        });
        for (path, text) in [
            (
                paths[1],
                "<?php namespace App; class JsonResponse extends Response {}",
            ),
            (
                paths[2],
                "<?php namespace App; class Response implements Message {}",
            ),
            (paths[3], "<?php namespace App; interface Message {}"),
        ] {
            assert_eq!(work.next().unwrap().0, Path::new(path));
            work.follow_heritage(&PreparedFile::new(
                path.into(),
                false,
                text.len() as u64,
                None,
                analyze(text.as_bytes(), false),
            ));
        }
        assert_eq!(work.next().unwrap().0, Path::new(paths[0]));
        assert!(work.next().is_none());
    }

    #[test]
    fn background_scan_cannot_replace_an_open_buffer_or_restore_a_removed_file() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        server.scan_priorities = Some(SharedScanPriorities::default());
        let path = PathBuf::from("/virtual/background.php");
        let stale = || {
            Some(PreparedFile::new(
                path.clone(),
                false,
                18,
                None,
                analyze(b"<?php class Disk {}", true),
            ))
        };
        server.open_document(path.clone(), 1, "<?php class Buffer {}".into());
        server.insert_scan_file(stale());
        assert_eq!(server.index.class_decls("Buffer").len(), 1);
        assert!(server.index.class_decls("Disk").is_empty());
        server.close_document(&path);
        server.insert_scan_file(stale());
        assert!(server.index.file(&path).is_none());
    }

    #[test]
    fn opening_a_staged_file_discards_partial_disk_postings() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let path = PathBuf::from("/virtual/large.php");
        let mut source = String::from("<?php ");
        for number in 0..2 * PUBLICATION_POSTINGS {
            source.push_str(&format!("class Disk{number} {{}} "));
        }
        server.scan_pending = 1;
        server.insert_scan_file(Some(PreparedFile::new(
            path.clone(),
            false,
            source.len() as u64,
            None,
            analyze(source.as_bytes(), false),
        )));
        assert_eq!(server.index.staged_path(), Some(path.as_path()));
        assert_eq!(server.scan_pending, 1);
        assert_eq!(server.index.files().count(), 0);

        server.advance_publication();
        assert_eq!(server.index.staged_path(), Some(path.as_path()));
        server.open_document(path.clone(), 1, "<?php class Buffer {}".into());
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert_eq!(server.scan_pending, 0);
        assert_eq!(server.index.class_decls("Buffer").len(), 1);
        for number in 0..2 * PUBLICATION_POSTINGS {
            assert!(
                server
                    .index
                    .class_decls(&format!("Disk{number}"))
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_small_disk_update_slices_cleanup_of_a_shared_posting_list() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let path = PathBuf::from("/virtual/small.php");
        let source = "<?php ".to_owned() + &"new Shared(); ".repeat(2 * PUBLICATION_POSTINGS);
        server.index.insert_prepared(PreparedFile::new(
            "/virtual/library.php".into(),
            false,
            source.len() as u64,
            None,
            analyze(source.as_bytes(), false),
        ));
        let prepare = |source: &str| DiskUpdate {
            path: path.clone(),
            file: Some(PreparedFile::new(
                path.clone(),
                false,
                source.len() as u64,
                None,
                analyze(source.as_bytes(), false),
            )),
        };
        server.apply_disk_update(prepare("<?php class Old {} new Shared();"));
        assert!(!server.index.has_pending_publication());
        server.apply_disk_update(prepare("<?php class Replacement {} new Shared();"));
        assert_eq!(server.index.staged_path(), Some(path.as_path()));
        assert_eq!(server.index.class_decls("Old").len(), 1);
        assert!(server.index.class_decls("Replacement").is_empty());

        server.advance_publication();
        assert!(server.index.staged_path().is_none());
        assert!(server.index.has_pending_publication());
        assert!(server.index.class_decls("Old").is_empty());
        assert_eq!(server.index.class_decls("Replacement").len(), 1);
        while server.index.has_pending_publication() {
            server.advance_publication();
        }

        server.apply_disk_update(DiskUpdate {
            path: path.clone(),
            file: None,
        });
        assert!(server.index.has_pending_publication());
        assert!(server.index.file(&path).is_none());
        assert!(server.index.class_decls("Replacement").is_empty());
        server.advance_publication();
        assert!(server.index.has_pending_publication());
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert_eq!(
            server
                .index
                .reference_locations(RefKind::Class, "Shared")
                .len(),
            2 * PUBLICATION_POSTINGS,
        );
    }

    #[test]
    fn closing_and_reopening_buffers_during_scan_hides_retired_postings() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let first = PathBuf::from("/virtual/first.php");
        let second = PathBuf::from("/virtual/second.php");
        let scanned = PathBuf::from("/virtual/scanned.php");
        let library = PathBuf::from("/virtual/library.php");
        let count = 2 * PUBLICATION_POSTINGS;
        let shared = "new Shared(); ".repeat(count);
        let prepare = |path: &Path, text: &str| {
            PreparedFile::new(
                path.to_owned(),
                false,
                text.len() as u64,
                None,
                analyze(text.as_bytes(), false),
            )
        };
        server
            .index
            .insert_prepared(prepare(&library, &format!("<?php {shared}")));
        server.open_document(
            first.clone(),
            1,
            "<?php class FirstBuffer {} new Shared();".into(),
        );
        server.open_document(
            second.clone(),
            1,
            "<?php class SecondBuffer {} new Shared();".into(),
        );
        server.scan_pending = 1;
        server.insert_scan_file(Some(prepare(
            &scanned,
            &format!("<?php class Scanned {{}} {shared}"),
        )));
        server.advance_publication();
        assert_eq!(server.index.staged_path(), Some(scanned.as_path()));

        server.close_document(&first);
        server.close_document(&second);
        assert!(server.index.class_decls("FirstBuffer").is_empty());
        assert!(server.index.class_decls("SecondBuffer").is_empty());
        assert_eq!(
            server
                .index
                .reference_locations(RefKind::Class, "Shared")
                .len(),
            count
        );
        server.advance_publication();
        assert_eq!(server.index.staged_path(), Some(scanned.as_path()));

        server.open_document(
            first.clone(),
            2,
            "<?php class Reopened {} new Shared();".into(),
        );
        while server.index.has_pending_publication() {
            let references = server.index.reference_locations(RefKind::Class, "Shared");
            assert!(
                references
                    .iter()
                    .all(|reference| reference.path == library || reference.path == first)
            );
            assert_eq!(references.len(), count + 1);
            server.advance_publication();
        }
        assert_eq!(server.scan_pending, 0);
        assert_eq!(server.index.class_decls("Reopened").len(), 1);
        assert_eq!(server.index.class_decls("Scanned").len(), 1);
        assert!(server.index.file(&second).is_none());
        assert_eq!(
            server
                .index
                .reference_locations(RefKind::Class, "Shared")
                .len(),
            2 * count + 1
        );
    }

    #[test]
    fn editing_a_buffer_publishes_new_symbols_before_cleaning_shared_postings() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let library = PathBuf::from("/virtual/library.php");
        let edited = PathBuf::from("/virtual/edited.php");
        let count = 3 * PUBLICATION_POSTINGS;
        server.open_document(
            library.clone(),
            1,
            format!("<?php {}", "new Shared(); ".repeat(count)),
        );
        server.open_document(
            edited.clone(),
            1,
            "<?php class OldVersion {} new Shared();".into(),
        );
        server.open_document(
            edited.clone(),
            2,
            "<?php class NewVersion {} new Shared();".into(),
        );
        assert!(server.index.has_pending_publication());
        loop {
            assert!(server.index.class_decls("OldVersion").is_empty());
            assert_eq!(server.index.class_decls("NewVersion").len(), 1);
            let references = server.index.reference_locations(RefKind::Class, "Shared");
            assert_eq!(references.len(), count + 1);
            assert_eq!(
                references
                    .iter()
                    .filter(|entry| entry.path == edited)
                    .count(),
                1
            );
            if !server.index.has_pending_publication() {
                break;
            }
            server.advance_publication();
        }
    }

    #[test]
    fn a_ready_disk_version_publishes_while_closed_buffer_records_are_cleaned() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let path = PathBuf::from("/virtual/saved.php");
        let saved = b"<?php class Saved {}";
        let shared = "new Shared(); ".repeat(3 * PUBLICATION_POSTINGS);
        server.open_document("/virtual/library.php".into(), 1, format!("<?php {shared}"));
        server.open_document(
            path.clone(),
            1,
            "<?php class Unsaved {} new Shared();".into(),
        );
        server.close_document(&path);
        server.advance_publication();
        assert!(server.index.has_pending_publication());
        assert!(server.index.class_decls("Unsaved").is_empty());

        // The worker has taken the queued reload and prepared its result.
        server.refresh_pending.clear();
        server
            .refresh_events
            .0
            .send(RefreshEvent::Update(Box::new(DiskUpdate {
                path: path.clone(),
                file: Some(PreparedFile::new(
                    path,
                    false,
                    saved.len() as u64,
                    None,
                    analyze(saved, false),
                )),
            })))
            .unwrap();
        assert!(server.poll_refresh_during_cleanup());
        assert!(server.index.has_pending_publication());
        assert_eq!(server.index.class_decls("Saved").len(), 1);
        assert!(server.index.class_decls("Unsaved").is_empty());
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert_eq!(server.index.class_decls("Saved").len(), 1);
    }

    #[test]
    fn a_large_disk_refresh_switches_declarations_before_cleaning_old_postings() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let path = PathBuf::from("/virtual/refresh.php");
        let prepare = |prefix: &str| {
            let mut source = "<?php ".to_owned();
            for number in 0..2 * PUBLICATION_POSTINGS {
                source.push_str(&format!("class {prefix}{number} {{}} "));
            }
            DiskUpdate {
                path: path.clone(),
                file: Some(PreparedFile::new(
                    path.clone(),
                    false,
                    source.len() as u64,
                    None,
                    analyze(source.as_bytes(), false),
                )),
            }
        };
        server.apply_disk_update(prepare("Old"));
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        let epoch = server.index.epoch();

        server.apply_disk_update(prepare("Stale"));
        server.advance_publication();
        server.index_from_disk(&path);
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert_eq!(server.index.epoch(), epoch);
        assert_eq!(server.index.class_decls("Old0").len(), 1);
        assert!(server.index.class_decls("Stale0").is_empty());
        server.refresh_pending.clear();

        server.apply_disk_update(prepare("New"));
        while server.index.staged_path().is_some() {
            assert_eq!(server.index.epoch(), epoch);
            assert_eq!(server.index.class_decls("Old0").len(), 1);
            assert!(server.index.class_decls("New0").is_empty());

            server.advance_publication();
        }
        assert!(server.index.has_pending_publication());
        assert_eq!(server.index.epoch(), epoch + 1);
        assert!(server.index.class_decls("Old0").is_empty());
        assert_eq!(server.index.class_decls("New0").len(), 1);

        while server.index.has_pending_publication() {
            server.advance_publication();
        }

        server.apply_disk_update(DiskUpdate {
            path: path.clone(),
            file: None,
        });
        assert!(server.index.has_pending_publication());
        assert!(server.index.file(&path).is_none());
        assert!(server.index.class_decls("New0").is_empty());
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert_eq!(server.index.epoch(), epoch + 2);
    }

    #[test]
    fn queued_request_runs_before_a_prepared_index_update() {
        let (connection, client) = Connection::memory();
        let server = Server::new(
            connection,
            Config {
                builtins: false,
                ..Config::default()
            },
        );
        let file = PreparedFile::new(
            "/virtual/dependency.php".into(),
            false,
            24,
            None,
            analyze(b"<?php class Dependency {}", false),
        );
        server
            .index_events
            .0
            .send(IndexEvent::File(Some(Box::new(file))))
            .unwrap();
        client
            .sender
            .send(
                Request::new(
                    RequestId::from(1),
                    lsp_types::request::WorkspaceSymbolRequest::METHOD.to_owned(),
                    serde_json::json!({"query": "Dependency"}),
                )
                .into(),
            )
            .unwrap();
        client
            .sender
            .send(
                Request::new(
                    RequestId::from(2),
                    lsp_types::request::Shutdown::METHOD.to_owned(),
                    (),
                )
                .into(),
            )
            .unwrap();
        client
            .sender
            .send(Notification::new(lsp_types::notification::Exit::METHOD.to_owned(), ()).into())
            .unwrap();

        server.main_loop().unwrap();
        let Message::Response(response) = client.receiver.try_recv().unwrap() else {
            panic!("expected workspace symbol response");
        };
        assert_eq!(response.id, RequestId::from(1));
        assert_eq!(response.response_result.unwrap(), serde_json::json!([]));
    }

    #[test]
    fn a_rescan_keeps_open_analyses_and_reads_saved_text_only_after_close() {
        let root =
            std::env::temp_dir().join(format!("php-analyzer-rescan-open-{}", std::process::id()));
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let path = root.join("entry.php");
        std::fs::write(&path, "<?php class Saved {}").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(
            connection,
            Config {
                short_open_tag: false,
                ..Config::default()
            },
        );
        server.enable_background_indexing();
        server.open_document(
            path.clone(),
            1,
            "<?php class Buffer {} ?><? class ShortTag {} ?>".into(),
        );
        let records = Arc::clone(&server.analyses[&path].records);
        assert!(server.index.class_decls("ShortTag").is_empty());

        let epoch = server.index.epoch();
        protocol::handle_notification(
            &mut server,
            Notification::new(
                "workspace/didChangeWorkspaceFolders".into(),
                serde_json::json!({"event": {"removed": [], "added": [
                    {"uri": uri::from_path(&root).unwrap(), "name": "root"},
                    {"uri": uri::from_path(&nested).unwrap(), "name": "nested"}
                ]}}),
            ),
        );
        assert_eq!(server.roots, [root.clone(), nested]);
        // One fresh index, then one publication for the already-open file.
        assert_eq!(server.index.epoch(), epoch + 2);
        assert!(Arc::ptr_eq(&server.analyses[&path].records, &records));
        assert_eq!(server.index.class_decls("Buffer").len(), 1);
        assert!(server.index.class_decls("Saved").is_empty());
        assert!(matches!(
            server
                .index_events
                .1
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            IndexEvent::Started {
                files: 0,
                truncated: false
            }
        ));

        protocol::handle_notification(
            &mut server,
            Notification::new(
                "workspace/didChangeConfiguration".into(),
                serde_json::json!({"settings": {"shortOpenTag": true}}),
            ),
        );
        assert!(!Arc::ptr_eq(&server.analyses[&path].records, &records));
        assert_eq!(server.index.class_decls("ShortTag").len(), 1);

        server.close_document(&path);
        server.refresh_if_pending();
        while server.refreshing {
            let event = server
                .refresh_events
                .1
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            server.apply_refresh_event(event);
        }
        assert!(server.index.class_decls("Buffer").is_empty());
        assert!(server.index.class_decls("ShortTag").is_empty());
        assert_eq!(server.index.class_decls("Saved").len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn background_updates_from_before_a_rescan_are_discarded() {
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let obsolete = server.refresh_events.0.clone();
        obsolete.send(RefreshEvent::Finished).unwrap();
        server.set_roots(Vec::new());

        assert!(obsolete.send(RefreshEvent::Finished).is_err());
        assert!(matches!(
            server
                .index_events
                .1
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            IndexEvent::Started {
                files: 0,
                truncated: false
            }
        ));
    }

    #[test]
    fn watched_events_hide_closed_file_and_reject_obsolete_publication() {
        use lsp_types::FileChangeType;

        let directory = std::env::temp_dir().join(format!(
            "php-analyzer-watched-events-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("provider.php");
        let uri = crate::uri::from_path(&path).unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        server.scan_priorities = Some(SharedScanPriorities::default());
        let notify = |server: &mut Server, typ| {
            crate::protocol::handle_notification(
                server,
                lsp_server::Notification::new(
                    "workspace/didChangeWatchedFiles".to_owned(),
                    serde_json::json!({"changes": [{"uri": uri, "type": typ}]}),
                ),
            );
        };
        let flush_refresh = |server: &mut Server| {
            loop {
                server.refresh_if_pending();
                if !server.refreshing {
                    break;
                }
                let event = server
                    .refresh_events
                    .1
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                server.apply_refresh_event(event);
            }
        };
        let mut source = String::from("<?php class OnDisk {}");
        for number in 0..2 * PUBLICATION_POSTINGS {
            source.push_str(&format!(" class Related{number} {{}}"));
        }
        let prepared = |text: &str| {
            PreparedFile::new(
                path.clone(),
                false,
                text.len() as u64,
                None,
                analyze(text.as_bytes(), false),
            )
        };
        server.index.insert_prepared(prepared(&source));
        server.refreshing = true;
        server.apply_disk_update(DiskUpdate {
            path: path.clone(),
            file: Some(prepared("<?php class Staged {}")),
        });
        assert_eq!(server.index.staged_path(), Some(path.as_path()));

        notify(&mut server, FileChangeType::DELETED);
        assert!(server.index.file(&path).is_none());
        assert!(server.index.class_decls("OnDisk").is_empty());
        assert!(server.index.has_pending_publication());
        while server.index.has_pending_publication() {
            server.advance_publication();
        }
        assert!(server.index.class_decls("Staged").is_empty());
        server.insert_scan_file(Some(prepared(&source)));
        assert!(server.index.file(&path).is_none());

        std::fs::write(&path, "<?php class Recreated {}").unwrap();
        notify(&mut server, FileChangeType::CREATED);
        server.apply_refresh_event(RefreshEvent::Update(Box::new(DiskUpdate {
            path: path.clone(),
            file: Some(prepared(&source)),
        })));
        assert!(server.index.file(&path).is_none());
        server.apply_refresh_event(RefreshEvent::Finished);
        flush_refresh(&mut server);
        assert_eq!(server.index.class_decls("Recreated").len(), 1);

        std::fs::write(&path, "<?php class FirstRewrite {}").unwrap();
        notify(&mut server, FileChangeType::CHANGED);
        assert!(server.index.class_decls("Recreated").is_empty());
        server.refresh_if_pending();
        let first_rewrite = server
            .refresh_events
            .1
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(first_rewrite, RefreshEvent::Update(_)));
        std::fs::write(&path, "<?php class LatestRewrite {}").unwrap();
        notify(&mut server, FileChangeType::CHANGED);
        server.apply_refresh_event(first_rewrite);
        assert!(server.index.class_decls("FirstRewrite").is_empty());
        flush_refresh(&mut server);
        assert_eq!(server.index.class_decls("LatestRewrite").len(), 1);

        server.open_document(path.clone(), 1, "<?php class Buffer {}".to_owned());
        notify(&mut server, FileChangeType::CHANGED);
        std::fs::remove_file(&path).unwrap();
        notify(&mut server, FileChangeType::DELETED);
        assert_eq!(server.index.class_decls("Buffer").len(), 1);
        assert!(server.refresh_pending.is_empty());
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn background_disk_refresh_skips_superseded_results() {
        let dir = std::env::temp_dir().join(format!("php-analyzer-refresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.php");
        std::fs::write(&path, "<?php class OldDisk {}").unwrap();
        let (connection, _client) = Connection::memory();
        let mut server = Server::new(connection, Config::default());
        server.enable_background_indexing();
        let read = |server: &Server| read_disk_update(path.clone(), &server.config, None);
        let old = read(&server);
        std::fs::write(&path, "<?php class NewDisk {}").unwrap();
        server.index_from_disk(&path);
        server.apply_disk_update(old);
        assert!(server.index.file(&path).is_none());

        server.refresh_pending.clear();
        let latest = read(&server);
        server.open_document(path.clone(), 1, "<?php class Buffer {}".into());
        server.apply_disk_update(latest);
        assert!(server.index.class_decls("NewDisk").is_empty());
        assert_eq!(server.index.class_decls("Buffer").len(), 1);

        server.close_document(&path);
        server.refresh_if_pending();
        while server.refreshing {
            let event = server
                .refresh_events
                .1
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            server.apply_refresh_event(event);
        }
        assert!(server.index.class_decls("Buffer").is_empty());
        assert_eq!(server.index.class_decls("NewDisk").len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closing_a_document_reloads_it_from_disk() {
        let dir = std::env::temp_dir().join(format!("php-analyzer-close-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("php-analyzer-poll-{}", std::process::id()));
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
        let dir =
            std::env::temp_dir().join(format!("php-analyzer-progress-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("php-analyzer-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.php"), "<?php class A {}").unwrap();
        let (connection, client) = Connection::memory();
        let config = Config {
            max_index_files: 0,
            ..Default::default()
        };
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
        let base = std::env::temp_dir().join(format!("php-analyzer-roots-{}", std::process::id()));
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
