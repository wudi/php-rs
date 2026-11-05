//! Workspace index: a compact projection of every known file, plus name-keyed
//! lookup maps. Open documents are inserted as they are analysed; closed files
//! are parsed on demand in bounded batches.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::resolve::{name_text, split_last};
use super::{
    CallSite, Decl, DeclKind, FileAnalysis, Heritage, HeritageKind, MemberKind, MemberRef, NameRef,
    NsContext, RefKind, SyntaxError,
};
use crate::config::Config;

/// Whether `path` lives under a `vendor` directory (dependency tier).
pub fn is_vendor(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "vendor")
}

pub struct FileIndex {
    pub path: PathBuf,
    pub vendor: bool,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub parse_error: Option<SyntaxError>,
    pub contexts: Vec<NsContext>,
    pub decls: Vec<Decl>,
    pub name_refs: Vec<NameRef>,
    pub member_refs: Vec<MemberRef>,
    pub calls: Vec<CallSite>,
    pub heritage: Vec<Heritage>,
    pub dynamic_classes: Vec<String>,
}

impl FileIndex {
    pub fn new(
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        analysis: FileAnalysis,
    ) -> Self {
        Self {
            path,
            vendor,
            len,
            modified,
            parse_error: analysis.parse_error,
            contexts: analysis.contexts,
            decls: analysis.decls,
            name_refs: analysis.name_refs,
            member_refs: analysis.member_refs,
            calls: analysis.calls,
            heritage: analysis.heritage,
            dynamic_classes: analysis.dynamic_classes,
        }
    }

    pub fn is_stale(&self, len: u64, modified: Option<SystemTime>) -> bool {
        self.len != len || self.modified != modified
    }
}

/// A record inside a file. `index` points into that file's declaration,
/// reference, call-site or heritage list, matching the key space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclLocation {
    pub path: PathBuf,
    pub index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Class(String),
    /// heritage edges of a child class
    Parent(String),
    Function(String),
    Constant(String),
    Member(String),
    Ref(&'static str, String),
    Call(String),
    Subclass(String),
}

pub struct WorkspaceIndex {
    pub root: Option<PathBuf>,
    files: HashMap<PathBuf, FileIndex>,
    file_keys: HashMap<PathBuf, Vec<Key>>,
    keys: HashMap<Key, Vec<DeclLocation>>,
    pending: VecDeque<(PathBuf, bool)>,
    pub overflowed: bool,
    /// Bumped whenever a file enters or leaves the index, so caches that
    /// depend on cross-file resolution can notice.
    epoch: u64,
}

