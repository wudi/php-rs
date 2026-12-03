use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use md5::{Digest, Md5};
use php_lexer::{Lexer, TokenKind as Token};
use regex::Regex;
use serde_json::Value;

use super::{Result, install::Package, metadata::php_string, platform, platform_install::Filter};

mod runtime;

#[derive(Default)]
pub(super) struct Options {
    pub(super) optimize: bool,
    pub(super) authoritative: bool,
    pub(super) apcu: bool,
    pub(super) apcu_prefix: Option<String>,
    pub(super) strict_psr: bool,
    pub(super) strict_ambiguous: bool,
    pub(super) dry_run: bool,
    pub(super) lock_hash: Option<String>,
    pub(super) manifest_path: Option<PathBuf>,
}

impl Options {
    pub(super) fn enable_config(&mut self, manifest: &Value) {
        self.authoritative |= manifest["config"]["classmap-authoritative"]
            .as_bool()
            .unwrap_or(false);
        self.apcu |= manifest["config"]["apcu-autoloader"]
            .as_bool()
            .unwrap_or(false);
        self.strict_psr |= manifest["config"]["strict-psr-autoloader"]
            .as_bool()
            .unwrap_or(false);
        self.optimize |= self.authoritative
            || manifest["config"]["optimize-autoloader"]
                .as_bool()
                .unwrap_or(false);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    Root,
    Vendor,
}

#[derive(Clone, PartialEq, Eq)]
struct Located {
    base: Base,
    relative: PathBuf,
}

impl Located {
    fn physical(&self, root: &Path, vendor: &Path) -> PathBuf {
        match self.base {
            Base::Root => root,
            Base::Vendor => vendor,
        }
        .join(&self.relative)
    }

    fn php(&self) -> String {
        let base = match self.base {
            Base::Root => "$baseDir",
            Base::Vendor => "$vendorDir",
        };
        let path = self.relative.to_string_lossy();
        let path = path.trim_end_matches('/');
        let path = if path == "." { "" } else { path };
        let suffix = if path.is_empty() && self.base == Base::Vendor {
            String::new()
        } else {
            format!("/{path}")
        };
        let phar = if path.split('/').any(|part| part.ends_with(".phar")) {
            "'phar://' . "
        } else {
            ""
        };
        format!("{phar}{base} . {}", php_string(&suffix))
    }
}

struct Rules<'a> {
    name: &'a str,
    directory: Located,
    target_dir: Option<&'a Path>,
    entries: Vec<&'a Value>,
}

impl Rules<'_> {
    fn paths<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter_map(move |entry| entry.get(key)?.as_array())
            .flatten()
            .filter_map(Value::as_str)
    }

    fn locate(&self, path: &str) -> Located {
        Located {
            base: self.directory.base,
            relative: self.directory.relative.join(path.trim_start_matches('/')),
        }
    }

    fn with_target<'a>(&self, path: &'a str, root: &Path, vendor: &Path) -> Cow<'a, str> {
        if let Some(target) = self.target_dir
            && !self.locate(path).physical(root, vendor).exists()
        {
            return Cow::Owned(format!("{}/{path}", target.display()));
        }
        Cow::Borrowed(path)
    }

    fn prefixes(&self, key: &str, out: &mut BTreeMap<String, Vec<Located>>) {
        for entries in self
            .entries
            .iter()
            .filter_map(|entry| entry[key].as_object())
        {
            for (prefix, value) in entries {
                let paths = out
                    .entry(prefix.trim_start_matches('\\').into())
                    .or_default();
                if let Some(path) = value.as_str() {
                    paths.push(self.locate(path));
                } else if let Some(values) = value.as_array() {
                    paths.extend(
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|path| self.locate(path)),
                    );
                }
            }
        }
    }
}

pub(super) struct Report {
    pub(super) psr_violations: bool,
    pub(super) ambiguous: bool,
    pub(super) classes: usize,
}

pub(super) const OUTPUT_FILES: &[&str] = &[
    "composer/autoload_namespaces.php",
    "composer/autoload_psr4.php",
    "composer/autoload_classmap.php",
    "composer/autoload_files.php",
    "composer/autoload_real.php",
    "composer/autoload_static.php",
    "composer/include_paths.php",
    "composer/platform_check.php",
    "composer/ClassLoader.php",
    "composer/LICENSE",
    "autoload.php",
];

