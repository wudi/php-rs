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
    } else if let Some((version, reference)) = guess_git(root, manifest) {
        enriched["version"] = json!(version);
        enriched["source"] = json!({"type": "", "url": "", "reference": reference});
        enriched["dist"] = enriched["source"].clone();
    } else {
        enriched["version"] = json!(DEFAULT_VERSION);
    }
    Cow::Owned(enriched)
}

fn guess_git(root: &Path, manifest: &Value) -> Option<(String, String)> {
    if !root
        .ancestors()
        .any(|directory| directory.join(".git").exists())
    {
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
    let non_feature = manifest["non-feature-branches"].as_array().map(|branches| {
        branches
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|")
    });
    let custom = non_feature
        .as_deref()
        .filter(|pattern| !pattern.is_empty())
        .and_then(|pattern| Regex::new(&format!("^(?:{pattern})$")).ok());
    let feature = |branch: &str| {
        !is_main_branch(branch)
            && !custom
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(branch))
    };
    if !pretty.starts_with("dev-")
        || !feature(head_branch)
        || (manifest["extra"]["branch-alias"].get(&pretty).is_some()
            && !manifest.to_string().contains(r#""self.version""#))
    {
        return Some((pretty, commit.into()));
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
    for (full_name, candidate, candidate_commit) in candidates {
        if full_name == head_branch || feature(candidate) {
            continue;
        }
        let distance = if candidate_commit == commit {
            Some(0)
        } else {
            git(
                root,
                &[
                    "rev-list",
                    "--count",
                    &format!("{candidate_commit}..{commit}"),
                ],
            )
            .and_then(|count| count.parse::<usize>().ok())
        };
        if let Some(distance) = distance
            && nearest.is_none_or(|(previous, _)| distance <= previous)
        {
            nearest = Some((distance, candidate));
            if distance == 0 {
                break;
            }
        }
    }
    Some((
        nearest.map_or(pretty, |(_, branch)| pretty_branch(branch)),
        commit.into(),
    ))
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
    let output = Command::new("git")
        .args(args)
        .current_dir(path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim_end().to_owned())
}
