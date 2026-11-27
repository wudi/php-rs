//! CLI `php-rs index build|info` subcommand, fast lexer-based PHP symbol scanner,
//! Composer metadata discovery, and parallel AOT bytecode precompilation.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, UNIX_EPOCH};

use php_engine::symbol_index::{
    FILE_FLAG_CONDITIONAL, FILE_FLAG_SIDE_EFFECTS, FLAG_AUTHORITATIVE, FLAG_VERIFY_MTIME,
    PrecompileContext, SymbolIndex, SymbolIndexBuilder, SymbolKind, content_hash,
};
use php_lexer::{Lexer, TokenKind};
use serde_json::Value;

/// Dispatch `php-rs index <build|info> ...` if the first argument is `"index"`.
pub fn dispatch<I>(args: I) -> Option<ExitCode>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<String> = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.first().map(String::as_str) != Some("index") {
        return None;
    }
    Some(run(&args[1..]))
}

fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("build") => run_build(&args[1..]),
        Some("info") => run_info(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("Unknown index subcommand: {other}");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn print_usage() {
    println!(
        "Usage:\n  \
         php-rs index build [dirs...] [options]\n    \
           -o, --output <file.idx>  Output binary index path (default: <root>/.phprs.idx)\n    \
           --root <dir>             Canonical root directory stored in the index\n    \
           --precompile             AOT-compile PHP files into embedded bytecode templates (v2)\n    \
           -j, --jobs <N>           Parallel worker threads for --precompile\n    \
           --composer               Auto-discover paths & autoload.files from composer.json / installed.json\n    \
           --no-dev                 Skip autoload-dev when using --composer\n    \
           --eager <file>           Mark a pure side-effect file to run eagerly at request start\n    \
           --exclude <name>         Exclude directory/file basename while scanning\n    \
           --verify-mtime           Verify file mtime before reusing cached/precompiled bytecode\n    \
           -q, --quiet              Suppress summary output\n  \
         php-rs index info <file.idx>"
    );
}

fn run_info(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("Usage: php-rs index info <file.idx>");
        return ExitCode::from(2);
    };
    let index = match SymbolIndex::open(Path::new(path)) {
        Ok(idx) => idx,
        Err(e) => {
            eprintln!("Failed to open index '{path}': {e}");
            return ExitCode::from(1);
        }
    };
    let stats = index.stats();
    println!("Index:         {path}");
    println!("Version:       {}", stats.version);
    println!("Root:          {}", index.root().display());
    println!(
        "Flags:         authoritative={} verify_mtime={} precompiled={}",
        index.is_authoritative(),
        index.verify_mtime(),
        index.has_precompiled()
    );
    println!("Files:         {}", stats.file_count);
    println!("Classes:       {}", stats.class_count);
    println!("Functions:     {}", stats.func_count);
    println!("Constants:     {}", stats.const_count);
    println!("Eager files:   {}", stats.eager_count);
    println!(
        "Precompiled:   {}/{} ({:.1} KiB, abi_match={})",
        stats.precompiled_count,
        stats.file_count,
        stats.templates_bytes as f64 / 1024.0,
        if stats.abi_hash == 0 {
            "n/a".to_string()
        } else if stats.abi_matches {
            format!("yes (0x{:016x})", stats.abi_hash)
        } else {
            format!("NO - will fallback to source (0x{:016x})", stats.abi_hash)
        }
    );
    println!(
        "Size:          {} bytes ({:.1} KiB)",
        stats.byte_len,
        stats.byte_len as f64 / 1024.0
    );
    ExitCode::SUCCESS
}

struct ScannedFileWork {
    abs_path: PathBuf,
    source: Vec<u8>,
    mtime_ns: u64,
    content_hash: u64,
    scanned: ScannedSymbols,
    is_eager: bool,
    precompiled: Option<Vec<u8>>,
}

