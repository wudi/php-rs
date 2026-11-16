use std::env;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use php_engine::builtins::datetime::parse_and_format_utc;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use super::{
    Result,
    advisory::{env_flag, ignores_package},
    constraint::Constraint,
    lockfile, version,
};

#[derive(Default)]
pub(super) struct Audit<'a> {
    entries: IndexMap<&'a str, Finding<'a>>,
    failing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Finding<'a> {
    pretty_version: &'a str,
    release_date: String,
    available_in: String,
    source: &'static str,
}

impl Audit<'_> {
    pub(super) fn fails(&self) -> bool {
        self.failing && !self.entries.is_empty()
    }

    pub(super) fn json(&self) -> Value {
        if self.entries.is_empty() {
            return Value::Array(Vec::new());
        }
        Value::Object(
            self.entries
                .iter()
                .map(|(&name, entry)| (name.to_owned(), serde_json::json!(entry)))
                .collect(),
        )
    }

    pub(super) fn print(&self, summary: bool) {
        if self.entries.is_empty() {
            return;
        }
        let count = self.entries.len();
        let noun = if count == 1 { "package" } else { "packages" };
        let punctuation = if summary { "." } else { ":" };
        println!(
            "Found {count} {noun} still in the cooldown period configured in \"policy.cooldown\"{punctuation}"
        );
        if !summary {
            for (name, finding) in &self.entries {
                println!(
                    "  - {name} ({}) published {}, available in {}",
                    finding.pretty_version, finding.release_date, finding.available_in
                );
                if finding.source == "time" {
                    println!(
                        "    The cooldown policy relied on the package-supplied time field because the repository provides no published-time."
                    );
                }
            }
        }
    }
}

pub(super) fn audit<'a>(policy: &Value, packages: &[&'a Value]) -> Result<Audit<'a>> {
    let mut audit = Audit::default();
    if policy == false {
        return Ok(audit);
    }
    let config = &policy["cooldown"];
    let period = period(config)?;
    let mode = config["audit"].as_str().unwrap_or("ignore");
    if period == 0 || !matches!(mode, "fail" | "report") {
        return Ok(audit);
    }
    audit.failing = mode == "fail";
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let now = i64::try_from(elapsed.as_secs())?;
    for &package in packages {
        let (Some(name), Some(pretty_version)) =
            (package["name"].as_str(), package["version"].as_str())
        else {
            continue;
        };
        let Some(normalized) = version::normalize(pretty_version) else {
            continue;
        };
        if name == "__root__" || lockfile::is_platform(name) || version::is_dev(&normalized) {
            continue;
        }
        let version = Constraint::exact(normalized);
        if ignores_package(&config["ignore"], name, &version, "on-audit") {
            continue;
        }
        let Some((source, (released, microseconds, date))) =
            ["published-time", "time"].into_iter().find_map(|source| {
                package_date(&package[source], b"c", now).map(|date| (source, date))
            })
        else {
            continue;
        };
        let remaining = released.saturating_add(period).saturating_sub(now);
        if remaining < 0 || (remaining == 0 && microseconds == 0) {
            continue;
        }
        // The cutoff uses whole seconds. The display interval uses the
        // fractional wall clock, so its final partial second is discarded.
        let display_seconds = remaining - i64::from(elapsed.subsec_nanos() != 0);
        audit.entries.insert(
            name,
            Finding {
                pretty_version,
                release_date: String::from_utf8(date)?,
                available_in: available_in(display_seconds),
                source,
            },
        );
    }
    Ok(audit)
}

pub(super) struct Blocking<'a> {
    config: &'a Value,
    period: i64,
    now: i64,
}

impl<'a> Blocking<'a> {
    pub(super) fn new(manifest: &'a Value, disabled: bool) -> Result<Option<Self>> {
        let policy = &manifest["config"]["policy"];
        if policy == false {
            return Ok(None);
        }
        let config = &policy["cooldown"];
        let period = period(config)?;
        let enabled =
            env_flag("COMPOSER_POLICY_COOLDOWN_BLOCK").unwrap_or(config["block"] != false);
        if disabled || !enabled || period == 0 {
            return Ok(None);
        }
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        Ok(Some(Self {
            config,
            period,
            now,
        }))
    }

    pub(super) fn blocks(
        &self,
        name: &str,
        normalized: &str,
        exact: &Constraint,
        package: &Value,
        required_source: Option<&str>,
    ) -> Result<bool> {
        Ok(self
            .remaining(name, normalized, exact, package, required_source)?
            .is_some())
    }

