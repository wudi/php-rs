use std::collections::{BTreeMap, HashMap};

use php_engine::builtins::{
    constants::PHP_VERSION,
    errfuncs::{EXTENSIONS, extension_version},
};
use regex::Regex;
use serde_json::{Map, Value, json};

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

pub(super) fn actual_platform(libraries: bool) -> BTreeMap<String, String> {
    let mut platform = actual_versions();
    platform.remove("ext-core");
    platform.remove("ext-standard");
    if libraries {
        platform.extend(
            php_engine::builtins::phpinfo::platform_library_versions()
                .into_iter()
                .filter(|(_, version)| !version.is_empty())
                .map(|(name, version)| {
                    let name = match name {
                        "lib-pdo-pgsql-libpq" => "lib-pdo_pgsql-libpq",
                        "lib-pdo-sqlite-sqlite" => "lib-pdo_sqlite-sqlite",
                        name => name,
                    };
                    (name.into(), version)
                }),
        );
        platform.insert("lib-curl".into(), curl::Version::get().version().into());
    }
    platform
}

pub(super) fn show_packages(overrides: &Value) -> Result<Vec<Value>> {
    let actual = actual_platform(true);
    let mut configured = BTreeMap::new();
    for (name, value) in overrides.as_object().into_iter().flatten() {
        if !is_platform(name) {
            return Err(format!("Invalid platform package name in config.platform: {name}").into());
        }
        if !value.is_string() && value != false {
            return Err(format!("config.platform.{name} should be a string or false").into());
        }
        if name == "php" && value == false {
            return Err(
                "config.platform.php cannot be set to false as you cannot disable php entirely."
                    .into(),
            );
        }
        if let Some(version) = value.as_str()
            && version::normalize(version).is_none()
        {
            return Err(format!("Invalid version string \"{version}\"").into());
        }
        configured.insert(name.to_ascii_lowercase(), (name.as_str(), value));
    }

    let extensions: HashMap<_, _> = EXTENSIONS
        .iter()
        .map(|name| {
            (
                format!("ext-{}", name.to_ascii_lowercase().replace(' ', "-")),
                *name,
            )
        })
        .collect();
    let mut packages = BTreeMap::new();
    for (name, pretty) in actual {
        let extension = extensions.get(&name);
        let description = extension.map_or_else(
            || platform_description(&name),
            |name| format!("The {name} PHP extension"),
        );
        let (version, description) = if version::normalize(&pretty).is_none() && extension.is_some()
        {
            let fallback =
                Regex::new(r"^\d+\.\d+\.\d+(?:\.\d+)?").expect("platform version pattern");
            let version = fallback
                .find(&pretty)
                .map_or("0", |found| found.as_str())
                .to_owned();
            (version, format!("{description} (actual version: {pretty})"))
        } else {
            (pretty, description)
        };
        let override_value = configured.get(&name).copied().or_else(|| {
            name.starts_with("php-")
                .then(|| configured.get("php"))
                .flatten()
                .map(|(_, value)| (name.as_str(), *value))
        });
        let mut package = if let Some((override_name, value)) = override_value
            && let Some(override_version) = value.as_str()
        {
            let actual_text =
                if version::normalize(override_version) == version::normalize(&version) {
                    "same as actual".to_owned()
                } else {
                    format!("actual: {version}")
                };
            platform_package(
                override_name,
                override_version,
                format!("Package overridden via config.platform, {actual_text}"),
                "library",
            )
        } else {
            let kind = if extension.is_some() {
                "php-ext"
            } else {
                "library"
            };
            let mut package = platform_package(&name, &version, description, kind);
            if name == "lib-zip-libzip" {
                package["replace"] = json!({"lib-zip": version});
            }
            if override_value.is_some_and(|(_, value)| value == false) {
                package["_disabled"] = json!(true);
                package["description"] = json!(format!(
                    "{}. Package disabled via config.platform",
                    package["description"].as_str().unwrap_or_default()
                ));
            }
            package
        };
        package["_platform_name"] = json!(name);
        packages.insert(name, package);
    }
    for (name, (pretty_name, value)) in configured {
        if let Some(version) = value.as_str() {
            packages.entry(name.clone()).or_insert_with(|| {
                let mut package = platform_package(
                    pretty_name,
                    version,
                    "Package overridden via config.platform".into(),
                    "library",
                );
                package["_platform_name"] = json!(name);
                package
            });
        }
    }
    Ok(packages.into_values().collect())
}

fn platform_package(name: &str, version: &str, description: String, kind: &str) -> Value {
    json!({ "name": name, "version": version, "description": description, "type": kind })
}

fn platform_description(name: &str) -> String {
    match name {
        "composer" => "Composer package".into(),
        "composer-plugin-api" => "The Composer Plugin API".into(),
        "composer-runtime-api" => "The Composer Runtime API".into(),
        "php" => "The PHP interpreter".into(),
        "php-64bit" => "The PHP interpreter, 64bit".into(),
        "php-ipv6" => "The PHP interpreter, with IPv6 support".into(),
        "lib-date-timelib" => "date timelib version".into(),
        "lib-pcre-unicode" => "PCRE Unicode version support".into(),
        "lib-pdo_pgsql-libpq" => "libpq for pdo_pgsql".into(),
        "lib-pgsql-libpq" => "libpq for pgsql".into(),
        "lib-mbstring-oniguruma" => "mbstring oniguruma version".into(),
        name => format!("The {} library", name.strip_prefix("lib-").unwrap_or(name)),
    }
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
