use std::borrow::Cow;
use std::env;
use std::path::Path;
use std::process::Command;

use regex::Regex;
use serde_json::{Value, json};

use super::version;

pub(super) const DEFAULT_VERSION: &str = "1.0.0+no-version-set";

pub(super) fn enrich<'a>(
    root: &Path,
    manifest: &'a Value,
    selected_version: Option<&str>,
) -> Cow<'a, Value> {
    if !manifest["version"].is_null() {
        return Cow::Borrowed(manifest);
    }
    let mut enriched = manifest.clone();
    let configured = selected_version.map(str::to_owned).or_else(|| {
        env::var("COMPOSER_ROOT_VERSION")
            .ok()
            .filter(|value| !value.is_empty() && value != "0")
            .map(|value| {
                if let Some((branch, suffix)) = value.rsplit_once('-')
                    && suffix.eq_ignore_ascii_case("dev")
                    && numeric_components(branch, 4)
                {
                    format!("{branch}.x-dev")
                } else {
                    value
                }
            })
    });
    if let Some(version) = configured {
        enriched["version"] = json!(version);
    } else if let Some((version, reference)) = guess_version(root, manifest) {
        enriched["version"] = json!(version);
        if let Some(reference) = reference {
            enriched["source"] = json!({"type": "", "url": "", "reference": reference});
            enriched["dist"] = enriched["source"].clone();
        }
    } else {
        enriched["version"] = json!(DEFAULT_VERSION);
    }
    Cow::Owned(enriched)
}

fn guess_version(root: &Path, manifest: &Value) -> Option<(String, Option<String>)> {
    guess_git(root, manifest)
        .map(|(version, reference)| (version, Some(reference)))
        .or_else(|| guess_hg(root, manifest).map(|version| (version, None)))
        .or_else(|| guess_fossil(root).map(|version| (version, None)))
        .or_else(|| guess_svn(root, manifest).map(|version| (version, None)))
}

fn has_metadata(root: &Path, names: &[&str]) -> bool {
    root.ancestors()
        .any(|directory| names.iter().any(|name| directory.join(name).exists()))
}

