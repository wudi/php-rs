use std::collections::{HashMap, VecDeque};
use std::env;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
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
    install::{Package, extract_package, zip_dist},
    tree_cache::TreeCache,
};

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
    install_packages(
        packages,
        work,
        vendor,
        secure_http,
        auth,
        cache,
        git_cache,
        true,
    )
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
        Some(vendor),
        secure_http,
        auth,
        cache,
        None,
        false,
    )?;
    Ok(())
}

fn install_packages(
    packages: &[&Package],
    work: &Path,
    vendor: Option<&Path>,
    secure_http: bool,
    auth: &Auth,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
    report: bool,
) -> Result<Vec<String>> {
    let limit = env::var("COMPOSER_MAX_PARALLEL_HTTP")
        .ok()
        .and_then(|value| value.trim().parse::<i32>().ok())
        .map_or(32, |value| value.clamp(1, 50) as usize);
    let transport = Transport {
        auth,
        secure_http,
        offline: env::var_os("COMPOSER_DISABLE_NETWORK")
            .is_some_and(|value| value != "" && value != "0"),
    };
    let trees = vendor
        .and(cache)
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
                        let archive = work.join(format!("{index}.zip"));
                        let mut transfer = if let Some(delayed) = job.delayed.take() {
                            delayed.transfer
                        } else {
                            if let Some(source) = &package.git {
                                match source.prepare(
                                    transport.secure_http,
                                    transport.offline,
                                    git_cache,
                                ) {
                                    Ok(mirror) => {
                                        if let Some(vendor) = vendor {
                                            source
                                                .install(
                                                    &package.install_path,
                                                    work,
                                                    vendor,
                                                    transport.secure_http,
                                                    transport.offline,
                                                    mirror.as_deref(),
                                                )
                                                .map_err(|error| {
                                                    format!("{}: {error}", package.name)
                                                })?;
                                        }
                                        continue;
                                    }
                                    Err(error) => {
                                        let failure = format!(
                                            "Failed to download {} from source: {error}",
                                            package.name
                                        );
                                        if !package.metadata.get("dist").is_some_and(zip_dist) {
                                            return Err(failure.into());
                                        }
                                        eprintln!("    {failure}");
                                        eprintln!("    Now trying to download from dist");
                                        dist_fallbacks.push(package.name.clone());
                                    }
                                }
                            }
                            Transfer::new(package)
                        };
                        loop {
                            if !transfer.checked_cache {
                                let url = &transfer.base_url;
                                if let (Some(cache), Some(trees), Some(vendor)) =
                                    (cache, &trees, vendor)
                                    && cache.restore_tree(
                                        package,
                                        url,
                                        trees,
                                        &vendor.join(&package.install_path),
                                        work,
                                    )
                                {
                                    if report {
                                        super::install::report_tree_restore(package);
                                    }
                                    continue 'jobs;
                                }
                                if let Some(cache) = cache
                                    && cache.restore(package, url, &archive)?
                                {
                                    let extracted = vendor.map_or(Ok(()), |vendor| {
                                        extract_package(
                                            package,
                                            &archive,
                                            work,
                                            vendor,
                                            trees.as_ref(),
                                            &slots,
                                            report,
                                        )
                                    });
                                    std::fs::remove_file(&archive)?;
                                    if extracted.is_ok() {
                                        continue 'jobs;
                                    }
                                    if transport.offline && !url.starts_with("file://") {
                                        extracted?;
                                    }
                                }
                                transfer.checked_cache = true;
                                if vendor.is_none() {
                                    eprintln!(
                                        "  - Downloading {} ({})",
                                        package.name, package.version
                                    );
                                }
                            }
                            let request = match &mut request {
                                Some(request) => request,
                                slot @ None => slot.insert(http_request()?),
                            };
                            let url = match fetch(
                                request, &archive, package, &transport, &queue, transfer,
                            )
                            .map_err(|error| format!("{}: {error}", package.name))?
                            {
                                Fetch::Complete(url) => url,
                                Fetch::Delayed(delayed) => {
                                    job.delayed = Some(delayed);
                                    continue 'jobs;
                                }
                                Fetch::Failed(mut failed, error) => {
                                    if !failed.advance() {
                                        return Err(format!("{}: {error}", package.name).into());
                                    }
                                    std::fs::remove_file(&archive)?;
                                    if report {
                                        eprintln!(
                                            "    Failed downloading {}, trying the next URL ({error})",
                                            package.name
                                        );
                                    }
                                    transfer = failed;
                                    continue;
                                }
                            };
                            if let Some(vendor) = vendor {
                                extract_package(
                                    package,
                                    &archive,
                                    work,
                                    vendor,
                                    trees.as_ref(),
                                    &slots,
                                    report,
                                )?;
                            }
                            if !cache.is_some_and(|cache| cache.store(package, &url, &archive)) {
                                std::fs::remove_file(archive)?;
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
    mirrors: VecDeque<String>,
    redirected_url: Option<String>,
    checked_cache: bool,
    redirects: u8,
    retries: u8,
}

impl Transfer {
    fn new(package: &Package) -> Self {
        let (base_url, mirrors) = dist_urls(package);
        Self {
            base_url,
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

    fn advance(&mut self) -> bool {
        let Some(url) = self.mirrors.pop_front() else {
            return false;
        };
        self.base_url = url;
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
    Complete(String),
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
) -> Result<Fetch> {
    loop {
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
        if !transport.auth.is_empty() {
            let mut headers = curl::easy::List::new();
            transport.auth.append(&Url::parse(url)?, &mut headers)?;
            request.http_headers(headers)?;
        }
        request.url(url)?;
        let result = {
            let mut transfer = request.transfer();
            transfer.header_function(|line| {
                if line.starts_with(b"HTTP/") {
                    retry_after = None;
                } else if line
                    .get(..12)
                    .is_some_and(|name| name.eq_ignore_ascii_case(b"retry-after:"))
                {
                    retry_after = parse_retry_after(&line[12..]);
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
                return Ok(Fetch::Complete(transfer.base_url));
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
