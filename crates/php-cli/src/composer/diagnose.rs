use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;

use curl::Version;
use php_engine::builtins::{constants::PHP_VERSION, funcs::version_cmp};
use serde_json::{Value, json};
use url::Url;

use super::{
    Result, auth::Auth, composer_home, install, lockfile, manifest_filename,
    repository::Connectivity, repository_config, update::read_optional, validate,
};

const NETWORK_DISABLED: &str = "SKIP Network is disabled by COMPOSER_DISABLE_NETWORK.";

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut no_plugins = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer diagnose [--working-dir DIR]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(value) if value.starts_with("--working-dir=") => {
                directory = value["--working-dir=".len()..].into();
            }
            Some("--no-plugins") => no_plugins = true,
            Some("--no-scripts" | "--no-interaction" | "-n" | "--no-ansi") => {}
            _ => {
                return Err(
                    format!("unsupported diagnose argument: {}", arg.to_string_lossy()).into(),
                );
            }
        }
    }
    let root = directory.canonicalize()?;
    let filename = PathBuf::from(manifest_filename());
    let path = root.join(&filename);
    let bytes = read_optional(&path)?;
    let manifest = bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<lockfile::Json>(bytes).ok());
    let global = repository_config::global(&root)?;
    let mut settings = json!({"config": {}});
    for layer in [global.as_ref(), manifest.as_ref()].into_iter().flatten() {
        if let Some(lockfile::Json::Object(config)) = layer.get("config") {
            for (key, value) in config {
                settings["config"][key] = serde_json::to_value(value)?;
            }
        }
    }

    let mut status = 0;
    runtime(&settings);
    if let Some(bytes) = &bytes {
        let active_plugins = if no_plugins {
            Vec::new()
        } else {
            discover_active_plugins(&root, bytes).unwrap_or_default()
        };
        println!("Active plugins: {}", active_plugins.join(", "));
        let (errors, warnings) = validate::project_diagnostics(bytes, &filename);
        status = status.max(report("Checking composer.json", errors, warnings));
        if settings["config"]["lock"] != false
            && let Some(bytes) = read_optional(&lockfile::path_for_manifest(&path))?
        {
            let issues = match serde_json::from_slice::<Value>(&bytes) {
                Ok(lock) if !lock["packages"].is_null() => Some(validate::lock_diagnostics(&lock)),
                Ok(_) => None,
                Err(error) => Some(vec![error.to_string()]),
            };
            if let Some(issues) = issues {
                status = status.max(report("Checking composer.lock", issues, Vec::new()));
            }
        }
    }
    let tls = Version::get().feature_ssl();
    status = status.max(report(
        "Checking platform settings",
        (!tls)
            .then(|| "Native Composer requires libcurl with TLS support.".into())
            .into_iter()
            .collect(),
        Vec::new(),
    ));
    status = status.max(git(&root));
    status = status.max(proxy_check());
    status = status.max(network(
        &root,
        &settings,
        global.as_ref(),
        manifest.as_ref(),
    )?);
    let disk_error = composer_home()
        .into_iter()
        .chain([install::configured_vendor_directory(&settings)])
        .find(|dir| nearly_full(&root.join(dir)))
        .map(|dir| format!("The disk hosting {} is full", dir.display()));
    status = status.max(report(
        "Checking disk free space",
        disk_error.into_iter().collect(),
        Vec::new(),
    ));
    println!("Checking composer version: OK (native php-rs)");
    Ok(ExitCode::from(status))
}

fn discover_active_plugins(root: &Path, source: &[u8]) -> Result<Vec<String>> {
    let manifest: Value = serde_json::from_slice(source)?;
    let vendor_dir = install::vendor_directory(&manifest)?;
    let installed_path = root.join(&vendor_dir).join("composer/installed.json");
    if !installed_path.is_file() {
        return Ok(Vec::new());
    }
    let inventory: Value = serde_json::from_slice(&std::fs::read(&installed_path)?)?;
    let vendor = root.join(&vendor_dir);
    let allowed = super::plugin::allowed(
        root,
        source,
        None,
        super::plugin::installed_entries(Some(&inventory), &vendor),
    )?;
    Ok(allowed.into_iter().map(|p| p.name).collect())
}

