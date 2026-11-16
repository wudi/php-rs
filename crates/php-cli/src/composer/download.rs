use std::collections::HashMap;
use std::env;
use std::ffi::CString;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use curl::easy::Easy;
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
    throttling: Throttling,
}

#[derive(Default)]
struct Throttling {
    active: AtomicBool,
    cancelled: AtomicBool,
    deadlines: Mutex<HashMap<Origin, Instant>>,
    changed: Condvar,
}

impl Throttling {
    fn delay(&self, url: &str, duration: Duration) -> Result<()> {
        let origin = Url::parse(url)?.origin();
        let until = Instant::now() + duration;
        let mut deadlines = self.deadlines.lock().unwrap();
        deadlines
            .entry(origin)
            .and_modify(|existing| *existing = (*existing).max(until))
            .or_insert(until);
        self.active.store(true, Relaxed);
        Ok(())
    }

    fn wait(&self, url: &str) -> Result<bool> {
        if self.active.load(Relaxed) {
            let origin = Url::parse(url)?.origin();
            let mut deadlines = self.deadlines.lock().unwrap();
            while !self.cancelled.load(Relaxed) {
                let Some(delay) = deadlines
                    .get(&origin)
                    .and_then(|deadline| deadline.checked_duration_since(Instant::now()))
                else {
                    break;
                };
                (deadlines, _) = self.changed.wait_timeout(deadlines, delay).unwrap();
            }
        }
        Ok(!self.cancelled.load(Relaxed))
    }

    fn cancel(&self) {
        let _deadlines = self.deadlines.lock().unwrap();
        self.cancelled.store(true, Relaxed);
        self.changed.notify_all();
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
    let limit = env::var("COMPOSER_MAX_PARALLEL_HTTP")
        .ok()
        .and_then(|value| value.trim().parse::<i32>().ok())
        .map_or(32, |value| value.clamp(1, 50) as usize);
    let transport = Transport {
        auth,
        secure_http,
        offline: env::var_os("COMPOSER_DISABLE_NETWORK")
            .is_some_and(|value| value != "" && value != "0"),
        throttling: Throttling::default(),
    };
    let trees = vendor
        .and(cache)
        .and_then(|cache| TreeCache::new(cache, work));
    let slots = ExtractionSlots::new();
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..limit.min(packages.len()) {
            let worker = thread::Builder::new().spawn_scoped(scope, || {
                let result = (|| -> Result<Vec<String>> {
                    let mut dist_fallbacks = Vec::new();
                    let mut request = None;
                    while !transport.throttling.cancelled.load(Relaxed) {
                        let index = next.fetch_add(1, Relaxed);
                        let Some(package) = packages.get(index) else {
                            break;
                        };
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
                                                &package.name,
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
                        if let (Some(cache), Some(trees), Some(vendor)) = (cache, &trees, vendor)
                            && cache.restore_tree(package, trees, &vendor.join(&package.name), work)
                        {
                            super::install::report_tree_restore(package);
                            continue;
                        }
                        let archive = work.join(format!("{index}.zip"));
                        if let Some(cache) = cache
                            && cache.restore(package, &archive)?
                        {
                            let extracted = vendor.map_or(Ok(()), |vendor| {
                                extract_package(
                                    package,
                                    &archive,
                                    work,
                                    vendor,
                                    trees.as_ref(),
                                    &slots,
                                )
                            });
                            std::fs::remove_file(&archive)?;
                            if extracted.is_ok() {
                                continue;
                            }
                            if transport.offline && !package.url.starts_with("file://") {
                                extracted?;
                            }
                        }
                        if vendor.is_none() {
                            eprintln!("  - Downloading {} ({})", package.name, package.version);
                        }
                        let request = match &mut request {
                            Some(request) => request,
                            slot @ None => slot.insert(http_request()?),
                        };
                        if !fetch(request, &archive, package, &transport)
                            .map_err(|error| format!("{}: {error}", package.name))?
                        {
                            break;
                        }
                        if let Some(vendor) = vendor {
                            extract_package(
                                package,
                                &archive,
                                work,
                                vendor,
                                trees.as_ref(),
                                &slots,
                            )?;
                        }
                        if !cache.is_some_and(|cache| cache.store(package, &archive)) {
                            std::fs::remove_file(archive)?;
                        }
                    }
                    Ok(dist_fallbacks)
                })();
                if result.is_err() {
                    transport.throttling.cancel();
                }
                result.map_err(|error| error.to_string())
            })?;
            workers.push(worker);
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

fn fetch(
    request: &mut Easy,
    path: &Path,
    package: &Package,
    transport: &Transport<'_>,
) -> Result<bool> {
    let mut url = package.url.as_str().to_owned();
    let mut redirects = 0;
    let mut retries = 0;
    loop {
        if !(url.starts_with("https://")
            || (!transport.secure_http && url.starts_with("http://"))
            || (redirects == 0 && url.starts_with("file://")))
        {
            return Err("ZIP download blocked by the project's transport policy".into());
        }
        if transport.offline && !url.starts_with("file://") {
            return Err("network disabled".into());
        }
        if !transport.throttling.wait(&url)? {
            return Ok(false);
        }
        let mut archive = File::create(path)?;
        let mut digest = (!package.checksum.is_empty()).then(Sha1::new);
        let mut retry_after = None;
        if !transport.auth.is_empty() {
            let mut headers = curl::easy::List::new();
            transport
                .auth
                .append(&url::Url::parse(&url)?, &mut headers)?;
            request.http_headers(headers)?;
        }
        request.url(&url)?;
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
                if archive.write_all(data).is_err() {
                    return Ok(0);
                }
                if let Some(digest) = &mut digest {
                    digest.update(data);
                }
                Ok(data.len())
            })?;
            transfer.perform()
        };
        if let Err(error) = result {
            if (error.is_ssl_connect_error()
                || error.is_couldnt_connect()
                || error.is_recv_error()
                || error.is_send_error()
                || error.is_partial_file())
                && retry(&mut retries)
            {
                continue;
            }
            return Err(error.into());
        }
        match request.response_code()? {
            0 | 200..=299 => {
                if let Some(digest) = digest
                    && !hex::encode(digest.finalize()).eq_ignore_ascii_case(&package.checksum)
                {
                    return Err("ZIP checksum mismatch".into());
                }
                return Ok(true);
            }
            300..=399 if redirects < 10 => {
                url = request
                    .redirect_url()?
                    .ok_or("ZIP redirect is missing a location")?
                    .to_owned();
                redirects += 1;
            }
            300..=399 => return Err("too many redirects downloading a locked ZIP".into()),
            status => {
                let delay = retry_after.filter(|delay| *delay <= Duration::from_secs(60));
                let retryable = matches!(status, 423 | 425 | 500 | 502 | 503 | 504 | 507 | 510)
                    || (status == 429 && delay.is_some());
                if !retryable || retries >= 3 {
                    return Err(format!("ZIP download returned HTTP {status}").into());
                }
                retries += 1;
                match delay {
                    Some(delay) if !delay.is_zero() => transport.throttling.delay(&url, delay)?,
                    _ if retries == 2 => thread::sleep(Duration::from_millis(100)),
                    _ if retries == 3 => thread::sleep(Duration::from_millis(500)),
                    _ => {}
                }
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

fn retry(retries: &mut u64) -> bool {
    if *retries >= 2 {
        return false;
    }
    *retries += 1;
    thread::sleep(Duration::from_millis(100 * *retries));
    true
}
