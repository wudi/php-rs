use std::env;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

use curl::easy::Easy;
use sha1::{Digest, Sha1};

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
    };
    let trees = vendor
        .and(cache)
        .and_then(|cache| TreeCache::new(cache, work));
    let slots = ExtractionSlots::new();
    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..limit.min(packages.len()) {
            let worker = thread::Builder::new().spawn_scoped(scope, || {
                let result = (|| -> Result<Vec<String>> {
                    let mut dist_fallbacks = Vec::new();
                    let mut request = None;
                    while !cancelled.load(Relaxed) {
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
                        fetch(request, &archive, package, &transport)
                            .map_err(|error| format!("{}: {error}", package.name))?;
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
                    cancelled.store(true, Relaxed);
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
) -> Result<()> {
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
        let mut archive = File::create(path)?;
        let mut digest = (!package.checksum.is_empty()).then(Sha1::new);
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
                return Ok(());
            }
            300..=399 if redirects < 10 => {
                url = request
                    .redirect_url()?
                    .ok_or("ZIP redirect is missing a location")?
                    .to_owned();
                redirects += 1;
            }
            300..=399 => return Err("too many redirects downloading a locked ZIP".into()),
            500 | 502 | 503 | 504 if retry(&mut retries) => {}
            status => return Err(format!("ZIP download returned HTTP {status}").into()),
        }
    }
}

fn retry(retries: &mut u64) -> bool {
    if *retries >= 2 {
        return false;
    }
    *retries += 1;
    thread::sleep(Duration::from_millis(100 * *retries));
    true
}
