use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::{Result, install::Package, lockfile::Json, repository_config, update::package_pattern};

#[derive(serde::Serialize, Clone)]
pub(super) struct Plugin {
    pub(super) name: String,
    classes: Vec<String>,
    pub(super) legacy_installer: bool,
    #[serde(skip)]
    pub(super) modifies_downloads: bool,
    #[serde(skip)]
    pub(super) modifies_install_path: bool,
}

pub(super) fn is_interactive(no_interaction: bool) -> bool {
    if no_interaction {
        return false;
    }
    if env::var_os("COMPOSER_TESTS_ARE_RUNNING").is_some_and(|v| v == "1") {
        return true;
    }
    if env::var_os("COMPOSER_NO_INTERACTION").is_some_and(|v| !v.is_empty() && v != "0") {
        return false;
    }
    io::stdin().is_terminal()
}

pub(super) fn allowed<'a>(
    root: &Path,
    source: &[u8],
    lock: Option<&Value>,
    packages: impl IntoIterator<Item = (&'a str, &'a Map<String, Value>)>,
) -> Result<Vec<Plugin>> {
    allowed_with_interaction(root, source, lock, packages, false)
}

pub(super) fn allowed_with_interaction<'a>(
    root: &Path,
    source: &[u8],
    lock: Option<&Value>,
    packages: impl IntoIterator<Item = (&'a str, &'a Map<String, Value>)>,
    interactive: bool,
) -> Result<Vec<Plugin>> {
    let mut plugins: Vec<_> = packages
        .into_iter()
        .filter(|(_, metadata)| is_plugin(metadata))
        .collect();
    if plugins.is_empty() {
        return Ok(Vec::new());
    }
    // Load composer/installers and plugin-modifies-install-path plugins first,
    // matching Composer\Plugin\PluginManager::loadRepository weight -10000.
    plugins.sort_by_key(|(name, metadata)| {
        let priority = *name == "composer/installers"
            || metadata
                .get("extra")
                .and_then(|e| e.get("plugin-modifies-install-path"))
                == Some(&Value::Bool(true));
        !priority
    });

    let project: Json = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let local = config_rule(&project);
    let global_rule = global.as_ref().and_then(config_rule);
    let fallback = match (local, global_rule) {
        (None, global) => global,
        (
            Some(Json::Object(_) | Json::List(_)),
            Some(global @ (Json::Object(_) | Json::List(_))),
        ) => Some(global),
        _ => None,
    };
    let old_lock = lock
        .filter(|lock| !lock["packages"].is_null())
        .is_some_and(|lock| {
            let api = lock["plugin-api-version"].as_str().unwrap_or("1.1.0");
            php_engine::builtins::funcs::version_cmp(api.as_bytes(), b"2.2.0") < 0
        });
    if old_lock && !interactive && local.is_none_or(empty) && fallback.is_none_or(empty) {
        return Err(concat!(
            "Your composer.lock was generated before the allow-plugins security feature was introduced and your composer.json does not define allow-plugins. ",
            "Run \"composer update --lock\" locally and commit the updated composer.lock, then add an explicit allow-plugins section to composer.json. ",
            "See https://getcomposer.org/allow-plugins"
        ).into());
    }
    let mut enabled = Vec::new();
    let mut session_decisions: IndexMap<String, bool> = IndexMap::new();
    for (name, metadata) in plugins {
        let allowed = if let Some(&cached) = session_decisions.get(name) {
            Some(cached)
        } else if let Some(rule) = decision(local, name)? {
            Some(rule)
        } else {
            decision(fallback, name)?
        };
        let allowed = match allowed {
            Some(value) => Some(value),
            None if name == "composer/package-versions-deprecated" => Some(false),
            None if interactive => {
                let choice = prompt_plugin_authorization(root, name)?;
                session_decisions.insert(name.to_owned(), choice);
                Some(choice)
            }
            None => None,
        };
        match allowed {
            Some(false) => {}
            None if metadata
                .get("extra")
                .and_then(|extra| extra.get("plugin-optional"))
                == Some(&Value::Bool(true)) => {}
            Some(true) => enabled.extend(activation(name, metadata)?),
            None => {
                let global_flag = if super::global::home().is_some() {
                    "global "
                } else {
                    ""
                };
                return Err(format!(
                    "{name} contains a Composer plugin which is blocked by your allow-plugins config. You may add it to the list if you consider it safe.\nYou can run \"composer {global_flag}config --no-plugins allow-plugins.{name} [true|false]\" to enable it (true) or disable it explicitly and suppress this exception (false)\nSee https://getcomposer.org/allow-plugins"
                ).into());
            }
        }
    }
    Ok(enabled)
}

