use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use std::sync::{LazyLock, OnceLock};

use regex::{Captures, Regex};

use super::Result;

pub(super) struct Source {
    url: String,
    reference: String,
}

pub(super) struct Cache {
    pub(super) path: PathBuf,
    pub(super) read_only: bool,
}

impl Source {
    pub(super) fn from_lock(value: &Value) -> Option<Self> {
        let url = value["url"].as_str()?;
        let reference = value["reference"].as_str()?;
        if value["type"].as_str() != Some("git")
            || !(matches!(reference.len(), 40 | 64)
                && reference.bytes().all(|byte| byte.is_ascii_hexdigit()))
            || !(Path::new(url).is_absolute()
                || ["https://", "http://", "ssh://", "file://", "git://"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme)))
        {
            return None;
        }
        Some(Self {
            url: url.into(),
            reference: reference.to_ascii_lowercase(),
        })
    }

    pub(super) fn is_local(&self) -> bool {
        self.url.starts_with("file://") || Path::new(&self.url).is_absolute()
    }

    pub(super) fn prepare(
        &self,
        secure_http: bool,
        offline: bool,
        cache: Option<&Cache>,
    ) -> Result<Option<PathBuf>> {
        if self.is_local() {
            return Ok(self.mirror(cache, offline, secure_http).unwrap_or_default());
        }
        if !offline && cache.is_some_and(|cache| !cache.read_only) {
            self.check_transport(secure_http)?;
        }
        let mirror = self.mirror(cache, offline, secure_http)?;
        if mirror.is_none() {
            static GIT_AVAILABLE: OnceLock<bool> = OnceLock::new();
            if !GIT_AVAILABLE.get_or_init(|| {
                git(true, true)
                    .arg("--version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            }) {
                return Err("git was not found in your PATH, skipping source download".into());
            }
        }
        Ok(mirror)
    }

    pub(super) fn install(
        &self,
        name: &str,
        work: &Path,
        vendor: &Path,
        secure_http: bool,
        offline: bool,
        mirror: Option<&Path>,
    ) -> Result<()> {
        self.check_transport(secure_http)?;
        if offline && !self.is_local() && mirror.is_none() {
            return Err("network disabled and locked Git commit is absent from cache".into());
        }
        let stage = tempfile::tempdir_in(work)?;
        let checkout = stage.path().join("checkout");
        let remote = mirror.unwrap_or_else(|| Path::new(&self.url));
        run(git(offline, secure_http)
            .args(["clone", "--quiet", "--no-checkout", "--no-hardlinks", "--"])
            .arg(remote)
            .arg(&checkout))?;
        run(git(offline, secure_http).arg("-C").arg(&checkout).args([
            "checkout",
            "--quiet",
            "--detach",
            &self.reference,
            "--",
        ]))?;
        let origin = sanitized_url(&self.url);
        run(git(offline, secure_http)
            .arg("-C")
            .arg(&checkout)
            .args(["remote", "set-url", "origin", "--", &origin]))?;
        run(git(offline, secure_http)
            .arg("-C")
            .arg(&checkout)
            .args(["remote", "add", "composer", "--", &origin]))?;
        let target = vendor.join(name);
        let parent = target
            .parent()
            .expect("validated package name has a vendor");
        match fs::symlink_metadata(parent) {
            Ok(info) if info.is_dir() => {}
            Ok(_) => return Err("package parent must be a real directory".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Err(error) = fs::create_dir(parent)
                    && !(error.kind() == std::io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(parent)?.is_dir())
                {
                    return Err(error.into());
                }
            }
            Err(error) => return Err(error.into()),
        }
        fs::rename(checkout, target)?;
        Ok(())
    }

    fn check_transport(&self, secure_http: bool) -> Result<()> {
        if secure_http && (self.url.starts_with("http://") || self.url.starts_with("git://")) {
            return Err("insecure Git transport disabled by secure-http".into());
        }
        Ok(())
    }

    fn mirror(
        &self,
        cache: Option<&Cache>,
        offline: bool,
        secure_http: bool,
    ) -> Result<Option<PathBuf>> {
        let Some(cache) = cache else {
            return Ok(None);
        };
        let origin = sanitized_url(&self.url);
        let key: String = origin
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || byte == b'.' {
                    char::from(byte)
                } else {
                    '-'
                }
            })
            .collect();
        let mirror = cache.path.join(key);
        if self.contains(&mirror) {
            return Ok(Some(mirror));
        }
        if offline || cache.read_only || fs::create_dir_all(&cache.path).is_err() {
            return Ok(None);
        }
        if fs::symlink_metadata(&mirror).is_ok_and(|info| info.is_dir()) {
            if self.fetch_ref(&mirror, secure_http).is_ok() && self.contains(&mirror) {
                return Ok(Some(mirror));
            }
            return Ok(None);
        }
        let Ok(stage) = tempfile::tempdir_in(&cache.path) else {
            return Ok(None);
        };
        let checkout = stage.path().join("mirror");
        run(git(false, secure_http)
            .args(["clone", "--quiet", "--mirror", "--no-hardlinks", "--"])
            .arg(&self.url)
            .arg(&checkout))?;
        if !self.contains(&checkout) {
            let _ = self.fetch_ref(&checkout, secure_http);
        }
        if origin != self.url {
            run(git(false, secure_http)
                .arg("--git-dir")
                .arg(&checkout)
                .args(["remote", "set-url", "origin", "--", &origin]))?;
        }
        let _ = fs::rename(checkout, &mirror);
        Ok(self.contains(&mirror).then_some(mirror))
    }

    fn fetch_ref(&self, mirror: &Path, secure_http: bool) -> Result<()> {
        run(git(false, secure_http)
            .arg("--git-dir")
            .arg(mirror)
            .args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--",
            ])
            .arg(&self.url)
            .arg(format!(
                "{}:refs/composer/{}",
                self.reference, self.reference
            )))
    }

    fn contains(&self, mirror: &Path) -> bool {
        fs::symlink_metadata(mirror).is_ok_and(|info| info.is_dir())
            && git(true, true)
                .arg("--git-dir")
                .arg(mirror)
                .args(["cat-file", "-e", &format!("{}^{{commit}}", self.reference)])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
    }
}