fn run_build(args: &[String]) -> ExitCode {
    let started = Instant::now();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut output: Option<PathBuf> = None;
    let mut root_override: Option<PathBuf> = None;
    let mut eager_paths: Vec<PathBuf> = Vec::new();
    let mut excludes: Vec<String> = vec![".git".to_string(), "node_modules".to_string()];
    let mut verify_mtime = false;
    let mut precompile = false;
    let mut use_composer = false;
    let mut include_dev = true;
    let mut jobs: Option<usize> = None;
    let mut quiet = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Missing value for -o/--output");
                    return ExitCode::from(2);
                };
                output = Some(PathBuf::from(val));
            }
            "--root" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Missing value for --root");
                    return ExitCode::from(2);
                };
                root_override = Some(PathBuf::from(val));
            }
            "--eager" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Missing value for --eager");
                    return ExitCode::from(2);
                };
                eager_paths.push(PathBuf::from(val));
            }
            "--exclude" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Missing value for --exclude");
                    return ExitCode::from(2);
                };
                excludes.push(val.clone());
            }
            "-j" | "--jobs" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Missing value for -j/--jobs");
                    return ExitCode::from(2);
                };
                let Ok(n) = val.parse::<usize>() else {
                    eprintln!("Invalid integer for -j/--jobs: {val}");
                    return ExitCode::from(2);
                };
                jobs = Some(n.max(1));
            }
            "--precompile" => precompile = true,
            "--composer" => use_composer = true,
            "--no-dev" => include_dev = false,
            "--verify-mtime" => verify_mtime = true,
            "-q" | "--quiet" => quiet = true,
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("Unknown option: {other}");
                return ExitCode::from(2);
            }
            dir => dirs.push(PathBuf::from(dir)),
        }
        i += 1;
    }

    let root = match root_override {
        Some(r) => std::fs::canonicalize(&r).unwrap_or(r),
        None if dirs.len() == 1 && dirs[0].is_dir() => {
            std::fs::canonicalize(&dirs[0]).unwrap_or_else(|_| dirs[0].clone())
        }
        None => std::env::current_dir()
            .and_then(std::fs::canonicalize)
            .unwrap_or_else(|_| PathBuf::from(".")),
    };
    let output_path = output.unwrap_or_else(|| root.join(".phprs.idx"));

    let mut composer_files_candidates: HashSet<PathBuf> = HashSet::new();
    if use_composer {
        match discover_composer_paths(&root, include_dev) {
            Ok((scan_paths, autoload_files)) => {
                dirs.extend(scan_paths);
                for f in autoload_files {
                    if let Ok(c) = std::fs::canonicalize(&f) {
                        composer_files_candidates.insert(c.clone());
                        dirs.push(c);
                    }
                }
            }
            Err(e) => {
                eprintln!(
                    "Failed to read Composer metadata in '{}': {e}",
                    root.display()
                );
                return ExitCode::from(1);
            }
        }
    }

    if dirs.is_empty() {
        dirs.push(root.clone());
    }

    let mut php_files = Vec::new();
    for dir in &dirs {
        let Ok(canon) = std::fs::canonicalize(dir) else {
            if !use_composer {
                eprintln!("Failed to resolve '{}'", dir.display());
                return ExitCode::from(1);
            }
            continue;
        };
        if canon.is_file() {
            php_files.push(canon);
        } else if canon.is_dir() {
            collect_php_files(&canon, &excludes, &mut php_files);
        }
    }
    php_files.sort();
    php_files.dedup();

    let eager_canon: HashSet<PathBuf> = eager_paths
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();

    let mut work: Vec<ScannedFileWork> = Vec::new();
    for abs_path in php_files {
        let Ok(source) = std::fs::read(&abs_path) else {
            continue;
        };
        let mtime_ns = std::fs::metadata(&abs_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64);
        let chash = content_hash(&source);
        let scanned = scan_file_symbols(&source);
        let has_symbols = !scanned.classes.is_empty()
            || !scanned.functions.is_empty()
            || !scanned.constants.is_empty();
        // Pure side-effect `autoload.files` entries (exporting no symbols) run
        // eagerly at request start; symbol-exporting helper files stay lazy!
        let is_eager = eager_canon.contains(&abs_path)
            || (!has_symbols && composer_files_candidates.contains(&abs_path));

        if !has_symbols && !is_eager {
            continue;
        }
        work.push(ScannedFileWork {
            abs_path,
            source,
            mtime_ns,
            content_hash: chash,
            scanned,
            is_eager,
            precompiled: None,
        });
    }

    if precompile && !work.is_empty() {
        let ctx = PrecompileContext::default_cli();
        let threads = jobs
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
            })
            .min(work.len())
            .max(1);
        let chunk_size = work.len().div_ceil(threads);
        std::thread::scope(|scope| {
            for chunk in work.chunks_mut(chunk_size) {
                let ctx_ref = &ctx;
                scope.spawn(move || {
                    for item in chunk {
                        let abs_bytes = path_to_bytes(&item.abs_path);
                        item.precompiled =
                            ctx_ref.precompile_source(&item.source, &abs_bytes, true);
                    }
                });
            }
        });
    }

    let mut builder = SymbolIndexBuilder::new();
    let mut duplicates = 0usize;

    for item in work {
        let rel_bytes = path_relative_bytes(&item.abs_path, &root);
        let mut fflags = 0u16;
        if item.scanned.has_conditional {
            fflags |= FILE_FLAG_CONDITIONAL;
        }
        if item.is_eager {
            fflags |= FILE_FLAG_SIDE_EFFECTS;
        }
        let fid = builder.add_file_with_template(
            rel_bytes,
            item.mtime_ns,
            item.content_hash,
            fflags,
            item.precompiled,
        );
        for (name, kind) in &item.scanned.classes {
            if !builder.add_class(name, *kind, fid) {
                duplicates += 1;
            }
        }
        for name in &item.scanned.functions {
            if !builder.add_function(name, fid) {
                duplicates += 1;
            }
        }
        for name in &item.scanned.constants {
            if !builder.add_constant(name, fid) {
                duplicates += 1;
            }
        }
        if item.is_eager {
            builder.add_eager_file(fid);
        }
    }

    let mut flags = FLAG_AUTHORITATIVE;
    if verify_mtime {
        flags |= FLAG_VERIFY_MTIME;
    }
    let root_bytes = path_to_bytes(&root);
    let image = builder.build(&root_bytes, flags);

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Err(e) = std::fs::write(&output_path, &image) {
        eprintln!("Failed to write '{}': {e}", output_path.display());
        return ExitCode::from(1);
    }

    if !quiet {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let precompiled_note = if precompile {
            format!(
                ", precompiled {}/{}",
                builder.precompiled_count(),
                builder.file_count()
            )
        } else {
            String::new()
        };
        let dup_note = if duplicates > 0 {
            format!(", {duplicates} duplicates skipped")
        } else {
            String::new()
        };
        println!(
            "Indexed {} files ({} classes, {} functions, {} constants, {} eager{}{}) -> {} ({:.1} KiB) in {:.1} ms",
            builder.file_count(),
            builder.class_count(),
            builder.function_count(),
            builder.constant_count(),
            builder.eager_count(),
            precompiled_note,
            dup_note,
            output_path.display(),
            image.len() as f64 / 1024.0,
            elapsed_ms,
        );
    }
    ExitCode::SUCCESS
}

