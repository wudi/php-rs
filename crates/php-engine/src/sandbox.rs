//! Package-level capability security sandbox.
//!
//! Enforces least-privilege capabilities (`exec`, `eval`, `ffi`, `net`,
//! `fs_read`, `fs_write`, `env_read`, `env_write`, and `deny_paths`) per
//! package (`root` or `vendor/<org>/<pkg>`) across the live PHP call stack.
//!
//! Confused-deputy defense: every active user frame on `Vm::frames` must permit
//! an operation; an untrusted dependency cannot escalate privileges by calling
//! into a trusted helper function or `call_user_func()`.
//!
//! When `Vm::sandbox` is `None` (default `php -n`), every check is a single
//! predicted `None` branch with zero runtime or memory overhead.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::vm::Vm;

/// Capability rule supporting boolean allow/deny or an explicit allowlist
/// (path prefixes for filesystem, hostnames/IPs for network, key prefixes for env).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Permission {
    Bool(bool),
    AllowList(Vec<String>),
}

/// Per-package capability overrides. Omitted fields inherit from `default_vendor`
/// (for vendor packages) or full access (for `root`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRule {
    #[serde(default)]
    pub exec: Option<bool>,
    #[serde(default)]
    pub eval: Option<bool>,
    #[serde(default)]
    pub ffi: Option<bool>,
    #[serde(default)]
    pub net: Option<Permission>,
    #[serde(default)]
    pub fs_read: Option<Permission>,
    #[serde(default)]
    pub fs_write: Option<Permission>,
    #[serde(default)]
    pub env_read: Option<Permission>,
    #[serde(default)]
    pub env_write: Option<bool>,
    #[serde(default)]
    pub deny_paths: Vec<String>,
}

/// Immutable, thread-safe sandbox policy shared across requests and workers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    /// Default policy applied to any `vendor/<org>/<pkg>` without an explicit rule.
    #[serde(default = "default_vendor_rule")]
    pub default_vendor: PackageRule,
    /// Explicit rules keyed by package name (`"root"` or `"<org>/<pkg>"`).
    #[serde(default)]
    pub packages: BTreeMap<String, PackageRule>,
    /// Optional custom path prefix -> package name overrides (longest prefix wins).
    #[serde(default)]
    pub path_prefixes: BTreeMap<String, String>,
}

