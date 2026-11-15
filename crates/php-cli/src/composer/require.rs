use std::cell::Cell;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{PrettyFormatter, Serializer};

use super::{
    Result,
    constraint::Constraint,
    install,
    lockfile::{Json, is_platform},
    platform_install::Platform,
    update::{self, Dependencies},
    version,
};

#[derive(Default)]
pub(super) struct Update {
    pub(super) no_install: bool,
    pub(super) no_blocking: bool,
    pub(super) prefer_lowest: bool,
    pub(super) prefer_stable: bool,
    pub(super) dependencies: Dependencies,
}

pub(super) struct Edit {
    section: &'static str,
    opposite: &'static str,
    requirements: IndexMap<String, Option<String>>,
    sort: bool,
    fixed: bool,
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut update = Update::default();
    let mut install_args = Vec::new();
    let mut requirements = IndexMap::new();
    let (mut dev, mut no_update, mut sort, mut fixed) = (false, false, false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "Usage: php-rs composer require package[:version] ... [--dev] [--no-update | --no-install] [--dry-run]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("--dev") => dev = true,
            Some("--no-update") => no_update = true,
            Some("--no-install") => update.no_install = true,
            Some("--sort-packages") => sort = true,
            Some("--fixed") => fixed = true,
            Some("--prefer-lowest") => update.prefer_lowest = true,
            Some("--prefer-stable") => update.prefer_stable = true,
            Some("--no-blocking" | "--no-security-blocking") => update.no_blocking = true,
            Some("--no-audit") => {}
            Some("-w" | "--with-dependencies" | "--update-with-dependencies") => {
                update.dependencies = update.dependencies.max(Dependencies::Transitive);
            }
            Some("-W" | "--with-all-dependencies" | "--update-with-all-dependencies") => {
                update.dependencies = Dependencies::All;
            }
            Some("--update-no-dev") => install_args.push("--no-dev".into()),
            Some(
                "--working-dir"
                | "-d"
                | "--prefer-install"
                | "--ignore-platform-req"
                | "--apcu-autoloader-prefix",
            ) => {
                install_args.push(arg);
                install_args.push(args.next().ok_or("missing require option value")?);
            }
            Some(value) if value.starts_with('-') => install_args.push(arg),
            Some(value) => {
                let name = value.split([':', '=', ' ']).next().unwrap_or_default();
                let name = name.to_ascii_lowercase();
                if !install::valid_package_name(&name) && !is_platform(&name) {
                    return Err(format!("invalid required package: {name}").into());
                }
                let constraint = value
                    .split_once([':', '=', ' '])
                    .map(|(_, text)| text.trim());
                if let Some(text) = constraint
                    && (text.is_empty()
                        || (text != "self.version" && Constraint::parse(text).is_none()))
                {
                    return Err(format!("invalid constraint for {name}: {text}").into());
                }
                requirements.insert(name, constraint.map(str::to_owned));
            }
            None => return Err("require arguments must be UTF-8".into()),
        }
    }
    if requirements.is_empty() {
        return Err("specify at least one package to require".into());
    }
    let Some(mut install_options) = install::parse_options(install_args.into_iter())? else {
        return Ok(ExitCode::SUCCESS);
    };
    let root = install_options.directory.canonicalize()?;
    let path = root.join("composer.json");
    let lock_path = root.join("composer.lock");
    let original = read_optional(&path)?;
    let source = original
        .as_deref()
        .filter(|source| !source.is_empty())
        .unwrap_or(b"{}");
    let manifest = install::json_from_bytes(&path, source)?;
    if fixed && !dev && manifest["type"].as_str() != Some("project") {
        return Err("--fixed requires a project root package or --dev".into());
    }
    if let Some(name) = manifest["name"].as_str()
        && requirements
            .keys()
            .any(|required| required.eq_ignore_ascii_case(name))
    {
        return Err(
            format!("Root package '{name}' cannot require itself in its composer.json").into(),
        );
    }
    install_options.enable_config(&manifest)?;
    let (section, opposite) = if dev {
        ("require-dev", "require")
    } else {
        ("require", "require-dev")
    };
    let mut edit = Edit {
        section,
        opposite,
        requirements,
        sort: sort || manifest["config"]["sort-packages"] == true,
        fixed,
    };
    let dry_run = install_options.dry_run;
    if no_update && edit.requirements.values().any(Option::is_none) {
        let provisional = edit.apply(source, &edit.requirements)?;
        let proposed = install::json_from_bytes(&path, &provisional)?;
        update::recommend(
            &root,
            &provisional,
            &proposed,
            &install_options,
            &update,
            &mut edit,
        )?;
    }
    let modified = edit.apply(source, &edit.requirements)?;
    let proposed = install::json_from_bytes(&path, &modified)?;
    let lock = if no_update || dry_run {
        None
    } else {
        read_optional(&lock_path)?
    };
    let partial = !no_update
        && manifest["config"]["lock"] != false
        && (lock.is_some() || (dry_run && lock_path.try_exists()?))
        && ["require", "require-dev"].iter().any(|key| {
            manifest[key]
                .as_object()
                .is_some_and(|links| !links.is_empty())
        });
    if !dry_run && original.as_deref() != Some(modified.as_slice()) {
        write_file(&path, &modified)?;
    }
    if no_update {
        return Ok(ExitCode::SUCCESS);
    }
    let committed = Cell::new(false);
    let result = update::run_require(
        &root,
        &modified,
        &proposed,
        install_options,
        update,
        edit,
        partial,
        &committed,
    );
    if !dry_run
        && !committed.get()
        && !matches!(&result, Ok(status) if *status == ExitCode::SUCCESS)
    {
        restore(&path, original.as_deref())?;
        restore(&lock_path, lock.as_deref())?;
    }
    result
}

