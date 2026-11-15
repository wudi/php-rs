use std::env;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use curl::easy::Easy;
use sha1::{Digest, Sha1};

use super::{
    Result,
    cache::Cache,
    git_source,
    install::{Package, extract_package},
    tree_cache::TreeCache,
};

struct Transport {
    secure_http: bool,
    offline: bool,
}

pub(super) fn install(
    packages: &[&Package],
    work: &Path,
    vendor: Option<&Path>,
    secure_http: bool,
    cache: Option<&Cache>,
    git_cache: Option<&git_source::Cache>,
) -> Result<()> {
    let limit = env::var("COMPOSER_MAX_PARALLEL_HTTP")
        .ok()
        .and_then(|value| value.trim().parse::<i32>().ok())
        .map_or(32, |value| value.clamp(1, 50) as usize);
    let transport = Transport {
        secure_http,
        offline: env::var_os("COMPOSER_DISABLE_NETWORK")
            .is_some_and(|value| value != "" && value != "0"),
    };
    let trees = vendor
        .and(cache)
        .and_then(|cache| TreeCache::new(cache, work));
    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..limit.min(packages.len()) {
            let worker = thread::Builder::new().spawn_scoped(scope, || {
                let result = (|| -> Result<()> {
                    let mut request = Easy::new();
                    request.connect_timeout(Duration::from_secs(15))?;
                    request.timeout(Duration::from_secs(300))?;
                    request.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
                    while !cancelled.load(Relaxed) {
                        let index = next.fetch_add(1, Relaxed);
                        let Some(package) = packages.get(index) else {
                            break;
                        };
                        if let Some(source) = &package.git {
                            source
                                .install(
                                    &package.name,
                                    work,
                                    vendor,
                                    transport.secure_http,
                                    transport.offline,
                                    git_cache,
                                )
                                .map_err(|error| format!("{}: {error}", package.name))?;
                            continue;
                        }
                        let archive = work.join(format!("{index}.zip"));
                        if let Some(cache) = cache
                            && cache.restore(package, &archive)?
                        {
                            let extracted = vendor.map_or(Ok(()), |vendor| {
                                extract_package(package, &archive, work, vendor, trees.as_ref())
                            });
                            std::fs::remove_file(&archive)?;
                            if extracted.is_ok() {
                                continue;
                            }
                            if transport.offline && !package.url.starts_with("file://") {
                                return extracted;
                            }
                        }
                        if vendor.is_none() {
                            eprintln!("  - Downloading {} ({})", package.name, package.version);
                        }
                        fetch(&mut request, &archive, package, &transport)
                            .map_err(|error| format!("{}: {error}", package.name))?;
                        if let Some(vendor) = vendor {
                            extract_package(package, &archive, work, vendor, trees.as_ref())?;
                        }
                        if !cache.is_some_and(|cache| cache.store(package, &archive)) {
                            std::fs::remove_file(archive)?;
                        }
                    }
                    Ok(())
                })();
                if result.is_err() {
                    cancelled.store(true, Relaxed);
                }
                result.map_err(|error| error.to_string())
            })?;
            workers.push(worker);
        }
        let mut first_error = None;
        for worker in workers {
            if let Err(error) = worker
                .join()
                .map_err(|_| "package download worker panicked")?
            {
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    })
}

fn fetch(request: &mut Easy, path: &Path, package: &Package, transport: &Transport) -> Result<()> {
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
        request.url(&url)?;
        {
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
            transfer.perform()?;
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
            500 | 502 | 503 | 504 if retries < 2 => {
                retries += 1;
                thread::sleep(Duration::from_millis(100 * retries));
            }
            status => return Err(format!("ZIP download returned HTTP {status}").into()),
        }
    }
}