pub(super) fn guess_git(root: &Path, manifest: &Value) -> Option<(String, String)> {
    if !has_metadata(root, &[".git"]) {
        return None;
    }
    let branches = git(root, &["branch", "-a", "--no-color", "--no-abbrev", "-v"])?;
    let mut head = None;
    let mut candidates = Vec::new();
    for line in branches.lines() {
        let current = line.starts_with("* ");
        let line = line.strip_prefix("* ").unwrap_or(line).trim_start();
        let (name, tail) = if line.starts_with('(') {
            let Some((name, tail)) = line.split_once(") ") else {
                continue;
            };
            (name, tail)
        } else {
            let Some((name, tail)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            (name, tail)
        };
        let Some(commit) = tail
            .split_whitespace()
            .next()
            .filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
        else {
            continue;
        };
        if current {
            head = Some((name, commit));
        }
        let candidate = name
            .strip_prefix("remotes/origin/")
            .or_else(|| name.strip_prefix("remotes/upstream/"))
            .unwrap_or(name);
        if !candidate.contains('/') && !candidate.starts_with('(') {
            candidates.push((name, candidate, commit));
        }
    }
    let (name, commit) = head?;
    let detached = name.starts_with('(');
    if detached
        && let Some(tag) = git(root, &["describe", "--exact-match", "--tags"])
            .filter(|tag| version::normalize(tag).is_some())
    {
        return Some((tag, commit.into()));
    }
    let head_branch = if detached { commit } else { name };
    let pretty = if detached {
        format!("dev-{commit}")
    } else {
        pretty_branch(name)
    };
    let base = feature_base(manifest, head_branch, &pretty, candidates, |candidate| {
        if candidate == commit {
            return Some(0);
        }
        git(
            root,
            &["rev-list", "--count", &format!("{candidate}..{commit}")],
        )?
        .parse()
        .ok()
    });
    Some((base.map_or(pretty, pretty_branch), commit.into()))
}

fn guess_hg(root: &Path, manifest: &Value) -> Option<String> {
    if !has_metadata(root, &[".hg"]) {
        return None;
    }
    let branch = run_vcs(root, "hg", &["branch"])?;
    let branch = branch.trim();
    if branch.is_empty() {
        return None;
    }
    let pretty = pretty_branch(branch);
    if !pretty.starts_with("dev-") || is_main_branch(branch) {
        return Some(pretty);
    }
    let branches = run_vcs(root, "hg", &["branches"]).unwrap_or_default();
    let bookmarks = run_vcs(root, "hg", &["bookmarks"]).unwrap_or_default();
    let candidates = branches
        .lines()
        .chain(bookmarks.lines())
        .filter_map(|line| {
            let mut fields = line.trim_start_matches([' ', '*']).split_whitespace();
            let name = fields.next()?;
            let (revision, node) = fields.next()?.split_once(':')?;
            (!name.starts_with('-')
                && revision.bytes().all(|byte| byte.is_ascii_digit())
                && !node.is_empty()
                && node.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then_some((name, name, name))
        })
        .collect();
    let quote = |branch: &str| branch.replace('\\', "\\\\").replace('\'', "\\'");
    let head = quote(branch);
    let base = feature_base(manifest, branch, &pretty, candidates, |candidate| {
        let revision = format!(
            "not ancestors('{}') and ancestors('{head}')",
            quote(candidate)
        );
        run_vcs(
            root,
            "hg",
            &["log", "-r", &revision, "--template", "{node}\\n"],
        )
        .map(|output| output.lines().count())
    });
    Some(base.map_or(pretty, pretty_branch))
}

fn guess_fossil(root: &Path) -> Option<String> {
    if !has_metadata(root, &[".fslckout", "_FOSSIL_"]) {
        return None;
    }
    let tag = run_vcs(root, "fossil", &["tag", "list"])
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| version::normalize(tag).is_some());
    tag.or_else(|| {
        run_vcs(root, "fossil", &["branch", "list"])
            .map(|branch| branch.trim().to_owned())
            .filter(|branch| !branch.is_empty())
            .map(|branch| pretty_branch(&branch))
    })
}

fn guess_svn(root: &Path, manifest: &Value) -> Option<String> {
    if !has_metadata(root, &[".svn"]) {
        return None;
    }
    let output = run_vcs(root, "svn", &["info", "--xml"])?;
    let path =
        |name: &str, default: &str| regex::escape(manifest[name].as_str().unwrap_or(default));
    let trunk = path("trunk-path", "trunk");
    let branches = path("branches-path", "branches");
    let tags = path("tags-path", "tags");
    let pattern = Regex::new(&format!(
        r"<url>.*/({trunk}|(?:{branches}|{tags})/(.*))</url>"
    ))
    .ok()?;
    let matches = pattern.captures(&output)?;
    if let Some(branch) = matches.get(2) {
        Some(pretty_branch(branch.as_str()))
    } else {
        Some(matches[1].to_owned()).filter(|pretty| version::normalize(pretty).is_some())
    }
}

fn feature_base<'a>(
    manifest: &Value,
    head: &str,
    pretty: &str,
    mut candidates: Vec<(&'a str, &'a str, &'a str)>,
    distance: impl Fn(&str) -> Option<usize>,
) -> Option<&'a str> {
    let custom = manifest["non-feature-branches"]
        .as_array()
        .and_then(|branches| {
            let pattern = branches
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("|");
            (!pattern.is_empty())
                .then(|| Regex::new(&format!("^(?:{pattern})$")).ok())
                .flatten()
        });
    let feature = |branch: &str| {
        !is_main_branch(branch)
            && !custom
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(branch))
    };
    if !pretty.starts_with("dev-")
        || !feature(head)
        || (manifest["extra"]["branch-alias"].get(pretty).is_some()
            && !manifest.to_string().contains(r#""self.version""#))
    {
        return None;
    }
    candidates.sort_by(|(left, _, _), (right, _, _)| {
        left.starts_with("remotes/")
            .cmp(&right.starts_with("remotes/"))
            .then_with(|| {
                php_engine::builtins::string::strnatcmp_ex(right.as_bytes(), left.as_bytes(), true)
                    .cmp(&0)
            })
    });
    let mut nearest = None;
    for (full_name, candidate, revision) in candidates {
        if full_name == head || feature(candidate) {
            continue;
        }
        if let Some(distance) = distance(revision)
            && nearest.is_none_or(|(previous, _)| distance <= previous)
        {
            nearest = Some((distance, candidate));
            if distance == 0 {
                break;
            }
        }
    }
    nearest.map(|(_, branch)| branch)
}

fn is_main_branch(branch: &str) -> bool {
    matches!(
        branch,
        "master"
            | "main"
            | "latest"
            | "next"
            | "current"
            | "support"
            | "tip"
            | "trunk"
            | "default"
            | "develop"
    ) || branch
        .split_once('.')
        .is_some_and(|(major, suffix)| !suffix.is_empty() && numeric_components(major, 1))
}

fn numeric_components(value: &str, limit: usize) -> bool {
    value.split('.').count() <= limit
        && value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn pretty_branch(branch: &str) -> String {
    let numeric = branch.strip_prefix(['v', 'V']).unwrap_or(branch);
    let parts: Vec<_> = numeric.split('.').collect();
    if parts.len() <= 4
        && numeric_components(parts[0], 1)
        && parts
            .iter()
            .all(|part| matches!(*part, "x" | "X" | "*") || numeric_components(part, 1))
    {
        let mut pretty = Vec::new();
        for part in parts.into_iter().chain(std::iter::repeat("x")).take(4) {
            if matches!(part, "x" | "X" | "*" | "9999999") {
                if pretty.last() != Some(&"x") {
                    pretty.push("x");
                }
            } else {
                pretty.push(part);
            }
        }
        return format!("{}-dev", pretty.join("."));
    }
    format!("dev-{branch}")
}

fn git(path: &Path, args: &[&str]) -> Option<String> {
    run_vcs(path, "git", args)
}

fn run_vcs(path: &Path, binary: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(binary);
    command.args(args).current_dir(path).env("LC_ALL", "C");
    if binary == "git" {
        command
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_TERMINAL_PROMPT", "0");
    }
    let output = command.output().ok()?;
    output.status.success().then_some(())?;
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim_end().to_owned())
}
