use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use jsonschema::error::ValidationErrorKind;
use serde_json::Value;

use super::{
    Result,
    constraint::Constraint,
    install, license,
    lockfile::{self, Json},
    version,
};

#[derive(Default)]
struct Options {
    strict: bool,
    dependencies: bool,
    check_lock: bool,
    no_check_lock: bool,
    no_check_publish: bool,
    no_check_version: bool,
    no_check_all: bool,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut file = None;
    let mut options = Options::default();
    let mut positional = false;
    while let Some(arg) = args.next() {
        match (!positional).then(|| arg.to_str()).flatten() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer validate [--strict] [--with-dependencies] [file]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(value) if value.starts_with("--working-dir=") => {
                directory = value["--working-dir=".len()..].into();
            }
            Some("--strict") => options.strict = true,
            Some("-A" | "--with-dependencies") => options.dependencies = true,
            Some("--check-lock") => options.check_lock = true,
            Some("--no-check-lock") => options.no_check_lock = true,
            Some("--no-check-publish") => options.no_check_publish = true,
            Some("--no-check-version") => options.no_check_version = true,
            Some("--no-check-all") => options.no_check_all = true,
            Some("--no-plugins" | "--no-scripts" | "--no-interaction" | "--no-ansi" | "-n") => {}
            Some("--") => positional = true,
            Some(value) if value.starts_with('-') => {
                return Err(format!("unsupported validate option: {value}").into());
            }
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            _ => return Err("Too many arguments for validate".into()),
        }
    }
    let root = directory.canonicalize()?;
    let file = file.unwrap_or_else(|| PathBuf::from(super::manifest_filename()));
    let path = root.join(&file);
    let name = file.to_string_lossy();
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = if error.kind() == io::ErrorKind::NotFound {
                "not found"
            } else {
                "not readable"
            };
            eprintln!("{name} {message}.");
            return Ok(ExitCode::from(3));
        }
    };
    let (manifest, ordered) = decode_manifest(&bytes)
        .map_err(|error| format!("{name} does not contain valid JSON: {error}"))?;
    let mut report = validate_manifest(&manifest, &ordered, &bytes, &file, &options);
    if !report.errors.is_empty() {
        return Err(format!(
            "{name} does not match the expected Composer manifest:\n- {}",
            report.errors.join("\n- ")
        )
        .into());
    }
    let lock_file = lockfile::path_for_manifest(&file);
    let lock_path = root.join(&lock_file);
    let lock_enabled = manifest["config"]["lock"] != false;
    if lock_path.try_exists()? && !lock_enabled {
        // Composer 2.11.2 reports this when initializing both command instances.
        for _ in 0..2 {
            eprintln!(
                "{} is present but ignored as the \"lock\" config option is disabled.",
                lock_file.display()
            );
        }
    } else if lock_path.try_exists()? {
        let lock = install::read_json(&lock_path)?;
        if lock["packages"].is_array() {
            if !lockfile::is_fresh(&bytes, &lock)? {
                report.lock.push("- The lock file is not up to date with the latest changes in composer.json, it is recommended that you run `composer update` or `composer update <package name>`.".into());
            }
            let resolved_root =
                super::root_package::enrich(path.parent().unwrap_or(&root), &manifest, None);
            let missing = lockfile::index(&resolved_root, &lock, true).missing;
            if !missing.is_empty() {
                report.lock.extend(missing);
                report
                    .lock
                    .extend(lockfile::MISSING_REQUIREMENT_GUIDANCE.map(str::to_owned));
            }
        }
    }
    let check_lock = options.check_lock || (!options.no_check_lock && lock_enabled);
    let mut status = report.print(&name, &options, check_lock, true);
    if options.dependencies {
        status = status.max(validate_dependencies(
            path.parent().unwrap_or(&root),
            &manifest,
            &options,
        )?);
    }
    Ok(ExitCode::from(status))
}

