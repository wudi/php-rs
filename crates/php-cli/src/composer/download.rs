use std::collections::{HashMap, VecDeque};
use std::env;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use curl::easy::Easy;
use md5::Md5;
use serde_json::Value;
use sha1::{Digest, Sha1};
use url::{Origin, Url};

use super::{
    Result,
    auth::Auth,
    cache::Cache,
    git_source,
    install::{Package, archive_dist, extract_package},
    progress::{ActiveTransfer, PackageProgress, TaskKind},
    script_callbacks::PreFileDownloadOutcome,
    scripts::Scripts,
    tree_cache::TreeCache,
};

pub(super) enum DownloadEventReq {
    Pre {
        url: String,
        kind: String,
        context: Value,
        transport_options: Value,
        reply: mpsc::SyncSender<std::result::Result<PreFileDownloadOutcome, String>>,
    },
    Post {
        file_name: Option<PathBuf>,
        checksum: Option<String>,
        url: String,
        kind: String,
        context: Value,
        reply: mpsc::SyncSender<std::result::Result<(), String>>,
    },
}

#[derive(Clone)]
pub(super) struct DownloadHookClient {
    tx: mpsc::Sender<DownloadEventReq>,
}

impl DownloadHookClient {
    pub(super) fn pre_file_download(
        &self,
        url: &str,
        kind: &str,
        context: &Value,
        transport_options: &Value,
    ) -> Result<PreFileDownloadOutcome> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(DownloadEventReq::Pre {
                url: url.to_owned(),
                kind: kind.to_owned(),
                context: context.clone(),
                transport_options: transport_options.clone(),
                reply,
            })
            .map_err(|_| "download hook channel closed")?;
        rx.recv()
            .map_err(|_| "download hook reply dropped")?
            .map_err(Into::into)
    }

    pub(super) fn post_file_download(
        &self,
        file_name: Option<&Path>,
        checksum: Option<&str>,
        url: &str,
        kind: &str,
        context: &Value,
    ) -> Result<()> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(DownloadEventReq::Post {
                file_name: file_name.map(Path::to_path_buf),
                checksum: checksum.map(str::to_owned),
                url: url.to_owned(),
                kind: kind.to_owned(),
                context: context.clone(),
                reply,
            })
            .map_err(|_| "download hook channel closed")?;
        rx.recv()
            .map_err(|_| "download hook reply dropped")?
            .map_err(Into::into)
    }
}

pub(super) fn pump_download_events(
    rx: mpsc::Receiver<DownloadEventReq>,
    scripts: &mut Scripts<'_>,
) {
    pump_download_events_with_progress(rx, scripts, None);
}

fn pump_download_events_with_progress(
    rx: mpsc::Receiver<DownloadEventReq>,
    scripts: &mut Scripts<'_>,
    progress: Option<&PackageProgress>,
) {
    while let Ok(req) = rx.recv() {
        let handle = || match req {
            DownloadEventReq::Pre {
                url,
                kind,
                context,
                transport_options,
                reply,
            } => {
                let res = scripts
                    .pre_file_download(&url, &kind, &context, &transport_options)
                    .map_err(|e| e.to_string());
                let _ = reply.send(res);
            }
            DownloadEventReq::Post {
                file_name,
                checksum,
                url,
                kind,
                context,
                reply,
            } => {
                let res = scripts
                    .post_file_download(
                        file_name.as_deref(),
                        checksum.as_deref(),
                        &url,
                        &kind,
                        &context,
                    )
                    .map_err(|e| e.to_string());
                let _ = reply.send(res);
            }
        };
        if let Some(progress) = progress {
            progress.suspend(handle);
        } else {
            handle();
        }
    }
}

pub(super) fn run_with_download_hooks<R: Send>(
    scripts: Option<&mut Scripts<'_>>,
    run: impl FnOnce(Option<&DownloadHookClient>) -> Result<R> + Send,
) -> Result<R> {
    let Some(scripts) = scripts else {
        return run(None);
    };
    if !scripts.has_download_listeners()? {
        return run(None);
    }
    let (tx, rx) = mpsc::channel();
    let client = DownloadHookClient { tx };
    thread::scope(|scope| {
        let worker = thread::Builder::new().spawn_scoped(scope, move || {
            let result = run(Some(&client)).map_err(|e| e.to_string());
            drop(client);
            result
        })?;
        pump_download_events(rx, scripts);
        worker
            .join()
            .map_err(|_| "download hook runner panicked")?
            .map_err(Into::into)
    })
}