fn proxy_check() -> u8 {
    let mut status = 0;
    for (env_var, label) in [
        ("HTTP_PROXY", "Checking http_proxy"),
        ("HTTPS_PROXY", "Checking https_proxy"),
    ] {
        let val = env::var(env_var)
            .ok()
            .or_else(|| env::var(env_var.to_ascii_lowercase()).ok());
        if let Some(proxy) = val.filter(|v| !v.trim().is_empty()) {
            let errors = match Url::parse(proxy.trim()) {
                Ok(parsed)
                    if matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") =>
                {
                    Vec::new()
                }
                _ => vec![format!(
                    "Invalid proxy URL configured in {env_var}: {proxy}"
                )],
            };
            status = status.max(report(label, errors, Vec::new()));
        }
    }
    status
}

fn report(label: &str, errors: Vec<String>, warnings: Vec<String>) -> u8 {
    let (status, result) = if !errors.is_empty() {
        (2, "FAIL")
    } else if !warnings.is_empty() {
        (1, "WARNING")
    } else {
        (0, "OK")
    };
    println!("{label}: {result}");
    for message in errors.into_iter().chain(warnings) {
        println!("{message}");
    }
    status
}

fn runtime(settings: &Value) {
    let curl = Version::get();
    println!("Composer version: php-rs {}", env!("CARGO_PKG_VERSION"));
    if let Some(version) = settings["config"]["platform"]["php"].as_str() {
        println!(
            "PHP version: {version} - Package overridden via config.platform, actual: {PHP_VERSION}"
        );
    } else {
        println!("PHP version: {PHP_VERSION}");
    }
    if let Ok(binary) = env::current_exe() {
        println!("PHP binary path: {}", binary.display());
    }
    let openssl = curl.ssl_version().unwrap_or("missing");
    println!("OpenSSL version: {openssl}");
    let http2 = if curl.feature_http2() { ", 2" } else { "" };
    let http3 = if curl.feature_http3() { ", 3" } else { "" };
    println!(
        "curl version: {} libz {} brotli {} zstd {} ssl {} HTTP 1.0, 1.1{http2}{http3}",
        curl.version(),
        curl.libz_version().unwrap_or("missing"),
        curl.brotli_version().unwrap_or("missing"),
        if curl.feature_zstd() {
            "supported"
        } else {
            "missing"
        },
        curl.ssl_version().unwrap_or("missing"),
    );
    let zip = if php_cli::native::registry().find(b"zip").is_some() {
        "extension present"
    } else {
        "extension not loaded"
    };
    let unzip = if executable("unzip") {
        "unzip present"
    } else {
        "unzip not available"
    };
    let seven_zip = ["7z", "7zz", "7za"]
        .into_iter()
        .find(|name| executable(name));
    let seven_zip = seven_zip.map_or_else(
        || "7-Zip not available".to_owned(),
        |name| format!("7-Zip present ({name})"),
    );
    println!("zip: {zip}, {unzip}, {seven_zip}");
}

fn executable(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|dir| {
            let path = dir.join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                path.metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                path.with_extension("exe").is_file()
            }
        })
    })
}

fn git(root: &Path) -> u8 {
    let command = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(root)
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    if command(&["config", "color.ui"]).is_some_and(|value| value.eq_ignore_ascii_case("always")) {
        println!(
            "Checking git settings: Your git color.ui setting is set to always, this is known to create issues. Use \"git config --global color.ui true\" to set it correctly."
        );
    } else if let Some(version) = command(&["--version"]).and_then(|line| {
        let version = line.strip_prefix("git version ")?;
        let stop = version
            .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .unwrap_or(version.len());
        let version = version[..stop].trim_end_matches('.');
        version.contains('.').then(|| version.to_owned())
    }) {
        if version_cmp(version.as_bytes(), b"2.24.0") < 0 {
            return report(
                "Checking git settings",
                Vec::new(),
                vec![format!(
                    "Your git version ({version}) is too old and possibly will cause issues. Please upgrade to git 2.24 or above"
                )],
            );
        }
        println!("Checking git settings: OK git version {version}");
    } else {
        println!("Checking git settings: No git process found");
    }
    0
}

#[cfg(unix)]
fn nearly_full(path: &Path) -> bool {
    use std::ffi::CString;
    let Ok(path) = CString::new(path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs initializes stats on success.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return false;
    }
    let stats = unsafe { stats.assume_init() };
    u128::from(stats.f_bavail) * u128::from(stats.f_frsize) < 1024 * 1024
}

#[cfg(not(unix))]
fn nearly_full(_: &Path) -> bool {
    false
}

type NetworkTarget = (String, Url, bool, Vec<String>, Option<String>);