#[derive(Default)]
struct Report {
    errors: Vec<String>,
    publish: Vec<String>,
    warnings: Vec<String>,
    lock: Vec<String>,
}

impl Report {
    fn print(&self, name: &str, options: &Options, check_lock: bool, root: bool) -> u8 {
        let publish = !options.no_check_publish && !self.publish.is_empty();
        if !self.errors.is_empty() {
            eprintln!("{name} is invalid, the following errors/warnings were found:");
        } else if publish {
            eprintln!("{name} is valid for simple usage with Composer but has");
            eprintln!("strict errors that make it unable to be published as a package");
        } else if !self.warnings.is_empty() {
            eprintln!("{name} is valid, but with a few warnings");
        } else if !self.lock.is_empty() {
            let label = if check_lock { "errors" } else { "warnings" };
            println!("{name} is valid but your composer.lock has some {label}");
        } else {
            println!("{name} is valid");
        }
        if root && self.errors.is_empty() && (publish || !self.warnings.is_empty()) {
            eprintln!("See https://getcomposer.org/doc/04-schema.md for details on the schema");
        }
        print_messages("General errors", &self.errors);
        if publish {
            print_messages("Publish errors", &self.publish);
        }
        if check_lock {
            self.print_lock("errors");
        }
        print_messages("General warnings", &self.warnings);
        if !check_lock {
            self.print_lock("warnings");
        }
        if !self.errors.is_empty() || publish || (check_lock && !self.lock.is_empty()) {
            2
        } else if options.strict && !self.warnings.is_empty() {
            1
        } else {
            0
        }
    }

    fn print_lock(&self, label: &str) {
        if !self.lock.is_empty() {
            eprintln!("# Lock file {label}");
            for message in &self.lock {
                eprintln!("{message}");
            }
        }
    }
}

fn print_messages(heading: &str, messages: &[String]) {
    if !messages.is_empty() {
        eprintln!("# {heading}");
        for message in messages {
            eprintln!("- {message}");
        }
    }
}

fn decode_manifest(bytes: &[u8]) -> serde_json::Result<(Value, Json)> {
    let ordered = serde_json::from_slice::<Json>(bytes)?;
    let value = serde_json::to_value(&ordered)?;
    Ok((value, ordered))
}

fn keys(value: Option<&Json>) -> impl Iterator<Item = &str> {
    let entries = match value {
        Some(Json::Object(entries)) => Some(entries),
        _ => None,
    };
    entries
        .into_iter()
        .flat_map(|entries| entries.keys().map(String::as_str))
}

// The unmodified Composer 2.11.2 schema is distributed under runtime/LICENSE.
static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("runtime/composer-schema.json"))
        .expect("bundled Composer schema")
});

pub(super) fn schema_errors(manifest: &Value) -> Vec<String> {
    static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        jsonschema::draft4::options()
            .should_validate_formats(true)
            .build(&SCHEMA)
            .expect("valid bundled schema")
    });
    VALIDATOR
        .iter_errors(manifest)
        .map(|error| {
            let path = error.instance_path().to_string();
            let path = path.trim_start_matches('/').replace('/', ".");
            let message = match error.kind() {
                ValidationErrorKind::Pattern { pattern } => {
                    format!("Does not match the regex pattern {pattern}")
                }
                _ => error.to_string(),
            };
            if path.is_empty() {
                message
            } else {
                format!("{path} : {message}")
            }
        })
        .collect()
}

pub(super) fn project_diagnostics(bytes: &[u8], path: &Path) -> (Vec<String>, Vec<String>) {
    match decode_manifest(bytes) {
        Ok((manifest, ordered)) => {
            let report = validate_manifest(&manifest, &ordered, bytes, path, &Options::default());
            (report.errors, report.warnings)
        }
        Err(error) => (vec![error.to_string()], Vec::new()),
    }
}