impl WorkspaceIndex {
    pub fn new() -> Self {
        Self {
            root: None,
            files: HashMap::new(),
            file_keys: HashMap::new(),
            keys: HashMap::new(),
            pending: VecDeque::new(),
            overflowed: false,
            epoch: 0,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn with_root(root: PathBuf, config: &Config) -> Self {
        let mut index = Self::new();
        index.set_root(root, config);
        index
    }

    pub fn set_root(&mut self, root: PathBuf, config: &Config) {
        self.clear();
        self.root = Some(root.clone());
        self.add_root(&root, config);
    }

    /// Drops every file and queued path, keeping no root.
    pub fn clear(&mut self) {
        self.files.clear();
        self.file_keys.clear();
        self.keys.clear();
        self.pending.clear();
        self.root = None;
        self.overflowed = false;
    }

    /// Queues the PHP files under `root`. Files already indexed are skipped
    /// when their batch runs, so adding an overlapping root is harmless.
    pub fn add_root(&mut self, root: &Path, config: &Config) {
        let (files, truncated) = collect_files(root, config);
        self.overflowed |= truncated;
        self.pending.extend(files);
    }

    /// Drops every file and queued path under `root`.
    pub fn remove_root(&mut self, root: &Path) {
        let paths: Vec<PathBuf> = self
            .files
            .keys()
            .filter(|path| path.starts_with(root))
            .cloned()
            .collect();
        for path in paths {
            self.remove(&path);
        }
        self.pending.retain(|(path, _)| !path.starts_with(root));
    }

    pub fn files(&self) -> impl Iterator<Item = &FileIndex> {
        self.files.values()
    }

    pub fn file(&self, path: &Path) -> Option<&FileIndex> {
        self.files.get(path)
    }

    pub fn is_indexed(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn index_file(
        &mut self,
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        analysis: FileAnalysis,
    ) {
        self.remove(&path);
        let file = FileIndex::new(path.clone(), vendor, len, modified, analysis);

        let mut entries: Vec<(Key, usize)> = Vec::new();
        for (index, decl) in file.decls.iter().enumerate() {
            if file.vendor
                && !(decl.kind.is_class_like()
                    || decl.kind.is_member()
                    || matches!(decl.kind, DeclKind::Function | DeclKind::Constant))
            {
                continue;
            }
            entries.push((decl_key(decl), index));
        }
        if !file.vendor {
            for (index, reference) in file.name_refs.iter().enumerate() {
                entries.push((
                    Key::Ref(
                        ref_kind_key(reference.kind),
                        ref_name_key(reference.kind, name_text(&reference.name)),
                    ),
                    index,
                ));
            }
            for (index, call) in file.calls.iter().enumerate() {
                entries.push((Key::Call(call_name(call).to_lowercase()), index));
            }
        }
        for (index, heritage) in file.heritage.iter().enumerate() {
            entries.push((Key::Subclass(heritage.parent.clone()), index));
            entries.push((Key::Parent(heritage.child.clone()), index));
        }

        let mut keys = Vec::with_capacity(entries.len());
        for (key, index) in entries {
            if !keys.contains(&key) {
                keys.push(key.clone());
            }
            self.keys.entry(key).or_default().push(DeclLocation {
                path: path.clone(),
                index,
            });
        }
        self.files.insert(path.clone(), file);
        self.file_keys.insert(path, keys);
    }

    pub fn remove(&mut self, path: &Path) {
        self.epoch += 1;
        if let Some(keys) = self.file_keys.remove(path) {
            for key in keys {
                if let Some(locations) = self.keys.get_mut(&key) {
                    locations.retain(|location| location.path != path);
                    if locations.is_empty() {
                        self.keys.remove(&key);
                    }
                }
            }
        }
        self.files.remove(path);
    }

    /// Indexes pending files until `budget` is spent, returning how many ran.
    pub fn index_batch(&mut self, budget: Duration, config: &Config) -> usize {
        let started = std::time::Instant::now();
        let mut count = 0;
        while let Some((path, vendor)) = self.pending.pop_front() {
            if started.elapsed() >= budget || count >= 64 {
                self.pending.push_front((path, vendor));
                break;
            }
            if self.files.contains_key(&path) {
                continue;
            }
            if let Some((len, modified, analysis)) = read_analysis(&path, config) {
                self.index_file(path, vendor, len, modified, analysis);
                count += 1;
            }
        }
        count
    }

    fn locations(&self, key: &Key) -> Vec<DeclLocation> {
        self.keys.get(key).cloned().unwrap_or_default()
    }

    pub fn decl(&self, location: &DeclLocation) -> Option<&Decl> {
        self.files.get(&location.path)?.decls.get(location.index)
    }

    pub fn heritage_at(&self, location: &DeclLocation) -> Option<&Heritage> {
        self.files.get(&location.path)?.heritage.get(location.index)
    }

    /// The named reference at a location returned by [`Self::reference_locations`].
    pub fn name_ref_at(&self, location: &DeclLocation) -> Option<&NameRef> {
        self.files
            .get(&location.path)?
            .name_refs
            .get(location.index)
    }

    /// The call site at a location returned by [`Self::call_locations`].
    pub fn call_site_at(&self, location: &DeclLocation) -> Option<&CallSite> {
        self.files.get(&location.path)?.calls.get(location.index)
    }

    /// The member reference at a location into a file's member-reference list.
    pub fn member_ref_at(&self, location: &DeclLocation) -> Option<&MemberRef> {
        self.files
            .get(&location.path)?
            .member_refs
            .get(location.index)
    }

    pub fn file_for(&self, location: &DeclLocation) -> Option<&FileIndex> {
        self.files.get(&location.path)
    }

    pub fn class_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Class(fqn.to_lowercase()))
    }

    pub fn function_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Function(fqn.to_lowercase()))
    }

    pub fn constant_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Constant(fqn.to_owned()))
    }

    /// Members declared directly on `class` (lowercase FQN).
    pub fn member_decls(&self, class: &str, kind: MemberKind, name: &str) -> Vec<DeclLocation> {
        let name_key = match kind {
            MemberKind::Method => name.to_lowercase(),
            _ => name.to_owned(),
        };
        let prefix = match kind {
            MemberKind::Method => "method",
            MemberKind::Property => "property",
            MemberKind::ClassConst => "const",
        };
        self.locations(&Key::Member(format!(
            "{prefix}:{}::{name_key}",
            class.to_lowercase()
        )))
    }

    /// References written with `name` (case according to the reference kind).
    pub fn reference_locations(&self, kind: RefKind, name: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Ref(ref_kind_key(kind), ref_name_key(kind, name)))
    }

    pub fn call_locations(&self, name: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Call(name.to_lowercase()))
    }

    pub fn subclass_locations(&self, parent: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Subclass(parent.to_lowercase()))
    }

    /// Direct parents (extends and implements), resolved lowercase FQNs.
    pub fn parents(&self, class_lower: &str) -> Vec<String> {
        let mut parents: Vec<String> = self
            .locations(&Key::Parent(class_lower.to_lowercase()))
            .iter()
            .filter_map(|location| self.heritage_at(location))
            .filter(|edge| matches!(edge.kind, HeritageKind::Extends | HeritageKind::Implements))
            .map(|edge| edge.parent.clone())
            .collect();
        if let Some(builtin) = super::builtins::class(class_lower) {
            for parent in builtin.extends.iter().chain(builtin.implements.iter()) {
                parents.push((*parent).to_owned());
            }
        }
        parents.sort();
        parents.dedup();
        parents
    }

    /// Every ancestor, nearest first.
    pub fn ancestors(&self, class_lower: &str) -> Vec<String> {
        let mut result: Vec<String> = Vec::new();
        let mut queue: VecDeque<String> = VecDeque::from([class_lower.to_owned()]);
        while let Some(current) = queue.pop_front() {
            for parent in self.parents(&current) {
                if parent != class_lower && !result.contains(&parent) {
                    result.push(parent.clone());
                    queue.push_back(parent);
                }
            }
        }
        result
    }

    /// Traits used by a class, resolved lowercase FQNs.
    pub fn traits(&self, class_lower: &str) -> Vec<String> {
        self.locations(&Key::Parent(class_lower.to_lowercase()))
            .iter()
            .filter_map(|location| self.heritage_at(location))
            .filter(|edge| edge.kind == HeritageKind::UsesTrait)
            .map(|edge| edge.parent.clone())
            .collect()
    }

    /// Class name for hover, preferring the declared spelling.
    pub fn class_display_name(&self, class_lower: &str) -> Option<String> {
        if let Some(location) = self.class_decls(class_lower).first() {
            if let Some(decl) = self.decl(location) {
                return Some(decl.fqn.clone());
            }
        }
        super::builtins::class(class_lower).map(|class| class.fqn.to_owned())
    }
}

