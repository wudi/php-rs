use std::path::Path;

use indexmap::IndexMap;
use url::Url;

use super::{Result, composer_home, lockfile::Json, update};

pub(super) const PACKAGIST_NAME: &str = "packagist.org";
pub(super) const PACKAGIST_URL: &str = "https://repo.packagist.org";

pub(super) fn global(root: &Path) -> Result<Option<Json>> {
    let Some(home) = composer_home() else {
        return Ok(None);
    };
    let path = root.join(home).join("config.json");
    update::read_optional(&path)?
        .map(|bytes| {
            serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", path.display()).into())
        })
        .transpose()
}

// None reserves the default registry's position without loading any metadata.
pub(super) fn defaults<T>() -> IndexMap<String, Option<T>> {
    IndexMap::from([(PACKAGIST_NAME.to_owned(), None)])
}

pub(super) fn merge<'a, T>(
    repositories: &mut IndexMap<String, Option<T>>,
    declarations: Option<&'a Json>,
    mut value: impl FnMut(&str, &'a Json) -> Result<T>,
) -> Result<()> {
    let entries = match declarations {
        Some(Json::Object(entries)) => entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry))
            .collect::<Vec<_>>(),
        Some(Json::List(entries)) => entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (index.to_string(), entry))
            .collect(),
        _ => return Ok(()),
    };
    if entries.is_empty() {
        return Ok(());
    }
    // Composer processes a new layer in reverse, then restores display and
    // lookup order. Named replacements keep their position in the old layer.
    repositories.reverse();
    let mut next_index = repositories
        .keys()
        .filter_map(|name| name.parse::<i64>().ok())
        .max()
        .map_or(0, |index| index.saturating_add(1).max(0));
    for (mut name, entry) in entries.into_iter().rev() {
        if matches!(entry, Json::Bool(false)) {
            repositories.shift_remove(normalized_name(&name));
            continue;
        }
        if let Json::Object(entries) = entry
            && let Some((alias, Json::Bool(false))) = entries.first()
            && entries.len() == 1
        {
            repositories.shift_remove(normalized_name(alias));
            continue;
        }
        if is_packagist(entry) {
            repositories.shift_remove(PACKAGIST_NAME);
        }
        let definition = value(&name, entry)?;
        if let Ok(index) = name.parse::<i64>()
            && index.to_string() == name
        {
            if repositories.contains_key(&name) {
                name = next_index.to_string();
                next_index = next_index
                    .checked_add(1)
                    .ok_or("too many numbered repositories")?;
            } else {
                next_index = next_index.max(index.saturating_add(1));
            }
        }
        let name = normalized_name(&name);
        repositories.insert(name.into(), Some(definition));
    }
    repositories.reverse();
    Ok(())
}

fn normalized_name(name: &str) -> &str {
    if name == "packagist" {
        PACKAGIST_NAME
    } else {
        name
    }
}

fn is_packagist(entry: &Json) -> bool {
    if !matches!(entry.get("type"), Some(Json::Text(kind)) if kind == "composer") {
        return false;
    }
    let Some(Json::Text(address)) = entry.get("url") else {
        return false;
    };
    Url::parse(address).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url
                .host_str()
                .is_some_and(|host| host == PACKAGIST_NAME || host.ends_with(".packagist.org"))
    })
}