pub(super) fn lock_diagnostics(lock: &Value) -> Vec<String> {
    static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let schema: Value = serde_json::from_str(include_str!("runtime/composer-lock-schema.json"))
            .expect("bundled Composer lock schema");
        let registry = jsonschema::Registry::new()
            .add(
                "https://getcomposer.org/schema/composer-schema.json",
                SCHEMA.clone(),
            )
            .expect("valid Composer schema URI")
            .prepare()
            .expect("bundled Composer schema registry");
        jsonschema::draft4::options()
            .with_base_uri("https://getcomposer.org/schema/composer-lock-schema.json")
            .with_registry(&registry)
            .should_validate_formats(true)
            .build(&schema)
            .expect("valid bundled Composer lock schema")
    });

    VALIDATOR
        .iter_errors(lock)
        .map(|error| {
            let mut path = String::new();
            let mut parent = lock;
            let location = error.instance_path().to_string();
            for part in location.split('/').skip(1) {
                let part = part.replace("~1", "/").replace("~0", "~");
                if parent.is_array() {
                    path.push_str(&format!("[{part}]"));
                    parent = &parent[part.parse::<usize>().expect("array index")];
                } else {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(&part);
                    parent = &parent[part];
                }
            }
            let message = match error.kind() {
                ValidationErrorKind::Required { property } => {
                    let name = property.as_str().expect("schema property name");
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(name);
                    format!("The property {name} is required")
                }
                ValidationErrorKind::Type {
                    kind: jsonschema::error::TypeKind::Single(kind),
                } => {
                    let actual = match parent {
                        Value::Null => "Null",
                        Value::Bool(_) => "Boolean",
                        Value::Number(n) if n.is_f64() => "Double",
                        Value::Number(_) => "Integer",
                        Value::String(_) => "String",
                        Value::Array(_) => "Array",
                        Value::Object(_) => "Object",
                    };
                    let expected = kind.to_string();
                    let article = if matches!(expected.as_str(), "array" | "integer" | "object") {
                        "an"
                    } else {
                        "a"
                    };
                    format!("{actual} value found, but {article} {expected} is required")
                }
                ValidationErrorKind::Pattern { pattern } => {
                    format!("Does not match the regex pattern {pattern}")
                }
                _ => error.to_string(),
            };
            if path.is_empty() {
                message
            } else {
                format!("{path} : {message}")
            }
        })
        .collect()
}

