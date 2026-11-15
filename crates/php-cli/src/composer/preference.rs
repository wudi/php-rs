use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;

use super::{Result, lockfile::Json};

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Dist,
    Source,
    Auto,
}

impl Mode {
    pub(super) fn parse(value: &str) -> Result<Self> {
        Self::from_str(value).ok_or_else(|| {
            format!("--prefer-install accepts one of \"dist\", \"source\" or \"auto\", got {value}")
                .into()
        })
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "dist" => Some(Self::Dist),
            "source" => Some(Self::Source),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

enum Configured {
    Scalar(Mode),
    Rules(IndexMap<String, Mode>),
}

impl Configured {
    fn from_json(value: &Json) -> Option<Self> {
        match value {
            Json::Text(value) => Some(Self::Scalar(Mode::from_str(value).unwrap_or(Mode::Auto))),
            Json::Object(rules) => Some(Self::Rules(
                rules
                    .iter()
                    .map(|(pattern, value)| {
                        let mode = match value {
                            Json::Text(value) => Mode::from_str(value).unwrap_or(Mode::Source),
                            _ => Mode::Source,
                        };
                        (pattern.clone(), mode)
                    })
                    .collect(),
            )),
            _ => None,
        }
    }

    fn merge(self, next: Self) -> Self {
        fn rules(config: Configured) -> IndexMap<String, Mode> {
            match config {
                Configured::Scalar(mode) => IndexMap::from([("*".to_owned(), mode)]),
                Configured::Rules(rules) => rules,
            }
        }
        match (self, next) {
            (Self::Scalar(_), next @ Self::Scalar(_)) => next,
            (previous, next) => {
                let mut merged = rules(previous);
                merged.extend(rules(next));
                Self::Rules(merged)
            }
        }
    }
}

pub(super) struct Preferences {
    patterns: Vec<(Regex, Mode)>,
    fallback: Mode,
}

impl Preferences {
    pub(super) fn new(
        root: &Path,
        source: &[u8],
        manifest: &Value,
        cli: Option<Mode>,
    ) -> Result<Self> {
        let mut configured = Configured::Scalar(Mode::Dist);
        if let Some(path) = composer_home().map(|home| root.join(home).join("config.json")) {
            match fs::read(&path) {
                Ok(bytes) => {
                    let global = read_configured(&bytes)
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    if let Some(global) = global {
                        configured = configured.merge(global);
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(format!("{}: {error}", path.display()).into()),
            }
        }

        let project = &manifest["config"]["preferred-install"];
        let project = if project.is_object() {
            // The first matching rule wins. Use the lock hash parser to preserve
            // key order in the manifest even though Value sorts map keys.
            read_configured(source)?
        } else {
            project
                .as_str()
                .map(|value| Configured::Scalar(Mode::from_str(value).unwrap_or(Mode::Auto)))
        };
        if let Some(project) = project {
            configured = configured.merge(project);
        }

        let (rules, fallback) = match (configured, cli) {
            (_, Some(mode @ (Mode::Dist | Mode::Source))) => (IndexMap::new(), mode),
            (Configured::Scalar(mode), cli) => (IndexMap::new(), cli.unwrap_or(mode)),
            (Configured::Rules(mut rules), _) => {
                let fallback = rules.shift_remove("*").unwrap_or(Mode::Auto);
                (rules, fallback)
            }
        };
        let patterns = rules
            .into_iter()
            .map(|(pattern, mode)| {
                let pattern = regex::escape(&pattern).replace(r"\*", ".*");
                Ok((Regex::new(&format!("(?i)^{pattern}$"))?, mode))
            })
            .collect::<Result<_>>()?;
        Ok(Self { patterns, fallback })
    }

    pub(super) fn prefers_source(&self, name: &str, dev: bool) -> bool {
        match self
            .patterns
            .iter()
            .find(|(pattern, _)| pattern.is_match(name))
            .map_or(self.fallback, |(_, mode)| *mode)
        {
            Mode::Dist => false,
            Mode::Source => true,
            Mode::Auto => dev,
        }
    }
}

fn read_configured(source: &[u8]) -> Result<Option<Configured>> {
    let ordered: Json = serde_json::from_slice(source)?;
    Ok(ordered
        .get("config")
        .and_then(|config| config.get("preferred-install"))
        .and_then(Configured::from_json))
}

fn composer_home() -> Option<PathBuf> {
    let env_path = |name| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(home) = env_path("COMPOSER_HOME") {
        return Some(home);
    }
    if cfg!(windows) {
        return env_path("APPDATA").map(|dir| dir.join("Composer"));
    }

    let home = env_path("HOME")?;
    let legacy = home.join(".composer");
    if Path::new("/etc/xdg").is_dir()
        || env::vars_os().any(|(key, _)| key.as_encoded_bytes().starts_with(b"XDG_"))
    {
        let xdg = env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("composer");
        if xdg.is_dir() || !legacy.is_dir() {
            return Some(xdg);
        }
    }
    Some(legacy)
}
