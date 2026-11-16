use std::path::Path;

use serde_json::{Map, Value};

use super::{Result, install::Package, lockfile::Json, repository_config, update::package_pattern};

#[derive(serde::Serialize)]
pub(super) struct Plugin {
    pub(super) name: String,
    classes: Vec<String>,
}

pub(super) fn allowed<'a>(
    root: &Path,
    source: &[u8],
    lock: Option<&Value>,
    packages: impl IntoIterator<Item = (&'a str, &'a Map<String, Value>)>,
) -> Result<Vec<Plugin>> {
    let mut plugins = packages
        .into_iter()
        .filter(|(_, metadata)| is_plugin(metadata))
        .peekable();
    if plugins.peek().is_none() {
        return Ok(Vec::new());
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
    let mut enabled = Vec::new();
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
            Some(true) => enabled.extend(activation(name, metadata)?),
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
    Ok(enabled)
}

fn activation(name: &str, metadata: &Map<String, Value>) -> Result<Option<Plugin>> {
    let extra = metadata.get("extra");
    if metadata.get("type").and_then(Value::as_str) == Some("composer-installer") {
        return Err(format!(
            "{name}: legacy Composer installers are not supported by the native plugin runtime"
        )
        .into());
    }
    let Some(requirement) = metadata
        .get("require")
        .and_then(|require| require.get("composer-plugin-api"))
        .and_then(Value::as_str)
    else {
        return Err(format!("Plugin {name} is missing a require statement for a version of the composer-plugin-api package.").into());
    };
    use super::constraint::Constraint;
    let required = Constraint::parse(requirement)
        .ok_or_else(|| format!("{name}: invalid composer-plugin-api constraint {requirement}"))?;
    if !required.intersects(&Constraint::exact("2.11.0.0".into())) {
        eprintln!(
            "The \"{name}\" plugin was skipped because it requires a Plugin API version (\"{requirement}\") that does not match your Composer installation (\"2.11.0\"). You may need to run composer update with the \"--no-plugins\" option."
        );
        return Ok(None);
    }
    for capability in ["plugin-modifies-downloads", "plugin-modifies-install-path"] {
        if extra.and_then(|extra| extra.get(capability)) == Some(&Value::Bool(true)) {
            return Err(format!(
                "{name}: {capability} is not supported by the native plugin runtime"
            )
            .into());
        }
    }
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
            let path = super::install::package_install_path(
                name,
                metadata.get("target-dir").unwrap_or(&Value::Null),
            )
            .ok()?;
            vendor.join(path).is_dir().then_some((name, metadata))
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