    pub(super) fn for_lookup(
        manifest: &'a Value,
        override_period: Option<&str>,
    ) -> Result<Option<Self>> {
        let Some(period) = override_period else {
            return Self::new(manifest, false);
        };
        let period = parse_duration(period).map_err(|_| format!("Invalid --cooldown-period value \"{period}\", use an integer number of seconds or a duration like \"7 days\"."))?;
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        Ok((period > 0).then_some(Self {
            config: &manifest["config"]["policy"]["cooldown"],
            period,
            now,
        }))
    }

    pub(super) fn remaining(
        &self,
        name: &str,
        normalized: &str,
        exact: &Constraint,
        package: &Value,
        required_source: Option<&str>,
    ) -> Result<Option<i64>> {
        if version::is_dev(normalized)
            || ignores_package(&self.config["ignore"], name, exact, "on-block")
        {
            return Ok(None);
        }
        let published = package_date(&package["published-time"], b"", self.now);
        if published.is_none()
            && let Some(source) = required_source
        {
            let pretty = package["version"].as_str().unwrap_or(normalized);
            return Err(format!(
                "{name} {pretty} from composer repo ({source}) has no published-time, so the cooldown policy configured in \"policy.cooldown\" cannot tell whether it is new or old. Make sure the repository provides publication times (run \"composer clear-cache\" if it only recently started to), or set \"require-published-time\": false on that repository to fall back to the package-supplied \"time\" field, which offers weaker protection."
            ).into());
        }
        let date = published.or_else(|| package_date(&package["time"], b"", self.now));
        Ok(date.and_then(|(released, micros, _)| {
            let cutoff = self.now.saturating_sub(self.period);
            (released > cutoff || (released == cutoff && micros > 0)).then(|| {
                released
                    .saturating_add(self.period)
                    .saturating_sub(self.now)
            })
        }))
    }
}

fn period(config: &Value) -> Result<i64> {
    let configured = &config["period"];
    let period = match configured {
        Value::Null => 0,
        Value::String(text) => parse_duration(text)?,
        value => parse_duration(&value.to_string())?,
    };
    match env::var("COMPOSER_POLICY_COOLDOWN_PERIOD") {
        Ok(text) if !text.is_empty() => parse_duration(&text).map_err(|_| {
            format!(
                "Invalid value for COMPOSER_POLICY_COOLDOWN_PERIOD: {text}. Use formats like '7 days', '24 hours', or an integer number of seconds."
            ).into()
        }),
        _ => Ok(period),
    }
}

fn package_date(value: &Value, format: &[u8], now: i64) -> Option<(i64, i64, Vec<u8>)> {
    let numeric;
    let mut text = match value {
        Value::String(text) if !text.is_empty() => text.as_str(),
        value if value.is_i64() => {
            numeric = value.to_string();
            &numeric
        }
        _ => return None,
    };
    let epoch;
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        epoch = format!("@{text}");
        text = &epoch;
    }
    parse_and_format_utc(text.as_bytes(), format, now)
}

fn parse_duration(text: &str) -> Result<i64> {
    static DURATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([0-9]+)(?:\s*(second|minute|hour|day|week)s?)?$").unwrap());
    if text.is_empty() {
        return Ok(0);
    }
    if text.trim().parse::<f64>().is_ok_and(|value| value < 0.0) {
        return Err(format!(
            "Invalid policy.cooldown.period: duration cannot be negative ({text})."
        )
        .into());
    }
    if let Some(parts) = DURATION.captures(text) {
        let seconds = match parts.get(2).map(|unit| unit.as_str()) {
            Some("week") => 604_800,
            Some("day") => 86_400,
            Some("hour") => 3_600,
            Some("minute") => 60,
            _ => 1,
        };
        if let Ok(amount) = parts[1].parse::<i64>()
            && let Some(period) = amount.checked_mul(seconds)
        {
            return Ok(period);
        }
    }
    Err(format!(
        "Invalid policy.cooldown.period format: {text}. Use an integer number of seconds or a duration like '7 days', '24 hours', '30 minutes' or '1 week'."
    ).into())
}

pub(super) fn available_in(seconds: i64) -> String {
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    let unit = |count, label| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {label}{plural}")
    };
    match (days, hours, minutes) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, _) => unit(minutes, "minute"),
        (0, _, _) => unit(hours, "hour"),
        (_, 0, _) => unit(days, "day"),
        _ => format!("{} {}", unit(days, "day"), unit(hours, "hour")),
    }
}
