use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::json;

use super::{
    Result, cache::CachePaths, clear_cache, composer_home, lockfile::Json, manifest_override,
    repository_config, update,
};

pub(super) mod actions;

type Map = IndexMap<String, Json>;

const DEFAULTS: &str = r#"{
    "process-timeout": 300,
    "use-include-path": false,
    "allow-plugins": {},
    "use-parent-dir": "prompt",
    "preferred-install": "dist",
    "audit": {"ignore": [], "abandoned": "fail"},
    "policy": true,
    "notify-on-install": true,
    "github-protocols": ["https", "ssh", "git"],
    "gitlab-protocol": null,
    "vendor-dir": "vendor",
    "bin-dir": "{$vendor-dir}/bin",
    "cache-dir": "{$home}/cache",
    "data-dir": "{$home}",
    "cache-files-dir": "{$cache-dir}/files",
    "cache-repo-dir": "{$cache-dir}/repo",
    "cache-vcs-dir": "{$cache-dir}/vcs",
    "cache-ttl": 15552000,
    "cache-files-ttl": null,
    "cache-files-maxsize": "300MiB",
    "cache-read-only": false,
    "bin-compat": "auto",
    "discard-changes": false,
    "autoloader-suffix": null,
    "sort-packages": false,
    "optimize-autoloader": false,
    "strict-psr-autoloader": false,
    "classmap-authoritative": false,
    "apcu-autoloader": false,
    "prepend-autoloader": true,
    "update-with-minimal-changes": false,
    "github-domains": ["github.com"],
    "bitbucket-expose-hostname": true,
    "disable-tls": false,
    "secure-http": true,
    "secure-svn-domains": [],
    "cafile": null,
    "capath": null,
    "github-expose-hostname": true,
    "gitlab-domains": ["gitlab.com"],
    "store-auths": "prompt",
    "platform": {},
    "archive-format": "tar",
    "archive-dir": ".",
    "htaccess-protect": true,
    "use-github-api": true,
    "lock": true,
    "platform-check": "php-only",
    "bitbucket-oauth": {},
    "github-oauth": {},
    "gitlab-oauth": {},
    "gitlab-token": {},
    "http-basic": {},
    "bearer": {},
    "custom-headers": {},
    "bump-after-update": false,
    "allow-missing-requirements": false,
    "client-certificate": {},
    "forgejo-domains": ["codeberg.org"],
    "forgejo-token": {},
    "source-fallback": false
}"#;

static DEFAULT_CONFIG: LazyLock<Map> =
    LazyLock::new(|| parse_document(DEFAULTS.as_bytes()).expect("Composer config defaults"));

const PATHS: &[&str] = &[
    "vendor-dir",
    "bin-dir",
    "data-dir",
    "cache-dir",
    "cache-files-dir",
    "cache-repo-dir",
    "cache-vcs-dir",
    "cafile",
    "capath",
];

const AUTH: &[&str] = &[
    "bitbucket-oauth",
    "github-oauth",
    "gitlab-oauth",
    "gitlab-token",
    "http-basic",
    "bearer",
    "custom-headers",
    "forgejo-token",
];

const ARRAY_KEYS: &[&str] = &[
    "github-protocols",
    "github-domains",
    "gitlab-domains",
    "secure-svn-domains",
    "forgejo-domains",
    "audit.ignore",
    "audit.ignore-abandoned",
    "policy.advisories.ignore",
    "policy.advisories.ignore-id",
    "policy.abandoned.ignore",
    "policy.malware.ignore",
    "policy.cooldown.ignore",
];

const PROPERTIES: &[&str] = &[
    "name",
    "type",
    "description",
    "homepage",
    "version",
    "minimum-stability",
    "prefer-stable",
    "keywords",
    "license",
    "suggest",
    "extra",
];