fn default_vendor_rule() -> PackageRule {
    PackageRule {
        exec: Some(false),
        eval: Some(false),
        ffi: Some(false),
        net: Some(Permission::Bool(false)),
        fs_read: Some(Permission::Bool(true)),
        fs_write: Some(Permission::Bool(false)),
        env_read: Some(Permission::Bool(false)),
        env_write: Some(false),
        deny_paths: vec![".env".to_string()],
    }
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            default_vendor: default_vendor_rule(),
            packages: BTreeMap::new(),
            path_prefixes: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct ResolvedRule {
    exec: bool,
    eval: bool,
    ffi: bool,
    net: Permission,
    fs_read: Permission,
    fs_write: Permission,
    env_read: Permission,
    env_write: bool,
    deny_paths: Vec<String>,
}

impl SandboxPolicy {
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("invalid sandbox policy JSON: {e}"))
    }

    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read sandbox policy '{}': {e}", path.display()))?;
        Self::from_json_str(&raw)
    }

    pub fn package_rule_count(&self) -> usize {
        self.packages.len()
    }

    /// Classify a compiled file path (OS path, `prx://app/...`, or `eval()` name)
    /// into a logical package name (`"root"` or `"<org>/<pkg>"`).
    pub fn classify_filename(&self, raw: &[u8]) -> String {
        // Strip `(<line>) : eval()'d code` suffix so eval inherits its declaring file.
        let path = strip_eval_suffix(raw);
        let text = String::from_utf8_lossy(path);
        let normalized = text.replace('\\', "/");

        // Custom path prefix mappings (longest match wins).
        let mut best: Option<(usize, &str)> = None;
        for (prefix, pkg) in &self.path_prefixes {
            let norm_p = prefix.replace('\\', "/");
            if normalized.contains(&norm_p) && best.is_none_or(|(len, _)| norm_p.len() > len) {
                best = Some((norm_p.len(), pkg.as_str()));
            }
        }
        if let Some((_, pkg)) = best {
            return pkg.to_ascii_lowercase();
        }

        // Standard Composer vendor layout: `.../vendor/<org>/<pkg>/...`
        if let Some(pkg) = extract_vendor_package(&normalized) {
            return pkg;
        }
        "root".to_string()
    }

    fn resolve_rule(&self, pkg: &str) -> ResolvedRule {
        let is_root = pkg == "root";
        let base = if is_root {
            ResolvedRule {
                exec: true,
                eval: true,
                ffi: true,
                net: Permission::Bool(true),
                fs_read: Permission::Bool(true),
                fs_write: Permission::Bool(true),
                env_read: Permission::Bool(true),
                env_write: true,
                deny_paths: Vec::new(),
            }
        } else {
            let dv = &self.default_vendor;
            ResolvedRule {
                exec: dv.exec.unwrap_or(false),
                eval: dv.eval.unwrap_or(false),
                ffi: dv.ffi.unwrap_or(false),
                net: dv.net.clone().unwrap_or(Permission::Bool(false)),
                fs_read: dv.fs_read.clone().unwrap_or(Permission::Bool(true)),
                fs_write: dv.fs_write.clone().unwrap_or(Permission::Bool(false)),
                env_read: dv.env_read.clone().unwrap_or(Permission::Bool(false)),
                env_write: dv.env_write.unwrap_or(false),
                deny_paths: dv.deny_paths.clone(),
            }
        };

        let Some(over) = self.packages.get(pkg) else {
            return base;
        };
        let mut deny_paths = base.deny_paths;
        for d in &over.deny_paths {
            if !deny_paths.contains(d) {
                deny_paths.push(d.clone());
            }
        }
        ResolvedRule {
            exec: over.exec.unwrap_or(base.exec),
            eval: over.eval.unwrap_or(base.eval),
            ffi: over.ffi.unwrap_or(base.ffi),
            net: over.net.clone().unwrap_or(base.net),
            fs_read: over.fs_read.clone().unwrap_or(base.fs_read),
            fs_write: over.fs_write.clone().unwrap_or(base.fs_write),
            env_read: over.env_read.clone().unwrap_or(base.env_read),
            env_write: over.env_write.unwrap_or(base.env_write),
            deny_paths,
        }
    }

    /// Collect all distinct packages currently on the user PHP call stack.
    fn active_packages(&self, vm: &Vm) -> Vec<String> {
        let mut pkgs = Vec::new();
        for frame in &vm.frames {
            if !frame.is_user() {
                continue;
            }
            let Some(oa) = frame.oa.as_ref() else {
                continue;
            };
            if oa.filename.is_empty() {
                continue;
            }
            let pkg = self.classify_filename(oa.filename.as_bytes());
            if !pkgs.contains(&pkg) {
                pkgs.push(pkg);
            }
        }
        if pkgs.is_empty() {
            pkgs.push("root".to_string());
        }
        pkgs
    }
}

fn strip_eval_suffix(raw: &[u8]) -> &[u8] {
    const MARKER: &[u8] = b") : eval()'d code";
    let Some(end) = raw.strip_suffix(MARKER) else {
        return raw;
    };
    match end.iter().rposition(|&b| b == b'(') {
        Some(pos) => &end[..pos],
        None => raw,
    }
}

fn extract_vendor_package(path: &str) -> Option<String> {
    let rest = if let Some(pos) = path.rfind("/vendor/") {
        &path[pos + "/vendor/".len()..]
    } else {
        path.strip_prefix("vendor/")?
    };
    let mut parts = rest.split('/');
    let org = parts.next().filter(|s| !s.is_empty())?;
    let pkg = parts.next().filter(|s| !s.is_empty())?;
    // Skip Composer's own generated directory if present.
    if org.eq_ignore_ascii_case("composer") {
        return None;
    }
    Some(format!(
        "{}/{}",
        org.to_ascii_lowercase(),
        pkg.to_ascii_lowercase()
    ))
}

fn deny(vm: &mut Vm, pkg: &str, detail: String) -> bool {
    vm.throw_error(
        "Error",
        format!("Sandbox violation [package={pkg}]: {detail}"),
    );
    false
}

