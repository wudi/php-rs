use std::path::Path;

use serde_json::{Map, Value};

use super::{Result, install::Package, lockfile::Json, repository_config, update::package_pattern};

pub(super) fn ensure_inactive<'a>(
    root: &Path,
    source: &[u8],
    lock: Option<&Value>,
    packages: impl IntoIterator<Item = (&'a str, &'a Map<String, Value>)>,
) -> Result<()> {
    let mut plugins = packages
        .into_iter()
        .filter(|(_, metadata)| is_plugin(metadata))
        .peekable();
    if plugins.peek().is_none() {
        return Ok(());
    }

    let project: Json = serde_json::from_slice(source)?;
    let global = repository_config::global(root)?;
    let local = config_rule(&project);
    let global = global.as_ref().and_then(config_rule);
    let fallback = match (local, global) {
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
    if old_lock && local.is_none_or(empty) && fallback.is_none_or(empty) {
        return Err(concat!(
            "Your composer.lock was generated before the allow-plugins security feature was introduced and your composer.json does not define allow-plugins. ",
            "Run \"composer update --lock\" locally and commit the updated composer.lock, then add an explicit allow-plugins section to composer.json. ",
            "See https://getcomposer.org/allow-plugins"
        ).into());
    }
    for (name, metadata) in plugins {
        let allowed = if let Some(rule) = decision(local, name)? {
            Some(rule)
        } else {
            decision(fallback, name)?
        };
        match allowed {
            Some(false) => {}
            None if metadata
                .get("extra")
                .and_then(|extra| extra.get("plugin-optional"))
                == Some(&Value::Bool(true)) => {}
            Some(true) => {
                return Err(format!("{name} is enabled by config.allow-plugins, but native Composer does not execute PHP plugins. Use --no-plugins to continue without loading it.").into());
            }
            None => {
                let global = if super::global::home().is_some() {
                    "global "
                } else {
                    ""
                };
                return Err(format!(
                    "{name} contains a Composer plugin which is blocked by your allow-plugins config. You may add it to the list if you consider it safe.\nYou can run \"composer {global}config --no-plugins allow-plugins.{name} [true|false]\" to enable it (true) or disable it explicitly and suppress this exception (false)\nSee https://getcomposer.org/allow-plugins"
                ).into());
            }
        }
    }
    Ok(())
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
