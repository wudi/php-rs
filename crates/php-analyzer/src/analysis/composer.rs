//! Static Composer path hints for the background scan. A hint changes the
//! queue order only, and the indexed declaration still determines identity.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use php_ast::{BinOp, Expr, ExprKind, MagicConst, StmtKind};

use super::resolve::split_last;
use crate::config::Config;

#[derive(Default)]
pub(crate) struct ComposerHints {
    classmap: HashMap<String, Vec<PathBuf>>,
    prefixes: Vec<Prefix>,
    pub(crate) files: HashSet<PathBuf>,
}

struct Prefix {
    name: String,
    dirs: Vec<PathBuf>,
    psr0: bool,
}

#[derive(Default)]
pub(crate) struct ComposerPriority<'a> {
    classmap: HashSet<&'a Path>,
    prefixes: HashMap<&'a str, Vec<(&'a Path, String)>>,
}

impl ComposerHints {
    pub(crate) fn load(roots: &[PathBuf], config: &Config) -> Self {
        let mut hints = Self::default();
        for root in roots {
            if let Some(manifest) = read_metadata(&root.join("composer.json"), config)
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            {
                for section in ["autoload", "autoload-dev"] {
                    for (name, psr0) in [("psr-4", false), ("psr-0", true)] {
                        if let Some(mapping) = manifest[section][name].as_object() {
                            for (prefix, value) in mapping {
                                let dirs = value
                                    .as_array()
                                    .map(Vec::as_slice)
                                    .unwrap_or(std::slice::from_ref(value));
                                let dirs = dirs
                                    .iter()
                                    .filter_map(serde_json::Value::as_str)
                                    .map(|dir| normalize(root.join(dir)))
                                    .collect();
                                hints.add_prefix(prefix, dirs, psr0);
                            }
                        }
                    }
                    if let Some(files) = manifest[section]["files"].as_array() {
                        hints.files.extend(
                            files
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .map(|file| normalize(root.join(file))),
                        );
                    }
                }
            }
            if !config.index_vendor {
                continue;
            }
            let generated = root.join("vendor/composer");
            for (class, paths) in generated_map(&generated.join("autoload_classmap.php"), config) {
                hints
                    .classmap
                    .entry(class.to_ascii_lowercase())
                    .or_default()
                    .extend(paths);
            }
            for (name, psr0) in [
                ("autoload_psr4.php", false),
                ("autoload_namespaces.php", true),
            ] {
                for (prefix, dirs) in generated_map(&generated.join(name), config) {
                    hints.add_prefix(&prefix, dirs, psr0);
                }
            }
            for (_, files) in generated_map(&generated.join("autoload_files.php"), config) {
                hints.files.extend(files);
            }
        }
        hints
    }

    fn add_prefix(&mut self, name: &str, dirs: Vec<PathBuf>, psr0: bool) {
        if !dirs.is_empty() && (psr0 || name.is_empty() || name.ends_with('\\')) {
            self.prefixes.push(Prefix {
                name: name.to_ascii_lowercase(),
                dirs,
                psr0,
            });
        }
    }

    pub(crate) fn priority<'a>(
        &'a self,
        classes: impl IntoIterator<Item = &'a String>,
    ) -> ComposerPriority<'a> {
        let mut priority = ComposerPriority::default();
        for class in classes {
            if let Some(paths) = self.classmap.get(class) {
                priority.classmap.extend(paths.iter().map(PathBuf::as_path));
            }
            let (_, stem) = split_last(class);
            for prefix in &self.prefixes {
                let Some(suffix) = class.strip_prefix(&prefix.name) else {
                    continue;
                };
                let relative = if prefix.psr0 {
                    let (namespace, name) = split_last(class);
                    let mut path = namespace.replace('\\', std::path::MAIN_SEPARATOR_STR);
                    if !path.is_empty() {
                        path.push(std::path::MAIN_SEPARATOR);
                    }
                    path.push_str(&name.replace('_', std::path::MAIN_SEPARATOR_STR));
                    path
                } else {
                    if suffix.is_empty() {
                        continue;
                    }
                    suffix.replace('\\', std::path::MAIN_SEPARATOR_STR)
                };
                let bucket = priority
                    .prefixes
                    .entry(if prefix.psr0 {
                        stem.rsplit('_').next().unwrap_or(stem)
                    } else {
                        stem
                    })
                    .or_default();
                let relative = format!("{relative}.php");
                bucket.extend(
                    prefix
                        .dirs
                        .iter()
                        .map(|dir| (dir.as_path(), relative.clone())),
                );
            }
        }
        priority
    }
}

impl ComposerPriority<'_> {
    pub(crate) fn stems(&self) -> impl Iterator<Item = Cow<'_, str>> {
        self.prefixes.keys().copied().map(Cow::Borrowed).chain(
            self.classmap
                .iter()
                .filter_map(|path| path.file_stem()?.to_str())
                .map(|stem| Cow::Owned(stem.to_ascii_lowercase())),
        )
    }

    pub(crate) fn classmap(&self, path: &Path) -> bool {
        self.classmap.contains(path)
    }

    pub(crate) fn prefix(&self, path: &Path, stem: &str) -> bool {
        self.prefixes.get(stem).is_some_and(|mappings| {
            mappings.iter().any(|(dir, relative)| {
                path.strip_prefix(dir)
                    .ok()
                    .and_then(Path::to_str)
                    .is_some_and(|path| path.eq_ignore_ascii_case(relative))
            })
        })
    }
}

