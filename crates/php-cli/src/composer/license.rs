use std::cell::LazyCell;
use std::collections::{BTreeMap, HashMap};
use std::ptr::{self, NonNull};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use pcre2_sys::*;
use php_engine::builtins::datetime::parse_and_format_utc;
use regex::Regex;
use serde_json::Value;

use super::Result;

pub(super) struct License {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) osi_approved: bool,
    deprecated: bool,
}

pub(super) fn lookup(identifier: &str) -> Option<&'static License> {
    LICENSES.get(&identifier.to_ascii_lowercase())
}

static LICENSES: LazyLock<HashMap<String, License>> = LazyLock::new(|| {
    let entries: BTreeMap<String, (String, bool, bool)> =
        serde_json::from_str(include_str!("runtime/spdx/spdx-licenses.json"))
            .expect("bundled SPDX licenses");
    entries
        .into_iter()
        .map(|(id, (name, osi_approved, deprecated))| {
            (
                id.to_ascii_lowercase(),
                License {
                    id,
                    name,
                    osi_approved,
                    deprecated,
                },
            )
        })
        .collect()
});

thread_local! {
    static EXPRESSION: LazyCell<LicenseExpression> = LazyCell::new(LicenseExpression::compile);
}

pub(super) fn deprecation_warnings(licenses: &Value, warnings: &mut Vec<String>) -> Result<()> {
    static GPL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[AL]?GPL-[123](\.[01])?\+?$").unwrap());
    for license in license_entries(licenses) {
        let license = license
            .as_str()
            .ok_or("License identifier must be a string")?;
        if !lookup(license).is_some_and(|license| license.deprecated) {
            continue;
        }
        let replacement = if !GPL.is_match(license) {
            "see https://spdx.org/licenses/".into()
        } else if let Some(base) = license.strip_suffix('+') {
            format!("use \"{base}-or-later\" instead")
        } else {
            format!("use \"{license}-only\" or \"{license}-or-later\" instead")
        };
        warnings.push(format!(
            "License \"{license}\" is a deprecated SPDX license identifier, {replacement}"
        ));
    }
    Ok(())
}

pub(super) fn validation_warnings(manifest: &Value, warnings: &mut Vec<String>) -> Result<()> {
    let licenses = &manifest["license"];
    if licenses.is_null() {
        return Ok(());
    }
    if let Some(time) = manifest["time"].as_str()
        && let Ok(clock) = SystemTime::now().duration_since(UNIX_EPOCH)
        && let Ok(now) = i64::try_from(clock.as_secs())
        && let Some((published, _, _)) = parse_and_format_utc(time.as_bytes(), b"", now)
        && published < now - 8 * 86_400
    {
        return Ok(());
    }
    for license in license_entries(licenses) {
        let license = license
            .as_str()
            .ok_or("License identifier must be a string")?;
        if license == "proprietary" {
            continue;
        }
        let normalized = license.replace("proprietary", "MIT");
        if valid_expression(&normalized)? {
            continue;
        }
        let trimmed = normalized.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{000b}']);
        let quoted = quote_json(license);
        if trimmed != normalized && valid_expression(trimmed)? {
            warnings.push(format!(
                "License {quoted} must not contain extra spaces, make sure to trim it."
            ));
        } else {
            warnings.push(format!(
                "License {quoted} is not a valid SPDX license identifier, see https://spdx.org/licenses/ if you use an open license.\nIf the software is closed-source, you may use \"proprietary\" as license."
            ));
        }
    }
    Ok(())
}

fn license_entries(licenses: &Value) -> &[Value] {
    match licenses {
        Value::Null => &[],
        Value::Array(entries) => entries,
        other => std::slice::from_ref(other),
    }
}

fn quote_json(text: &str) -> String {
    use std::fmt::Write;
    let json = serde_json::to_string(text).expect("serializable license string");
    let mut result = String::with_capacity(json.len());
    for ch in json.chars() {
        if ch == '/' {
            result.push_str("\\/");
        } else if ch.is_ascii() {
            result.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(result, "\\u{unit:04x}").expect("formatting into String");
            }
        }
    }
    result
}

pub(super) fn valid_expression(text: &str) -> Result<bool> {
    if LICENSES.contains_key(&text.to_ascii_lowercase()) {
        return Ok(true);
    }
    EXPRESSION.with(|expression| expression.matches(text))
}

struct LicenseExpression(NonNull<pcre2_code_8>);

impl LicenseExpression {
    fn compile() -> Self {
        let licenses = alternation(LICENSES.keys().map(String::as_str));
        let exceptions: BTreeMap<String, Value> =
            serde_json::from_str(include_str!("runtime/spdx/spdx-exceptions.json"))
                .expect("bundled SPDX exceptions");
        let exceptions = alternation(exceptions.keys().map(String::as_str));
        // Grammar from composer/spdx-licenses, distributed under runtime/spdx/LICENSE.
        let pattern = format!(
            r"
            (?(DEFINE)
                (?<idstring>[\pL\pN.-]+)
                (?<licenseid>{licenses})
                (?<licenseexceptionid>{exceptions})
                (?<licenseref>(?:DocumentRef-(?&idstring):)?LicenseRef-(?&idstring))
                (?<simple_expression>(?&licenseid)\+? | (?&licenseid) | (?&licenseref))
                (?<compound_head>
                    (?&simple_expression) (\s+ WITH \s+ (?&licenseexceptionid))?
                    | \( \s* (?&compound_expression) \s* \)
                )
                (?<compound_expression>
                    (?&compound_head) (?: \s+ (?:AND|OR) \s+ (?&compound_expression))?
                )
                (?<license_expression>(?&compound_expression) | (?&simple_expression))
            )
            ^(NONE | NOASSERTION | (?&license_expression))$
        "
        );
        let mut error = 0;
        let mut offset = 0;
        // PCRE2 copies the pattern into the returned compiled expression.
        let compiled = unsafe {
            pcre2_compile_8(
                pattern.as_ptr(),
                pattern.len(),
                PCRE2_EXTENDED | PCRE2_CASELESS,
                &mut error,
                &mut offset,
                ptr::null_mut(),
            )
        };
        Self(NonNull::new(compiled).expect("valid bundled SPDX license grammar"))
    }

    fn matches(&self, text: &str) -> Result<bool> {
        // The match data is owned by this invocation and the compiled pattern
        // is kept alive by the thread-local expression until matching finishes.
        unsafe {
            let data = pcre2_match_data_create_from_pattern_8(self.0.as_ptr(), ptr::null_mut());
            if data.is_null() {
                return Err("could not allocate SPDX match data".into());
            }
            let matched = pcre2_match_8(
                self.0.as_ptr(),
                text.as_ptr(),
                text.len(),
                0,
                0,
                data,
                ptr::null_mut(),
            );
            pcre2_match_data_free_8(data);
            match matched {
                PCRE2_ERROR_NOMATCH => Ok(false),
                code if code >= 0 => Ok(true),
                _ => Err("could not evaluate SPDX license expression".into()),
            }
        }
    }
}

impl Drop for LicenseExpression {
    fn drop(&mut self) {
        unsafe { pcre2_code_free_8(self.0.as_ptr()) }
    }
}

fn alternation<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut names: Vec<_> = names
        .map(|name| regex::escape(&name.to_ascii_lowercase()))
        .collect();
    names.sort_unstable_by(|left, right| right.cmp(left));
    names.join("|")
}