impl Default for WorkspaceIndex {
    fn default() -> Self {
        Self::new()
    }
}

fn decl_key(decl: &Decl) -> Key {
    match decl.kind {
        DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
            Key::Class(decl.fqn.to_lowercase())
        }
        DeclKind::Function => Key::Function(decl.fqn.to_lowercase()),
        DeclKind::Constant => Key::Constant(decl.fqn.clone()),
        DeclKind::Method => Key::Member(format!(
            "method:{}::{}",
            decl.container.clone().unwrap_or_default(),
            decl.name.to_lowercase()
        )),
        DeclKind::Property => Key::Member(format!(
            "property:{}::{}",
            decl.container.clone().unwrap_or_default(),
            decl.name
        )),
        DeclKind::ClassConst | DeclKind::EnumCase => Key::Member(format!(
            "const:{}::{}",
            decl.container.clone().unwrap_or_default(),
            decl.name
        )),
    }
}

fn ref_kind_key(kind: RefKind) -> &'static str {
    match kind {
        RefKind::Class => "c",
        RefKind::Function => "f",
        RefKind::Const => "k",
    }
}

fn ref_name_key(kind: RefKind, name: &str) -> String {
    let last = split_last(name).1;
    if kind == RefKind::Const {
        last.to_owned()
    } else {
        last.to_lowercase()
    }
}

fn call_name(call: &CallSite) -> String {
    match &call.target {
        super::CallTarget::Function(name) => name_text(name).to_owned(),
        super::CallTarget::Method { name, .. } => name.clone(),
        super::CallTarget::Constructor { class } => split_last(class).1.to_owned(),
    }
}

fn read_analysis(path: &Path, config: &Config) -> Option<(u64, Option<SystemTime>, FileAnalysis)> {
    let metadata = std::fs::metadata(path).ok()?;
    let len = metadata.len();
    if len > config.max_file_size {
        return None;
    }
    let source = std::fs::read(path).ok()?;
    let analysis = super::analyze(&source, config.short_open_tag);
    Some((len, metadata.modified().ok(), analysis))
}

pub fn is_php_file(path: &Path, extensions: &[String]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.iter().any(|known| known == extension))
}