#[derive(Default)]
struct Options {
    global: bool,
    file: Option<PathBuf>,
    list: bool,
    unset: bool,
    absolute: bool,
    json: bool,
    merge: bool,
    append: bool,
    source: bool,
    arguments: Vec<String>,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = Options::default();
    let mut directory = PathBuf::from(".");
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer config arguments must be UTF-8")?;
        match arg.as_str() {
            "--" => {
                for arg in args {
                    options.arguments.push(
                        arg.into_string()
                            .map_err(|_| "Composer config arguments must be UTF-8")?,
                    );
                }
                break;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: php-rs composer config [--global] [--list] [--unset] [<key> [<value>...]]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--global" | "-g" => options.global = true,
            "--list" | "-l" => options.list = true,
            "--unset" => options.unset = true,
            "--absolute" => options.absolute = true,
            "--json" | "-j" => options.json = true,
            "--merge" | "-m" => options.merge = true,
            "--append" => options.append = true,
            "--source" => options.source = true,
            "--file" | "-f" => {
                options.file = Some(args.next().ok_or("missing config file")?.into())
            }
            "--working-dir" | "-d" => {
                directory = args.next().ok_or("missing working directory")?.into()
            }
            "--no-ansi" | "--no-interaction" | "-n" | "--no-scripts" | "--no-plugins" => {}
            _ if arg.starts_with("--file=") => options.file = Some(arg["--file=".len()..].into()),
            _ if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into()
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unsupported config option: {arg}").into());
            }
            _ => options.arguments.push(arg),
        }
    }
    let cwd = directory.canonicalize()?;
    let home = cwd.join(composer_home().ok_or("unable to determine the Composer home directory")?);
    let file = options.file.clone().unwrap_or_else(|| {
        if options.global {
            home.join("config.json")
        } else {
            manifest_override().map_or_else(|| "./composer.json".into(), PathBuf::from)
        }
    });
    let path = cwd.join(&file);
    let auth = if options.global {
        home.join("auth.json")
    } else {
        path.with_file_name("auth.json")
    };
    let Some(key) = options
        .arguments
        .first()
        .map(String::as_str)
        .or(options.list.then_some(""))
    else {
        return Ok(ExitCode::SUCCESS);
    };
    if options.unset && options.arguments.len() > 1 {
        return Err("You can not combine a setting value with --unset".into());
    }
    if options.list || (!options.unset && options.arguments.len() == 1) {
        let config = Effective::load(&cwd, &home, &file, &path, &auth, options.global)?;
        if options.list {
            config.list(options.source)?;
        } else {
            config.print(key, &options)?;
        }
    } else {
        let parent = path.parent().ok_or("missing config directory")?;
        fs::create_dir_all(parent)?;
        let lock = fs::File::open(parent)?;
        lock.lock()?;
        edit(&path, &auth, key, &options)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn read(path: &Path) -> Result<Map> {
    Ok(update::read_optional(path)?
        .map(|bytes| parse_document(&bytes))
        .transpose()?
        .unwrap_or_default())
}

fn parse_document(bytes: &[u8]) -> Result<Map> {
    match serde_json::from_slice(bytes)? {
        Json::Object(entries) => Ok(entries),
        _ => Err("Composer configuration must be a JSON object".into()),
    }
}

fn object(value: &Json) -> Option<&Map> {
    if let Json::Object(value) = value {
        Some(value)
    } else {
        None
    }
}

fn text(value: &Json) -> Option<&str> {
    if let Json::Text(value) = value {
        Some(value)
    } else {
        None
    }
}

fn scalar(value: &Json) -> Result<String> {
    match value {
        Json::Null => Ok(String::new()),
        Json::Text(value) => Ok(value.clone()),
        value => Ok(serde_json::to_string(value)?),
    }
}

fn nested<'a>(map: &'a Map, path: &str) -> Option<&'a Json> {
    map.get(path).or_else(|| {
        path.match_indices('.')
            .find_map(|(offset, _)| nested(object(map.get(&path[..offset])?)?, &path[offset + 1..]))
    })
}

fn repo_key(key: &str) -> Option<Option<&str>> {
    ["repositories", "repos", "repo"]
        .into_iter()
        .find_map(|prefix| {
            if key == prefix {
                Some(None)
            } else {
                key.strip_prefix(prefix)?.strip_prefix('.').map(Some)
            }
        })
}

pub(super) struct Effective {
    base: PathBuf,
    config: Map,
    repositories: Map,
    properties: Map,
    sources: HashMap<String, String>,
    property_source: String,
}

impl Effective {
    pub(super) fn for_project(root: &Path, manifest: &Path) -> Result<Self> {
        let home =
            root.join(composer_home().ok_or("unable to determine the Composer home directory")?);
        Self::load(
            root,
            &home,
            manifest,
            manifest,
            &manifest.with_file_name("auth.json"),
            false,
        )
    }

