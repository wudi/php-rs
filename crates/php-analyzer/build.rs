//! Generates the builtin symbol table from the pinned declaration stubs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};

use php_ast::{
    Attribute, ClassDecl, ClassKind, ConstItem, Expr, ExprKind, FuncDecl, Member, Modifiers, Name,
    Param, Span, Stmt, StmtKind, Type,
};

#[path = "src/php_version.rs"]
pub mod php_version;
use php_version::{Minor, PhpVersion, SUPPORTED};

#[derive(PartialEq, Eq, Hash)]
struct Function {
    name: String,
    fqn: String,
    params: String,
    return_type: Option<String>,
    doc: Option<String>,
    deprecated: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct Class {
    name: String,
    fqn: String,
    kind: &'static str,
    deprecated: bool,
    extends: Vec<String>,
    implements: Vec<String>,
    members: Vec<MemberEntry>,
}

#[derive(PartialEq, Eq, Hash)]
enum MemberEntry {
    Method {
        name: String,
        detail: String,
        params: String,
        return_type: Option<String>,
        doc: Option<String>,
        is_static: bool,
        deprecated: bool,
    },
    Property {
        name: String,
        detail: String,
        doc: Option<String>,
    },
    Constant {
        name: String,
        detail: String,
        doc: Option<String>,
        deprecated: bool,
    },
    EnumCase {
        name: String,
        doc: Option<String>,
        deprecated: bool,
    },
}

#[derive(PartialEq, Eq, Hash)]
struct Constant {
    name: String,
    fqn: String,
    detail: String,
    doc: Option<String>,
    deprecated: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct SourceLocation {
    file: String,
    line: u32,
    parameters: Vec<(String, u32, u32, u32)>,
}

#[derive(Default)]
struct VersionTables {
    functions: Vec<Function>,
    classes: Vec<Class>,
    constants: Vec<Constant>,
    locations: BTreeMap<String, SourceLocation>,
}

struct Pool<T>(HashMap<T, u16>);

impl<T: Eq + Hash> Pool<T> {
    fn ids(&mut self, values: impl IntoIterator<Item = T>) -> Vec<u16> {
        values
            .into_iter()
            .map(|value| {
                let next = self.0.len();
                *self
                    .0
                    .entry(value)
                    .or_insert_with(|| u16::try_from(next).expect("builtin pool exceeds u16 IDs"))
            })
            .collect()
    }

    fn records(self) -> Vec<T> {
        let mut entries: Vec<_> = self.0.into_iter().collect();
        entries.sort_unstable_by_key(|(_, id)| *id);
        entries.into_iter().map(|(value, _)| value).collect()
    }
}

const RESERVED_NAME_PREFIX: &str = "__php_analyzer_";

struct StubSource<'a> {
    original: &'a str,
    file: &'a str,
    inserted_prefixes: Vec<usize>,
    line_starts: Vec<usize>,
    php: Minor,
    php_doc_versions: bool,
}

impl StubSource<'_> {
    fn original_offset(&self, offset: u32) -> usize {
        let offset = offset as usize;
        let insertions = self
            .inserted_prefixes
            .partition_point(|start| *start < offset);
        offset - insertions * RESERVED_NAME_PREFIX.len()
    }

    fn line_prefix(&self, offset: u32) -> (u32, &str) {
        let offset = self.original_offset(offset);
        let line = self.line_starts.partition_point(|start| *start <= offset) - 1;
        (line as u32, &self.original[self.line_starts[line]..offset])
    }

    fn preceding_doc(&self, offset: u32) -> Option<&[u8]> {
        let text = self.original[..self.original_offset(offset)].trim_end();
        let (prefix, comment) = text.strip_suffix("*/")?.rsplit_once("/*")?;
        (comment.starts_with('*') && !comment.contains("*/"))
            .then(|| &text.as_bytes()[prefix.len()..])
    }
}

fn hash_index_inputs(path: &Path, fingerprint: &mut DefaultHasher) {
    if path.is_dir() {
        let mut children: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        children.sort();
        for child in children {
            hash_index_inputs(&child, fingerprint);
        }
    } else {
        path.file_name().hash(fingerprint);
        std::fs::read(path).unwrap().hash(fingerprint);
    }
}