/// Read `composer.json` and `vendor/composer/installed.json` under `root` to
/// discover all autoload scan paths and `autoload.files` candidates.
pub(crate) fn discover_composer_paths(
    root: &Path,
    include_dev: bool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let manifest_path = root.join("composer.json");
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
    let json: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid JSON in {}: {e}", manifest_path.display()))?;

    let mut scan_paths = Vec::new();
    let mut files = Vec::new();

    if let Some(autoload) = json.get("autoload") {
        collect_autoload_section(root, autoload, &mut scan_paths, &mut files);
    }
    if include_dev {
        if let Some(autoload_dev) = json.get("autoload-dev") {
            collect_autoload_section(root, autoload_dev, &mut scan_paths, &mut files);
        }
    }

    let vendor_dir = json
        .get("config")
        .and_then(|c| c.get("vendor-dir"))
        .and_then(Value::as_str)
        .unwrap_or("vendor");
    let composer_dir = root.join(vendor_dir).join("composer");
    let installed_path = composer_dir.join("installed.json");
    if installed_path.is_file() {
        if let Ok(inst_raw) = std::fs::read_to_string(&installed_path) {
            if let Ok(inst_json) = serde_json::from_str::<Value>(&inst_raw) {
                let dev_names: HashSet<String> = inst_json
                    .get("dev-package-names")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let packages = inst_json
                    .get("packages")
                    .and_then(Value::as_array)
                    .or_else(|| inst_json.as_array());
                if let Some(packages) = packages {
                    for pkg in packages {
                        let name = pkg.get("name").and_then(Value::as_str).unwrap_or("");
                        if !include_dev && dev_names.contains(name) {
                            continue;
                        }
                        let pkg_base = pkg
                            .get("install-path")
                            .and_then(Value::as_str)
                            .map(|rel| composer_dir.join(rel))
                            .unwrap_or_else(|| root.join(vendor_dir).join(name));
                        if let Some(autoload) = pkg.get("autoload") {
                            collect_autoload_section(
                                &pkg_base,
                                autoload,
                                &mut scan_paths,
                                &mut files,
                            );
                        }
                    }
                }
            }
        }
    }

    Ok((scan_paths, files))
}