fn validate_manifest(
    manifest: &Value,
    ordered: &Json,
    bytes: &[u8],
    path: &Path,
    options: &Options,
) -> Report {
    let mut report = Report {
        errors: schema_errors(manifest),
        ..Report::default()
    };
    let Some(fields) = manifest.as_object().filter(|_| report.errors.is_empty()) else {
        return report;
    };
    // Composer's publishing schema adds these required fields and excludes unknown keys.
    for name in ["name", "description"] {
        if !fields.contains_key(name) {
            report
                .publish
                .push(format!("{name} : The property {name} is required"));
        }
    }
    for name in keys(Some(ordered)).filter(|name| SCHEMA["properties"].get(*name).is_none()) {
        report.publish.push(format!("The property {name} is not defined and the definition does not allow additional properties"));
    }
    if let Some((key, line)) = (JsonKeys {
        rest: bytes,
        line: 1,
    })
    .value()
    {
        report.warnings.push(format!(
            "Key {key} is a duplicate in {} at line {line}",
            path.display()
        ));
    }
    if manifest["license"].is_null()
        || manifest["license"] == ""
        || manifest["license"] == "0"
        || manifest["license"].as_array().is_some_and(Vec::is_empty)
    {
        report.warnings.push("No license specified, it is recommended to do so. For closed-source software you may use \"proprietary\" as license.".into());
    }
    if let Err(error) = license::deprecation_warnings(&manifest["license"], &mut report.warnings) {
        report.errors.push(error.to_string());
        return report;
    }
    if !options.no_check_version && !manifest["version"].is_null() {
        report.warnings.push("The version field is present, it is recommended to leave it out if the package is published on Packagist.".into());
    }
    if manifest["version"]
        .as_str()
        .is_some_and(|value| version::normalize(value).is_none())
    {
        report.errors.push("version : invalid version".into());
    }
    if manifest["type"] == "composer-installer" {
        report.warnings.push("The package type 'composer-installer' is deprecated. Please distribute your custom installers as plugins from now on. See https://getcomposer.org/doc/articles/plugins.md for plugin documentation.".into());
    }
    let duplicates: Vec<_> = keys(ordered.get("require"))
        .filter(|name| manifest["require-dev"].get(*name).is_some())
        .collect();
    if !duplicates.is_empty() {
        let verb = if duplicates.len() == 1 { "is" } else { "are" };
        report.warnings.push(format!("{} {verb} required both in require and require-dev, this can lead to unexpected behavior", duplicates.join(", ")));
    }
    for link in ["provide", "replace"] {
        for require in ["require", "require-dev"] {
            for name in keys(ordered.get(link)) {
                if manifest[require].get(name).is_some() {
                    report.warnings.push(format!("The package {name} in {require} is also listed in {link} which satisfies the requirement. Remove it from {link} if you wish to install it."));
                }
            }
        }
    }
    for section in ["require", "require-dev"] {
        for name in keys(ordered.get(section)) {
            if manifest[section][name]
                .as_str()
                .is_some_and(|requirement| requirement.contains('#'))
                && (section == "require-dev" || manifest["require-dev"].get(name).is_none())
            {
                report.warnings.push(format!("The package \"{name}\" is pointing to a commit-ref, this is bad practice and can cause unforeseen issues."));
            }
        }
    }
    for (section, title) in [
        ("scripts-descriptions", "Description"),
        ("scripts-aliases", "Aliases"),
    ] {
        for name in keys(ordered.get(section)) {
            if manifest["scripts"].get(name).is_none() {
                report.warnings.push(format!(
                    "{title} for non-existent script \"{name}\" found in \"{section}\""
                ));
            }
        }
    }
    for mode in ["psr-0", "psr-4"] {
        if manifest["autoload"][mode].get("").is_some() {
            report.warnings.push(format!("Defining autoload.{mode} with an empty namespace prefix is a bad idea for performance"));
        }
    }
    if let Err(error) = license::validation_warnings(manifest, &mut report.warnings) {
        report.errors.push(error.to_string());
    }
    validate_constraints(manifest, ordered, options, &mut report);
    report
}

fn validate_constraints(manifest: &Value, ordered: &Json, options: &Options, report: &mut Report) {
    let unbounded = Constraint::exact("10000000-dev".into());
    let stable = Constraint::parse(">=1.0.0-dev").expect("valid version range");
    for section in ["require", "require-dev", "conflict", "provide", "replace"] {
        for name in keys(ordered.get(section)) {
            let Some(text) = manifest[section][name].as_str() else {
                continue;
            };
            if text == "self.version" {
                continue;
            }
            let Some(range) =
                Constraint::parse(text.split_once('#').map_or(text, |(version, _)| version))
            else {
                report.errors.push(format!(
                    "{section}.{name} : invalid version constraint ({text})"
                ));
                continue;
            };
            if section != "require" || options.no_check_all {
                continue;
            }
            if !lockfile::is_platform(name) && range.intersects(&unbounded) {
                report.warnings.push(format!(
                    "{section}.{name} : unbound version constraints ({text}) should be avoided"
                ));
            } else if version::normalize(text.trim_start_matches('=').trim()).is_some()
                && range.intersects(&stable)
            {
                report.warnings.push(format!("{section}.{name} : exact version constraints ({text}) should be avoided if the package follows semantic versioning"));
            }
        }
    }
}