fn stub_paths(dir: &Path, prefix: &str, files: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        let kind = entry.file_type()?;
        if name.starts_with('.')
            || (prefix.is_empty() && matches!(name, "meta" | "superglobals" | "tests"))
        {
            continue;
        }
        if kind.is_dir() {
            stub_paths(&entry.path(), &format!("{prefix}{name}/"), files)?;
        } else if kind.is_file() && !prefix.is_empty() && name.ends_with(".php") {
            files.push(format!("{prefix}{name}"));
        }
    }
    Ok(())
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let stub_dir = manifest.join("third_party/phpstorm-stubs");
    println!("cargo:rerun-if-changed={}", stub_dir.display());
    let mut files = Vec::new();
    if !stub_dir.join("PhpStormStubsMap.php").is_file() {
        panic!(
            "php-analyzer needs the builtin stubs submodule. Run `git submodule update --init` from the repository root."
        );
    }
    stub_paths(&stub_dir, "", &mut files)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", stub_dir.display()));
    files.sort();
    let mut index_fingerprint = DefaultHasher::new();
    for input in [
        "src",
        "build.rs",
        "Cargo.toml",
        "../../Cargo.lock",
        "../php-ast",
        "../php-lexer",
        "../php-parser",
    ] {
        let path = manifest.join(input);
        println!("cargo:rerun-if-changed={}", path.display());
        hash_index_inputs(&path, &mut index_fingerprint);
    }

    let mut tables: Vec<_> = SUPPORTED.iter().map(|_| VersionTables::default()).collect();
    let mut failures = Vec::new();

    for file in &files {
        let path = stub_dir.join(file);
        let raw = std::fs::read(&path).unwrap();
        file.hash(&mut index_fingerprint);
        raw.hash(&mut index_fingerprint);
        let original = std::str::from_utf8(&raw).unwrap();
        let (src, inserted_prefixes) = sentinel_reserved_names(original);
        let mut stub = StubSource {
            original,
            file,
            inserted_prefixes,
            line_starts: std::iter::once(0)
                .chain(original.match_indices('\n').map(|(index, _)| index + 1))
                .collect(),
            php: (0, 0),
            php_doc_versions: php_doc_versions(file),
        };
        let source = src.as_bytes();
        let parsed =
            std::panic::catch_unwind(AssertUnwindSafe(|| php_parser::parse_with(source, true)));
        match parsed {
            Ok(Ok(program)) => {
                for (&php, table) in SUPPORTED.iter().zip(&mut tables) {
                    stub.php = php;
                    collect_locations(&program, "", &stub, &mut table.locations);
                    collect(&program, String::new(), &stub, source, table);
                }
            }
            Ok(Err(err)) => failures.push(format!("{}: {}", path.display(), err.message)),
            Err(_) => failures.push(format!("{}: parser panicked", path.display())),
        }
    }
    println!(
        "cargo:rustc-env=PHP_ANALYZER_INDEX_BUILD={:016x}",
        index_fingerprint.finish()
    );

    if !failures.is_empty() {
        panic!("php-analyzer: cannot parse stubs:\n{}", failures.join("\n"));
    }

    let latest = &tables[PhpVersion::default().index()];
    // Guard against a silently empty or truncated table after a stub update.
    assert!(
        latest.functions.len() >= 2000,
        "builtin function table is truncated"
    );
    assert!(
        latest.classes.len() >= 320,
        "builtin class table is truncated"
    );
    assert!(
        latest.constants.len() >= 3200,
        "builtin constant table is truncated"
    );

    let mut out = String::new();
    write_catalogs(&mut out, tables);
    out.push_str("pub static STUB_SOURCES: &[(&str, &[u8])] = &[\n");
    for name in &files {
        let path = stub_dir.join(name);
        writeln!(out, "    ({name:?}, include_bytes!({path:?})),").unwrap();
    }
    out.push_str("];\n");

    std::fs::write(out_dir.join("builtins_table.rs"), out).unwrap();
}

