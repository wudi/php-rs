use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;

use serde_json::Value;

use super::{Result, constraint::Constraint};

pub(super) struct Policy {
    pub(super) block: bool,
    pub(super) ignore_unreachable: bool,
    ignored: HashSet<String>,
}

impl Policy {
    pub(super) fn new(manifest: &Value, disabled: bool) -> Self {
        let config = &manifest["config"];
        let policy = &config["policy"];
        let advisory = &policy["advisories"];
        let audit = &config["audit"];
        let env_flag = |key| {
            env::var(key)
                .ok()
                .and_then(|value| match value.to_ascii_lowercase().as_str() {
                    "1" | "true" | "yes" | "on" => Some(true),
                    "0" | "false" | "no" | "off" => Some(false),
                    _ => None,
                })
        };
        let block = if disabled
            || policy == false
            || ["COMPOSER_NO_BLOCKING", "COMPOSER_NO_SECURITY_BLOCKING"]
                .into_iter()
                .any(|key| env_flag(key) == Some(true))
        {
            false
        } else if let Some(enabled) = env_flag("COMPOSER_POLICY_ADVISORIES_BLOCK") {
            enabled
        } else if advisory.is_null() {
            audit["block-insecure"].as_bool().unwrap_or(true)
        } else {
            advisory != false && advisory["block"].as_bool().unwrap_or(true)
        };
        let source = if advisory.is_null() {
            &audit["ignore"]
        } else {
            &advisory["ignore-id"]
        };
        let mut ignored = HashSet::new();
        if let Some(entries) = source.as_array() {
            ignored.extend(entries.iter().filter_map(Value::as_str).map(str::to_owned));
        }
        if let Some(entries) = source.as_object() {
            for (id, rule) in entries {
                if rule.is_null()
                    || rule.is_string()
                    || (advisory.is_object()
                        && rule.is_object()
                        && rule["on-block"].as_bool() != Some(false))
                {
                    ignored.insert(id.clone());
                }
            }
        }
        let ignore_unreachable = match &policy["ignore-unreachable"] {
            Value::Bool(value) => *value,
            Value::Array(scopes) => scopes.iter().any(|scope| scope == "update"),
            _ => audit["ignore-unreachable"] != true,
        };
        Self {
            block,
            ignored,
            ignore_unreachable,
        }
    }

    fn ignores(&self, advisory: &Value, id: &str) -> bool {
        self.ignored.contains(id)
            || advisory["cve"]
                .as_str()
                .is_some_and(|cve| self.ignored.contains(cve))
    }
}

struct Advisory {
    id: String,
    affected: Constraint,
}

#[derive(Default)]
pub(super) struct Advisories(HashMap<String, Vec<Advisory>>);

impl Advisories {
    pub(super) fn add(&mut self, name: &str, entries: &[Value], policy: &Policy) -> Result<()> {
        for entry in entries {
            let id = entry["advisoryId"]
                .as_str()
                .ok_or("Composer advisory has no ID")?;
            if policy.ignores(entry, id) {
                continue;
            }
            let range = entry["affectedVersions"]
                .as_str()
                .ok_or("Composer advisory has no affected versions")?;
            let affected = Constraint::parse(range).ok_or_else(|| {
                format!("unsupported version constraint in Composer advisory {id}")
            })?;
            self.0.entry(name.to_owned()).or_default().push(Advisory {
                id: id.to_owned(),
                affected,
            });
        }
        Ok(())
    }

    pub(super) fn blocks(&self, name: &str, version: &Constraint) -> bool {
        self.0.get(name).is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.affected.intersects(version))
        })
    }

    pub(super) fn affecting(&self, name: &str, version: &Constraint) -> Vec<&str> {
        self.0
            .get(name)
            .into_iter()
            .flatten()
            .filter(|entry| entry.affected.intersects(version))
            .map(|entry| entry.id.as_str())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}