fn network(
    root: &Path,
    settings: &Value,
    global: Option<&lockfile::Json>,
    manifest: Option<&lockfile::Json>,
) -> Result<u8> {
    let github_tokens = Auth::github_oauth(root, settings)?;
    let github_com_token = github_tokens
        .iter()
        .find(|(host, _)| host == "github.com")
        .map(|(_, tok)| tok.clone());
    let mut targets: Vec<NetworkTarget> = Vec::new();
    for proto in ["http", "https"] {
        targets.push((
            format!("Checking {proto} connectivity to packagist"),
            Url::parse(&format!("{proto}://repo.packagist.org/packages.json"))?,
            false,
            Vec::new(),
            None,
        ));
    }
    let mut repositories = repository_config::defaults();
    for layer in [global, manifest].into_iter().flatten() {
        repository_config::merge(&mut repositories, layer.get("repositories"), |_, entry| {
            Ok(entry.clone())
        })?;
    }
    for repository in repositories.values().flatten() {
        if !matches!(repository.get("type"), Some(lockfile::Json::Text(kind)) if kind == "composer")
        {
            continue;
        }
        let Some(lockfile::Json::Text(address)) = repository.get("url") else {
            continue;
        };
        let Ok(mut url) = Url::parse(address.trim_end_matches('/')) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || url.as_str().starts_with("https://repo.packagist.org/")
        {
            continue;
        }
        let mut display = url.clone();
        let _ = display.set_password(None);
        let _ = display.set_username("");
        display.set_query(None);
        display.set_fragment(None);
        if !url.path().contains(".json") {
            url.path_segments_mut()
                .map_err(|_| "invalid Composer repository URL")?
                .pop_if_empty()
                .push("packages.json");
        }
        targets.push((
            format!(
                "Checking connectivity to {}",
                display.as_str().trim_end_matches('/')
            ),
            url,
            false,
            Vec::new(),
            None,
        ));
    }
    for (domain, token) in &github_tokens {
        let endpoint = if domain == "github.com" {
            Url::parse("https://api.github.com/")?
        } else {
            Url::parse(&format!("https://{domain}/api/v3/"))?
        };
        targets.push((
            format!("Checking {domain} oauth access"),
            endpoint,
            false,
            vec![format!("Authorization: token {token}")],
            Some(domain.clone()),
        ));
    }
    let rate_headers = github_com_token
        .map(|tok| vec![format!("Authorization: token {tok}")])
        .unwrap_or_default();
    targets.push((
        "Checking github.com rate limit".into(),
        Url::parse("https://api.github.com/rate_limit")?,
        true,
        rate_headers,
        None,
    ));
    if env::var_os("COMPOSER_DISABLE_NETWORK")
        .is_some_and(|value| !value.is_empty() && value != "0")
    {
        for (label, _, _, _, _) in targets {
            println!("{label}: {NETWORK_DISABLED}");
        }
        return Ok(0);
    }
    let client = Connectivity::new(root, settings)?;
    let mut status = 0;
    for chunk in targets.chunks(8) {
        thread::scope(|scope| {
            let checks: Vec<_> = chunk
                .iter()
                .map(|(label, url, rate, headers, oauth_domain)| {
                    let client = &client;
                    (
                        label,
                        scope.spawn(move || {
                            let res = if headers.is_empty() {
                                client.get(url)
                            } else {
                                client.get_with_headers(url, headers)
                            };
                            let bytes = res.map_err(|error| {
                                let msg = error.to_string();
                                if let Some(domain) = oauth_domain
                                    && msg.contains("HTTP 401")
                                {
                                    format!(
                                        "The OAuth token for {domain} seems invalid, run \"composer config --global --unset github-oauth.{domain}\" to remove it"
                                    )
                                } else {
                                    msg
                                }
                            })?;
                            if *rate {
                                github_rate_warning(&bytes).map_err(|error| error.to_string())
                            } else {
                                Ok(None)
                            }
                        }),
                    )
                })
                .collect();
            for (label, check) in checks {
                let (errors, warnings) = match check.join().expect("connectivity check") {
                    Ok(warning) => (Vec::new(), warning.into_iter().collect()),
                    Err(error) => (vec![error.to_string()], Vec::new()),
                };
                status = status.max(report(label, errors, warnings));
            }
        });
    }
    Ok(status)
}

fn github_rate_warning(bytes: &[u8]) -> Result<Option<String>> {
    let rates: Value = serde_json::from_slice(bytes)?;
    let core = &rates["resources"]["core"];
    let remaining = core["remaining"]
        .as_u64()
        .ok_or("GitHub rate limit response is missing the remaining request count")?;
    let limit = core["limit"]
        .as_u64()
        .ok_or("GitHub rate limit response is missing the request limit")?;
    Ok((remaining < 10).then(|| format!(
        "GitHub has a rate limit on their API. You currently have {remaining} out of {limit} requests left."
    )))
}