    pub(super) fn callback_value(
        &self,
        operation: &str,
        key: &str,
        relative: bool,
    ) -> Result<Json> {
        let value = match operation {
            "get" => self.resolved(key, !relative, 0)?,
            "has" => Json::Bool(self.config.contains_key(key)),
            "repositories" => Json::Object(self.repositories.clone()),
            "raw" | "all" => {
                let config = if operation == "raw" {
                    self.config.clone()
                } else {
                    self.config
                        .keys()
                        .map(|key| Ok((key.clone(), self.resolved(key, !relative, 0)?)))
                        .collect::<Result<Map>>()?
                };
                Json::Object(Map::from([
                    (
                        "repositories".into(),
                        Json::Object(self.repositories.clone()),
                    ),
                    ("config".into(), Json::Object(config)),
                ]))
            }
            _ => return Err(format!("unknown Composer config operation {operation}").into()),
        };
        Ok(value)
    }

    fn load(
        cwd: &Path,
        home: &Path,
        file: &Path,
        path: &Path,
        auth: &Path,
        global: bool,
    ) -> Result<Self> {
        let root = read(path)?;
        let mut config = Self {
            base: if global { home } else { cwd }.to_owned(),
            config: DEFAULT_CONFIG.clone(),
            repositories: Map::new(),
            properties: Map::new(),
            sources: HashMap::new(),
            property_source: file.display().to_string(),
        };
        config
            .config
            .insert("home".into(), Json::Text(home.display().to_string()));
        config
            .config
            .insert("data-dir".into(), Json::Text(home.display().to_string()));
        let cache = CachePaths::from_config(cwd, &serde_json::Value::Null);
        if let Some(cache) = cache.base {
            config
                .config
                .insert("cache-dir".into(), Json::Text(cache.display().to_string()));
        }
        let mut repositories = repository_config::defaults();
        if !global {
            let global_file = home.join("config.json");
            config.merge_layer(
                &mut repositories,
                &read(&global_file)?,
                &global_file.display().to_string(),
            )?;
            let global_auth = home.join("auth.json");
            config.merge_config(&read(&global_auth)?, &global_auth.display().to_string());
        }
        config.merge_layer(&mut repositories, &root, &file.display().to_string())?;
        for (name, definition) in repositories {
            let (value, source) = match definition {
                Some(definition) => definition,
                None => (
                    Json::Object(Map::from([
                        ("type".into(), Json::Text("composer".into())),
                        (
                            "url".into(),
                            Json::Text(repository_config::PACKAGIST_URL.into()),
                        ),
                    ])),
                    "default".into(),
                ),
            };
            record_source(
                &mut config.sources,
                &format!("repositories.{name}"),
                &value,
                &source,
            );
            config.repositories.insert(name, value);
        }
        config.merge_config(&read(auth)?, &auth.display().to_string());
        if let Ok(extra) = env::var("COMPOSER_AUTH")
            && !extra.is_empty()
        {
            config.merge_config(&parse_document(extra.as_bytes())?, "COMPOSER_AUTH");
        }
        config.properties = root;
        Ok(config)
    }

    fn merge_layer(
        &mut self,
        repositories: &mut IndexMap<String, Option<(Json, String)>>,
        document: &Map,
        source: &str,
    ) -> Result<()> {
        if let Some(values) = document.get("config").and_then(object) {
            self.merge_config(values, source);
        }
        repository_config::merge(repositories, document.get("repositories"), |_, entry| {
            Ok((entry.clone(), source.to_owned()))
        })
    }

    fn merge_config(&mut self, values: &Map, source: &str) {
        for (key, value) in values {
            record_source(&mut self.sources, key, value, source);
            match (self.config.get_mut(key), value) {
                (Some(Json::Object(existing)), Json::Object(incoming)) => {
                    existing.extend(incoming.clone())
                }
                _ => {
                    self.config.insert(key.clone(), value.clone());
                }
            }
        }
    }