struct Transport<'a> {
    auth: &'a Auth,
    secure_http: bool,
    offline: bool,
}

#[derive(Default)]
struct Queue {
    has_cooldowns: AtomicBool,
    state: Mutex<QueueState>,
    changed: Condvar,
}

#[derive(Default)]
struct QueueState {
    next: usize,
    running: usize,
    cancelled: bool,
    delayed: Vec<(usize, DelayedTransfer)>,
    cooldowns: HashMap<Origin, Instant>,
}

struct Job<'a> {
    queue: &'a Queue,
    index: usize,
    delayed: Option<DelayedTransfer>,
}

struct DelayedTransfer {
    transfer: Transfer,
    origin: Option<Origin>,
    until: Instant,
}

impl Queue {
    fn take(&self, count: usize) -> Option<Job<'_>> {
        let mut state = self.state.lock().unwrap();
        while !state.cancelled {
            let mut ready = None;
            let mut wake_at = None;
            let now = Instant::now();
            for (index, (_, delayed)) in state.delayed.iter().enumerate() {
                let until = delayed
                    .origin
                    .as_ref()
                    .and_then(|origin| state.cooldowns.get(origin))
                    .copied()
                    .unwrap_or(delayed.until)
                    .max(delayed.until);
                if now >= until {
                    // Fill a newly available origin with requests that can still
                    // extend its cooldown, so retries don't consume that window.
                    if delayed.transfer.retries == 0 {
                        ready = Some(index);
                        break;
                    }
                    ready.get_or_insert(index);
                } else {
                    wake_at = Some(wake_at.map_or(until, |wake: Instant| wake.min(until)));
                }
            }
            let (index, delayed) = if let Some(ready) = ready {
                let (index, delayed) = state.delayed.swap_remove(ready);
                (index, Some(delayed))
            } else if state.next < count {
                let index = state.next;
                state.next += 1;
                (index, None)
            } else if let Some(wake_at) = wake_at {
                (state, _) = self
                    .changed
                    .wait_timeout(state, wake_at.saturating_duration_since(Instant::now()))
                    .unwrap();
                continue;
            } else if state.running > 0 {
                state = self.changed.wait(state).unwrap();
                continue;
            } else {
                break;
            };
            state.running += 1;
            return Some(Job {
                queue: self,
                index,
                delayed,
            });
        }
        None
    }

    fn cooldown(&self, url: &str) -> Option<(Origin, Instant)> {
        if !self.has_cooldowns.load(Relaxed) {
            return None;
        }
        let origin = Url::parse(url).ok()?.origin();
        let state = self.state.lock().unwrap();
        let &until = state.cooldowns.get(&origin)?;
        (until > Instant::now()).then_some((origin, until))
    }

    fn delay_origin(&self, origin: Origin, until: Instant) {
        self.state
            .lock()
            .unwrap()
            .cooldowns
            .entry(origin)
            .and_modify(|existing| *existing = (*existing).max(until))
            .or_insert(until);
        self.has_cooldowns.store(true, Relaxed);
    }

    fn cancel(&self) {
        self.state.lock().unwrap().cancelled = true;
        self.changed.notify_all();
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        let mut state = self.queue.state.lock().unwrap();
        state.running -= 1;
        state.cancelled |= thread::panicking();
        let delayed = self.delayed.take();
        let changed = delayed.is_some() || state.running == 0 || state.cancelled;
        if let Some(delayed) = delayed {
            state.delayed.push((self.index, delayed));
        }
        if changed {
            self.queue.changed.notify_all();
        }
    }
}

pub(super) struct ExtractionSlots {
    available: Mutex<usize>,
    changed: Condvar,
}