fn prompt_plugin_authorization(root: &Path, name: &str) -> Result<bool> {
    let global_note = if super::global::home().is_some() {
        " (installed globally)"
    } else {
        ""
    };
    eprintln!(
        "{name}{global_note} contains a Composer plugin which is currently not in your allow-plugins config. See https://getcomposer.org/allow-plugins"
    );
    let mut attempts = 0;
    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        if attempts > 5 {
            eprintln!("Too many failed prompts, aborting.");
            return Ok(false);
        }
        eprint!(
            "Do you trust \"{name}\" to execute code and wish to enable it now? (writes \"allow-plugins\" to composer.json) [y,n,d,?] "
        );
        let _ = io::stderr().flush();
        line.clear();
        let read = stdin.read_line(&mut line)?;
        let answer = if read == 0 {
            "d"
        } else {
            let trimmed = line.trim();
            if trimmed.is_empty() { "?" } else { trimmed }
        };
        match answer {
            "y" | "n" => {
                let allow = answer == "y";
                persist_allow_plugin(root, name, allow)?;
                return Ok(allow);
            }
            "d" => return Ok(false),
            _ => {
                eprintln!("y - execute code provided by this package and persist to composer.json");
                eprintln!(
                    "n - do not execute code provided by this package and persist to composer.json"
                );
                eprintln!("d - do not execute code for this run only");
                eprintln!("? - print help");
                attempts += 1;
            }
        }
    }
}

fn persist_allow_plugin(root: &Path, name: &str, allow: bool) -> Result<()> {
    let path = super::manifest_path(root);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => b"{}\n".to_vec(),
        Err(error) => return Err(error.into()),
    };
    let mut doc: Json = serde_json::from_slice(&bytes)?;
    let Json::Object(ref mut map) = doc else {
        return Ok(());
    };
    let sort_packages = matches!(
        map.get("config").and_then(|c| c.get("sort-packages")),
        Some(Json::Bool(true))
    );
    let config = map
        .entry("config".into())
        .or_insert_with(|| Json::Object(IndexMap::new()));
    let Json::Object(config_map) = config else {
        return Ok(());
    };
    let entry = config_map
        .entry("allow-plugins".into())
        .or_insert_with(|| Json::Object(IndexMap::new()));
    if let Json::Object(rules) = entry {
        rules.insert(name.to_owned(), Json::Bool(allow));
        if sort_packages {
            rules.sort_keys();
        }
        let encoded = doc.to_pretty_bytes()?;
        super::update::write_file(&path, &encoded)?;
    }
    Ok(())
}

