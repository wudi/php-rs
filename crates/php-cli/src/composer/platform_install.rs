use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use php_engine::builtins::constants::PHP_VERSION;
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

// Accept the upstream Composer package name without listing a second extension.
pub(super) fn platform_value<'a, T>(values: &'a BTreeMap<String, T>, name: &str) -> Option<&'a T> {
    match values.get(name) {
        None if name == "ext-zend-opcache" => values.get("ext-opcache"),
        value => value,
    }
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
    for module in php_cli::native::registry().definitions() {
        actual.insert(
            format!("ext-{}", module.name.to_ascii_lowercase().replace(' ', "-")),
            module.version().into(),
        );
    }
    actual
}

pub(super) fn actual_platform(libraries: bool) -> BTreeMap<String, String> {
    let mut platform = actual_versions();
    platform.remove("ext-core");
    platform.remove("ext-standard");
    if libraries {
        platform.extend(
            LIBRARY_VERSIONS
                .iter()
                .map(|(name, version)| (name.clone(), version.clone())),
        );
    }
    platform
}

static LIBRARY_VERSIONS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    let mut platform = BTreeMap::new();
    platform.extend(
        php_engine::builtins::phpinfo::platform_library_versions()
            .into_iter()
            .filter(|(_, version)| !version.is_empty())
            .filter_map(|(name, version)| {
                let name = match name {
                    "lib-pdo-pgsql-libpq" => "lib-pdo_pgsql-libpq",
                    "lib-pdo-sqlite-sqlite" => "lib-pdo_sqlite-sqlite",
                    name => name,
                };
                let version = if name == "lib-icu-zoneinfo" {
                    normalize_zoneinfo(&version)?
                } else {
                    version
                };
                Some((name.into(), version))
            }),
    );
    let curl = curl::Version::get();
    platform.insert("lib-curl".into(), curl.version().into());
    if let Some(version) = curl.libz_version() {
        platform.insert("lib-curl-zlib".into(), version.into());
    }
    if let Some((library, version)) = curl.libssh_version().and_then(|text| text.split_once('/')) {
        let version = version.split('/').next().unwrap_or(version);
        add_library(
            &mut platform,
            format!("lib-curl-{}", library.to_ascii_lowercase()),
            version,
        );
    }
    if let Some((backend, version)) = curl.ssl_version().and_then(|text| text.split_once('/')) {
        if backend.eq_ignore_ascii_case("openssl") {
            add_openssl(&mut platform, "lib-curl-openssl", version);
        } else {
            add_library(
                &mut platform,
                format!("lib-curl-{}", backend.to_ascii_lowercase()),
                version,
            );
        }
    }
    if php_engine::builtins::extensions::shared_registry().builtin_enabled(b"openssl")
        && let Some(version) = php_engine::builtins::phpinfo::openssl_library_version()
            .split_ascii_whitespace()
            .nth(1)
    {
        add_openssl(&mut platform, "lib-openssl", version);
    }
    platform
});

fn normalize_zoneinfo(version: &str) -> Option<String> {
    let year = version.get(..4)?;
    let revision = version.get(4..)?;
    if !year.bytes().all(|byte| byte.is_ascii_digit())
        || !revision.bytes().all(|byte| byte.is_ascii_lowercase())
    {
        return None;
    }
    Some(format!(
        "{year}.{}",
        revision
            .bytes()
            .map(|byte| u32::from(byte - b'a' + 1))
            .sum::<u32>()
    ))
}

fn add_library(platform: &mut BTreeMap<String, String>, name: String, pretty: &str) {
    if is_platform(&name) && version::normalize(pretty).is_some() {
        platform.insert(name, pretty.into());
    }
}