pub(crate) fn normalize(path: PathBuf) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            part => clean.push(part.as_os_str()),
        }
    }
    clean
}

fn read_metadata(path: &Path, config: &Config) -> Option<Vec<u8>> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let limit = config.max_file_size.min(2 * 1024 * 1024);
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn generated_map(path: &Path, config: &Config) -> Vec<(String, Vec<PathBuf>)> {
    read_metadata(path, config)
        .and_then(|source| parse_generated_map(path, &source))
        .unwrap_or_default()
}

fn parse_generated_map(path: &Path, source: &[u8]) -> Option<Vec<(String, Vec<PathBuf>)>> {
    let directory = path.parent()?;
    let ast = php_parser::parse_with(source, false).ok()?;
    let (last, prelude) = ast.split_last()?;
    let StmtKind::Return(Some(Expr {
        kind: ExprKind::Array(_, entries),
        ..
    })) = &last.kind
    else {
        return None;
    };
    let mut vars = HashMap::new();
    for stmt in prelude {
        let StmtKind::Expr(Expr {
            kind: ExprKind::Assign(left, right),
            ..
        }) = &stmt.kind
        else {
            return None;
        };
        let ExprKind::Var(name) = &left.kind else {
            return None;
        };
        let value = static_path(right, directory, &vars, 0)?;
        vars.insert(name.as_slice(), value);
    }
    Some(
        entries
            .iter()
            .flatten()
            .filter_map(|entry| {
                if entry.by_ref || entry.unpack {
                    return None;
                }
                let ExprKind::Str(key) = &entry.key.as_ref()?.kind else {
                    return None;
                };
                let paths: Vec<_> = match &entry.value.kind {
                    ExprKind::Array(_, values) => values
                        .iter()
                        .flatten()
                        .filter(|entry| !entry.by_ref && !entry.unpack && entry.key.is_none())
                        .filter_map(|entry| static_path(&entry.value, directory, &vars, 0))
                        .collect(),
                    _ => vec![static_path(&entry.value, directory, &vars, 0)?],
                };
                let paths = paths
                    .into_iter()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .map(normalize)
                    .collect();
                Some((String::from_utf8(key.clone()).ok()?, paths))
            })
            .collect(),
    )
}

fn static_path(
    expr: &Expr,
    directory: &Path,
    vars: &HashMap<&[u8], String>,
    depth: u8,
) -> Option<String> {
    if depth == 16 {
        return None;
    }
    let nested = |expr| static_path(expr, directory, vars, depth + 1);
    match &expr.kind {
        ExprKind::Str(bytes) => String::from_utf8(bytes.clone()).ok(),
        ExprKind::Magic(MagicConst::Dir) => Some(directory.to_str()?.to_owned()),
        ExprKind::Var(name) => vars.get(name.as_slice()).cloned(),
        ExprKind::Parenthesized(inner) => nested(inner),
        ExprKind::Binary(BinOp::Concat, left, right) => {
            let mut result = nested(left)?;
            result.push_str(&nested(right)?);
            Some(result)
        }
        ExprKind::Call(callee, Some(args)) => {
            let ExprKind::Name(name) = &callee.kind else {
                return None;
            };
            let [arg] = args.as_slice() else {
                return None;
            };
            if !name.text.eq_ignore_ascii_case(b"dirname") || arg.name.is_some() || arg.unpack {
                return None;
            }
            let path = nested(&arg.value)?;
            Some(Path::new(&path).parent()?.to_str()?.to_owned())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_generated_path_expressions_without_running_php() {
        let root = std::env::temp_dir().join("php-analyzer-composer-map");
        let map = root.join("vendor/composer/autoload_classmap.php");
        let source = br"<?php
$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);
return [
    'Library\\Exception' => $vendorDir . '/library/../library/exceptions.php',
    'App\\' => [$baseDir . '/src', $vendorDir . '/app/src'],
    'Dynamic' => getenv('SOME_PATH'),
];";
        assert_eq!(
            parse_generated_map(&map, source).unwrap(),
            [
                (
                    r"Library\Exception".to_owned(),
                    vec![root.join("vendor/library/exceptions.php")]
                ),
                (
                    r"App\".to_owned(),
                    vec![root.join("src"), root.join("vendor/app/src")]
                ),
            ]
        );
        assert!(parse_generated_map(&map, b"<?php require 'unknown.php'; return [];").is_none());
    }

    #[test]
    fn psr_mappings_match_paths_instead_of_only_filenames() {
        let mut hints = ComposerHints::default();
        hints.add_prefix(r"App\", vec!["project/src".into()], false);
        hints.add_prefix("Legacy_", vec!["project/lib".into()], true);
        let classes = HashSet::from([
            r"app\http\request".to_owned(),
            "legacy_http_client".to_owned(),
        ]);
        let priority = hints.priority(&classes);
        assert!(priority.prefix(Path::new("project/src/Http/Request.php"), "request"));
        assert!(!priority.prefix(Path::new("project/tests/Http/Request.php"), "request"));
        assert!(priority.prefix(Path::new("project/lib/Legacy/Http/Client.php"), "client"));
    }
}