impl ExtractionSlots {
    fn new() -> Self {
        let fallback = thread::available_parallelism().map_or(1, |count| count.get().min(8));
        let limit = env::var("COMPOSER_MAX_PARALLEL_PROCESSES")
            .ok()
            .and_then(|value| value.trim().parse::<i32>().ok())
            .map_or(fallback, |value| value.clamp(1, 50) as usize);
        Self {
            available: Mutex::new(limit),
            changed: Condvar::new(),
        }
    }

    pub(super) fn acquire(&self) -> ExtractionSlot<'_> {
        let available = self.available.lock().unwrap();
        let mut available = self
            .changed
            .wait_while(available, |count| *count == 0)
            .unwrap();
        *available -= 1;
        ExtractionSlot(self)
    }
}

pub(super) struct ExtractionSlot<'a>(&'a ExtractionSlots);

impl Drop for ExtractionSlot<'_> {
    fn drop(&mut self) {
        *self.0.available.lock().unwrap() += 1;
        self.0.changed.notify_one();
    }
}

pub(super) fn install(
    packages: &[&Package],
    work: &Path,
    vendor: Option<&Path>,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
) -> Result<Vec<String>> {
    let progress = make_progress(packages, vendor, true, None);
    let result = install_packages(
        packages,
        work,
        None,
        vendor,
        secure_http,
        auth,
        cache,
        git_cache,
        true,
        None,
        Some(&progress),
    )?;
    progress.finish();
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn install_with_hooks(
    packages: &[&Package],
    work: &Path,
    root: &Path,
    vendor: Option<&Path>,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
    scripts: Option<&mut Scripts<'_>>,
) -> Result<Vec<String>> {
    install_with_hooks_labeled(
        packages,
        work,
        root,
        vendor,
        secure_http,
        auth,
        cache,
        git_cache,
        scripts,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn install_with_hooks_labeled(
    packages: &[&Package],
    work: &Path,
    root: &Path,
    vendor: Option<&Path>,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
    scripts: Option<&mut Scripts<'_>>,
    label: Option<(&'static str, &'static str)>,
) -> Result<Vec<String>> {
    let progress = make_progress(packages, vendor, true, label);
    let has_hooks = scripts.is_some();
    if !has_hooks {
        let result = install_packages(
            packages,
            work,
            Some(root),
            vendor,
            secure_http,
            auth,
            cache,
            git_cache,
            true,
            None,
            Some(&progress),
        )?;
        progress.finish();
        return Ok(result);
    }
    let scripts = scripts.unwrap();
    if !scripts.has_download_listeners()? {
        let result = install_packages(
            packages,
            work,
            Some(root),
            vendor,
            secure_http,
            auth,
            cache,
            git_cache,
            true,
            None,
            Some(&progress),
        )?;
        progress.finish();
        return Ok(result);
    }
    let (tx, rx) = mpsc::channel();
    let client = DownloadHookClient { tx };
    let progress_ref = &progress;
    let result = thread::scope(|scope| -> Result<Vec<String>> {
        let runner = thread::Builder::new().spawn_scoped(scope, move || {
            let result = install_packages(
                packages,
                work,
                Some(root),
                vendor,
                secure_http,
                auth,
                cache,
                git_cache,
                true,
                Some(&client),
                Some(progress_ref),
            )
            .map_err(|e| e.to_string());
            drop(client);
            result
        })?;
        pump_download_events_with_progress(rx, scripts, Some(progress_ref));
        runner
            .join()
            .map_err(|_| "package download coordinator panicked")?
            .map_err(Into::into)
    })?;
    progress.finish();
    Ok(result)
}

fn make_progress(
    packages: &[&Package],
    vendor: Option<&Path>,
    report: bool,
    label: Option<(&'static str, &'static str)>,
) -> PackageProgress {
    let (action, action_past) = label.unwrap_or(if vendor.is_some() {
        ("Installing", "Installed")
    } else {
        ("Downloading", "Downloaded")
    });
    let single_label =
        (packages.len() == 1).then(|| format!("{} ({})", packages[0].name, packages[0].version));
    let count = if report { packages.len() } else { 0 };
    PackageProgress::start(action, action_past, count, single_label)
}

pub(super) fn prepare_comparison(
    packages: &[&Package],
    work: &Path,
    vendor: &Path,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
) -> Result<()> {
    install_packages(
        packages,
        work,
        None,
        Some(vendor),
        secure_http,
        auth,
        cache,
        None,
        false,
        None,
        None,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn install_packages(
    packages: &[&Package],
    work: &Path,
    root: Option<&Path>,
    vendor: Option<&Path>,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
    report: bool,
    hook: Option<&DownloadHookClient>,
    progress: Option<&PackageProgress>,
) -> Result<Vec<String>> {
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    let show_item_lines = report && progress.is_none_or(PackageProgress::show_item_lines);
    let limit = env::var("COMPOSER_MAX_PARALLEL_HTTP")
        .ok()
        .and_then(|value| value.trim().parse::<i32>().ok())
        .map_or(32, |value| value.clamp(1, 50) as usize);
    let transport = Transport {
        auth,
        secure_http,
        offline: env::var_os("COMPOSER_DISABLE_NETWORK")
            .is_some_and(|value| !value.is_empty() && value != "0"),
    };
    let trees = vendor
        .and(cache)
        .filter(|_| hook.is_none())
        .and_then(|cache| TreeCache::new(cache, work));
    let slots = ExtractionSlots::new();
    let queue = Queue::default();
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..limit.min(packages.len()) {
            let worker = thread::Builder::new().spawn_scoped(scope, || {
                let result = (|| -> Result<Vec<String>> {
                    let mut dist_fallbacks = Vec::new();
                    let mut request = None;
                    'jobs: while let Some(mut job) = queue.take(packages.len()) {
                        let index = job.index;
                        let package = packages[index];
                        let archive = work.join(format!("{index}.{}", package.dist_type()));
                        let destination = vendor.map(|v| {
                            if let Some(root_dir) = root {
                                package.physical_path(root_dir, v)
                            } else {
                                v.join(&package.install_path)
                            }
                        });
                        let mut transfer = if let Some(delayed) = job.delayed.take() {
                            delayed.transfer
                        } else {
                            if let Some(source) = &package.git {
                                let _git_transfer = progress.map(|p| {
                                    p.begin_task(
                                        &package.name,
                                        &package.version,
                                        TaskKind::CloningGit,
                                    )
                                });
                                match source.prepare(
                                    transport.secure_http,
                                    transport.offline,
                                    git_cache,
                                ) {
                                    Ok(mirror) => {
                                        if let Some(dest) = &destination {
                                            source
                                                .install_to(
                                                    dest,
                                                    work,
                                                    transport.secure_http,
                                                    transport.offline,
                                                    mirror.as_deref(),
                                                )
                                                .map_err(|error| {
                                                    format!("{}: {error}", package.name)
                                                })?;
                                        }
                                        drop(_git_transfer);
                                        if let Some(progress) = progress {
                                            progress.complete_git(&package.name);
                                        }
                                        continue;
                                    }
                                    Err(error) => {
                                        drop(_git_transfer);
                                        let failure = format!(
                                            "Failed to download {} from source: {error}",
                                            package.name
                                        );
                                        if !package.metadata.get("dist").is_some_and(archive_dist) {
                                            return Err(failure.into());
                                        }
                                        if let Some(progress) = progress {
                                            progress.println(format!("    {failure}"));
                                            progress.println("    Now trying to download from dist");
                                        } else {
                                            eprintln!("    {failure}");
                                            eprintln!("    Now trying to download from dist");
                                        }
                                        dist_fallbacks.push(package.name.clone());
                                    }
                                }
                            }
                            Transfer::new(package)
                        };
                        let pkg_context =
                            hook.map(|_| Value::Object(package.metadata.clone()));
                        loop {
                            let initial_kind = if !transfer.checked_cache && cache.is_some() {
                                TaskKind::RestoringCache
                            } else {
                                TaskKind::Downloading
                            };
                            let mut active_transfer = progress.map(|p| {
                                p.begin_task(&package.name, &package.version, initial_kind)
                            });
                            if !transfer.checked_cache {
                                if let Some(hook) = hook {
                                    let initial_opts = transfer.initial_transport_options(package);
                                    let outcome = hook.pre_file_download(
                                        &transfer.base_url,
                                        "package",
                                        pkg_context.as_ref().unwrap(),
                                        &initial_opts,
                                    )?;
                                    if let Some(custom_key) = outcome.cache_key {
                                        transfer.cache_key = custom_key;
                                    } else if outcome.url != transfer.base_url {
                                        transfer.cache_key = outcome.url.clone();
                                    }
                                    transfer.base_url = outcome.url;
                                    transfer.hook_headers =
                                        extract_http_headers(&outcome.transport_options);
                                }
                                let cache_key = &transfer.cache_key;
                                if let (Some(cache), Some(trees), Some(dest)) =
                                    (cache, &trees, destination.as_deref())
                                    && cache.restore_tree(package, cache_key, trees, dest, work)
                                {
                                    drop(active_transfer);
                                    if show_item_lines {
                                        super::install::report_tree_restore(package, progress);
                                    }
                                    if let Some(progress) = progress {
                                        progress.complete_cached(&package.name);
                                    }
                                    continue 'jobs;
                                }
                                if let Some(cache) = cache
                                    && cache.restore(package, cache_key, &archive)?
                                {
                                    if let Some(hook) = hook {
                                        hook.post_file_download(
                                            Some(&archive),
                                            (!package.checksum.is_empty())
                                                .then_some(package.checksum.as_str()),
                                            &transfer.base_url,
                                            "package",
                                            pkg_context.as_ref().unwrap(),
                                        )?;
                                    }
                                    if let Some(active) = active_transfer.as_mut() {
                                        active.set_extracting();
                                    }
                                    let extracted = destination.as_deref().map_or(Ok(()), |dest| {
                                        extract_package(
                                            package,
                                            &archive,
                                            work,
                                            dest,
                                            trees.as_ref(),
                                            &slots,
                                            show_item_lines,
                                            progress,
                                        )
                                    });
                                    std::fs::remove_file(&archive)?;
                                    if extracted.is_ok() {
                                        drop(active_transfer);
                                        if let Some(progress) = progress {
                                            progress.complete_cached(&package.name);
                                        }
                                        continue 'jobs;
                                    }
                                    if transport.offline
                                        && !transfer.base_url.starts_with("file://")
                                    {
                                        extracted?;
                                    }
                                }
                                transfer.checked_cache = true;
                                if initial_kind != TaskKind::Downloading
                                    && let Some(active) = active_transfer.as_mut()
                                {
                                    active.set_downloading();
                                }
                                if vendor.is_none() && show_item_lines {
                                    let line = format!(
                                        "  - Downloading {} ({})",
                                        package.name, package.version
                                    );
                                    if let Some(progress) = progress {
                                        progress.println(line);
                                    } else {
                                        eprintln!("{line}");
                                    }
                                }
                            }
                            let request = match &mut request {
                                Some(request) => request,
                                slot @ None => slot.insert(http_request()?),
                            };
                            let (cache_key, final_url) = match fetch(
                                request,
                                &archive,
                                package,
                                &transport,
                                &queue,
                                transfer,
                                active_transfer.as_mut(),
                            )
                            .map_err(|error| format!("{}: {error}", package.name))?
                            {
                                Fetch::Complete(cache_key, final_url) => (cache_key, final_url),
                                Fetch::Delayed(delayed) => {
                                    drop(active_transfer);
                                    job.delayed = Some(delayed);
                                    continue 'jobs;
                                }
                                Fetch::Failed(mut failed, error) => {
                                    drop(active_transfer);
                                    if !failed.advance() {
                                        return Err(format!("{}: {error}", package.name).into());
                                    }
                                    let _ = std::fs::remove_file(&archive);
                                    if report {
                                        let line = format!(
                                            "    Failed downloading {}, trying the next URL ({error})",
                                            package.name
                                        );
                                        if let Some(progress) = progress {
                                            progress.println(line);
                                        } else {
                                            eprintln!("{line}");
                                        }
                                    }
                                    transfer = failed;
                                    continue;
                                }
                            };
                            if let Some(hook) = hook {
                                hook.post_file_download(
                                    Some(&archive),
                                    (!package.checksum.is_empty())
                                        .then_some(package.checksum.as_str()),
                                    &final_url,
                                    "package",
                                    pkg_context.as_ref().unwrap(),
                                )?;
                            }
                            if let Some(dest) = destination.as_deref() {
                                if let Some(active) = active_transfer.as_mut() {
                                    active.set_extracting();
                                }
                                extract_package(
                                    package,
                                    &archive,
                                    work,
                                    dest,
                                    trees.as_ref(),
                                    &slots,
                                    show_item_lines,
                                    progress,
                                )?;
                            }
                            drop(active_transfer);
                            if !cache.is_some_and(|cache| cache.store(package, &cache_key, &archive))
                            {
                                let _ = std::fs::remove_file(archive);
                            }
                            if let Some(progress) = progress {
                                progress.complete_downloaded(&package.name);
                            }
                            break;
                        }
                    }
                    Ok(dist_fallbacks)
                })();
                if result.is_err() {
                    queue.cancel();
                }
                result.map_err(|error| error.to_string())
            });
            match worker {
                Ok(worker) => workers.push(worker),
                Err(error) => {
                    queue.cancel();
                    return Err(error.into());
                }
            }
        }
        let mut first_error = None;
        let mut dist_fallbacks = Vec::new();
        for worker in workers {
            match worker
                .join()
                .map_err(|_| "package download worker panicked")?
            {
                Ok(fallbacks) => dist_fallbacks.extend(fallbacks),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error.into()),
            None => Ok(dist_fallbacks),
        }
    })
}

fn http_request() -> Result<Easy> {
    let mut request = Easy::new();
    request.connect_timeout(Duration::from_secs(15))?;
    request.timeout(Duration::from_secs(300))?;
    request.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
    Ok(request)
}

struct Transfer {
    base_url: String,
    cache_key: String,
    canonical_origin: Option<Origin>,
    hook_headers: Vec<String>,
    mirrors: VecDeque<String>,
    redirected_url: Option<String>,
    checked_cache: bool,
    redirects: u8,
    retries: u8,
}

impl Transfer {
    fn new(package: &Package) -> Self {
        let (base_url, mirrors) = dist_urls(package);
        let canonical_origin = Url::parse(&package.url).ok().map(|u| u.origin());
        let cache_key = base_url.clone();
        Self {
            base_url,
            cache_key,
            canonical_origin,
            hook_headers: Vec::new(),
            mirrors,
            redirected_url: None,
            checked_cache: false,
            redirects: 0,
            retries: 0,
        }
    }

    fn url(&self) -> &str {
        self.redirected_url.as_deref().unwrap_or(&self.base_url)
    }

    fn initial_transport_options(&self, package: &Package) -> Value {
        package
            .metadata
            .get("transport-options")
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn advance(&mut self) -> bool {
        let Some(url) = self.mirrors.pop_front() else {
            return false;
        };
        self.base_url = url.clone();
        self.cache_key = url;
        self.hook_headers.clear();
        self.redirected_url = None;
        self.checked_cache = false;
        self.redirects = 0;
        self.retries = 0;
        true
    }

    fn defer(self, queue: &Queue, delay: Duration, whole_origin: bool) -> DelayedTransfer {
        let origin = Url::parse(self.url()).ok().map(|url| url.origin());
        let until = Instant::now() + delay;
        if whole_origin && let Some(origin) = &origin {
            queue.delay_origin(origin.clone(), until);
        }
        DelayedTransfer {
            transfer: self,
            origin,
            until,
        }
    }
}

pub(super) fn extract_http_headers(options: &Value) -> Vec<String> {
    options
        .pointer("/http/header")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|h| !h.contains(['\r', '\n']))
        .map(str::to_owned)
        .collect()
}

fn dist_urls(package: &Package) -> (String, VecDeque<String>) {
    let dist = package.metadata.get("dist").unwrap_or(&Value::Null);
    let primary = expand_dist_url(&package.url, package, dist);
    let mut mirrors = VecDeque::new();
    let Some(entries) = dist["mirrors"]
        .as_array()
        .filter(|entries| !entries.is_empty())
    else {
        return (primary, mirrors);
    };
    mirrors.push_back(primary);
    for entry in entries {
        let Some(url) = entry["url"].as_str() else {
            continue;
        };
        let url = expand_dist_url(url, package, dist);
        if url.is_empty() || mirrors.contains(&url) {
            continue;
        }
        if entry["preferred"].as_bool().unwrap_or(false) {
            mirrors.push_front(url);
        } else {
            mirrors.push_back(url);
        }
    }
    (mirrors.pop_front().expect("canonical dist URL"), mirrors)
}

fn expand_dist_url(url: &str, package: &Package, dist: &Value) -> String {
    if !url.contains('%') {
        return url.to_owned();
    }
    let reference = dist["reference"].as_str().unwrap_or_default();
    let version = if package.normalized.contains('/') {
        std::borrow::Cow::Owned(hex::encode(Md5::digest(&package.normalized)))
    } else {
        std::borrow::Cow::Borrowed(package.normalized.as_str())
    };
    let reference = if reference == "%reference%"
        || reference
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        std::borrow::Cow::Borrowed(reference)
    } else {
        std::borrow::Cow::Owned(hex::encode(Md5::digest(reference)))
    };
    url.replace("%package%", &package.name)
        .replace("%version%", &version)
        .replace("%reference%", &reference)
        .replace("%type%", dist["type"].as_str().unwrap_or_default())
        .replace("%prettyVersion%", &package.version)
}

enum Fetch {
    Complete(String, String),
    Delayed(DelayedTransfer),
    Failed(Transfer, Box<dyn std::error::Error>),
}

fn fetch(
    request: &mut Easy,
    path: &Path,
    package: &Package,
    transport: &Transport<'_>,
    queue: &Queue,
    mut transfer: Transfer,
    mut active_progress: Option<&mut ActiveTransfer<'_>>,
) -> Result<Fetch> {
    loop {
        if let Some(active) = active_progress.as_deref_mut() {
            active.reset_attempt();
        }
        let url = transfer.url();
        if !(url.starts_with("https://")
            || (!transport.secure_http && url.starts_with("http://"))
            || (transfer.redirects == 0 && url.starts_with("file://")))
        {
            return Err("ZIP download blocked by the project's transport policy".into());
        }
        if transport.offline && !url.starts_with("file://") {
            return Err("network disabled".into());
        }
        if let Some((origin, until)) = queue.cooldown(url) {
            return Ok(Fetch::Delayed(DelayedTransfer {
                transfer,
                origin: Some(origin),
                until,
            }));
        }
        let mut archive = File::create(path)?;
        let mut digest = (!package.checksum.is_empty()).then(Sha1::new);
        let mut retry_after = None;
        let mut write_error = None;
        let mut headers = curl::easy::List::new();
        let mut has_headers = false;
        if let Ok(parsed) = Url::parse(url) {
            if !transport.auth.is_empty() {
                transport.auth.append(&parsed, &mut headers)?;
                has_headers = true;
            }
            // Package transport-options headers only go to the canonical dist origin.
            if transfer.hook_headers.is_empty() {
                if transfer
                    .canonical_origin
                    .as_ref()
                    .is_some_and(|orig| *orig == parsed.origin())
                    && let Some(opts) = package.metadata.get("transport-options")
                {
                    for h in extract_http_headers(opts) {
                        headers.append(&h)?;
                        has_headers = true;
                    }
                }
            } else {
                for h in &transfer.hook_headers {
                    headers.append(h)?;
                    has_headers = true;
                }
            }
        }
        if has_headers {
            request.http_headers(headers)?;
        }
        request.url(url)?;
        let header_content_length = std::cell::Cell::new(None);
        let mut active_ref = active_progress.as_deref_mut();
        let mut applied_length = false;
        let result = {
            let mut transfer = request.transfer();
            transfer.header_function(|line| {
                if line.starts_with(b"HTTP/") {
                    retry_after = None;
                    header_content_length.set(None);
                } else if line
                    .get(..12)
                    .is_some_and(|name| name.eq_ignore_ascii_case(b"retry-after:"))
                {
                    retry_after = parse_retry_after(&line[12..]);
                } else if line
                    .get(..15)
                    .is_some_and(|name| name.eq_ignore_ascii_case(b"content-length:"))
                    && let Ok(text) = std::str::from_utf8(&line[15..])
                    && let Ok(len) = text.trim().parse::<u64>()
                {
                    header_content_length.set(Some(len));
                }
                true
            })?;
            transfer.write_function(|data| {
                if let Err(error) = archive.write_all(data) {
                    write_error = Some(error);
                    return Ok(0);
                }
                if let Some(digest) = &mut digest {
                    digest.update(data);
                }
                if let Some(active) = active_ref.as_deref_mut() {
                    if !applied_length {
                        applied_length = true;
                        if let Some(len) = header_content_length.get() {
                            active.set_total_bytes(len);
                        }
                    }
                    active.add_written_bytes(data.len() as u64);
                }
                Ok(data.len())
            })?;
            transfer.perform()
        };
        if let Some(error) = write_error {
            return Err(error.into());
        }
        if let Err(error) = result {
            if (error.is_ssl_connect_error()
                || error.is_couldnt_connect()
                || error.is_recv_error()
                || error.is_send_error()
                || error.is_partial_file())
                && transfer.retries < 2
            {
                transfer.retries += 1;
                let delay = Duration::from_millis(100 * u64::from(transfer.retries));
                return Ok(Fetch::Delayed(transfer.defer(queue, delay, false)));
            }
            return Ok(Fetch::Failed(transfer, error.into()));
        }
        match request.response_code()? {
            0 | 200..=299 => {
                if let Some(digest) = digest
                    && !hex::encode(digest.finalize()).eq_ignore_ascii_case(&package.checksum)
                {
                    return Err("ZIP checksum mismatch".into());
                }
                let final_url = transfer.base_url.clone();
                return Ok(Fetch::Complete(transfer.cache_key, final_url));
            }
            300..=399 if transfer.redirects < 10 => {
                let Some(url) = request.redirect_url()? else {
                    return Ok(Fetch::Failed(
                        transfer,
                        "ZIP redirect is missing a location".into(),
                    ));
                };
                transfer.redirected_url = Some(url.to_owned());
                transfer.redirects += 1;
            }
            300..=399 => {
                return Ok(Fetch::Failed(
                    transfer,
                    "too many redirects downloading a locked ZIP".into(),
                ));
            }
            status => {
                let delay = retry_after.filter(|delay| *delay <= Duration::from_secs(60));
                let retryable = matches!(status, 423 | 425 | 500 | 502 | 503 | 504 | 507 | 510)
                    || (status == 429 && delay.is_some());
                if !retryable || transfer.retries >= 3 {
                    return Ok(Fetch::Failed(
                        transfer,
                        format!("ZIP download returned HTTP {status}").into(),
                    ));
                }
                transfer.retries += 1;
                if let Some(delay) = delay.filter(|delay| !delay.is_zero()) {
                    return Ok(Fetch::Delayed(transfer.defer(queue, delay, true)));
                }
                let delay = match transfer.retries {
                    2 => Duration::from_millis(100),
                    3 => Duration::from_millis(500),
                    _ => continue,
                };
                return Ok(Fetch::Delayed(transfer.defer(queue, delay, false)));
            }
        }
    }
}

fn parse_retry_after(value: &[u8]) -> Option<Duration> {
    let value = std::str::from_utf8(value).ok()?.trim();
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        return (value.len() <= 9)
            .then(|| value.parse().ok().map(Duration::from_secs))
            .flatten();
    }
    let date = CString::new(value).ok()?;
    // libcurl accepts all three HTTP-date formats.
    let timestamp = unsafe { curl_sys::curl_getdate(date.as_ptr(), std::ptr::null()) };
    let timestamp = u64::try_from(timestamp).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(Duration::from_secs(timestamp.saturating_sub(now.as_secs())))
}
