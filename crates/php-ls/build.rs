//! Generates the builtin symbol table from the php-src stubs.
//!
//! The stubs under `../php-engine/stubs` are the same declarations the runtime
//! compiles its builtins from. Parsing them at build time keeps the language
//! server free of a runtime stub parse and of a link against `php-engine`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};

use php_ast::{
    ClassDecl, ClassKind, ConstItem, Expr, ExprKind, FuncDecl, Member, Modifiers, Name, Param,
    Span, Stmt, StmtKind, Type,
};

struct Function {
    name: String,
    fqn: String,
    params: String,
    return_type: Option<String>,
    doc: Option<String>,
    deprecated: bool,
}

struct Class {
    name: String,
    fqn: String,
    kind: &'static str,
    deprecated: bool,
    extends: Vec<String>,
    implements: Vec<String>,
    members: Vec<MemberEntry>,
}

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

struct Constant {
    name: String,
    fqn: String,
    detail: String,
    doc: Option<String>,
    deprecated: bool,
}

struct SourceLocation {
    file: String,
    line: u32,
    parameters: Vec<(String, u32, u32, u32)>,
}

const RESERVED_NAME_PREFIX: &str = "__php_ls_";

struct StubSource<'a> {
    original: &'a str,
    file: &'a str,
    inserted_prefixes: Vec<usize>,
}