fn rules<'a>(
    root: &Path,
    vendor_dir: &Path,
    manifest: &'a Value,
    packages: &'a [Package],
    dev: bool,
) -> Result<Vec<Rules<'a>>> {
    for package in packages {
        if package
            .metadata
            .get("target-dir")
            .is_some_and(|value| !value.is_null())
            && package
                .metadata
                .get("autoload")
                .and_then(|autoload| autoload["psr-4"].as_object())
                .is_some_and(|prefixes| !prefixes.is_empty())
        {
            return Err(format!("PSR-4 autoloading is incompatible with the target-dir property, remove the target-dir in package '{}'.", package.name).into());
        }
    }
    let mut entries = vec![&manifest["autoload"]];
    if dev {
        entries.push(&manifest["autoload-dev"]);
    }
    let root_rules = Rules {
        name: manifest["name"].as_str().unwrap_or("__root__"),
        directory: Located {
            base: Base::Root,
            relative: PathBuf::new(),
        },
        target_dir: None,
        entries,
    };
    let vendor_abs = root.join(vendor_dir);
    let mut rules: Vec<_> = sort_packages(packages)
        .into_iter()
        .filter(|package| !package.is_metapackage())
        .map(|package| {
            let directory = if let Some(custom) = &package.custom_install_path {
                let abs = if custom.is_absolute() {
                    custom.clone()
                } else {
                    root.join(custom)
                };
                if let Ok(rel) = abs.strip_prefix(&vendor_abs) {
                    Located {
                        base: Base::Vendor,
                        relative: rel.to_path_buf(),
                    }
                } else {
                    Located {
                        base: Base::Root,
                        relative: super::relative_path(root, &abs),
                    }
                }
            } else {
                Located {
                    base: Base::Vendor,
                    relative: package.base_path().to_owned(),
                }
            };
            Rules {
                name: &package.name,
                directory,
                target_dir: package
                    .install_path
                    .strip_prefix(package.base_path())
                    .ok()
                    .filter(|path| !path.as_os_str().is_empty()),
                entries: package.metadata.get("autoload").into_iter().collect(),
            }
        })
        .collect();
    rules.push(root_rules);
    Ok(rules)
}

type Prefixes = BTreeMap<String, Vec<Located>>;