impl Edit {
    pub(super) fn names(&self) -> impl Iterator<Item = &String> {
        self.requirements.keys()
    }

    pub(super) fn unresolved(&self) -> impl Iterator<Item = &str> {
        self.requirements
            .iter()
            .filter_map(|(name, text)| text.is_none().then_some(name.as_str()))
    }

    pub(super) fn set_recommendation(&mut self, name: &str, pretty: &str, normalized: &str) {
        let text = recommended_version(name, pretty, normalized, self.fixed);
        eprintln!("Using version {text} for {name}");
        self.requirements.insert(name.to_owned(), Some(text));
    }

    pub(super) fn finalize(
        &mut self,
        source: &[u8],
        lock: &Value,
        platform: &Platform,
    ) -> Result<Option<Vec<u8>>> {
        let unresolved: Vec<_> = self.unresolved().map(str::to_owned).collect();
        let mut changes = IndexMap::new();
        for name in &unresolved {
            let selected = ["packages", "packages-dev"]
                .into_iter()
                .flat_map(|section| lock[section].as_array().into_iter().flatten())
                .find(|candidate| candidate["name"].as_str() == Some(name));
            if let Some(pretty) = selected
                .and_then(|candidate| candidate["version"].as_str())
                .or_else(|| platform.effective_version(name))
                && let Some(normalized) = version::normalize(pretty)
            {
                self.set_recommendation(name, pretty, &normalized);
                changes.insert(name.clone(), self.requirements[name].clone());
            }
        }
        if changes.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.apply(source, &changes)?))
    }

    fn apply(&self, source: &[u8], require: &IndexMap<String, Option<String>>) -> Result<Vec<u8>> {
        let Json::Object(mut manifest) = serde_json::from_slice(source)? else {
            return Err("composer.json must be a JSON object".into());
        };
        let mut changed = false;
        let links = manifest
            .entry(self.section.to_owned())
            .or_insert_with(|| Json::Object(IndexMap::new()));
        if matches!(links, Json::Null) || matches!(links, Json::List(values) if values.is_empty()) {
            *links = Json::Object(IndexMap::new());
        }
        let Json::Object(links) = links else {
            return Err(format!("{} must be an object", self.section).into());
        };
        for (name, constraint) in require {
            let text = constraint.as_deref().unwrap_or("*");
            if let Some(index) = links.keys().position(|key| key.eq_ignore_ascii_case(name)) {
                let (_, old) = links.get_index_mut(index).expect("existing link");
                if !matches!(old, Json::Text(value) if value == text) {
                    *old = Json::Text(text.to_owned());
                    changed = true;
                }
            } else {
                links.insert(name.clone(), Json::Text(text.to_owned()));
                changed = true;
            }
        }
        if self.sort {
            links.sort_by(|name, _, other, _| {
                package_order(name)
                    .cmp(&package_order(other))
                    .then(name.cmp(other))
            });
        }
        if let Some(Json::Object(opposite)) = manifest.get_mut(self.opposite) {
            let old_count = opposite.len();
            opposite.retain(|name, _| {
                !require
                    .keys()
                    .any(|required| required.eq_ignore_ascii_case(name))
            });
            changed |= old_count != opposite.len();
            if old_count != 0 && opposite.is_empty() {
                manifest.shift_remove(self.opposite);
            }
        }
        if !changed && !self.sort {
            return Ok(source.to_vec());
        }
        let mut output = Vec::new();
        let formatter = PrettyFormatter::with_indent(b"    ");
        Json::Object(manifest)
            .serialize(&mut Serializer::with_formatter(&mut output, formatter))?;
        output.push(b'\n');
        Ok(output)
    }
}

fn package_order(name: &str) -> u8 {
    match name {
        _ if !is_platform(name) => 5,
        _ if name.starts_with("php") => 0,
        _ if name.starts_with("hhvm") => 1,
        _ if name.starts_with("ext-") => 2,
        _ if name.starts_with("lib-") => 3,
        _ => 4,
    }
}

fn recommended_version(name: &str, pretty: &str, normalized: &str, fixed: bool) -> String {
    if fixed || version::is_dev(normalized) {
        return pretty.into();
    }
    let numbers: Vec<_> = normalized
        .split('-')
        .next()
        .unwrap_or(normalized)
        .split('.')
        .collect();
    if numbers.len() != 4 {
        return pretty.into();
    }
    if name.starts_with("ext-")
        && numbers[..3].join(".")
            == php_engine::builtins::constants::PHP_VERSION
                .split('-')
                .next()
                .unwrap_or_default()
    {
        return "*".into();
    }
    let length = if numbers[0] == "0" { 3 } else { 2 };
    let suffix = match update::version_stability(normalized) {
        5 => "@RC",
        10 => "@beta",
        15 => "@alpha",
        _ => "",
    };
    format!("^{}{suffix}", numbers[..length].join("."))
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn restore(path: &Path, original: Option<&[u8]>) -> io::Result<()> {
    if read_optional(path)?.as_deref() == original {
        return Ok(());
    }
    if let Some(original) = original {
        write_file(path, original)
    } else {
        fs::remove_file(path)
    }
}

pub(super) fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mode = fs::metadata(path).map_or(0o666, |metadata| metadata.permissions().mode());
    let mut temporary = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(mode))
        .tempfile_in(
            path.parent()
                .expect("composer file has a project directory"),
        )?;
    temporary.write_all(bytes)?;
    temporary.persist(path)?;
    Ok(())
}