fn sanitized_url(url: &str) -> String {
    static ACCESS_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([&?]access_token=)[^&]+").expect("valid access token pattern")
    });
    static USER_INFO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)([a-z0-9][a-z0-9+.-]*://)([^:/\s?#]*)(?::([^\s/?#]*))?@")
            .expect("valid Git URL credential pattern")
    });
    let url = ACCESS_TOKEN.replace_all(url, "${1}***");
    USER_INFO
        .replace(&url, |parts: &Captures<'_>| {
            let username = &parts[2];
            let public_names = [
                "private-token",
                "x-token-auth",
                "oauth2",
                "gitlab-ci-token",
                "x-oauth-basic",
            ];
            let username = if username.len() >= 12 && !public_names.contains(&username) {
                format!("{}***", username.chars().take(3).collect::<String>())
            } else {
                username.to_owned()
            };
            let password = if parts.get(3).is_some_and(|value| !value.as_str().is_empty()) {
                ":***"
            } else {
                ""
            };
            format!("{}{username}{password}@", &parts[1])
        })
        .into_owned()
}

pub(super) fn check_clean(path: &Path, reference: &str) -> Result<()> {
    if !path.exists() && fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    if !fs::symlink_metadata(path)?.is_dir() || !fs::symlink_metadata(path.join(".git"))?.is_dir() {
        return Err("source checkout must contain a real Git directory".into());
    }
    let head = git(true, true)
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "HEAD"])
        .output()?;
    let status = git(true, true)
        .arg("-C")
        .arg(path)
        .args([
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ])
        .output()?;
    if !head.status.success()
        || !status.status.success()
        || !String::from_utf8_lossy(&head.stdout)
            .trim()
            .eq_ignore_ascii_case(reference)
        || !status.stdout.is_empty()
    {
        return Err("source checkout contains local changes or a different commit".into());
    }
    Ok(())
}

pub(super) fn git(offline: bool, secure_http: bool) -> Command {
    let mut git = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_ALLOW_PROTOCOL",
    ] {
        git.env_remove(key);
    }
    git.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "core.hooksPath=/dev/null",
        ]);
    if offline || secure_http {
        git.env(
            "GIT_ALLOW_PROTOCOL",
            if offline { "file" } else { "file:https:ssh" },
        );
    }
    git
}

fn run(command: &mut Command) -> Result<()> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!("Git failed ({})", output.status).into());
    }
    Ok(())
}
