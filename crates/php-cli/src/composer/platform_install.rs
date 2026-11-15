use std::collections::{BTreeMap, HashMap};

use php_engine::builtins::{
    constants::PHP_VERSION,
    errfuncs::{EXTENSIONS, extension_version},
};
use regex::Regex;
use serde_json::{Map, Value};

use super::{Result, constraint::Constraint, install::Package, lockfile::is_platform, version};

#[derive(Default)]
pub(super) struct Filter {
    pub(super) all: bool,
    ignored: Vec<Regex>,
    upper_only: Vec<Regex>,
}

impl Filter {
    pub(super) fn add(&mut self, name: &str) -> Result<()> {
        let (pattern, group) = if let Some(name) = name.strip_suffix('+') {
            (name, &mut self.upper_only)
        } else {
            (name, &mut self.ignored)
        };
        group.push(Regex::new(&format!(
            "(?i)^{}$",
            regex::escape(pattern).replace(r"\*", ".*")
        ))?);
        Ok(())
    }

    pub(super) fn ignores(&self, name: &str) -> bool {
        self.all || self.ignored.iter().any(|pattern| pattern.is_match(name))
    }
}

pub(super) struct Platform {
    actual: BTreeMap<String, String>,
    effective: BTreeMap<String, Option<String>>,
    providers: HashMap<String, Vec<Constraint>>,
}

pub(super) fn actual_versions() -> BTreeMap<String, String> {
    let mut actual: BTreeMap<String, String> = BTreeMap::from([
        ("php".into(), PHP_VERSION.into()),
        ("php-ipv6".into(), PHP_VERSION.into()),
        ("composer".into(), "2.11.2".into()),
        ("composer-plugin-api".into(), "2.11.0".into()),
        ("composer-runtime-api".into(), "2.2.2".into()),
    ]);
    if cfg!(target_pointer_width = "64") {
        actual.insert("php-64bit".into(), PHP_VERSION.into());
    }
    for extension in EXTENSIONS {
        let extension = extension.to_ascii_lowercase();
        if let Some(version) = extension_version(extension.as_bytes()) {
            actual.insert(
                format!("ext-{}", extension.replace(' ', "-")),
                version.into(),
            );
        }
    }
    actual
}

impl Platform {
    pub(super) fn load(manifest: &Value, lock: &Value, packages: &[Package]) -> Self {
        Self::with_providers(
            manifest,
            lock,
            packages
                .iter()
                .map(|package| (&package.metadata, package.version.as_str())),
        )
    }