fn validate_dependencies(root: &Path, manifest: &Value, options: &Options) -> Result<u8> {
    let vendor = root.join(install::configured_vendor_directory(manifest));
    let index = vendor.join("composer/installed.json");
    if !index.try_exists()? {
        return Ok(0);
    }
    let installed: Value = serde_json::from_slice(&fs::read(&index)?)?;
    let mut status = 0;
    for package in installed
        .as_array()
        .or_else(|| installed["packages"].as_array())
        .into_iter()
        .flatten()
    {
        let Some(name) = package["name"].as_str() else {
            continue;
        };
        if package["type"] == "metapackage" {
            continue;
        }
        let path = package["install-path"]
            .as_str()
            .map_or_else(
                || vendor.join(name),
                |relative| vendor.join("composer").join(relative),
            )
            .join("composer.json");
        if !path.is_file() {
            continue;
        }
        let report = match fs::read(&path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                let (manifest, ordered) =
                    decode_manifest(&bytes).map_err(|error| error.to_string())?;
                Ok(validate_manifest(
                    &manifest, &ordered, &bytes, &path, options,
                ))
            }) {
            Ok(report) => report,
            Err(error) => Report {
                errors: vec![error],
                ..Report::default()
            },
        };
        status = status.max(report.print(name, options, false, false));
    }
    Ok(status)
}

// Manifest decoding has already checked the syntax and bounded the nesting
// depth. Keep the original token positions for the first duplicate warning.
struct JsonKeys<'a> {
    rest: &'a [u8],
    line: usize,
}

impl<'a> JsonKeys<'a> {
    fn whitespace(&mut self) {
        while let Some((&byte, rest)) = self.rest.split_first() {
            if !matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                break;
            }
            self.line += usize::from(byte == b'\n');
            self.rest = rest;
        }
    }

    fn string(&mut self) -> (&'a [u8], bool) {
        let mut escaped = false;
        let mut end = 1;
        loop {
            match self.rest[end] {
                b'\\' => {
                    escaped = true;
                    end += 2;
                }
                b'"' => break,
                _ => end += 1,
            }
        }
        let (token, rest) = self.rest.split_at(end + 1);
        self.rest = rest;
        (token, escaped)
    }

    fn value(&mut self) -> Option<(Cow<'a, str>, usize)> {
        self.whitespace();
        match self.rest[0] {
            b'{' => return self.object(),
            b'[' => {
                self.rest = &self.rest[1..];
                self.whitespace();
                while self.rest[0] != b']' {
                    if let Some(duplicate) = self.value() {
                        return Some(duplicate);
                    }
                    self.whitespace();
                    if self.rest[0] == b',' {
                        self.rest = &self.rest[1..];
                    }
                    self.whitespace();
                }
                self.rest = &self.rest[1..];
            }
            b'"' => {
                self.string();
            }
            _ => {
                let end = self
                    .rest
                    .iter()
                    .position(|byte| {
                        matches!(*byte, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}')
                    })
                    .unwrap_or(self.rest.len());
                self.rest = &self.rest[end..];
            }
        }
        None
    }

    fn object(&mut self) -> Option<(Cow<'a, str>, usize)> {
        self.rest = &self.rest[1..];
        self.whitespace();
        let mut seen = HashSet::new();
        while self.rest[0] != b'}' {
            let (token, escaped) = self.string();
            let key: Cow<'a, str> = if escaped {
                Cow::Owned(serde_json::from_slice(token).expect("validated JSON member name"))
            } else {
                Cow::Borrowed(
                    std::str::from_utf8(&token[1..token.len() - 1]).expect("validated UTF-8"),
                )
            };
            self.whitespace();
            self.rest = &self.rest[1..];
            self.whitespace();
            let null = self.rest.starts_with(b"null");
            if let Some(duplicate) = self.value() {
                return Some(duplicate);
            }
            if seen.contains(&key) {
                return Some((key, self.line));
            }
            // Composer uses isset() to check for previous members.
            if !null {
                seen.insert(key);
            }
            self.whitespace();
            if self.rest[0] == b',' {
                self.rest = &self.rest[1..];
            }
            self.whitespace();
        }
        self.rest = &self.rest[1..];
        None
    }
}