/// Fast O(1) capability gate in `Vm::do_call` before executing any builtin.
pub(crate) fn check_builtin(vm: &mut Vm, func_name: &[u8], scope_name: Option<&[u8]>) -> bool {
    let Some(policy) = vm.sandbox.clone() else {
        return true;
    };
    let lc = func_name.to_ascii_lowercase();
    let scope_lc = scope_name.map(|s| s.to_ascii_lowercase());

    // FFI class methods (`FFI::cdef`, `FFI::new`, ...)
    if scope_lc.as_deref() == Some(b"ffi") {
        return check_simple_cap(vm, &policy, "ffi", |r| r.ffi, "FFI access is denied");
    }

    match lc.as_slice() {
        b"exec" | b"shell_exec" | b"system" | b"passthru" | b"proc_open" | b"popen"
        | b"pcntl_exec" => check_simple_cap(
            vm,
            &policy,
            "exec",
            |r| r.exec,
            &format!(
                "process execution via {}() is denied",
                String::from_utf8_lossy(&lc)
            ),
        ),
        b"putenv" => check_simple_cap(
            vm,
            &policy,
            "env_write",
            |r| r.env_write,
            "modifying environment variables via putenv() is denied",
        ),
        b"gethostbyname"
        | b"gethostbynamel"
        | b"dns_get_record"
        | b"dns_check_record"
        | b"checkdnsrr"
        | b"socket_create"
        | b"stream_socket_server" => check_net_any(
            vm,
            &policy,
            &format!(
                "network operation {}() is denied",
                String::from_utf8_lossy(&lc)
            ),
        ),
        _ => true,
    }
}

fn check_simple_cap(
    vm: &mut Vm,
    policy: &SandboxPolicy,
    _cap: &str,
    pred: impl Fn(&ResolvedRule) -> bool,
    msg: &str,
) -> bool {
    for pkg in policy.active_packages(vm) {
        let rule = policy.resolve_rule(&pkg);
        if !pred(&rule) {
            return deny(vm, &pkg, msg.to_string());
        }
    }
    true
}

fn check_net_any(vm: &mut Vm, policy: &SandboxPolicy, msg: &str) -> bool {
    for pkg in policy.active_packages(vm) {
        let rule = policy.resolve_rule(&pkg);
        if matches!(rule.net, Permission::Bool(false)) {
            return deny(vm, &pkg, msg.to_string());
        }
    }
    true
}

/// Gate `eval()` execution in `vm/include.rs`.
pub(crate) fn check_eval(vm: &mut Vm) -> bool {
    let Some(policy) = vm.sandbox.clone() else {
        return true;
    };
    check_simple_cap(vm, &policy, "eval", |r| r.eval, "eval() is denied")
}

/// Gate outbound network connections (`http://`, `https://`, `ftp://`, `curl_exec`,
/// `fsockopen`, `stream_socket_client`, `socket_connect`) with optional host allowlist.
#[cfg(not(target_os = "wasi"))]
pub(crate) fn check_net(vm: &mut Vm, host: &[u8]) -> bool {
    let Some(policy) = vm.sandbox.clone() else {
        return true;
    };
    let host_lc = String::from_utf8_lossy(host)
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    for pkg in policy.active_packages(vm) {
        let rule = policy.resolve_rule(&pkg);
        let allowed = match &rule.net {
            Permission::Bool(b) => *b,
            Permission::AllowList(hosts) => hosts.iter().any(|h| {
                let pat = h.to_ascii_lowercase();
                if let Some(suffix) = pat.strip_prefix("*.") {
                    host_lc == suffix || host_lc.ends_with(&format!(".{suffix}"))
                } else {
                    host_lc == pat
                }
            }),
        };
        if !allowed {
            return deny(
                vm,
                &pkg,
                format!("network access to host '{host_lc}' is denied"),
            );
        }
    }
    true
}

/// Extract host from a URL string (`scheme://[user@]host[:port]/...`).
#[cfg(not(target_os = "wasi"))]
pub(crate) fn extract_url_host(url: &[u8]) -> Vec<u8> {
    let rest = match url.windows(3).position(|w| w == b"://") {
        Some(p) => &url[p + 3..],
        None => url,
    };
    let authority = match rest
        .iter()
        .position(|&b| b == b'/' || b == b'?' || b == b'#')
    {
        Some(p) => &rest[..p],
        None => rest,
    };
    let hostport = match authority.iter().rposition(|&b| b == b'@') {
        Some(p) => &authority[p + 1..],
        None => authority,
    };
    if hostport.starts_with(b"[")
        && let Some(end) = hostport.iter().position(|&b| b == b']')
    {
        return hostport[1..end].to_vec();
    }
    match hostport.iter().position(|&b| b == b':') {
        Some(p) => hostport[..p].to_vec(),
        None => hostport.to_vec(),
    }
}