fn collect_locations<'a>(
    program: &'a [Stmt],
    mut namespace: &'a str,
    source: &StubSource<'_>,
    locations: &mut BTreeMap<String, SourceLocation>,
) {
    for stmt in program {
        let mut insert = |symbol: String, offset: u32, params: &[Param]| {
            locations.entry(symbol).or_insert_with(|| {
                let (line, _) = source.line_prefix(offset);
                let parameters = params
                    .iter()
                    .filter(|param| available(&param.attrs, None, source))
                    .map(|param| {
                        let name = bytes_str(&param.name);
                        let (line, prefix) = source.line_prefix(param.name_span.start);
                        let start = prefix.encode_utf16().count() as u32;
                        let end = start + 1 + name.encode_utf16().count() as u32;
                        (name.to_owned(), line, start, end)
                    })
                    .collect();
                SourceLocation {
                    file: source.file.to_owned(),
                    line,
                    parameters,
                }
            });
        };
        match &stmt.kind {
            StmtKind::Namespace { name, body } => {
                namespace = name.as_ref().map(name_str).unwrap_or("");
                if let Some(body) = body {
                    collect_locations(body, namespace, source, locations);
                    namespace = "";
                }
            }
            StmtKind::Function(decl) if available(&decl.attrs, decl.doc.as_deref(), source) => {
                insert(
                    format!(
                        "function:{}",
                        qualify(
                            namespace,
                            bytes_str(&decl.name).trim_start_matches(RESERVED_NAME_PREFIX)
                        )
                        .to_lowercase()
                    ),
                    decl.name_span.start,
                    &decl.params,
                )
            }
            StmtKind::Const(items) => {
                for item in items.iter().filter(|item| {
                    available(&item.attrs, source.preceding_doc(stmt.span.start), source)
                }) {
                    insert(
                        format!("const:{}", qualify(namespace, bytes_str(&item.name))),
                        item.name_span.start,
                        &[],
                    );
                }
            }
            StmtKind::Expr(expr) => {
                if let Some((name, offset)) = defined_constant(expr)
                    && available(&[], source.preceding_doc(expr.span.start), source)
                {
                    insert(format!("const:{name}"), offset, &[]);
                }
            }
            StmtKind::Class(decl) if available(&decl.attrs, decl.doc.as_deref(), source) => {
                let Some(name) = &decl.name else {
                    continue;
                };
                let class = qualify(namespace, bytes_str(name)).to_lowercase();
                insert(format!("class:{class}"), decl.name_span.start, &[]);
                for member in &decl.members {
                    match member {
                        Member::Method(method)
                            if available(&method.attrs, method.doc.as_deref(), source) =>
                        {
                            insert(
                                format!(
                                    "method:{class}::{}",
                                    bytes_str(&method.name).to_lowercase()
                                ),
                                method.name_span.start,
                                &method.params,
                            )
                        }
                        Member::Properties { attrs, props, .. } => {
                            for prop in props
                                .iter()
                                .filter(|prop| available(attrs, prop.doc.as_deref(), source))
                            {
                                insert(
                                    format!("property:{class}::{}", bytes_str(&prop.name)),
                                    prop.name_span.start,
                                    &[],
                                );
                            }
                        }
                        Member::Consts { attrs, consts, .. } => {
                            for item in consts
                                .iter()
                                .filter(|item| available(attrs, item.doc.as_deref(), source))
                            {
                                insert(
                                    format!("member-const:{class}::{}", bytes_str(&item.name)),
                                    item.name_span.start,
                                    &[],
                                );
                            }
                        }
                        Member::EnumCase {
                            attrs,
                            name,
                            name_span,
                            doc,
                            ..
                        } if available(attrs, doc.as_deref(), source) => insert(
                            format!("member-const:{class}::{}", bytes_str(name)),
                            name_span.start,
                            &[],
                        ),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Stubs use function declarations for the reserved clone, exit and die names.
/// Rename them for parsing and keep their original names and offsets in the index.
fn sentinel_reserved_names(src: &str) -> (String, Vec<usize>) {
    let mut text = String::with_capacity(src.len());
    let mut prefixes = Vec::new();
    let mut previous = 0;
    for (start, keyword) in src.match_indices("function ") {
        let name_start = start + keyword.len();
        if ["clone(", "exit(", "die("]
            .iter()
            .any(|name| src[name_start..].starts_with(name))
        {
            text.push_str(&src[previous..name_start]);
            prefixes.push(text.len());
            text.push_str(RESERVED_NAME_PREFIX);
            previous = name_start;
        }
    }
    text.push_str(&src[previous..]);
    (text, prefixes)
}

fn collect(
    program: &[Stmt],
    mut namespace: String,
    source: &StubSource<'_>,
    src: &[u8],
    table: &mut VersionTables,
) {
    for stmt in program {
        match &stmt.kind {
            StmtKind::Namespace { name, body } => {
                namespace = name.as_ref().map(name_str).unwrap_or("").to_owned();
                if let Some(body) = body {
                    collect(body, namespace.clone(), source, src, table);
                    namespace.clear();
                }
            }
            StmtKind::Function(decl) if available(&decl.attrs, decl.doc.as_deref(), source) => {
                table
                    .functions
                    .push(function_entry(decl, &namespace, src, source));
            }
            StmtKind::Class(decl) if available(&decl.attrs, decl.doc.as_deref(), source) => {
                if let Some(entry) = class_entry(decl, &namespace, src, source) {
                    table.classes.push(entry);
                }
            }
            StmtKind::Const(items) => {
                for item in items.iter().filter(|item| {
                    available(&item.attrs, source.preceding_doc(stmt.span.start), source)
                }) {
                    table
                        .constants
                        .push(constant_entry(item, &namespace, src, source));
                }
            }
            StmtKind::Expr(expr) => {
                let doc = source.preceding_doc(expr.span.start);
                if let Some((name, _)) = defined_constant(expr)
                    && available(&[], doc, source)
                {
                    // Upstream define() calls include values from a particular
                    // PHP installation, such as PHP_VERSION and PHP_EOL.
                    table.constants.push(make_constant(
                        name,
                        None,
                        clean_doc(doc),
                        deprecated(&[], doc, source),
                    ));
                }
            }
            _ => {}
        }
    }
}

fn function_entry(
    decl: &FuncDecl,
    namespace: &str,
    src: &[u8],
    source: &StubSource<'_>,
) -> Function {
    let name = bytes_str(&decl.name);
    let name = name.trim_start_matches(RESERVED_NAME_PREFIX).to_owned();
    let fqn = qualify(namespace, &name);
    Function {
        params: render_params(&decl.params, src, source),
        return_type: stub_type(decl.return_type.as_ref(), &decl.attrs, source.php),
        doc: clean_doc(decl.doc.as_deref()),
        deprecated: deprecated(&decl.attrs, decl.doc.as_deref(), source),
        name,
        fqn,
    }
}

fn class_entry(
    decl: &ClassDecl,
    namespace: &str,
    src: &[u8],
    source: &StubSource<'_>,
) -> Option<Class> {
    let name_bytes = decl.name.as_ref()?;
    let name = bytes_str(name_bytes);
    let fqn = qualify(namespace, name);
    let kind = match decl.kind {
        ClassKind::Class => "class",
        ClassKind::Interface => "interface",
        ClassKind::Trait => "trait",
        ClassKind::Enum => "enum",
    };
    let extends = decl
        .extends
        .iter()
        .map(|name| resolve_relative(name, namespace))
        .collect();
    let implements = decl
        .implements
        .iter()
        .map(|name| resolve_relative(name, namespace))
        .collect();

    let mut members = Vec::new();
    for member in &decl.members {
        match member {
            Member::Method(method) if available(&method.attrs, method.doc.as_deref(), source) => {
                let method_name = bytes_str(&method.name).to_owned();
                let modifiers = modifier_text(&method.modifiers, "");
                let return_type = stub_type(method.return_type.as_ref(), &method.attrs, source.php);
                let ret = return_type
                    .as_ref()
                    .map(|ty| format!(": {ty}"))
                    .unwrap_or_default();
                members.push(MemberEntry::Method {
                    detail: format!(
                        "{modifiers}function {method_name}{}{ret}",
                        params_display(&method.params, src, source)
                    ),
                    params: render_params(&method.params, src, source),
                    return_type,
                    doc: clean_doc(method.doc.as_deref()),
                    is_static: method.modifiers.is_static,
                    deprecated: deprecated(&method.attrs, method.doc.as_deref(), source),
                    name: method_name,
                });
            }
            Member::Properties {
                attrs,
                modifiers,
                ty,
                props,
                ..
            } => {
                for prop in props
                    .iter()
                    .filter(|prop| available(attrs, prop.doc.as_deref(), source))
                {
                    let prop_name = bytes_str(&prop.name).to_owned();
                    let type_text =
                        stub_type(ty.as_ref(), attrs, source.php).map(|ty| format!("{ty} "));
                    members.push(MemberEntry::Property {
                        name: prop_name.clone(),
                        detail: format!(
                            "{}{}${prop_name}",
                            modifier_text(modifiers, ""),
                            type_text.unwrap_or_default()
                        ),
                        doc: clean_doc(prop.doc.as_deref()),
                    });
                }
            }
            Member::Consts {
                attrs,
                modifiers,
                ty,
                consts,
            } => {
                for constant in consts
                    .iter()
                    .filter(|item| available(attrs, item.doc.as_deref(), source))
                {
                    let const_name = bytes_str(&constant.name).to_owned();
                    let type_text =
                        stub_type(ty.as_ref(), attrs, source.php).map(|ty| format!(": {ty}"));
                    let value = render_value(&constant.value, src);
                    let detail = match value {
                        Some(value) => format!(
                            "{}const {const_name}{} = {value}",
                            modifier_text(modifiers, ""),
                            type_text.unwrap_or_default()
                        ),
                        None => format!(
                            "{}const {const_name}{}",
                            modifier_text(modifiers, ""),
                            type_text.unwrap_or_default()
                        ),
                    };
                    members.push(MemberEntry::Constant {
                        name: const_name,
                        detail,
                        doc: clean_doc(constant.doc.as_deref()),
                        deprecated: deprecated(attrs, constant.doc.as_deref(), source),
                    });
                }
            }
            Member::EnumCase {
                attrs, name, doc, ..
            } if available(attrs, doc.as_deref(), source) => members.push(MemberEntry::EnumCase {
                name: bytes_str(name).to_owned(),
                doc: clean_doc(doc.as_deref()),
                deprecated: deprecated(attrs, doc.as_deref(), source),
            }),
            _ => {}
        }
    }

    Some(Class {
        name: name.to_owned(),
        fqn,
        kind,
        deprecated: deprecated(&decl.attrs, decl.doc.as_deref(), source),
        extends,
        implements,
        members,
    })
}

fn constant_entry(
    item: &ConstItem,
    namespace: &str,
    src: &[u8],
    source: &StubSource<'_>,
) -> Constant {
    make_constant(
        &qualify(namespace, bytes_str(&item.name)),
        render_value(&item.value, src),
        None,
        deprecated(&item.attrs, None, source),
    )
}

fn defined_constant(expr: &Expr) -> Option<(&str, u32)> {
    let ExprKind::Call(callee, Some(args)) = &expr.kind else {
        return None;
    };
    let ExprKind::Name(name) = &callee.kind else {
        return None;
    };
    if !name_str(name).eq_ignore_ascii_case("define") || name.kind == php_ast::NameKind::Relative {
        return None;
    }
    let [name, _, ..] = args.as_slice() else {
        return None;
    };
    let ExprKind::Str(bytes) = &name.value.kind else {
        return None;
    };
    let constant = bytes_str(bytes);
    (!constant.is_empty()).then_some((constant, name.value.span.start))
}

fn make_constant(
    fqn: &str,
    value: Option<String>,
    doc: Option<String>,
    deprecated: bool,
) -> Constant {
    let name = split_namespace(fqn).1;
    Constant {
        fqn: fqn.to_owned(),
        name: name.to_owned(),
        detail: match value {
            Some(value) => format!("const {name} = {value}"),
            None => format!("const {name}"),
        },
        doc,
        deprecated,
    }
}

fn resolve_relative(name: &Name, namespace: &str) -> String {
    match name.kind {
        php_ast::NameKind::FullyQualified => name_str(name).to_owned(),
        php_ast::NameKind::Relative => qualify(namespace, name_str(name)),
        php_ast::NameKind::Unqualified => qualify(namespace, name_str(name)),
    }
}

/// Resolves unqualified parents against the complete stub class set: the
/// declaring namespace first, then the global namespace (PHP's rule).
fn resolve_parents(classes: &mut [Class]) {
    let known: HashSet<String> = classes
        .iter()
        .map(|class| class.fqn.to_lowercase())
        .collect();
    let mut resolved: Vec<(Vec<String>, Vec<String>)> = Vec::with_capacity(classes.len());
    for class in classes.iter() {
        let namespace = split_namespace(&class.fqn).0;
        let map = |names: &[String]| {
            names
                .iter()
                .map(|name| {
                    let bare = name.trim_start_matches('\\');
                    if bare.len() != name.len() {
                        return bare.to_lowercase();
                    }
                    let qualified = qualify(namespace, bare);
                    if known.contains(&qualified.to_lowercase()) {
                        qualified.to_lowercase()
                    } else {
                        bare.to_lowercase()
                    }
                })
                .collect()
        };
        resolved.push((map(&class.extends), map(&class.implements)));
    }
    for (class, (extends, implements)) in classes.iter_mut().zip(resolved) {
        class.extends = extends;
        class.implements = implements;
    }
}

fn write_catalogs(out: &mut String, tables: Vec<VersionTables>) {
    let mut functions = Pool(HashMap::new());
    let mut classes = Pool(HashMap::new());
    let mut constants = Pool(HashMap::new());
    let mut locations = Pool(HashMap::new());
    out.push_str("static CATALOGS: &[BuiltinTables] = &[\n");
    for mut table in tables {
        resolve_parents(&mut table.classes);
        table
            .functions
            .sort_by_cached_key(|entry| entry.fqn.to_lowercase());
        table
            .classes
            .sort_by_cached_key(|entry| entry.fqn.to_lowercase());
        table.constants.sort_by(|a, b| a.fqn.cmp(&b.fqn));
        table
            .functions
            .dedup_by(|a, b| a.fqn.eq_ignore_ascii_case(&b.fqn));
        table
            .classes
            .dedup_by(|a, b| a.fqn.eq_ignore_ascii_case(&b.fqn));
        table.constants.dedup_by(|a, b| a.fqn == b.fqn);
        out.push_str("    BuiltinTables {\n");
        for (field, ids) in [
            ("functions", functions.ids(table.functions)),
            ("classes", classes.ids(table.classes)),
            ("constants", constants.ids(table.constants)),
            ("locations", locations.ids(table.locations)),
        ] {
            writeln!(out, "        {field}: &[").unwrap();
            for chunk in ids.chunks(32) {
                for id in chunk {
                    write!(out, "{id},").unwrap();
                }
                out.push('\n');
            }
            out.push_str("        ],\n");
        }
        out.push_str("    },\n");
    }
    out.push_str("];\n");
    write_functions(out, &functions.records());
    write_classes(out, &classes.records());
    write_constants(out, &constants.records());
    out.push_str("static SOURCE_LOCATIONS: &[StubLocation] = &[\n");
    for (symbol, location) in locations.records() {
        let SourceLocation {
            file,
            line,
            parameters,
        } = location;
        writeln!(
            out,
            "    StubLocation {{ key: {symbol:?}, file: {file:?}, line: {line}, parameters: &["
        )
        .unwrap();
        for (name, line, start, end) in parameters {
            writeln!(out, "        ({name:?}, {line}, {start}, {end}),").unwrap();
        }
        out.push_str("    ] },\n");
    }
    out.push_str("];\n");
}

fn write_functions(out: &mut String, functions: &[Function]) {
    out.push_str("static FUNCTIONS: &[BuiltinFunction] = &[\n");
    for function in functions {
        let _ = writeln!(
            out,
            "    BuiltinFunction {{ name: {}, fqn: {}, lower: {}, params: &[{}], return_type: {}, doc: {}, deprecated: {} }},",
            lit(&function.name),
            lit(&function.fqn),
            lit(&function.fqn.to_lowercase()),
            function.params,
            opt(&function.return_type),
            opt(&function.doc),
            function.deprecated
        );
    }
    out.push_str("];\n");
}

fn write_classes(out: &mut String, classes: &[Class]) {
    out.push_str("static CLASSES: &[BuiltinClass] = &[\n");
    for class in classes {
        let _ = writeln!(
            out,
            "    BuiltinClass {{ name: {}, fqn: {}, lower: {}, kind: {}, deprecated: {}, extends: &[{}], implements: &[{}], members: &[",
            lit(&class.name),
            lit(&class.fqn),
            lit(&class.fqn.to_lowercase()),
            lit(class.kind),
            class.deprecated,
            class
                .extends
                .iter()
                .map(|name| lit(name))
                .collect::<Vec<_>>()
                .join(", "),
            class
                .implements
                .iter()
                .map(|name| lit(name))
                .collect::<Vec<_>>()
                .join(", "),
        );
        for member in &class.members {
            match member {
                MemberEntry::Method {
                    name,
                    detail,
                    params,
                    return_type,
                    doc,
                    is_static,
                    deprecated,
                } => {
                    let _ = writeln!(
                        out,
                        "        BuiltinMember {{ name: {}, lower: {}, kind: MemberKind::Method, detail: {}, params: &[{}], doc: {}, return_type: {}, is_static: {}, deprecated: {} }},",
                        lit(name),
                        lit(&name.to_lowercase()),
                        lit(detail),
                        params,
                        opt(doc),
                        opt(return_type),
                        is_static,
                        deprecated
                    );
                }
                MemberEntry::Property { name, detail, doc } => {
                    let _ = writeln!(
                        out,
                        "        BuiltinMember {{ name: {}, lower: {}, kind: MemberKind::Property, detail: {}, params: &[], doc: {}, return_type: None, is_static: false, deprecated: false }},",
                        lit(name),
                        lit(name),
                        lit(detail),
                        opt(doc)
                    );
                }
                MemberEntry::Constant {
                    name,
                    detail,
                    doc,
                    deprecated,
                } => {
                    let _ = writeln!(
                        out,
                        "        BuiltinMember {{ name: {}, lower: {}, kind: MemberKind::Const, detail: {}, params: &[], doc: {}, return_type: None, is_static: false, deprecated: {} }},",
                        lit(name),
                        lit(name),
                        lit(detail),
                        opt(doc),
                        deprecated
                    );
                }
                MemberEntry::EnumCase {
                    name,
                    doc,
                    deprecated,
                } => {
                    let _ = writeln!(
                        out,
                        "        BuiltinMember {{ name: {}, lower: {}, kind: MemberKind::EnumCase, detail: {}, params: &[], doc: {}, return_type: None, is_static: false, deprecated: {} }},",
                        lit(name),
                        lit(name),
                        lit(&format!("case {name}")),
                        opt(doc),
                        deprecated
                    );
                }
            }
        }
        out.push_str("    ] },\n");
    }
    out.push_str("];\n");
}

fn write_constants(out: &mut String, constants: &[Constant]) {
    out.push_str("static CONSTANTS: &[BuiltinConstant] = &[\n");
    for constant in constants {
        let _ = writeln!(
            out,
            "    BuiltinConstant {{ name: {}, fqn: {}, detail: {}, doc: {}, deprecated: {} }},",
            lit(&constant.name),
            lit(&constant.fqn),
            lit(&constant.detail),
            opt(&constant.doc),
            constant.deprecated
        );
    }
    out.push_str("];\n");
}

fn opt(value: &Option<String>) -> String {
    match value {
        Some(value) => format!("Some({})", lit(value)),
        None => "None".to_owned(),
    }
}

fn lit(value: &str) -> String {
    format!("{value:?}")
}

fn params_display(params: &[Param], src: &[u8], source: &StubSource<'_>) -> String {
    let parts: Vec<String> = params
        .iter()
        .filter(|param| available(&param.attrs, None, source))
        .map(|param| {
            let mut text = String::new();
            if let Some(ty) = stub_type(param.ty.as_ref(), &param.attrs, source.php) {
                text.push_str(&ty);
                text.push(' ');
            }
            if param.by_ref {
                text.push('&');
            }
            if param.variadic {
                text.push_str("...");
            }
            text.push('$');
            text.push_str(bytes_str(&param.name));
            if let Some(default) = param
                .default
                .as_ref()
                .and_then(|value| render_value(value, src))
            {
                text.push_str(" = ");
                text.push_str(&default);
            }
            text
        })
        .collect();
    format!("({})", parts.join(", "))
}

fn render_params(params: &[Param], src: &[u8], source: &StubSource<'_>) -> String {
    let mut out = String::new();
    for (index, param) in params
        .iter()
        .filter(|param| available(&param.attrs, None, source))
        .enumerate()
    {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "BuiltinParam {{ name: {}, ty: {}, default: {}, by_ref: {}, variadic: {} }}",
            lit(bytes_str(&param.name)),
            lit(&stub_type(param.ty.as_ref(), &param.attrs, source.php).unwrap_or_default()),
            opt(&param
                .default
                .as_ref()
                .and_then(|value| render_value(value, src))),
            param.by_ref,
            param.variadic
        ));
    }
    out
}

fn render_value(expr: &Expr, src: &[u8]) -> Option<String> {
    if expr.span == Span::default() {
        return match &expr.kind {
            ExprKind::Const(name) => Some(name_str(name).to_owned()),
            _ => None,
        };
    }
    let text =
        std::str::from_utf8(src.get(expr.span.start as usize..expr.span.end as usize)?).ok()?;
    let text = text.trim();
    if text.is_empty() || text.len() > 80 {
        return None;
    }
    Some(text.to_owned())
}

fn render_type(ty: &Type) -> String {
    match ty {
        Type::Named(name) => name_str(name).to_owned(),
        Type::Nullable(inner) => format!("?{}", render_type(inner)),
        Type::Union(types) => types.iter().map(render_type).collect::<Vec<_>>().join("|"),
        Type::Intersection(types) => types.iter().map(render_type).collect::<Vec<_>>().join("&"),
    }
}

fn modifier_text(modifiers: &Modifiers, prefix: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.is_final {
        parts.push("final");
    }
    if modifiers.is_abstract {
        parts.push("abstract");
    }
    if modifiers.public {
        parts.push("public");
    }
    if modifiers.protected {
        parts.push("protected");
    }
    if modifiers.private {
        parts.push("private");
    }
    if modifiers.is_static {
        parts.push("static");
    }
    if modifiers.readonly {
        parts.push("readonly");
    }
    let mut text = parts.join(" ");
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(prefix);
    text
}

fn doc_deprecated(doc: Option<&[u8]>) -> bool {
    clean_doc(doc).is_some_and(|doc| {
        doc.lines().any(|line| {
            line.strip_prefix("@deprecated")
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
        })
    })
}

fn attribute<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a Attribute> {
    attrs.iter().find(|attr| {
        split_namespace(name_str(&attr.name))
            .1
            .eq_ignore_ascii_case(name)
    })
}

fn attribute_arg<'a>(attr: &'a Attribute, name: &[u8], position: usize) -> Option<&'a Expr> {
    attr.args.iter().enumerate().find_map(|(index, arg)| {
        (arg.name
            .as_deref()
            .map_or(index == position, |key| key == name))
        .then_some(&arg.value)
    })
}

fn string_literal(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Str(bytes) => std::str::from_utf8(bytes).ok(),
        _ => None,
    }
}

fn read_minor(value: &str) -> Option<Minor> {
    let mut parts = value.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn language_level(expr: &Expr) -> Option<Minor> {
    read_minor(string_literal(expr)?)
}

// In other extensions, an unqualified @since normally describes the
// package's release and does not constrain the target PHP interpreter.
fn php_doc_versions(file: &str) -> bool {
    // The upstream stub directory uses the product name of its PHP build.
    if file.ends_with("/OPcache.php") {
        return true;
    }
    matches!(
        file.split('/').next().unwrap_or(""),
        "Core"
            | "standard"
            | "apache"
            | "bcmath"
            | "bz2"
            | "calendar"
            | "com_dotnet"
            | "ctype"
            | "curl"
            | "date"
            | "dba"
            | "dom"
            | "enchant"
            | "exif"
            | "FFI"
            | "fileinfo"
            | "filter"
            | "fpm"
            | "ftp"
            | "gd"
            | "gettext"
            | "gmp"
            | "hash"
            | "iconv"
            | "imap"
            | "intl"
            | "io"
            | "json"
            | "ldap"
            | "libxml"
            | "mbstring"
            | "mysqli"
            | "mysql"
            | "mcrypt"
            | "odbc"
            | "openssl"
            | "pcntl"
            | "pcre"
            | "PDO"
            | "pgsql"
            | "Phar"
            | "phpdbg"
            | "posix"
            | "pspell"
            | "random"
            | "readline"
            | "recode"
            | "Reflection"
            | "session"
            | "shmop"
            | "SimpleXML"
            | "snmp"
            | "soap"
            | "sockets"
            | "sodium"
            | "SPL"
            | "sqlite3"
            | "sysvmsg"
            | "sysvsem"
            | "sysvshm"
            | "tidy"
            | "tokenizer"
            | "uri"
            | "wddx"
            | "xml"
            | "xmlreader"
            | "xmlrpc"
            | "xmlwriter"
            | "xsl"
            | "zip"
            | "zlib"
    )
}

fn documentation_level(doc: Option<&[u8]>, tag: &str, source: &StubSource<'_>) -> Option<Minor> {
    std::str::from_utf8(doc?).ok()?.lines().find_map(|line| {
        let line = line.trim().trim_start_matches(['/', '*']).trim_start();
        let (label, tail) = line.split_once(char::is_whitespace)?;
        if label != tag {
            return None;
        }
        let mut words = tail.split_whitespace();
        let version = words.next()?;
        if version.eq_ignore_ascii_case("php") {
            return read_minor(words.next()?);
        }
        let level = read_minor(version)?;
        // Reject library versions such as cURL 7.73 in bundled stubs.
        (source.php_doc_versions
            && matches!(level, (4, 0..=4) | (5, 0..=6) | (7, 0..=4) | (8, 0..=9)))
        .then_some(level)
    })
}

fn available(attrs: &[Attribute], doc: Option<&[u8]>, source: &StubSource<'_>) -> bool {
    let attr = attribute(attrs, "PhpStormStubsElementAvailable");
    let from = attr
        .and_then(|attr| attribute_arg(attr, b"from", 0))
        .and_then(language_level)
        .or_else(|| documentation_level(doc, "@since", source));
    let to = attr
        .and_then(|attr| attribute_arg(attr, b"to", 1))
        .and_then(language_level);
    let not_removed = to.map_or_else(
        || documentation_level(doc, "@removed", source).is_none_or(|version| source.php < version),
        |version| source.php <= version,
    );
    from.is_none_or(|level| level <= source.php) && not_removed
}

fn stub_type(ty: Option<&Type>, attrs: &[Attribute], php: Minor) -> Option<String> {
    let Some(attr) = attribute(attrs, "LanguageLevelTypeAware") else {
        return ty.map(render_type);
    };
    let specific = match attribute_arg(attr, b"languageLevelTypeMap", 0).map(|expr| &expr.kind) {
        Some(ExprKind::Array(_, entries)) => entries
            .iter()
            .flatten()
            .filter_map(|entry| {
                Some((
                    language_level(entry.key.as_ref()?)?,
                    string_literal(&entry.value)?,
                ))
            })
            .filter(|(level, _)| *level <= php)
            .max_by_key(|(level, _)| *level)
            .map(|(_, ty)| ty),
        _ => None,
    };
    let selected = specific.or_else(|| attribute_arg(attr, b"default", 1).and_then(string_literal));
    match selected {
        Some("") => None,
        Some(ty) => Some(ty.to_owned()),
        None => ty.map(render_type),
    }
}

fn deprecated(attrs: &[Attribute], doc: Option<&[u8]>, source: &StubSource<'_>) -> bool {
    match attribute(attrs, "Deprecated") {
        Some(attr) => attribute_arg(attr, b"since", 2)
            .and_then(language_level)
            .is_none_or(|level| level <= source.php),
        None => documentation_level(doc, "@deprecated", source)
            .map_or_else(|| doc_deprecated(doc), |level| level <= source.php),
    }
}

fn clean_doc(doc: Option<&[u8]>) -> Option<String> {
    let text = String::from_utf8_lossy(doc?);
    let text = text
        .trim()
        .trim_start_matches("/**")
        .trim_end_matches("*/")
        .trim_end_matches('/');
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix('*').unwrap_or(line).trim();
        if line.starts_with("@generate") {
            continue;
        }
        lines.push(line);
    }
    let cleaned = lines.join("\n").trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn bytes_str(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap_or("")
}

fn name_str(name: &Name) -> &str {
    bytes_str(&name.text)
}

fn qualify(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}\\{name}")
    }
}

fn split_namespace(fqn: &str) -> (&str, &str) {
    match fqn.rfind('\\') {
        Some(i) => (&fqn[..i], &fqn[i + 1..]),
        None => ("", fqn),
    }
}