    fn resolved(&self, key: &str, absolute: bool, depth: usize) -> Result<Json> {
        if depth > 20 {
            return Err(format!("cyclic config reference in {key}").into());
        }
        let mut value = nested(&self.config, key).cloned().unwrap_or(Json::Null);
        if let Some((_, env_value)) = config_env(key) {
            value = if matches!(
                key,
                "cache-read-only" | "htaccess-protect" | "discard-changes"
            ) && env_value != "stash"
            {
                Json::Bool(!matches!(env_value.as_str(), "" | "0" | "false"))
            } else {
                Json::Text(env_value)
            };
        }
        match key {
            "cache-files-ttl" if matches!(value, Json::Null) => {
                return self.resolved("cache-ttl", absolute, depth + 1);
            }
            "cache-ttl" | "cache-files-ttl" | "process-timeout" => {
                return Ok(Json::Integer(
                    scalar(&value)?
                        .trim()
                        .parse::<f64>()
                        .unwrap_or_default()
                        .max(0.0) as i64,
                ));
            }
            "cache-files-maxsize" => {
                return Ok(Json::Integer(clear_cache::archive_budget(
                    &json!({"config": {key: value}}),
                )? as i64));
            }
            "secure-http" if matches!(self.config.get("disable-tls"), Some(Json::Bool(true))) => {
                return Ok(Json::Bool(false));
            }
            "github-protocols"
                if !matches!(self.config.get("secure-http"), Some(Json::Bool(false))) =>
            {
                if let Json::List(ref mut entries) = value {
                    entries.retain(|entry| text(entry) != Some("git"));
                }
            }
            _ => {}
        }
        let Json::Text(ref mut value) = value else {
            return Ok(if PATHS.contains(&key) && matches!(value, Json::Null) {
                Json::Text(String::new())
            } else {
                value
            });
        };
        if value.contains("{$") {
            static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\$([^}]+)\}").unwrap());
            let mut expanded = String::new();
            let mut offset = 0;
            for capture in REF.captures_iter(value.as_str()) {
                let token = capture.get(0).expect("config reference");
                expanded.push_str(&value[offset..token.start()]);
                expanded.push_str(&scalar(&self.resolved(
                    &capture[1],
                    absolute,
                    depth + 1,
                )?)?);
                offset = token.end();
            }
            expanded.push_str(&value[offset..]);
            *value = expanded;
        }
        if PATHS.contains(&key) || key == "home" {
            if let Some(path) = value.strip_prefix("~/")
                && let Some(home) = env::var_os("HOME")
            {
                *value = PathBuf::from(home).join(path).display().to_string();
            }
            if value.len() > 1 {
                value.truncate(value.trim_end_matches(['/', '\\']).len());
            }
            if absolute && key.ends_with("-dir") && !value.contains("://") {
                *value = self.base.join(value.as_str()).display().to_string();
            }
        }
        Ok(Json::Text(std::mem::take(value)))
    }

    fn source(&self, key: &str) -> String {
        if let Some((variable, _)) = config_env(key) {
            return variable;
        }
        self.sources.get(key).cloned().unwrap_or_else(|| {
            let root = key.split('.').next().unwrap_or(key);
            if DEFAULT_CONFIG.contains_key(root)
                || root == "home"
                || key.starts_with("repositories.packagist.org")
            {
                "default".into()
            } else {
                "unknown".into()
            }
        })
    }

    fn print(&self, key: &str, options: &Options) -> Result<()> {
        let mut source = self.source(key);
        let value = if let Some(repository) = repo_key(key) {
            match repository {
                Some(name) => self
                    .repositories
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("There is no {name} repository defined"))?,
                None if self
                    .repositories
                    .keys()
                    .enumerate()
                    .all(|(index, key)| *key == index.to_string()) =>
                {
                    Json::List(self.repositories.values().cloned().collect())
                }
                None => Json::Object(self.repositories.clone()),
            }
        } else if key.starts_with("extra.") || key.starts_with("suggest.") {
            nested(&self.properties, key)
                .cloned()
                .ok_or_else(|| format!("{key} is not defined."))?
        } else if nested(&self.config, key).is_some() {
            self.resolved(key, options.absolute || key.contains('.'), 0)?
        } else if PROPERTIES.contains(&key) {
            if let Some(value) = self.properties.get(key) {
                source.clone_from(&self.property_source);
                value.clone()
            } else {
                source = "defaults".into();
                match key {
                    "type" => Json::Text("library".into()),
                    "minimum-stability" => Json::Text("stable".into()),
                    "description" | "homepage" => Json::Text(String::new()),
                    "prefer-stable" => Json::Bool(false),
                    "keywords" | "license" | "suggest" | "extra" => Json::List(Vec::new()),
                    _ => return Err(format!("{key} is not defined").into()),
                }
            }
        } else {
            return Err(format!("{key} is not defined").into());
        };
        self.print_value(&value, &source, options.source)
    }

    fn print_value(&self, value: &Json, source: &str, show_source: bool) -> Result<()> {
        let value = scalar(value)?;
        if show_source {
            println!("{value} ({source})");
        } else {
            println!("{value}");
        }
        Ok(())
    }

    fn list(&self, show_source: bool) -> Result<()> {
        for (name, value) in &self.repositories {
            self.list_value(&format!("repositories.{name}"), value, value, show_source)?;
        }
        for (key, raw) in &self.config {
            self.list_value(key, raw, &self.resolved(key, true, 0)?, show_source)?;
        }
        Ok(())
    }

    fn list_value(&self, key: &str, raw: &Json, value: &Json, show_source: bool) -> Result<()> {
        if let Some(entries) = object(value) {
            for (name, value) in entries {
                self.list_value(
                    &format!("{key}.{name}"),
                    raw.get(name).unwrap_or(&Json::Null),
                    value,
                    show_source,
                )?;
            }
            return Ok(());
        }
        let mut displayed = match value {
            Json::List(entries) if entries.is_empty() => return Ok(()),
            Json::List(entries) => format!(
                "[{}]",
                entries
                    .iter()
                    .map(scalar)
                    .collect::<Result<Vec<_>>>()?
                    .join(", ")
            ),
            value => scalar(value)?,
        };
        if let Some(raw) = text(raw)
            && raw != displayed
        {
            displayed = format!("{raw} ({displayed})");
        }
        if show_source {
            println!("[{key}] {displayed} ({})", self.source(key));
        } else {
            println!("[{key}] {displayed}");
        }
        Ok(())
    }
}