fn collect_class_maps(
    root: &Path,
    vendor: &Path,
    rules: &[Rules<'_>],
) -> Result<(Prefixes, Prefixes, ClassScan)> {
    let mut psr0 = BTreeMap::new();
    let mut psr4 = BTreeMap::new();
    let mut scan = ClassScan::default();
    for rule in rules.iter().rev() {
        rule.prefixes("psr-0", &mut psr0);
        rule.prefixes("psr-4", &mut psr4);
        let exclude = exclusions(rule, root, vendor)?;
        for path in rule.paths("classmap") {
            let location = rule.locate(&rule.with_target(path, root, vendor));
            let physical = location.physical(root, vendor);
            scan_classes(
                &physical,
                &location,
                &exclude,
                &rule.directory.physical(root, vendor),
                None,
                None,
                &mut scan,
            )?;
        }
    }
    Ok((psr0, psr4, scan))
}

pub(super) fn script_loader(
    root: &Path,
    vendor: &Path,
    manifest: &Value,
    packages: &[Package],
    dev: bool,
) -> Result<String> {
    use serde_json::json;
    let vendor_dir = super::install::configured_vendor_directory(manifest);
    let rules = rules(root, &vendor_dir, manifest, packages, dev)?;
    let (psr0, psr4, mut scan) = collect_class_maps(root, vendor, &rules)?;
    let installed = vendor.join("composer/InstalledVersions.php");
    if installed.is_file() {
        scan.classes.insert(
            b"Composer\\InstalledVersions".to_vec(),
            Located {
                base: Base::Vendor,
                relative: PathBuf::from("composer/InstalledVersions.php"),
            },
        );
    }
    let resolve_prefixes = |prefixes: Prefixes| {
        prefixes
            .into_iter()
            .map(|(name, paths)| {
                let paths: Vec<_> = paths
                    .into_iter()
                    .map(|path| path.physical(root, vendor))
                    .collect();
                (name, paths)
            })
            .collect::<BTreeMap<_, _>>()
    };
    let classes: BTreeMap<_, _> = scan
        .classes
        .into_iter()
        .map(|(name, path)| {
            (
                String::from_utf8_lossy(&name).into_owned(),
                path.physical(root, vendor),
            )
        })
        .collect();
    Ok(serde_json::to_string(&json!({
        "psr0": resolve_prefixes(psr0),
        "psr4": resolve_prefixes(psr4),
        "classes": classes,
    }))?)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep the output paths, autoload settings and package inputs explicit"
)]
pub(super) fn write(
    root: &Path,
    vendor: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    packages: &[Package],
    dev: bool,
    platform_filter: &Filter,
    options: &Options,
) -> Result<Report> {
    write_to(
        root,
        vendor,
        vendor,
        vendor_dir,
        manifest,
        packages,
        dev,
        platform_filter,
        options,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep the output paths, autoload settings and package inputs explicit"
)]
pub(super) fn write_to(
    root: &Path,
    vendor: &Path,
    output: &Path,
    vendor_dir: &Path,
    manifest: &Value,
    packages: &[Package],
    dev: bool,
    platform_filter: &Filter,
    options: &Options,
) -> Result<Report> {
    let rules = rules(root, vendor_dir, manifest, packages, dev)?;
    let (psr0, psr4, mut scan) = collect_class_maps(root, vendor, &rules)?;
    if options.optimize {
        let exclusions = rules
            .iter()
            .map(|rule| {
                Ok((
                    rule.directory.physical(root, vendor),
                    exclusions(rule, root, vendor)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let exclusions: Vec<_> = exclusions
            .into_iter()
            .filter(|(_, rules)| !rules.is_empty())
            .collect();
        let namespaces: std::collections::BTreeSet<_> = psr4.keys().chain(psr0.keys()).collect();
        for namespace in namespaces.into_iter().rev() {
            for (psr4, prefixes) in [(true, &psr4), (false, &psr0)] {
                for location in prefixes.get(namespace).into_iter().flatten() {
                    let base = location.physical(root, vendor);
                    if !base.is_dir() {
                        continue;
                    }
                    let psr = PsrScan {
                        root,
                        base: &base,
                        vendor,
                        exclusions: &exclusions,
                        namespace: namespace.as_bytes(),
                        psr4,
                    };
                    scan_classes(&base, location, &[], &base, Some(&psr), None, &mut scan)?;
                }
            }
        }
    }
    scan.classes.insert(
        b"Composer\\InstalledVersions".to_vec(),
        Located {
            base: Base::Vendor,
            relative: PathBuf::from("composer/InstalledVersions.php"),
        },
    );
    let ambiguous = scan.warn_ambiguity(root, &root.join(vendor_dir), options.strict_ambiguous);
    for warning in scan.violations.values().flatten() {
        eprintln!("{warning}");
    }
    let mut files = Vec::new();
    let mut identifiers = HashSet::new();
    for rule in &rules {
        for path in rule.paths("files") {
            let path = rule.with_target(path, root, vendor);
            let id = hex::encode(Md5::digest(
                format!("{}:{path}", rule.name.to_ascii_lowercase()).as_bytes(),
            ));
            if identifiers.insert(id.clone()) {
                files.push((id, rule.locate(&path)));
            }
        }
    }
    let report = Report {
        psr_violations: !scan.violations.is_empty(),
        ambiguous,
        classes: scan.classes.len(),
    };
    if options.dry_run {
        return Ok(report);
    }
    if psr4
        .keys()
        .any(|prefix| !prefix.is_empty() && !prefix.ends_with('\\'))
    {
        return Err("A non-empty PSR-4 prefix must end with a namespace separator.".into());
    }
    let directory = output.join("composer");
    fs::create_dir_all(&directory)?;
    let depth = vendor_dir.components().count();
    for (file, mappings) in [
        ("autoload_namespaces.php", &psr0),
        ("autoload_psr4.php", &psr4),
    ] {
        write_map(
            &directory,
            file,
            depth,
            mappings.iter().rev().map(|(prefix, paths)| {
                let values = paths
                    .iter()
                    .map(Located::php)
                    .collect::<Vec<_>>()
                    .join(", ");
                (prefix, format!("array({values})"))
            }),
        )?;
    }
    write_map(
        &directory,
        "autoload_classmap.php",
        depth,
        scan.classes
            .iter()
            .map(|(class, location)| (class, location.php())),
    )?;
    let files_path = directory.join("autoload_files.php");
    if files.is_empty() {
        match fs::remove_file(files_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    } else {
        write_map(
            &directory,
            "autoload_files.php",
            depth,
            files.iter().map(|(id, location)| (id, location.php())),
        )?;
    }
    let platform_path = directory.join("platform_check.php");
    let platform_check = platform::check_file(manifest, packages, platform_filter)?;
    match &platform_check {
        Some(source) => write_changed(&platform_path, source.as_bytes())?,
        None => match fs::remove_file(platform_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        },
    }
    write_changed(
        &directory.join("ClassLoader.php"),
        include_bytes!("runtime/ClassLoader.php"),
    )?;
    write_changed(
        &directory.join("LICENSE"),
        concat!(include_str!("runtime/LICENSE"), "\n").as_bytes(),
    )?;
    runtime::write(
        root,
        vendor_dir,
        output,
        manifest,
        packages,
        options,
        &psr0,
        &psr4,
        &scan.classes,
        &files,
        platform_check.is_some(),
    )?;
    Ok(report)
}

fn write_map<K: AsRef<[u8]>>(
    directory: &Path,
    file: &str,
    depth: usize,
    entries: impl Iterator<Item = (K, String)>,
) -> Result<()> {
    let base = runtime::dirname("$vendorDir", depth);
    let mut source = format!(
        "<?php\n\n// {file} @generated by Composer\n\n$vendorDir = dirname(__DIR__);\n$baseDir = {base};\n\nreturn array(\n"
    ).into_bytes();
    for (key, value) in entries {
        source.extend_from_slice(b"    '");
        for &byte in key.as_ref() {
            if matches!(byte, b'\\' | b'\'') {
                source.push(b'\\');
            }
            source.push(byte);
        }
        writeln!(source, "' => {value},")?;
    }
    source.extend_from_slice(b");\n");
    write_changed(&directory.join(file), &source)
}

fn write_changed(path: &Path, content: &[u8]) -> Result<()> {
    if fs::read(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(fs::Permissions::from_mode(0o666));
    let mut temp = builder.tempfile_in(path.parent().expect("autoload file has a parent"))?;
    temp.write_all(content)?;
    temp.persist(path)?;
    Ok(())
}

fn exclusions(rule: &Rules<'_>, root: &Path, vendor: &Path) -> Result<Vec<Regex>> {
    rule.paths("exclude-from-classmap")
        .map(|pattern| {
            let pattern = rule.with_target(pattern, root, vendor);
            let pattern = regex::escape(pattern.trim_matches('/'))
                .replace(r"\*\*", ".+?")
                .replace(r"\*", "[^/]+?");
            Regex::new(&format!("^{pattern}(?:$|/)")).map_err(Into::into)
        })
        .collect()
}

struct PsrScan<'a> {
    root: &'a Path,
    base: &'a Path,
    vendor: &'a Path,
    exclusions: &'a [(PathBuf, Vec<Regex>)],
    namespace: &'a [u8],
    psr4: bool,
}

impl PsrScan<'_> {
    fn excludes(&self, path: &Path) -> bool {
        (path == self.vendor && !self.base.starts_with(self.vendor))
            || self.exclusions.iter().any(|(base, filters)| {
                path.strip_prefix(base).is_ok_and(|relative| {
                    filters
                        .iter()
                        .any(|filter| filter.is_match(&relative.to_string_lossy()))
                })
            })
    }

    fn warning(&self, class: &[u8], path: &Path) -> String {
        let relative = |path: &Path| match path.strip_prefix(self.root) {
            Ok(path) if path.as_os_str().is_empty() => ".".to_owned(),
            Ok(path) => format!("./{}", path.display()),
            Err(_) => path.display().to_string(),
        };
        let class = String::from_utf8_lossy(class);
        let namespace = String::from_utf8_lossy(self.namespace);
        let standard = if self.psr4 { "psr-4" } else { "psr-0" };
        format!(
            "Class {class} located in {} does not comply with {standard} autoloading standard (rule: {namespace} => {}). Skipping.",
            relative(path),
            relative(self.base)
        )
    }

    fn matches(&self, class: &[u8], path: &Path) -> bool {
        let relative = path
            .strip_prefix(self.base)
            .expect("scan path within PSR base");
        let bytes = relative.as_os_str().as_encoded_bytes();
        let subpath = match relative.extension() {
            Some(extension) => &bytes[..bytes.len() - extension.as_encoded_bytes().len() - 1],
            None => bytes,
        };
        if self.psr4 {
            // Composer compares the path with the class suffix at the
            // registered namespace's byte offset.
            return class.get(self.namespace.len()..).is_some_and(|rest| {
                rest.iter()
                    .map(|&byte| if byte == b'\\' { b'/' } else { byte })
                    .eq(subpath.iter().copied())
            });
        }
        if !class.starts_with(self.namespace) {
            return false;
        }
        let name = class
            .iter()
            .rposition(|&byte| byte == b'\\')
            .map_or(0, |index| index + 1);
        class
            .iter()
            .enumerate()
            .map(|(index, &byte)| {
                if byte == b'\\' || (index >= name && byte == b'_') {
                    b'/'
                } else {
                    byte
                }
            })
            .eq(subpath.iter().copied())
    }
}

#[derive(Default)]
struct ClassScan {
    scanned: HashSet<PathBuf>,
    classes: BTreeMap<Vec<u8>, Located>,
    duplicates: IndexMap<Vec<u8>, Vec<Located>>,
    violations: IndexMap<PathBuf, Vec<String>>,
}

impl ClassScan {
    fn warn_ambiguity(&self, root: &Path, vendor: &Path, strict: bool) -> bool {
        static IGNORED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new("(?i)(?:^|/)(?:test|fixture|example|stub)s?/").unwrap());
        let relevant = |path: &Path| strict || !IGNORED.is_match(&path.to_string_lossy());
        let mut ambiguous = false;
        for (class, locations) in &self.duplicates {
            let paths: Vec<_> = locations
                .iter()
                .map(|path| path.physical(root, vendor))
                .filter(|path| relevant(path))
                .collect();
            if paths.is_empty() {
                continue;
            }
            let first = self.classes[class].physical(root, vendor);
            let class = String::from_utf8_lossy(class);
            let other = paths
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\", \"");
            if paths.len() == 1 {
                eprintln!(
                    "Warning: Ambiguous class resolution, \"{class}\" was found in both \"{}\" and \"{other}\", the first will be used.",
                    first.display()
                );
            } else {
                eprintln!(
                    "Warning: Ambiguous class resolution, \"{class}\" was found {}x: in \"{}\" and \"{other}\", the first will be used.",
                    paths.len() + 1,
                    first.display()
                );
            }
            ambiguous = true;
        }

        let locations = self
            .classes
            .values()
            .chain(self.duplicates.values().flatten());
        let mut paths: Vec<_> = locations.map(|path| path.physical(root, vendor)).collect();
        paths.sort_unstable();
        paths.dedup();
        let folded: Vec<_> = paths
            .iter()
            .map(|path| path.as_os_str().as_encoded_bytes().to_ascii_lowercase())
            .collect();
        let mut variants = HashMap::<&[u8], (&[u8], Vec<&[u8]>, bool)>::new();
        for (path, key) in paths.iter().zip(&folded) {
            let path_relevant = relevant(path);
            let bytes = path.as_os_str().as_encoded_bytes();
            for end in bytes
                .iter()
                .enumerate()
                .filter_map(|(index, &byte)| (byte == b'/' && index > 0).then_some(index))
                .chain([bytes.len()])
            {
                let prefix = &bytes[..end];
                let (first, others, relevant) =
                    variants
                        .entry(&key[..end])
                        .or_insert((prefix, Vec::new(), false));
                *relevant |= path_relevant;
                if *first != prefix && !others.contains(&prefix) {
                    others.push(prefix);
                }
            }
        }
        let mut collisions: Vec<_> = variants
            .into_iter()
            .filter(|(_, (_, others, relevant))| *relevant && !others.is_empty())
            .collect();
        collisions.sort_unstable_by_key(|(key, _)| *key);
        for (_, (first, paths, _)) in collisions {
            let paths = std::iter::once(first)
                .chain(paths)
                .map(String::from_utf8_lossy)
                .collect::<Vec<_>>()
                .join("\", \"");
            eprintln!(
                "Warning: Ambiguous path casing, \"{paths}\" only differ in casing and merge into one on case-insensitive filesystems (e.g. Windows and macOS), which breaks autoloading there."
            );
            ambiguous = true;
        }
        if ambiguous {
            eprintln!(
                "To resolve ambiguity in classes not under your control you can ignore them by path using exclude-from-classmap"
            );
        }
        ambiguous
    }
}

fn scan_classes(
    path: &Path,
    location: &Located,
    exclude: &[Regex],
    package: &Path,
    psr: Option<&PsrScan<'_>>,
    child: Option<(&fs::DirEntry, &Path)>,
    scan: &mut ClassScan,
) -> Result<()> {
    if psr.is_some_and(|psr| psr.excludes(path)) {
        return Ok(());
    }
    if !exclude.is_empty() {
        let relative = path.strip_prefix(package).unwrap_or(path).to_string_lossy();
        if exclude.iter().any(|rule| rule.is_match(&relative)) {
            return Ok(());
        }
    }
    let info = match child {
        Some((entry, _)) => entry.file_type(),
        None => fs::symlink_metadata(path).map(|metadata| metadata.file_type()),
    };
    let info = match info {
        Ok(info) => info,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // Ordinary children inherit the resolved directory prefix. Resolve links
    // separately so their targets still share the same scanned-file identity.
    let canonical = || match child {
        Some((entry, parent)) if !info.is_symlink() => Ok(parent.join(entry.file_name())),
        _ => path.canonicalize(),
    };
    if info.is_dir() || (path == package && info.is_symlink() && path.is_dir()) {
        let mut entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        if entries.is_empty() {
            return Ok(());
        }
        let canonical = canonical()?;
        entries.sort_unstable_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            if matches!(name.to_str(), Some(".git" | ".hg" | ".svn")) {
                continue;
            }
            let child = Located {
                base: location.base,
                relative: location.relative.join(&name),
            };
            scan_classes(
                &path.join(name),
                &child,
                exclude,
                package,
                psr,
                Some((&entry, &canonical)),
                scan,
            )?;
        }
    } else if matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some("php" | "inc" | "hh")
    ) && (info.is_file() || (info.is_symlink() && path.is_file()))
    {
        let canonical = canonical()?;
        if scan.scanned.contains(&canonical) {
            return Ok(());
        }
        let source = fs::read(path)?;
        let mut found = declared_classes(&source);
        if let Some(psr) = psr {
            let mut rejected = Vec::new();
            found.retain(|class| {
                if psr.matches(class, path) {
                    true
                } else {
                    if !path.starts_with(psr.vendor) {
                        rejected.push(class.clone());
                    }
                    false
                }
            });
            if found.is_empty() && !rejected.is_empty() {
                let warnings = scan.violations.entry(path.to_owned()).or_default();
                warnings.extend(rejected.iter().map(|class| psr.warning(class, path)));
            }
        }
        if psr.is_none() || !found.is_empty() {
            scan.scanned.insert(canonical);
        }
        for class in found {
            match scan.classes.entry(class) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    scan.violations.shift_remove(path);
                    entry.insert(location.clone());
                }
                std::collections::btree_map::Entry::Occupied(entry) if entry.get() != location => {
                    scan.duplicates
                        .entry(entry.key().clone())
                        .or_default()
                        .push(location.clone());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn declared_classes(source: &[u8]) -> Vec<Vec<u8>> {
    let mut lexer = Lexer::new(source);
    let mut tokens = std::iter::from_fn(|| lexer.next_token())
        .filter(|token| !token.is_trivia())
        .peekable();
    let mut classes = Vec::new();
    let mut namespace = &b""[..];
    let mut namespace_depth = 0;
    let mut depth = 0usize;
    let mut previous = None;

    while let Some(token) = tokens.next() {
        match token.kind {
            Token::Namespace if depth == 0 => {
                let name = match tokens.peek() {
                    Some(next) if matches!(next.kind, Token::String | Token::NameQualified) => {
                        tokens.next().expect("peeked namespace").text(source)
                    }
                    _ => &b""[..],
                };
                match tokens.peek().map(|token| token.kind) {
                    Some(Token::Char(b'{')) => {
                        namespace = name;
                        namespace_depth = depth + 1;
                    }
                    Some(Token::Char(b';')) => {
                        namespace = name;
                        namespace_depth = 0;
                    }
                    _ => {}
                }
            }
            Token::Class | Token::Interface | Token::Trait | Token::Enum
                if !matches!(
                    previous,
                    Some(
                        Token::PaamayimNekudotayim
                            | Token::ObjectOperator
                            | Token::NullsafeObjectOperator
                            | Token::New
                            | Token::Function
                    )
                ) =>
            {
                if let Some(next) = tokens.peek().filter(|next| next.kind == Token::String) {
                    let name = next.text(source);
                    classes.push(if namespace.is_empty() {
                        name.to_vec()
                    } else {
                        [namespace, b"\\", name].concat()
                    });
                }
            }
            Token::Char(b'{') | Token::CurlyOpen | Token::DollarOpenCurlyBraces => depth += 1,
            Token::Char(b'}') => {
                if namespace_depth == depth {
                    namespace = b"";
                    namespace_depth = 0;
                }
                depth = depth.saturating_sub(1);
            }
            Token::HaltCompiler
                if depth == namespace_depth
                    && !matches!(
                        previous,
                        Some(
                            Token::PaamayimNekudotayim
                                | Token::ObjectOperator
                                | Token::NullsafeObjectOperator
                                | Token::Function
                        )
                    ) =>
            {
                break;
            }
            _ => {}
        }
        previous = Some(token.kind);
    }
    classes
}

fn sort_packages(packages: &[Package]) -> Vec<&Package> {
    let names: HashMap<_, _> = packages
        .iter()
        .enumerate()
        .map(|(index, package)| (package.name.as_str(), index))
        .collect();
    let mut users = vec![Vec::new(); packages.len()];
    for (index, package) in packages.iter().enumerate() {
        if let Some(requires) = package.metadata.get("require").and_then(Value::as_object) {
            for dependency in requires.keys() {
                if let Some(&target) = names.get(dependency.as_str()) {
                    users[target].push(index);
                }
            }
        }
    }
    let mut weights = vec![None; packages.len()];
    let mut visiting = vec![false; packages.len()];
    for index in 0..packages.len() {
        importance(index, &users, &mut weights, &mut visiting);
    }
    let mut ordered: Vec<_> = packages.iter().enumerate().collect();
    ordered.sort_by(|(a, left), (b, right)| {
        weights[*a].cmp(&weights[*b]).then_with(|| {
            php_engine::builtins::string::strnatcmp_ex(
                left.name.as_bytes(),
                right.name.as_bytes(),
                true,
            )
            .cmp(&0)
        })
    });
    ordered.into_iter().map(|(_, package)| package).collect()
}

fn importance(
    index: usize,
    users: &[Vec<usize>],
    weights: &mut [Option<i64>],
    visiting: &mut [bool],
) -> i64 {
    if let Some(weight) = weights[index] {
        return weight;
    }
    if visiting[index] {
        return 0;
    }
    visiting[index] = true;
    let mut weight = 0_i64;
    for &user in &users[index] {
        weight =
            weight.saturating_add(importance(user, users, weights, visiting).saturating_sub(1));
    }
    visiting[index] = false;
    weights[index] = Some(weight);
    weight
}
