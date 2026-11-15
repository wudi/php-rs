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
        match value {
            "dist" => Ok(Self::Dist),
            "source" => Ok(Self::Source),
            "auto" => Ok(Self::Auto),
            _ => Err(format!(
                "--prefer-install accepts one of \"dist\", \"source\" or \"auto\", got {value}"
            )
            .into()),
        }
    }
}

pub(super) struct Preferences {
    mode: Mode,
    patterns: Vec<(Regex, Mode)>,
}

impl Preferences {
    pub(super) fn new(source: &[u8], manifest: &Value, cli: Option<Mode>) -> Result<Self> {
        let configured = &manifest["config"]["preferred-install"];
        let mode = cli.unwrap_or_else(|| match configured.as_str() {
            Some("source") => Mode::Source,
            Some("auto") => Mode::Auto,
            _ if configured.is_object() => Mode::Auto,
            _ => Mode::Dist,
        });
        let mut patterns = Vec::new();
        if matches!(mode, Mode::Auto) && configured.is_object() {
            // The first matching rule wins. Value stores maps in sorted key order,
            // so read rules through the ordered manifest parser used for lock hashes.
            let ordered: Json = serde_json::from_slice(source)?;
            if let Some(Json::Object(rules)) = ordered
                .get("config")
                .and_then(|c| c.get("preferred-install"))
            {
                let catch_all = rules.get("*");
                for (pattern, value) in rules
                    .iter()
                    .filter(|(pattern, _)| pattern.as_str() != "*")
                    .map(|(pattern, value)| (pattern.as_str(), value))
                    .chain(catch_all.map(|value| ("*", value)))
                {
                    let mode = match value {
                        Json::Text(value) if value == "dist" => Mode::Dist,
                        Json::Text(value) if value == "auto" => Mode::Auto,
                        _ => Mode::Source,
                    };
                    let pattern = regex::escape(pattern).replace(r"\*", ".*");
                    patterns.push((Regex::new(&format!("(?i)^{pattern}$"))?, mode));
                }
                if catch_all.is_none() {
                    patterns.push((Regex::new(".*")?, Mode::Dist));
                }
            }
        }
        Ok(Self { mode, patterns })
    }

    pub(super) fn prefers_source(&self, name: &str, dev: bool) -> bool {
        let mode = match self.mode {
            Mode::Auto => self
                .patterns
                .iter()
                .find(|(pattern, _)| pattern.is_match(name))
                .map_or(Mode::Auto, |(_, mode)| *mode),
            mode => mode,
        };
        match mode {
            Mode::Dist => false,
            Mode::Source => true,
            Mode::Auto => dev,
        }
    }
}