/// Walks `root` honouring `.gitignore` and the configured exclusions.
/// Returns `(path, vendor)` pairs and whether the file cap was hit.
fn collect_files(root: &Path, config: &Config) -> (Vec<(PathBuf, bool)>, bool) {
    let mut files = Vec::new();
    let mut truncated = false;
    let exclude = config.exclude.clone();
    let extensions = config.extensions.clone();
    let index_vendor = config.index_vendor;
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            let name = entry.file_name().to_string_lossy();
            if exclude.iter().any(|excluded| name == excluded.as_str()) {
                return false;
            }
            // `vendor/` is usually gitignored; it gets its own walk below.
            if name == "vendor" && entry.file_type().is_some_and(|t| t.is_dir()) {
                return false;
            }
            let _ = index_vendor;
            true
        })
        .build();
    for entry in walker.flatten() {
        if files.len() >= config.max_index_files {
            truncated = true;
            break;
        }
        let path = entry.path();
        if !entry.file_type().is_some_and(|kind| kind.is_file()) || !is_php_file(path, &extensions)
        {
            continue;
        }
        files.push((path.to_path_buf(), is_vendor(path)));
    }
    if config.index_vendor && !truncated {
        let vendor_root = root.join("vendor");
        if vendor_root.is_dir() {
            let walker = ignore::WalkBuilder::new(&vendor_root)
                .standard_filters(false)
                .hidden(false)
                .follow_links(false)
                .build();
            for entry in walker.flatten() {
                if files.len() >= config.max_index_files {
                    truncated = true;
                    break;
                }
                let path = entry.path();
                if entry.file_type().is_some_and(|kind| kind.is_file())
                    && is_php_file(path, &extensions)
                {
                    files.push((path.to_path_buf(), true));
                }
            }
        }
    }
    (files, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_source(index: &mut WorkspaceIndex, name: &str, source: &str) {
        let analysis = super::super::analyze(source.as_bytes(), true);
        index.index_file(
            PathBuf::from(name),
            false,
            source.len() as u64,
            None,
            analysis,
        );
    }

    #[test]
    fn finds_declarations_and_references() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "a.php",
            "<?php\nnamespace App;\nuse Vendor\\Lib\\Base;\nclass Service extends Base { public function run() {} }\n",
        );
        index_source(
            &mut index,
            "b.php",
            "<?php\nnamespace App;\nfunction go(Service $s) { $s->run(); }\n",
        );
        let classes = index.class_decls("app\\service");
        assert_eq!(classes.len(), 1);
        assert_eq!(index.decl(&classes[0]).unwrap().name, "Service");
        assert_eq!(index.parents("app\\service"), ["vendor\\lib\\base"]);
        assert_eq!(index.subclass_locations("vendor\\lib\\base").len(), 1);

        let references = index.reference_locations(RefKind::Class, "Service");
        assert_eq!(references.len(), 1);
        assert_eq!(index.decl(&references[0]).unwrap().kind, DeclKind::Function);

        let methods = index.member_decls("app\\service", MemberKind::Method, "Run");
        assert_eq!(methods.len(), 1);
        let calls = index.call_locations("run");
        assert_eq!(calls.len(), 1);
        let callee = index.file_for(&calls[0]).unwrap().calls[calls[0].index].clone();
        let _ = callee;
    }

    #[test]
    fn reindexing_replaces_old_keys() {
        let mut index = WorkspaceIndex::new();
        index_source(&mut index, "a.php", "<?php class One {}");
        assert_eq!(index.class_decls("one").len(), 1);
        index_source(&mut index, "a.php", "<?php class Two {}");
        assert!(index.class_decls("one").is_empty());
        assert_eq!(index.class_decls("two").len(), 1);
    }

    #[test]
    fn ancestors_follow_extends_and_interfaces() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "a.php",
            "<?php\nclass A {}\nclass B extends A {}\nclass C extends B {}\n",
        );
        let ancestors = index.ancestors("c");
        assert_eq!(ancestors, ["b", "a"]);
        assert!(
            index
                .parents("jsonexception")
                .contains(&"exception".to_owned())
        );
    }

    #[test]
    fn walker_respects_extensions_and_excludes() {
        let root = std::env::temp_dir().join(format!("php-ls-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("vendor/pkg")).unwrap();
        std::fs::create_dir_all(root.join("vend/x")).unwrap();
        std::fs::write(root.join("src/a.php"), "<?php").unwrap();
        std::fs::write(root.join("src/b.txt"), "x").unwrap();
        std::fs::write(root.join(".git/c.php"), "<?php").unwrap();
        std::fs::write(root.join("vendor/pkg/d.php"), "<?php").unwrap();
        std::fs::write(root.join("vend/x/e.php"), "<?php").unwrap();
        let (files, truncated) = collect_files(&root, &Config::default());
        let paths: Vec<String> = files
            .iter()
            .map(|(path, _)| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(paths.contains(&"src/a.php".to_owned()));
        assert!(!paths.contains(&"src/b.txt".to_owned()));
        assert!(!paths.iter().any(|path| path.starts_with(".git")));
        assert!(
            files
                .iter()
                .any(|(path, vendor)| *vendor && path.ends_with("d.php")),
            "collected: {paths:?}"
        );
        assert!(!truncated);
        let _ = std::fs::remove_dir_all(&root);
    }
}
