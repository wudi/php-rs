use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;

use serde_json::Value;

use super::{Result, constraint::Constraint};

pub(super) fn is_filter_list(name: &str) -> bool {
    !(name.starts_with("ignore")
        || matches!(
            name,
            "advisories"
                | "abandoned"
                | "cooldown"
                | "package"
                | "packages"
                | "license"
                | "licence"
                | "licenses"
                | "licences"
                | "support"
                | "maintenance"
                | "security"
                | "minimum-release-age"
        ))
}

pub(super) fn env_flag(key: &str) -> Option<bool> {
    env::var(key)
        .ok()
        .and_then(|value| match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        })
}

pub(super) struct Policy {
    pub(super) block: bool,
    pub(super) ignore_unreachable: bool,
    ignored: HashSet<String>,
    lists: Value,
    disable_lists: bool,
}

impl Policy {
    pub(super) fn new(manifest: &Value, disabled: bool) -> Self {
        let config = &manifest["config"];
        let policy = &config["policy"];
        let advisory = &policy["advisories"];
        let audit = &config["audit"];
        let disable_lists = disabled
            || policy == false
            || ["COMPOSER_NO_BLOCKING", "COMPOSER_NO_SECURITY_BLOCKING"]
                .into_iter()
                .any(|key| env_flag(key) == Some(true));
        let block = if disable_lists {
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
            lists: policy.clone(),
            disable_lists,
        }
    }

    pub(super) fn blocking_disabled(&self) -> bool {
        self.disable_lists
    }

    pub(super) fn ignore_unreachable_filters(&self) -> bool {
        self.ignore_unreachable
            && self.lists["ignore-unreachable"]
                .as_array()
                .is_none_or(|scopes| scopes.iter().any(|scope| scope == "install"))
    }

    pub(super) fn has_install_filters(&self) -> bool {
        self.lists
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| name.as_str())
            .chain(["malware"])
            .any(|name| self.list_scope(name).is_some_and(|scope| scope.install))
    }

    pub(super) fn ignore_unreachable_install(&self) -> bool {
        match &self.lists["ignore-unreachable"] {
            Value::Array(scopes) => scopes.iter().any(|scope| scope == "install"),
            _ => self.ignore_unreachable,
        }
    }

    pub(super) fn list_scope(&self, name: &str) -> Option<Scope> {
        if self.disable_lists || !is_filter_list(name) {
            return None;
        }
        let config = &self.lists[name];
        if (name != "malware" && config != true && !config.is_object())
            || config == false
            || config["block"] == false
        {
            return None;
        }
        match config["block-scope"]
            .as_str()
            .unwrap_or(if name == "malware" { "all" } else { "update" })
        {
            "install" => Some(Scope {
                install: true,
                update: false,
            }),
            "update" => Some(Scope {
                install: false,
                update: true,
            }),
            "all" => Some(Scope {
                install: true,
                update: true,
            }),
            _ => None,
        }
    }

    fn ignores_package(&self, list: &str, name: &str) -> bool {
        self.lists[list]["ignore"]
            .as_array()
            .is_some_and(|packages| {
                packages.iter().any(|package| {
                    package
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case(name))
                })
            })
    }

    fn ignores(&self, advisory: &Value, id: &str) -> bool {
        self.ignored.contains(id)
            || advisory["cve"]
                .as_str()
                .is_some_and(|cve| self.ignored.contains(cve))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub(super) install: bool,
    update: bool,
}

struct Advisory {
    id: String,
    affected: Constraint,
    filter: Option<(Scope, String)>,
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
                filter: None,
            });
        }
        Ok(())
    }

    pub(super) fn add_filter(
        &mut self,
        name: &str,
        list: &str,
        scope: Scope,
        entries: &[Value],
        policy: &Policy,
    ) -> Result<()> {
        if policy.ignores_package(list, name) {
            return Ok(());
        }
        for entry in entries {
            if entry["package"]
                .as_str()
                .is_some_and(|package| !package.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let Some(range) = entry["constraint"].as_str() else {
                continue;
            };
            let affected = Constraint::parse(range)
                .ok_or_else(|| format!("invalid constraint in Composer filter list {list}"))?;
            self.0.entry(name.to_owned()).or_default().push(Advisory {
                id: entry["id"].as_str().unwrap_or(list).to_owned(),
                affected,
                filter: Some((scope, list.to_owned())),
            });
        }
        Ok(())
    }

    pub(super) fn blocks(
        &self,
        name: &str,
        version: &Constraint,
        locked: bool,
        pinned: bool,
    ) -> bool {
        self.0.get(name).is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.filter.as_ref().map_or(!pinned, |(scope, _)| {
                    if locked { scope.install } else { scope.update }
                }) && entry.affected.intersects(version)
            })
        })
    }

    pub(super) fn install_findings(
        &self,
        name: &str,
        versions: &[Constraint],
    ) -> BTreeSet<(&str, &str)> {
        self.0
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let (scope, list) = entry.filter.as_ref()?;
                (scope.install
                    && versions
                        .iter()
                        .any(|version| entry.affected.intersects(version)))
                .then_some((list.as_str(), entry.id.as_str()))
            })
            .collect()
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

pub(super) fn ignores_package(
    rules: &Value,
    name: &str,
    version: &Constraint,
    operation: &str,
) -> bool {
    let matches = |pattern: &str| {
        let pattern = regex::escape(pattern).replace(r"\*", ".*");
        regex::Regex::new(&format!("(?i)^{pattern}$")).is_ok_and(|pattern| pattern.is_match(name))
    };
    rules
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(matches)
        || rules
            .as_object()
            .into_iter()
            .flatten()
            .any(|(pattern, rule)| {
                matches(pattern)
                    && rule.as_array().map_or_else(
                        || matches_ignore_rule(rule, version, operation),
                        |rules| {
                            rules
                                .iter()
                                .any(|rule| matches_ignore_rule(rule, version, operation))
                        },
                    )
            })
}

fn matches_ignore_rule(rule: &Value, version: &Constraint, operation: &str) -> bool {
    rule[operation] != false
        && rule["constraint"].as_str().is_none_or(|text| {
            Constraint::parse(text).is_some_and(|allowed| allowed.intersects(version))
        })
}