fn activation(name: &str, metadata: &Map<String, Value>) -> Result<Option<Plugin>> {
    let extra = metadata.get("extra");
    let legacy_installer =
        metadata.get("type").and_then(Value::as_str) == Some("composer-installer");
    if !legacy_installer {
        let Some(requirement) = metadata
            .get("require")
            .and_then(|require| require.get("composer-plugin-api"))
            .and_then(Value::as_str)
        else {
            return Err(format!("Plugin {name} is missing a require statement for a version of the composer-plugin-api package.").into());
        };
        use super::constraint::Constraint;
        let required = Constraint::parse(requirement).ok_or_else(|| {
            format!("{name}: invalid composer-plugin-api constraint {requirement}")
        })?;
        if !required.intersects(&Constraint::exact("2.11.0.0".into())) {
            eprintln!(
                "The \"{name}\" plugin was skipped because it requires a Plugin API version (\"{requirement}\") that does not match your Composer installation (\"2.11.0\"). You may need to run composer update with the \"--no-plugins\" option."
            );
            return Ok(None);
        }
    }
    let modifies_downloads =
        extra.and_then(|extra| extra.get("plugin-modifies-downloads")) == Some(&Value::Bool(true));
    let modifies_install_path = legacy_installer
        || name == "composer/installers"
        || extra.and_then(|extra| extra.get("plugin-modifies-install-path"))
            == Some(&Value::Bool(true));
    let class = extra.and_then(|extra| extra.get("class"));
    let classes = match class {
        Some(Value::String(class)) if !class.is_empty() => vec![class.clone()],
        Some(Value::Array(classes)) if !classes.is_empty() => classes
            .iter()
            .map(|class| {
                class
                    .as_str()
                    .filter(|class| !class.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{name}: extra.class must contain PHP class names"))
            })
            .collect::<std::result::Result<_, _>>()?,
        _ => return Err(format!("{name}: extra.class must define a PHP plugin class").into()),
    };
    Ok(Some(Plugin {
        name: name.to_owned(),
        classes,
        legacy_installer,
        modifies_downloads,
        modifies_install_path,
    }))
}

pub(super) fn installed_entries<'a>(
    inventory: Option<&'a Value>,
    vendor: &'a Path,
) -> impl Iterator<Item = (&'a str, &'a Map<String, Value>)> {
    inventory
        .into_iter()
        .flat_map(super::audit::installed_entries)
        .filter_map(Value::as_object)
        .filter(|metadata| is_plugin(metadata))
        .filter_map(|metadata| {
            let name = metadata
                .get("name")?
                .as_str()
                .filter(|name| super::install::valid_package_name(name))?;
            let path =
                if let Some(install_path) = metadata.get("install-path").and_then(Value::as_str) {
                    vendor.join("composer").join(install_path)
                } else {
                    let rel = super::install::package_install_path(
                        name,
                        metadata.get("target-dir").unwrap_or(&Value::Null),
                    )
                    .ok()?;
                    vendor.join(rel)
                };
            path.is_dir().then_some((name, metadata))
        })
}

pub(super) fn validate_download(package: &Package) -> Result<()> {
    if !is_plugin(&package.metadata) {
        return Ok(());
    }
    let class = package
        .metadata
        .get("extra")
        .and_then(|extra| extra.get("class"));
    let missing = match class {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::String(name)) => name.is_empty() || name == "0",
        Some(Value::Array(classes)) => classes.is_empty(),
        Some(Value::Object(classes)) => classes.is_empty(),
        Some(Value::Number(value)) => value.as_f64() == Some(0.0),
        Some(Value::Bool(true)) => false,
    };
    if missing {
        return Err(format!("Error while installing {}, composer-plugin packages should have a class defined in their extra key to be usable.", package.name).into());
    }
    Ok(())
}

pub(super) fn is_plugin(metadata: &Map<String, Value>) -> bool {
    matches!(
        metadata.get("type").and_then(Value::as_str),
        Some("composer-plugin" | "composer-installer")
    )
}

fn config_rule(config: &Json) -> Option<&Json> {
    config.get("config")?.get("allow-plugins")
}

fn empty(rule: &Json) -> bool {
    match rule {
        Json::Object(rules) => rules.is_empty(),
        Json::List(rules) => rules.is_empty(),
        _ => false,
    }
}

fn decision(rules: Option<&Json>, name: &str) -> Result<Option<bool>> {
    match rules {
        Some(Json::Bool(value)) => Ok(Some(*value)),
        Some(Json::Object(rules)) => {
            let name = name.to_ascii_lowercase();
            for (pattern, allowed) in rules {
                let pattern = pattern.to_ascii_lowercase();
                if package_pattern(&pattern)?.is_match(&name) {
                    return Ok(Some(matches!(allowed, Json::Bool(true))));
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}