impl StubSource<'_> {
    fn line_prefix(&self, offset: u32) -> (u32, &str) {
        let offset = offset as usize;
        let insertions = self
            .inserted_prefixes
            .partition_point(|start| *start < offset);
        let prefix = &self.original[..offset - insertions * RESERVED_NAME_PREFIX.len()];
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
        (line, prefix.rsplit('\n').next().unwrap())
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

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let stub_dir = manifest.join("../php-engine/stubs");
    println!("cargo:rerun-if-changed={}", stub_dir.display());
    println!("cargo:rerun-if-changed=build.rs");

    let mut files: Vec<PathBuf> = std::fs::read_dir(&stub_dir)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", stub_dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.to_string_lossy().ends_with(".stub.php"))
        .collect();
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

    let mut functions: Vec<Function> = Vec::new();
    let mut classes: Vec<Class> = Vec::new();
    let mut constants: Vec<Constant> = Vec::new();
    let mut failures = Vec::new();
    let mut locations = BTreeMap::new();

    for path in &files {
        let raw = std::fs::read(path).unwrap();
        path.file_name().hash(&mut index_fingerprint);
        raw.hash(&mut index_fingerprint);
        let original = std::str::from_utf8(&raw).unwrap();
        let (src, inserted_prefixes) = sentinel_reserved_names(original);
        let stub = StubSource {
            original,
            file: path.file_name().unwrap().to_str().unwrap(),
            inserted_prefixes,
        };
        let source = src.as_bytes();
        let parsed =
            std::panic::catch_unwind(AssertUnwindSafe(|| php_parser::parse_with(source, true)));
        match parsed {
            Ok(Ok(program)) => {
                collect_locations(&program, "", &stub, &mut locations);
                collect(
                    &program,
                    String::new(),
                    source,
                    &mut functions,
                    &mut classes,
                    &mut constants,
                );
            }
            Ok(Err(err)) => failures.push(format!("{}: {}", path.display(), err.message)),
            Err(_) => failures.push(format!("{}: parser panicked", path.display())),
        }
    }
    println!(
        "cargo:rustc-env=PHP_LS_INDEX_BUILD={:016x}",
        index_fingerprint.finish()
    );

    if !failures.is_empty() {
        panic!("php-ls: cannot parse stubs:\n{}", failures.join("\n"));
    }

    resolve_parents(&mut classes);

    // Guards against a silently empty or truncated table after php-src drift.
    assert!(
        functions.len() >= 2000,
        "expected >= 2000 builtin functions, got {}",
        functions.len()
    );
    assert!(
        classes.len() >= 320,
        "expected >= 320 builtin classes, got {}",
        classes.len()
    );
    assert!(
        constants.len() >= 3200,
        "expected >= 3200 builtin constants, got {}",
        constants.len()
    );

    functions.sort_by_cached_key(|entry| entry.fqn.to_lowercase());
    classes.sort_by_cached_key(|entry| entry.fqn.to_lowercase());
    constants.sort_by(|a, b| a.fqn.cmp(&b.fqn));

    let mut out = String::new();
    write_functions(&mut out, &functions);
    write_classes(&mut out, &classes);
    write_constants(&mut out, &constants);
    write_folded_names(
        &mut out,
        "FUNCTION_NAMES",
        functions.iter().map(|entry| entry.fqn.as_str()),
    );
    write_folded_names(
        &mut out,
        "CLASS_NAMES",
        classes.iter().map(|entry| entry.fqn.as_str()),
    );

    out.push_str("static SOURCE_LOCATIONS: &[StubLocation] = &[\n");
    for (symbol, location) in locations {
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

    out.push_str("pub static STUB_SOURCES: &[(&str, &[u8])] = &[\n");
    for path in &files {
        let name = path.file_name().unwrap().to_str().unwrap();
        writeln!(out, "    ({name:?}, include_bytes!({path:?})),").unwrap();
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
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
            StmtKind::Function(decl) => insert(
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
            ),
            StmtKind::Const(items) => {
                for item in items {
                    insert(
                        format!("const:{}", qualify(namespace, bytes_str(&item.name))),
                        item.name_span.start,
                        &[],
                    );
                }
            }
            StmtKind::Class(decl) => {
                let Some(name) = &decl.name else {
                    continue;
                };
                let class = qualify(namespace, bytes_str(name)).to_lowercase();
                insert(format!("class:{class}"), decl.name_span.start, &[]);
                for member in &decl.members {
                    match member {
                        Member::Method(method) => insert(
                            format!("method:{class}::{}", bytes_str(&method.name).to_lowercase()),
                            method.name_span.start,
                            &method.params,
                        ),
                        Member::Properties { props, .. } => {
                            for prop in props {
                                insert(
                                    format!("property:{class}::{}", bytes_str(&prop.name)),
                                    prop.name_span.start,
                                    &[],
                                );
                            }
                        }
                        Member::Consts { consts, .. } => {
                            for item in consts {
                                insert(
                                    format!("member-const:{class}::{}", bytes_str(&item.name)),
                                    item.name_span.start,
                                    &[],
                                );
                            }
                        }
                        Member::EnumCase {
                            name, name_span, ..
                        } => insert(
                            format!("member-const:{class}::{}", bytes_str(name)),
                            name_span.start,
                            &[],
                        ),
                        Member::UseTrait { .. } => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// `function clone`, `function exit` and `function die` are not legal
/// declarations, but the file also declares `stdClass`, so rename the three
/// identifier tokens instead of dropping the file.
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
    src: &[u8],
    functions: &mut Vec<Function>,
    classes: &mut Vec<Class>,
    constants: &mut Vec<Constant>,
) {
    for stmt in program {
        match &stmt.kind {
            StmtKind::Namespace { name, body } => {
                namespace = name.as_ref().map(name_str).unwrap_or("").to_owned();
                if let Some(body) = body {
                    collect(body, namespace.clone(), src, functions, classes, constants);
                    namespace.clear();
                }
            }
            StmtKind::Function(decl) => {
                if let Some(function) = function_entry(decl, &namespace, src) {
                    functions.push(function);
                }
            }
            StmtKind::Class(decl) => {
                if let Some(entry) = class_entry(decl, &namespace, src) {
                    classes.push(entry);
                }
            }
            StmtKind::Const(items) => {
                for item in items {
                    constants.push(constant_entry(item, &namespace, src));
                }
            }
            _ => {}
        }
    }
}

fn function_entry(decl: &FuncDecl, namespace: &str, src: &[u8]) -> Option<Function> {
    let name = bytes_str(&decl.name);
    // Sentinels are emitted under their real names; `stdClass` must not get one.
    let name = name.trim_start_matches(RESERVED_NAME_PREFIX).to_owned();
    let fqn = qualify(namespace, &name);
    Some(Function {
        params: render_params(&decl.params, src),
        return_type: decl.return_type.as_ref().map(render_type),
        doc: clean_doc(decl.doc.as_deref()),
        deprecated: has_attribute(&decl.attrs),
        name,
        fqn,
    })
}

fn class_entry(decl: &ClassDecl, namespace: &str, src: &[u8]) -> Option<Class> {
    let name_bytes = decl.name.as_ref()?;
    let name = bytes_str(name_bytes);
    let fqn = qualify(namespace, &name);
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
            Member::Method(method) => {
                let method_name = bytes_str(&method.name).to_owned();
                let modifiers = modifier_text(&method.modifiers, "");
                let ret = method
                    .return_type
                    .as_ref()
                    .map(|ty| format!(": {}", render_type(ty)))
                    .unwrap_or_default();
                members.push(MemberEntry::Method {
                    detail: format!(
                        "{modifiers}function {method_name}{}{ret}",
                        params_display(&method.params, src)
                    ),
                    params: render_params(&method.params, src),
                    return_type: method.return_type.as_ref().map(render_type),
                    doc: clean_doc(method.doc.as_deref()),
                    is_static: method.modifiers.is_static,
                    deprecated: has_attribute(&method.attrs),
                    name: method_name,
                });
            }
            Member::Properties {
                modifiers,
                ty,
                props,
                ..
            } => {
                for prop in props {
                    let prop_name = bytes_str(&prop.name).to_owned();
                    let type_text = ty.as_ref().map(|ty| format!("{} ", render_type(ty)));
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
                for constant in consts {
                    let const_name = bytes_str(&constant.name).to_owned();
                    let type_text = ty.as_ref().map(|ty| format!(": {}", render_type(ty)));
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
                        deprecated: has_attribute(attrs),
                    });
                }
            }
            Member::EnumCase {
                attrs, name, doc, ..
            } => members.push(MemberEntry::EnumCase {
                name: bytes_str(name).to_owned(),
                doc: clean_doc(doc.as_deref()),
                deprecated: has_attribute(attrs),
            }),
            Member::UseTrait { .. } => {}
        }
    }

    Some(Class {
        name: name.to_owned(),
        fqn,
        kind,
        deprecated: has_attribute(&decl.attrs) || doc_deprecated(decl.doc.as_deref()),
        extends,
        implements,
        members,
    })
}

fn constant_entry(item: &ConstItem, namespace: &str, src: &[u8]) -> Constant {
    let name = bytes_str(&item.name).to_owned();
    let value = render_value(&item.value, src);
    // Stub constants declare their value as `UNKNOWN` and take it from a C
    // header at compile time; showing that placeholder would be wrong.
    let value = value.filter(|value| value != "UNKNOWN");
    Constant {
        fqn: qualify(namespace, &name),
        name: name.clone(),
        detail: match value {
            Some(value) => format!("const {name} = {value}"),
            None => format!("const {name}"),
        },
        doc: None,
        deprecated: has_attribute(&item.attrs),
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

fn write_folded_names<'a>(out: &mut String, table: &str, names: impl Iterator<Item = &'a str>) {
    writeln!(out, "static {table}: &[&str] = &[").unwrap();
    for name in names {
        writeln!(out, "    {},", lit(&name.to_lowercase())).unwrap();
    }
    out.push_str("];\n");
}

fn write_functions(out: &mut String, functions: &[Function]) {
    out.push_str("pub static FUNCTIONS: &[BuiltinFunction] = &[\n");
    for function in functions {
        let _ = writeln!(
            out,
            "    BuiltinFunction {{ name: {}, fqn: {}, params: &[{}], return_type: {}, doc: {}, deprecated: {} }},",
            lit(&function.name),
            lit(&function.fqn),
            function.params,
            opt(&function.return_type),
            opt(&function.doc),
            function.deprecated
        );
    }
    out.push_str("];\n");
}

fn write_classes(out: &mut String, classes: &[Class]) {
    out.push_str("pub static CLASSES: &[BuiltinClass] = &[\n");
    for class in classes {
        let _ = writeln!(
            out,
            "    BuiltinClass {{ name: {}, fqn: {}, kind: {}, deprecated: {}, extends: &[{}], implements: &[{}], members: &[",
            lit(&class.name),
            lit(&class.fqn),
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
    out.push_str("pub static CONSTANTS: &[BuiltinConstant] = &[\n");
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

fn params_display(params: &[Param], src: &[u8]) -> String {
    let parts: Vec<String> = params
        .iter()
        .map(|param| {
            let mut text = String::new();
            if let Some(ty) = &param.ty {
                text.push_str(&render_type(ty));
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

fn render_params(params: &[Param], src: &[u8]) -> String {
    let mut out = String::new();
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&format!(
            "BuiltinParam {{ name: {}, ty: {}, default: {}, by_ref: {}, variadic: {} }}",
            lit(&bytes_str(&param.name)),
            lit(&param.ty.as_ref().map(render_type).unwrap_or_default()),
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

fn has_attribute(attrs: &[php_ast::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attr| name_str(&attr.name).eq_ignore_ascii_case("Deprecated"))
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