/// Gate filesystem read or write operations with canonicalized path resolution
/// (defeating `../../.env` traversal and `/tmp` -> `/private/tmp` symlink aliases).
pub(crate) fn check_fs(vm: &mut Vm, path: &[u8], write: bool) -> bool {
    let Some(policy) = vm.sandbox.clone() else {
        return true;
    };
    // Embedded read-only `prx://` bundle assets are always allowed for read.
    if !write && path.len() >= 6 && path[..6].eq_ignore_ascii_case(b"prx://") {
        return true;
    }
    let resolved = crate::builtins::fs::expand_filepath(vm, path, None)
        .unwrap_or_else(|| crate::builtins::fs::abs_path(vm, path));
    let resolved_str = String::from_utf8_lossy(&resolved);

    for pkg in policy.active_packages(vm) {
        let rule = policy.resolve_rule(&pkg);
        if matches_deny_path(vm, &resolved, &resolved_str, &rule.deny_paths) {
            return deny(
                vm,
                &pkg,
                format!(
                    "filesystem {} of '{}' is blocked by deny_paths",
                    if write { "write" } else { "read" },
                    String::from_utf8_lossy(path)
                ),
            );
        }
        let perm = if write { &rule.fs_write } else { &rule.fs_read };
        let allowed = match perm {
            Permission::Bool(b) => *b,
            Permission::AllowList(prefixes) => prefixes.iter().any(|p| {
                let expanded = crate::builtins::fs::expand_filepath(vm, p.as_bytes(), None)
                    .unwrap_or_else(|| crate::builtins::fs::abs_path(vm, p.as_bytes()));
                path_under_prefix(&resolved, &expanded)
            }),
        };
        if !allowed {
            return deny(
                vm,
                &pkg,
                format!(
                    "filesystem {} of '{}' is denied",
                    if write { "write" } else { "read" },
                    String::from_utf8_lossy(path)
                ),
            );
        }
    }
    true
}

fn path_under_prefix(resolved: &[u8], prefix: &[u8]) -> bool {
    let prefix = prefix.strip_suffix(b"/").unwrap_or(prefix);
    if prefix.is_empty() {
        return resolved.starts_with(b"/");
    }
    if resolved == prefix {
        return true;
    }
    resolved.starts_with(prefix) && resolved.get(prefix.len()) == Some(&b'/')
}

fn matches_deny_path(vm: &Vm, resolved: &[u8], resolved_str: &str, deny_paths: &[String]) -> bool {
    for entry in deny_paths {
        if entry.starts_with('/') {
            let expanded = crate::builtins::fs::expand_filepath(vm, entry.as_bytes(), None)
                .unwrap_or_else(|| entry.as_bytes().to_vec());
            if path_under_prefix(resolved, &expanded) {
                return true;
            }
        } else {
            let basename = resolved_str.rsplit('/').next().unwrap_or(resolved_str);
            if basename == entry || resolved_str.contains(&format!("/{entry}/")) {
                return true;
            }
        }
    }
    false
}

/// Gate `getenv($name)` (or check whether full `getenv()` is allowed).
pub(crate) fn check_env_read(vm: &mut Vm, key: Option<&[u8]>) -> bool {
    let Some(policy) = vm.sandbox.clone() else {
        return true;
    };
    let key_str = key.map(|k| String::from_utf8_lossy(k).into_owned());
    for pkg in policy.active_packages(vm) {
        let rule = policy.resolve_rule(&pkg);
        let allowed = match (&rule.env_read, &key_str) {
            (Permission::Bool(b), _) => *b,
            (Permission::AllowList(prefixes), Some(k)) => {
                prefixes.iter().any(|p| k.starts_with(p.as_str()))
            }
            // Enumerating all env vars via `getenv()` requires unrestricted env_read.
            (Permission::AllowList(_), None) => false,
        };
        if !allowed {
            let what = match &key_str {
                Some(k) => format!("reading environment variable '{k}'"),
                None => "enumerating all environment variables via getenv()".to_string(),
            };
            return deny(vm, &pkg, format!("{what} is denied"));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_vendor_and_eval_paths() {
        let policy = SandboxPolicy::default();
        assert_eq!(policy.classify_filename(b"/srv/app/index.php"), "root");
        assert_eq!(
            policy.classify_filename(b"/srv/app/vendor/Monolog/Monolog/src/Logger.php"),
            "monolog/monolog"
        );
        assert_eq!(
            policy.classify_filename(b"prx://app/vendor/evil/stealer/src/Hack.php"),
            "evil/stealer"
        );
        assert_eq!(
            policy.classify_filename(
                b"/srv/app/vendor/evil/stealer/src/Hack.php(12) : eval()'d code"
            ),
            "evil/stealer"
        );
    }

    #[test]
    fn extracts_url_hosts() {
        assert_eq!(
            extract_url_host(b"https://user:pass@api.stripe.com:443/v1/charges"),
            b"api.stripe.com"
        );
        assert_eq!(extract_url_host(b"http://[::1]:8080/test"), b"::1");
        assert_eq!(extract_url_host(b"tcp://127.0.0.1:9000"), b"127.0.0.1");
    }
}