fn collect_autoload_section(
    base: &Path,
    autoload: &Value,
    scan_paths: &mut Vec<PathBuf>,
    files: &mut Vec<PathBuf>,
) {
    for key in ["psr-4", "psr-0"] {
        if let Some(map) = autoload.get(key).and_then(Value::as_object) {
            for val in map.values() {
                match val {
                    Value::String(p) => scan_paths.push(base.join(p)),
                    Value::Array(arr) => {
                        for item in arr.iter().filter_map(Value::as_str) {
                            scan_paths.push(base.join(item));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(classmap) = autoload.get("classmap").and_then(Value::as_array) {
        for item in classmap.iter().filter_map(Value::as_str) {
            scan_paths.push(base.join(item));
        }
    }
    if let Some(flist) = autoload.get("files").and_then(Value::as_array) {
        for item in flist.iter().filter_map(Value::as_str) {
            files.push(base.join(item));
        }
    }
}

pub(crate) fn collect_php_files(dir: &Path, excludes: &[String], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    children.sort();
    for path in children {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if excludes.iter().any(|ex| ex == name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            // Skip Composer's generated autoload metadata directory so its
            // generated ClassLoader/static files don't shadow user classes.
            if name == "composer"
                && path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    == Some("vendor")
            {
                continue;
            }
            collect_php_files(&path, excludes, out);
        } else if meta.is_file() && path.extension().is_some_and(|e| e == "php") {
            out.push(path);
        }
    }
}

pub(crate) fn path_to_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

pub(crate) fn path_relative_bytes(abs: &Path, root: &Path) -> Vec<u8> {
    match abs.strip_prefix(root) {
        Ok(rel) => path_to_bytes(rel),
        Err(_) => path_to_bytes(abs),
    }
}

#[derive(Default, Debug)]
pub(crate) struct ScannedSymbols {
    pub(crate) classes: Vec<(Vec<u8>, SymbolKind)>,
    pub(crate) functions: Vec<Vec<u8>>,
    pub(crate) constants: Vec<Vec<u8>>,
    pub(crate) has_conditional: bool,
}

fn qualify(namespace: &[u8], name: &[u8]) -> Vec<u8> {
    if namespace.is_empty() {
        name.to_vec()
    } else {
        let mut out = Vec::with_capacity(namespace.len() + 1 + name.len());
        out.extend_from_slice(namespace);
        out.push(b'\\');
        out.extend_from_slice(name);
        out
    }
}

fn decode_php_string_literal(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 2 {
        return None;
    }
    let quote = raw[0];
    if (quote != b'\'' && quote != b'"') || *raw.last()? != quote {
        return None;
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == b'\\' && i + 1 < inner.len() {
            let next = inner[i + 1];
            if quote == b'\'' {
                if next == b'\\' || next == b'\'' {
                    out.push(next);
                    i += 2;
                    continue;
                }
            } else {
                match next {
                    b'\\' | b'"' | b'$' => {
                        out.push(next);
                        i += 2;
                        continue;
                    }
                    _ => return None,
                }
            }
        }
        if quote == b'"' && inner[i] == b'$' {
            return None;
        }
        out.push(inner[i]);
        i += 1;
    }
    Some(out)
}

/// Single-pass lexer scanner extracting top-level classes, interfaces, traits,
/// enums, functions, `const` declarations, and static `define()` constants.
pub(crate) fn scan_file_symbols(source: &[u8]) -> ScannedSymbols {
    let mut lexer = Lexer::new(source);
    let mut tokens = std::iter::from_fn(|| lexer.next_token())
        .filter(|t| !t.is_trivia())
        .peekable();

    let mut result = ScannedSymbols::default();
    let mut namespace: &[u8] = b"";
    let mut namespace_depth: usize = 0;
    let mut brace_depth: usize = 0;
    let mut type_depth: Option<usize> = None;
    let mut func_depth: Option<usize> = None;
    let mut entering_type = false;
    let mut entering_func = false;
    let mut previous: Option<TokenKind> = None;

    while let Some(token) = tokens.next() {
        match token.kind {
            TokenKind::Namespace if brace_depth == 0 => {
                let name = match tokens.peek() {
                    Some(next)
                        if matches!(next.kind, TokenKind::String | TokenKind::NameQualified) =>
                    {
                        tokens.next().expect("peeked namespace").text(source)
                    }
                    _ => b"",
                };
                match tokens.peek().map(|t| t.kind) {
                    Some(TokenKind::Char(b'{')) => {
                        namespace = name;
                        namespace_depth = brace_depth + 1;
                    }
                    Some(TokenKind::Char(b';')) => {
                        namespace = name;
                        namespace_depth = 0;
                    }
                    _ => {}
                }
            }
            TokenKind::Class | TokenKind::Interface | TokenKind::Trait | TokenKind::Enum
                if !matches!(
                    previous,
                    Some(
                        TokenKind::PaamayimNekudotayim
                            | TokenKind::ObjectOperator
                            | TokenKind::NullsafeObjectOperator
                            | TokenKind::New
                            | TokenKind::Function
                    )
                ) =>
            {
                if let Some(next) = tokens.peek().filter(|n| n.kind == TokenKind::String) {
                    let name = next.text(source);
                    let kind = match token.kind {
                        TokenKind::Class => SymbolKind::Class,
                        TokenKind::Interface => SymbolKind::Interface,
                        TokenKind::Trait => SymbolKind::Trait,
                        TokenKind::Enum => SymbolKind::Enum,
                        _ => unreachable!(),
                    };
                    if brace_depth > namespace_depth {
                        result.has_conditional = true;
                    }
                    result.classes.push((qualify(namespace, name), kind));
                    if type_depth.is_none() {
                        entering_type = true;
                    }
                }
            }
            TokenKind::Function
                if type_depth.is_none()
                    && func_depth.is_none()
                    && !matches!(
                        previous,
                        Some(
                            TokenKind::PaamayimNekudotayim
                                | TokenKind::ObjectOperator
                                | TokenKind::NullsafeObjectOperator
                                | TokenKind::Use
                        )
                    ) =>
            {
                if matches!(
                    tokens.peek().map(|t| t.kind),
                    Some(
                        TokenKind::Char(b'&')
                            | TokenKind::AmpersandFollowedByVarOrVararg
                            | TokenKind::AmpersandNotFollowedByVarOrVararg
                    )
                ) {
                    tokens.next();
                }
                if let Some(next) = tokens.peek().filter(|n| n.kind == TokenKind::String) {
                    let name = next.text(source);
                    if brace_depth > namespace_depth {
                        result.has_conditional = true;
                    }
                    result.functions.push(qualify(namespace, name));
                }
                entering_func = true;
            }
            TokenKind::Const
                if type_depth.is_none()
                    && func_depth.is_none()
                    && !matches!(
                        previous,
                        Some(
                            TokenKind::PaamayimNekudotayim
                                | TokenKind::ObjectOperator
                                | TokenKind::NullsafeObjectOperator
                                | TokenKind::Use
                        )
                    ) =>
            {
                let mut paren_depth = 0usize;
                let mut bracket_depth = 0usize;
                let mut expect_name = true;
                let mut last_kind = token.kind;
                while let Some(t) = tokens.peek().copied() {
                    match t.kind {
                        TokenKind::Char(b';') if paren_depth == 0 && bracket_depth == 0 => {
                            last_kind = t.kind;
                            tokens.next();
                            break;
                        }
                        TokenKind::String
                            if expect_name && paren_depth == 0 && bracket_depth == 0 =>
                        {
                            let name = t.text(source);
                            if brace_depth > namespace_depth {
                                result.has_conditional = true;
                            }
                            result.constants.push(qualify(namespace, name));
                            expect_name = false;
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b',') if paren_depth == 0 && bracket_depth == 0 => {
                            expect_name = true;
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b'(') => {
                            paren_depth += 1;
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b')') => {
                            paren_depth = paren_depth.saturating_sub(1);
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b'[') => {
                            bracket_depth += 1;
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b']') => {
                            bracket_depth = bracket_depth.saturating_sub(1);
                            last_kind = t.kind;
                            tokens.next();
                        }
                        TokenKind::Char(b'{') | TokenKind::Char(b'}')
                            if paren_depth == 0 && bracket_depth == 0 =>
                        {
                            break;
                        }
                        _ => {
                            last_kind = t.kind;
                            tokens.next();
                        }
                    }
                }
                previous = Some(last_kind);
                continue;
            }
            TokenKind::String | TokenKind::NameFullyQualified
                if type_depth.is_none()
                    && func_depth.is_none()
                    && !matches!(
                        previous,
                        Some(
                            TokenKind::PaamayimNekudotayim
                                | TokenKind::ObjectOperator
                                | TokenKind::NullsafeObjectOperator
                                | TokenKind::Function
                                | TokenKind::Const
                                | TokenKind::Class
                                | TokenKind::Interface
                                | TokenKind::Trait
                                | TokenKind::Enum
                                | TokenKind::New
                        )
                    ) =>
            {
                let txt = token.text(source);
                if txt.eq_ignore_ascii_case(b"define") || txt.eq_ignore_ascii_case(b"\\define") {
                    if matches!(tokens.peek().map(|t| t.kind), Some(TokenKind::Char(b'('))) {
                        tokens.next();
                        if let Some(arg) = tokens
                            .peek()
                            .copied()
                            .filter(|t| t.kind == TokenKind::ConstantEncapsedString)
                        {
                            tokens.next();
                            if matches!(tokens.peek().map(|t| t.kind), Some(TokenKind::Char(b',')))
                            {
                                if let Some(decoded) = decode_php_string_literal(arg.text(source)) {
                                    let trimmed =
                                        decoded.strip_prefix(b"\\").unwrap_or(&decoded).to_vec();
                                    if !trimmed.is_empty() {
                                        if brace_depth > namespace_depth {
                                            result.has_conditional = true;
                                        }
                                        result.constants.push(trimmed);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            TokenKind::Char(b';') => {
                entering_func = false;
                entering_type = false;
            }
            TokenKind::Char(b'{') | TokenKind::CurlyOpen | TokenKind::DollarOpenCurlyBraces => {
                brace_depth += 1;
                if entering_type && type_depth.is_none() {
                    type_depth = Some(brace_depth);
                    entering_type = false;
                } else if entering_func && func_depth.is_none() {
                    func_depth = Some(brace_depth);
                    entering_func = false;
                }
            }
            TokenKind::Char(b'}') => {
                if type_depth == Some(brace_depth) {
                    type_depth = None;
                }
                if func_depth == Some(brace_depth) {
                    func_depth = None;
                }
                if namespace_depth == brace_depth {
                    namespace = b"";
                    namespace_depth = 0;
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            TokenKind::HaltCompiler
                if brace_depth == namespace_depth
                    && !matches!(
                        previous,
                        Some(
                            TokenKind::PaamayimNekudotayim
                                | TokenKind::ObjectOperator
                                | TokenKind::NullsafeObjectOperator
                                | TokenKind::Function
                        )
                    ) =>
            {
                break;
            }
            _ => {}
        }
        previous = Some(token.kind);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_classes_functions_and_constants_across_namespaces() {
        let src = br#"<?php
namespace App\Demo;

const FOO = 1, BAR = [1, 2];
define('GLOBAL_DEF', 42);
\define("App\\Demo\\NS_DEF", 'ok');

if (!function_exists('App\Demo\helper_a')) {
    function helper_a(): int {
        define('INSIDE_FN_IGNORED', 1);
        return 1;
    }
}

function &ref_helper() {
    $closure = function () {
        define('INSIDE_CLOSURE_IGNORED', 2);
    };
}

class MyClass {
    const CLASS_CONST_IGNORED = 3;
    public function method_ignored() {
        $x = new class {};
    }
}

interface MyIface {}
trait MyTrait {}
enum MyEnum: string { case A = 'a'; }
"#;
        let scanned = scan_file_symbols(src);
        assert!(scanned.has_conditional);
        assert_eq!(
            scanned.classes,
            vec![
                (b"App\\Demo\\MyClass".to_vec(), SymbolKind::Class),
                (b"App\\Demo\\MyIface".to_vec(), SymbolKind::Interface),
                (b"App\\Demo\\MyTrait".to_vec(), SymbolKind::Trait),
                (b"App\\Demo\\MyEnum".to_vec(), SymbolKind::Enum),
            ]
        );
        assert_eq!(
            scanned.functions,
            vec![
                b"App\\Demo\\helper_a".to_vec(),
                b"App\\Demo\\ref_helper".to_vec(),
            ]
        );
        assert_eq!(
            scanned.constants,
            vec![
                b"App\\Demo\\FOO".to_vec(),
                b"App\\Demo\\BAR".to_vec(),
                b"GLOBAL_DEF".to_vec(),
                b"App\\Demo\\NS_DEF".to_vec(),
            ]
        );
    }
}