fn config_env(key: &str) -> Option<(String, String)> {
    if !PATHS.contains(&key)
        && !matches!(
            key,
            "process-timeout"
                | "cache-read-only"
                | "htaccess-protect"
                | "bin-compat"
                | "discard-changes"
        )
    {
        return None;
    }
    let variable = format!("COMPOSER_{}", key.to_ascii_uppercase().replace('-', "_"));
    let value = env::var(&variable).ok()?;
    Some((variable, value))
}

fn record_source(sources: &mut HashMap<String, String>, key: &str, value: &Json, source: &str) {
    sources.insert(key.into(), source.into());
    if let Some(entries) = object(value) {
        for (name, value) in entries {
            record_source(sources, &format!("{key}.{name}"), value, source);
        }
    }
}

fn repository_map(repositories: &Json) -> Map {
    match repositories {
        Json::Object(map) => map.clone(),
        Json::List(entries) => entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                if let Some(entries) = object(entry)
                    && !entries.contains_key("type")
                {
                    return entries
                        .first()
                        .map(|(key, value)| (key.clone(), value.clone()));
                }
                Some((index.to_string(), entry.clone()))
            })
            .collect(),
        _ => Map::new(),
    }
}

fn edit(file: &Path, auth: &Path, key: &str, options: &Options) -> Result<()> {
    let values = &options.arguments[1..];
    let policy_source = key
        .strip_prefix("policy.")
        .and_then(|key| key.strip_suffix(".sources"))
        .filter(|name| !name.is_empty() && !name.contains('.'));
    if let Some(name) = policy_source
        && !options.unset
    {
        return Err(format!("Setting dependency policy sources is not supported by `composer config`. Use `composer policy add-source {name} url <https-url>` instead.").into());
    }
    if let Some(Some(name)) = repo_key(key) {
        let mut document = read(file)?;
        edit_repository(&mut document, name, values, options)?;
        return write(file, document, options.global);
    }
    if let Some((kind, host)) = key.split_once('.')
        && AUTH.contains(&kind)
    {
        let mut document = read(auth)?;
        if options.unset {
            remove(&mut document, &[kind, host]);
            if auth.is_file() {
                write(auth, document, true)?;
            }
            let mut manifest = read(file)?;
            if remove(&mut manifest, &["config", kind, host]) {
                write(file, manifest, options.global)?;
            }
        } else {
            set(&mut document, &[kind, host], auth_value(kind, values)?)?;
            write(auth, document, true)?;
        }
        return Ok(());
    }

    let root = key.split('.').next().unwrap_or(key);
    let property = PROPERTIES.contains(&root) || root == "scripts";
    if property && options.global {
        return Err(format!("Setting {key} does not apply to the global config file. Use composer global config {key} instead.").into());
    }
    let mut document = read(file)?;
    let mut path: Vec<_> = key.split('.').collect();
    if !property {
        path.insert(0, "config");
    }
    if options.unset {
        if remove(&mut document, &path) {
            if let Some(name) = policy_source
                && nested(&document, &format!("config.policy.{name}"))
                    .and_then(object)
                    .is_some_and(Map::is_empty)
            {
                remove(&mut document, &["config", "policy", name]);
            }
            write(file, document, options.global)?;
        }
    } else {
        let mut value = setting_value(key, values, options)?;
        if options.merge
            && let Some(current) = nested(&document, &path.join("."))
        {
            match (current, &mut value) {
                (Json::List(current), Json::List(new)) => {
                    let mut combined = current.clone();
                    combined.append(new);
                    *new = combined;
                }
                (Json::Object(current), Json::Object(new)) => {
                    for (key, value) in current {
                        new.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                }
                _ => {}
            }
        }
        set(&mut document, &path, value)?;
        write(file, document, options.global)?;
    }
    Ok(())
}

fn set(document: &mut Map, path: &[&str], value: Json) -> Result<()> {
    let (last, parents) = path.split_last().ok_or("empty config key")?;
    let mut target = document;
    for &part in parents {
        let entry = target
            .entry(part.into())
            .or_insert_with(|| Json::Object(Map::new()));
        if matches!(entry, Json::List(values) if values.is_empty()) {
            *entry = Json::Object(Map::new());
        }
        let Json::Object(map) = entry else {
            return Err(format!("cannot assign nested config key under {part}").into());
        };
        target = map;
    }
    target.insert((*last).into(), value);
    Ok(())
}

fn remove(document: &mut Map, path: &[&str]) -> bool {
    match path {
        [last] => document.shift_remove(*last).is_some(),
        [parent, remaining @ ..] => match document.get_mut(*parent) {
            Some(Json::Object(map)) => remove(map, remaining),
            _ => false,
        },
        [] => false,
    }
}

fn write(path: &Path, document: Map, private: bool) -> Result<()> {
    let parent = path.parent().ok_or("missing config directory")?;
    fs::create_dir_all(parent)?;
    let bytes = Json::Object(document).to_pretty_bytes()?;
    if private {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        builder.permissions(fs::Permissions::from_mode(0o600));
        let mut file = builder.tempfile_in(parent)?;
        file.write_all(&bytes)?;
        file.persist(path)?;
    } else {
        update::write_file(path, &bytes)?;
    }
    Ok(())
}

fn edit_repository(
    document: &mut Map,
    name: &str,
    values: &[String],
    options: &Options,
) -> Result<()> {
    let previous = document.get("repositories").unwrap_or(&Json::Null);
    let mut repositories: Vec<_> = match previous {
        Json::List(values) => values.clone(),
        _ => repository_map(previous)
            .into_iter()
            .map(|(name, value)| named_repository(&name, value))
            .collect(),
    };
    let matches =
        |entry: &Json| entry.get("name").and_then(text) == Some(name) || entry.get(name).is_some();
    repositories.retain(|entry| !matches(entry));
    if !options.unset {
        let value = match values {
            [kind, url] => Json::Object(Map::from([("type".into(), Json::Text(kind.clone())), ("url".into(), Json::Text(url.clone()))])),
            [value] if value == "0" || value.eq_ignore_ascii_case("false") => Json::Bool(false),
            [value] => serde_json::from_str(value)?,
            _ => return Err("You must pass the type and a url. Example: php composer.phar config repositories.foo vcs https://bar.com".into()),
        };
        let repository = named_repository(name, value);
        if options.append {
            repositories.push(repository);
        } else {
            repositories.insert(0, repository);
        }
    }
    document.insert("repositories".into(), Json::List(repositories));
    Ok(())
}

fn named_repository(name: &str, value: Json) -> Json {
    if let Json::Object(mut fields) = value {
        if !fields.contains_key("name") && name.parse::<usize>().is_err() {
            fields.shift_insert(0, "name".into(), Json::Text(name.into()));
        }
        Json::Object(fields)
    } else {
        Json::Object(Map::from([(name.into(), value)]))
    }
}

fn auth_value(kind: &str, values: &[String]) -> Result<Json> {
    match (kind, values) {
        ("http-basic", [user, password]) => Ok(Json::Object(Map::from([
            ("username".into(), Json::Text(user.clone())),
            ("password".into(), Json::Text(password.clone())),
        ]))),
        ("bitbucket-oauth", [key, secret]) => Ok(Json::Object(Map::from([
            ("consumer-key".into(), Json::Text(key.clone())),
            ("consumer-secret".into(), Json::Text(secret.clone())),
        ]))),
        ("gitlab-token" | "forgejo-token", [name, token]) => Ok(Json::Object(Map::from([
            ("username".into(), Json::Text(name.clone())),
            ("token".into(), Json::Text(token.clone())),
        ]))),
        ("github-oauth" | "gitlab-oauth" | "gitlab-token" | "bearer", [token]) => {
            Ok(Json::Text(token.clone()))
        }
        ("custom-headers", values)
            if !values.is_empty()
                && values.iter().all(|header| {
                    header.contains(": ") && !header.bytes().any(|byte| byte.is_ascii_control())
                }) =>
        {
            Ok(Json::List(values.iter().cloned().map(Json::Text).collect()))
        }
        _ => Err(format!("invalid arguments for {kind}").into()),
    }
}

fn setting_value(key: &str, values: &[String], options: &Options) -> Result<Json> {
    let string = values.first().ok_or("missing config value")?;
    let root = key.split('.').next().unwrap_or(key);
    let list = || Json::List(values.iter().cloned().map(Json::Text).collect());
    if root == "extra" && key != root {
        return if options.json {
            Ok(serde_json::from_str(string)?)
        } else {
            Ok(Json::Text(string.clone()))
        };
    }
    if root == "suggest" && key != root {
        return Ok(Json::Text(values.join(" ")));
    }
    if root == "scripts" && key != root && values.len() > 1 {
        return Ok(list());
    }
    if ARRAY_KEYS.contains(&key) || matches!(key, "license" | "keywords") {
        return if options.json {
            Ok(serde_json::from_str(string)?)
        } else {
            Ok(list())
        };
    }
    if values.len() != 1 {
        return Err(format!("{key} only expects a single value").into());
    }
    let boolean = || match string.as_str() {
        "true" | "1" => Ok(Json::Bool(true)),
        "false" | "0" => Ok(Json::Bool(false)),
        _ => Err(format!("{key} boolean value must be true or false").into()),
    };
    if let Some(platform) = key.strip_prefix("platform.") {
        if !super::lockfile::is_platform(platform) {
            return Err(format!("invalid platform package name: {platform}").into());
        }
        return Ok(if string == "false" {
            Json::Bool(false)
        } else {
            Json::Text(string.clone())
        });
    }
    if key.starts_with("allow-plugins.") || key == "allow-plugins" || key == "prefer-stable" {
        return boolean();
    }
    match key {
        "process-timeout" | "cache-ttl" | "cache-files-ttl" => {
            return Ok(Json::Integer(string.parse::<f64>()? as i64));
        }
        "platform-check" if string != "php-only" => return boolean(),
        "discard-changes" if string != "stash" => return boolean(),
        "bump-after-update" if !matches!(string.as_str(), "dev" | "no-dev") => return boolean(),
        "store-auths" | "use-parent-dir" if string != "prompt" => return boolean(),
        "autoloader-suffix" | "cafile" | "capath" if string == "null" => return Ok(Json::Null),
        _ if root == "preferred-install" => {
            if !matches!(string.as_str(), "auto" | "source" | "dist") {
                return Err("preferred-install must be auto, source or dist".into());
            }
            return Ok(Json::Text(string.clone()));
        }
        "bin-compat" if !matches!(string.as_str(), "auto" | "full" | "proxy" | "symlink") => {
            return Err("bin-compat must be auto, full or proxy".into());
        }
        "cache-files-maxsize" => {
            clear_cache::archive_budget(&json!({"config": {key: string}}))?;
        }
        _ => {}
    }
    if matches!(DEFAULT_CONFIG.get(key), Some(Json::Bool(_)))
        && !matches!(key, "bump-after-update" | "policy" | "discard-changes")
    {
        return boolean();
    }
    if key == "policy"
        || key.ends_with(".block")
        || key.starts_with("audit.block-")
        || key == "audit.ignore-unreachable"
    {
        return boolean();
    }
    if PROPERTIES.contains(&key)
        || DEFAULT_CONFIG.contains_key(key)
        || matches!(root, "audit" | "policy" | "scripts")
    {
        return Ok(Json::Text(string.clone()));
    }
    Err(format!("Setting {key} does not exist or is not supported by this command").into())
}