fn add_openssl(platform: &mut BTreeMap<String, String>, name: &str, version: &str) {
    static OPENSSL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9.]+)([a-z]{0,2})((?:-?(?:dev|pre|alpha|beta|rc|fips)[0-9]*)*)(?:-\w+)?(?: \(.+?\))?$")
            .expect("OpenSSL version pattern")
    });
    let Some(parts) = OPENSSL.captures(version) else {
        return;
    };
    let numeric = &parts[1];
    let mut pretty = numeric.to_owned();
    if numeric
        .split('.')
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .is_some_and(|major| major < 3)
    {
        let patch: u32 = parts[2]
            .bytes()
            .map(|byte| u32::from(byte - b'a' + 1))
            .sum();
        pretty.push_str(&format!(".{patch}"));
    }
    let suffix = &parts[3];
    if !suffix.is_empty() {
        pretty.push('-');
        pretty.push_str(suffix.trim_start_matches('-'));
        pretty = pretty.replace("-fips", "").replace("-pre", "-alpha");
    }
    let name = if suffix.contains("fips") {
        format!("{name}-fips")
    } else {
        name.to_owned()
    };
    add_library(platform, name, pretty.trim_end_matches('-'));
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

    let registry = php_cli::native::registry();
    let extensions: HashMap<_, _> = registry
        .definitions()
        .iter()
        .map(|module| module.name)
        .map(|name| {
            (
                format!("ext-{}", name.to_ascii_lowercase().replace(' ', "-")),
                name,
            )
        })
        .collect();
    let fallback = Regex::new(r"^\d+\.\d+\.\d+(?:\.\d+)?").expect("platform version pattern");
    let mut packages = BTreeMap::new();
    for (name, pretty) in actual {
        let extension = extensions.get(&name);
        let description = extension.map_or_else(
            || platform_description(&name, &pretty),
            |name| format!("The {name} PHP extension"),
        );
        let (version, description) = if version::normalize(&pretty).is_none() && extension.is_some()
        {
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
            match name.as_str() {
                "lib-zip-libzip" => package["replace"] = json!({"lib-zip": version}),
                "lib-libxslt" => package["replace"] = json!({"lib-xsl": version}),
                "lib-libxml" => {
                    let links: Map<String, Value> =
                        ["dom", "simplexml", "xml", "xmlreader", "xmlwriter"]
                            .into_iter()
                            .filter(|name| registry.find(name.as_bytes()).is_some())
                            .map(|name| (format!("lib-{name}-libxml"), json!(version)))
                            .collect();
                    package["provide"] = Value::Object(links);
                }
                "lib-openssl-fips" => package["provide"] = json!({"lib-openssl": version}),
                "lib-curl-openssl-fips" => {
                    package["provide"] = json!({"lib-curl-openssl": version})
                }
                _ => {}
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

fn platform_description(name: &str, version: &str) -> String {
    match name {
        "composer" => "Composer package".into(),
        "composer-plugin-api" => "The Composer Plugin API".into(),
        "composer-runtime-api" => "The Composer Runtime API".into(),
        "php" => "The PHP interpreter".into(),
        "php-64bit" => "The PHP interpreter, 64bit".into(),
        "php-ipv6" => "The PHP interpreter, with IPv6 support".into(),
        "lib-curl-libssh2" => "curl libssh2 version".into(),
        "lib-curl-openssl" | "lib-curl-openssl-fips" => format!("curl OpenSSL version ({version})"),
        "lib-curl-zlib" => "curl zlib version".into(),
        "lib-date-zoneinfo" => "zoneinfo (\"Olson\") database for date".into(),
        "lib-fileinfo-libmagic" => "fileinfo libmagic version".into(),
        "lib-icu" => "The ICU unicode and globalization support library".into(),
        "lib-icu-cldr" => "ICU CLDR project version".into(),
        "lib-icu-unicode" => "ICU unicode version".into(),
        "lib-icu-zoneinfo" => "zoneinfo (\"Olson\") database for icu".into(),
        "lib-ldap-openldap" => "OpenLDAP version of ldap".into(),
        "lib-libxml" => "libxml library version".into(),
        "lib-libxslt-libxml" => "libxml version libxslt is compiled against".into(),
        "lib-mbstring-libmbfl" => "mbstring libmbfl version".into(),
        "lib-openssl" | "lib-openssl-fips" => {
            php_engine::builtins::phpinfo::openssl_library_version()
        }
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

    fn effective(&self, name: &str) -> Option<Option<&str>> {
        if let Some(version) = platform_value(&self.effective, name) {
            Some(version.as_deref())
        } else if name.starts_with("lib-") {
            LIBRARY_VERSIONS
                .get(name)
                .map(|version| Some(version.as_str()))
        } else {
            None
        }
    }

    pub(super) fn effective_version(&self, name: &str) -> Option<&str> {
        self.effective(name).flatten()
    }

    pub(super) fn matches_version(&self, name: &str, constraint: &Constraint) -> bool {
        self.effective_version(name)
            .and_then(version::normalize)
            .is_some_and(|version| constraint.intersects(&Constraint::exact(version)))
    }

    pub(super) fn failure(&self, name: &str, text: &str, filter: &Filter) -> Option<String> {
        if filter.ignores(name) || !is_platform(name) {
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
        if name.starts_with("lib-") {
            return (!self.effective_version(name)
                .and_then(version::normalize)
                .is_some_and(|version| compatible(&Constraint::exact(version))))
            .then(|| "it has the wrong version installed or is missing from your system, make sure to load the extension providing it.".into());
        }
        let Some(effective) = self.effective(name) else {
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
        let detail = match platform_value(&self.actual, name).map(String::as_str) {
            Some(actual) if actual != pretty => {
                format!("{pretty}; overridden via config.platform, actual: {actual}")
            }
            _ => pretty.to_owned(),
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
            } else if name.starts_with("lib-") {
                "linked library "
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
    for (owner, metadata) in std::iter::once((None, &manifest["conflict"])).chain(
        packages
            .iter()
            .filter_map(|package| Some((Some(package), package.metadata.get("conflict")?))),
    ) {
        for (name, constraint) in metadata.as_object().into_iter().flatten() {
            let normalized = name.to_ascii_lowercase();
            if !is_platform(&normalized) || filter.ignores(&normalized) {
                continue;
            }
            let Some(text) = constraint.as_str() else {
                continue;
            };
            if Constraint::parse(text)
                .is_some_and(|range| platform.matches_version(&normalized, &range))
            {
                let source = owner.map_or_else(
                    || "Root composer.json".into(),
                    |package| format!("{} {}", package.name, package.version),
                );
                let version = platform.effective_version(&normalized).unwrap_or_default();
                failures.push((
                    owner,
                    format!(
                        "{source} conflicts with {name} {text}, but {name}[{version}] is present."
                    ),
                ));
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