    pub(super) fn for_locked<'a>(
        manifest: &'a Value,
        lock: &Value,
        packages: impl Iterator<Item = &'a Value>,
    ) -> Self {
        Self::with_providers(
            manifest,
            lock,
            packages
                .filter_map(|package| Some((package.as_object()?, package["version"].as_str()?))),
        )
    }

    fn with_providers<'a>(
        manifest: &'a Value,
        lock: &Value,
        packages: impl Iterator<Item = (&'a Map<String, Value>, &'a str)>,
    ) -> Self {
        let actual = actual_versions();
        let mut effective: BTreeMap<_, _> = actual
            .iter()
            .map(|(name, version)| (name.clone(), Some(version.clone())))
            .collect();
        if let Some(overrides) = lock["platform-overrides"].as_object() {
            if let Some(php) = overrides.get("php").and_then(Value::as_str) {
                for (name, version) in &mut effective {
                    if name.starts_with("php-") {
                        *version = Some(php.into());
                    }
                }
            }
            for (name, value) in overrides {
                if value.is_string() || value == &Value::Bool(false) {
                    effective.insert(name.to_ascii_lowercase(), value.as_str().map(str::to_owned));
                }
            }
        }
        let mut providers: HashMap<_, Vec<_>> = HashMap::new();
        for (metadata, pretty) in packages.chain([(
            manifest.as_object().expect("validated manifest"),
            manifest["version"].as_str().unwrap_or("1.0.0"),
        )]) {
            for field in ["provide", "replace"] {
                if let Some(links) = metadata.get(field).and_then(Value::as_object) {
                    for (name, link) in links {
                        let Some(link) = link.as_str() else {
                            continue;
                        };
                        if is_platform(name) {
                            let candidate = if link == "self.version" {
                                version::normalize(pretty).map(Constraint::exact)
                            } else {
                                Constraint::parse(link)
                            };
                            if let Some(candidate) = candidate {
                                providers
                                    .entry(name.to_ascii_lowercase())
                                    .or_default()
                                    .push(candidate);
                            }
                        }
                    }
                }
            }
        }
        Self {
            actual,
            effective,
            providers,
        }
    }

    pub(super) fn effective_version(&self, name: &str) -> Option<&str> {
        self.effective
            .get(name)
            .and_then(|version| version.as_deref())
    }

    pub(super) fn matches_version(&self, name: &str, constraint: &Constraint) -> bool {
        self.effective
            .get(name)
            .and_then(|version| version.as_deref())
            .and_then(version::normalize)
            .is_some_and(|version| constraint.intersects(&Constraint::exact(version)))
    }

    pub(super) fn failure(&self, name: &str, text: &str, filter: &Filter) -> Option<String> {
        if filter.ignores(name) || !is_platform(name) {
            return None;
        }
        // Library packages depend on the runtime's linked library versions.
        // Until these are enumerated, validate explicit lock overrides only.
        if name.starts_with("lib-") && !self.effective.contains_key(name) {
            return None;
        }
        let required = Constraint::parse(text)?;
        let compatible = |candidate: &Constraint| {
            if filter
                .upper_only
                .iter()
                .any(|pattern| pattern.is_match(name))
            {
                required.intersects_ignoring_upper(candidate)
            } else {
                required.intersects(candidate)
            }
        };
        if self
            .providers
            .get(name)
            .is_some_and(|providers| providers.iter().any(compatible))
        {
            return None;
        }
        let Some(effective) = self.effective.get(name) else {
            return Some(match name.strip_prefix("ext-") {
                Some(extension) => format!(
                    "it is missing from your system. Install or enable PHP's {extension} extension."
                ),
                None => format!("the {name} package is missing from your system."),
            });
        };
        let Some(pretty) = effective else {
            return Some(format!(
                "the {name} package is disabled by your platform config. Enable it again with \"composer config platform.{name} --unset\"."
            ));
        };
        if compatible(&Constraint::exact(version::normalize(pretty)?)) {
            return None;
        }
        let detail = match self.actual.get(name) {
            Some(actual) if actual != pretty => {
                format!("{pretty}; overridden via config.platform, actual: {actual}")
            }
            _ => pretty.clone(),
        };
        Some(if name.starts_with("ext-") {
            format!("it has the wrong version installed ({detail}).")
        } else if name.starts_with("composer") {
            format!("found {name}[{pretty}] but it does not match the constraint.")
        } else {
            format!("your {name} version ({detail}) does not satisfy that requirement.")
        })
    }
}

pub(super) fn validate(
    manifest: &Value,
    lock: &Value,
    packages: &[Package],
    dev: bool,
    filter: &Filter,
) -> bool {
    if filter.all {
        return true;
    }
    let platform = Platform::load(manifest, lock, packages);
    let empty = Map::new();
    let mut root_requirements = BTreeMap::new();
    let mut locked_requirements = BTreeMap::new();
    for (live, locked) in [("require", "platform"), ("require-dev", "platform-dev")]
        .into_iter()
        .take(if dev { 2 } else { 1 })
    {
        root_requirements.extend(manifest[live].as_object().unwrap_or(&empty).iter());
        locked_requirements.extend(lock[locked].as_object().unwrap_or(&empty).iter());
    }
    locked_requirements.extend(root_requirements);
    let mut failures = Vec::new();
    for (name, requirement) in locked_requirements {
        let Some(requirement) = requirement.as_str() else {
            continue;
        };
        if let Some(failure) = platform.failure(&name.to_ascii_lowercase(), requirement, filter) {
            let subject = if name.starts_with("ext-") {
                "PHP extension "
            } else {
                ""
            };
            let conjunction = if failure.starts_with("found ") {
                ", "
            } else {
                " but "
            };
            failures.push((
                None,
                format!("Root composer.json requires {subject}{name} {requirement}{conjunction}{failure}"),
            ));
        }
    }
    for package in packages {
        if let Some(links) = package.metadata.get("require").and_then(Value::as_object) {
            for (name, requirement) in links {
                let Some(requirement) = requirement.as_str() else {
                    continue;
                };
                if let Some(failure) =
                    platform.failure(&name.to_ascii_lowercase(), requirement, filter)
                {
                    failures.push((
                        Some(package),
                        format!(
                            "{} {} requires {name} {requirement} -> {failure}",
                            package.name, package.version
                        ),
                    ));
                }
            }
        }
    }
    if failures.is_empty() {
        return true;
    }
    eprintln!(
        "Your lock file does not contain a compatible set of packages. Please run composer update."
    );
    for (index, (package, message)) in failures.into_iter().enumerate() {
        eprintln!("\n  Problem {}", index + 1);
        if let Some(package) = package {
            eprintln!(
                "    - {} is locked to version {} and an update of this package was not requested.",
                package.name, package.version
            );
        }
        eprintln!("    - {message}");
    }
    false
}
