//! CLI `php-rs build --bundle`, `php-rs run <app.prx>`, `php-rs bundle info`,
//! and embedded single-file executable self-detection.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

use php_engine::builtins::extensions::ExtensionRegistry;
use php_engine::bundle::{DEFAULT_VIRTUAL_ROOT, PrxBundle, PrxBundleBuilder};
use php_engine::symbol_index::{
    FILE_FLAG_CONDITIONAL, FILE_FLAG_SIDE_EFFECTS, FLAG_AUTHORITATIVE, PrecompileContext,
    SymbolIndexBuilder, content_hash,
};

use crate::index::{
    ScannedSymbols, collect_php_files, discover_composer_paths, path_relative_bytes,
    scan_file_symbols,
};

/// Fast startup probe called in `main()` BEFORE `cli::parse()`.
///
/// Reads only the last 32 bytes of `current_exe()`. If no `PRXFOOT1` trailer is
/// present (regular `php-rs` invocation), returns `None` immediately. Otherwise
/// executes the embedded `.prx` bundle with verbatim `std::env::args_os()`.
pub fn maybe_run_embedded() -> Option<ExitCode> {
    let exe = std::env::current_exe().ok()?;
    let bundle = match PrxBundle::open_embedded(&exe) {
        Ok(Some(b)) => b,
        Ok(None) => return None,
        Err(e) => {
            eprintln!("PHP Fatal error: failed to load embedded bundle: {e}");
            return Some(ExitCode::from(254));
        }
    };
    let args: Vec<OsString> = std::env::args_os().collect();
    Some(execute_bundle(&bundle, &args))
}

/// Dispatch `php-rs build ...`, `php-rs run <app.prx> ...`, or `php-rs bundle info <path>`.
pub fn dispatch<I>(args: I) -> Option<ExitCode>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<String> = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match args.first().map(String::as_str) {
        Some("build") => Some(run_build(&args[1..])),
        Some("bundle") => Some(run_bundle_cmd(&args[1..])),
        Some("run") if args.get(1).is_some_and(|p| p.ends_with(".prx")) => {
            Some(run_prx_file(&args[1..]))
        }
        _ => None,
    }
}

fn execute_bundle(bundle: &Arc<PrxBundle>, argv_os: &[OsString]) -> ExitCode {
    let registry = if bundle.extensions().is_empty() {
        php_engine::builtins::extensions::shared_registry()
    } else {
        let names: Vec<&str> = bundle.extensions().iter().map(String::as_str).collect();
        match ExtensionRegistry::select_builtins(&names) {
            Ok(reg) => Arc::new(reg),
            Err(e) => {
                eprintln!("PHP Fatal error: invalid bundle extension selection: {e}");
                return ExitCode::from(254);
            }
        }
    };

    let _request = php_engine::RequestGuard::begin();
    let mut vm = match php_engine::Vm::with_extensions("cli", registry) {
        Ok(vm) => vm,
        Err(e) => {
            eprintln!("PHP Fatal error: unable to initialize bundle VM: {e}");
            return ExitCode::from(254);
        }
    };
    for (k, v) in bundle.ini_defaults() {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.argv = argv_os
        .iter()
        .map(|a| php_engine::zval::ZStr::from(a.to_string_lossy().as_ref()))
        .collect();
    ExitCode::from(vm.run_bundle(bundle) as u8)
}

fn run_prx_file(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("Usage: php-rs run <app.prx> [args...]");
        return ExitCode::from(2);
    };
    let bundle = match PrxBundle::open_prx(Path::new(path)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Failed to open bundle '{path}': {e}");
            return ExitCode::from(1);
        }
    };
    let argv_os: Vec<OsString> = args.iter().map(OsString::from).collect();
    execute_bundle(&bundle, &argv_os)
}

fn run_bundle_cmd(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("info") => {
            let Some(path) = args.get(1) else {
                eprintln!("Usage: php-rs bundle info <file.prx | bundled-executable>");
                return ExitCode::from(2);
            };
            run_info(path)
        }
        Some("-h" | "--help" | "help") | None => {
            print_usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("Unknown bundle subcommand: {other}");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn run_info(path: &str) -> ExitCode {
    let bundle = match PrxBundle::open_any(Path::new(path)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Failed to open bundle '{path}': {e}");
            return ExitCode::from(1);
        }
    };
    let stats = bundle.stats();
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    println!("Bundle:        {path}");
    println!(
        "Kind:          {}",
        if stats.embedded {
            "single-file executable (embedded .prx)"
        } else {
            "standalone .prx archive"
        }
    );
    println!("Version:       {}", stats.version);
    println!("Virtual root:  {}", stats.virtual_root);
    println!(
        "Entrypoint:    {} (precompiled={}, abi_match={})",
        stats.entry_rel_path, stats.entry_precompiled, stats.entry_abi_matches
    );
    println!(
        "Extensions:    {}",
        if stats.extensions.is_empty() {
            "all (default)".to_string()
        } else {
            stats.extensions.join(", ")
        }
    );
    if !stats.ini_defaults.is_empty() {
        let pairs: Vec<String> = stats
            .ini_defaults
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        println!("INI defaults:  {}", pairs.join(", "));
    }
    if let Some(pkg_rules) = stats.sandbox_packages {
        println!("Sandbox:       enabled ({pkg_rules} explicit package rule(s))");
    }
    println!(
        "Assets:        {} ({:.1} KiB)",
        stats.asset_count,
        stats.assets_bytes as f64 / 1024.0
    );
    if let Some(idx) = bundle.symbol_index() {
        let is = idx.stats();
        println!(
            "Symbol index:  {} files ({} classes, {} functions, {} constants, {} eager, precompiled {}/{}) ({:.1} KiB)",
            is.file_count,
            is.class_count,
            is.func_count,
            is.const_count,
            is.eager_count,
            is.precompiled_count,
            is.file_count,
            stats.index_bytes as f64 / 1024.0
        );
    }
    println!(
        "Payload size:  {} bytes ({:.1} KiB)",
        stats.payload_bytes,
        stats.payload_bytes as f64 / 1024.0
    );
    if stats.embedded {
        println!(
            "Binary size:   {} bytes ({:.2} MiB)",
            file_size,
            file_size as f64 / (1024.0 * 1024.0)
        );
    }
    ExitCode::SUCCESS
}

fn print_usage() {
    println!(
        "Usage:\n  \
         php-rs build --bundle <entry.php> -o <output> [options]\n    \
           -o, --output <path>        Output executable (or .prx with --prx-only)\n    \
           --prx-only                 Emit standalone .prx archive instead of single-file binary\n    \
           --root <dir>               Project root directory (default: entrypoint directory)\n    \
           --scan <dir>               Scan directory for classes/functions/constants (repeatable)\n    \
           --composer                 Auto-discover paths & autoload.files from composer.json / installed.json\n    \
           --no-dev                   Skip autoload-dev when using --composer\n    \
           --asset <path>             Embed a static file or directory under prx://app/... (repeatable)\n    \
           --ext <list>               Comma-separated builtin extension allowlist (select_builtins)\n    \
           --policy <sandbox.json>    Bake package-level capability sandbox policy into the bundle\n    \
           -d, --ini <key=val>        Bake default INI setting into the bundle (repeatable)\n    \
           --eager <file>             Mark a side-effect file to run eagerly at startup (repeatable)\n    \
           -j, --jobs <N>             Parallel worker threads for AOT precompilation\n    \
           --runtime <path>           Custom php-rs executable to append payload to\n    \
           --minimal                  Auto-locate slim `php-rs-runtime` stub for compact binaries\n    \
           -q, --quiet                Suppress summary output\n  \
         php-rs run <app.prx> [args...]\n  \
         php-rs bundle info <file.prx | bundled-executable>"
    );
}

struct BundleFileWork {
    rel_bytes: Vec<u8>,
    virtual_path: Vec<u8>,
    source: Vec<u8>,
    mtime_ns: u64,
    content_hash: u64,
    scanned: ScannedSymbols,
    is_eager: bool,
    precompiled: Option<Vec<u8>>,
}

fn run_build(args: &[String]) -> ExitCode {
    let started = Instant::now();
    let mut entry: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut root_override: Option<PathBuf> = None;
    let mut scan_dirs: Vec<PathBuf> = Vec::new();
    let mut asset_paths: Vec<PathBuf> = Vec::new();
    let mut eager_paths: Vec<PathBuf> = Vec::new();
    let mut extensions: Vec<String> = Vec::new();
    let mut ini_defaults: Vec<(String, String)> = Vec::new();
    let mut policy_path: Option<PathBuf> = None;
    let mut runtime_override: Option<PathBuf> = None;
    let mut use_minimal_runtime = false;
    let mut excludes: Vec<String> = vec![".git".to_string(), "node_modules".to_string()];
    let mut use_composer = false;
    let mut include_dev = true;
    let mut prx_only = false;
    let mut jobs: Option<usize> = None;
    let mut quiet = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bundle" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing entrypoint path for --bundle");
                    return ExitCode::from(2);
                };
                entry = Some(PathBuf::from(v));
            }
            "--prx" => {
                prx_only = true;
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing entrypoint path for --prx");
                    return ExitCode::from(2);
                };
                entry = Some(PathBuf::from(v));
            }
            "--prx-only" => prx_only = true,
            "-o" | "--output" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for -o/--output");
                    return ExitCode::from(2);
                };
                output = Some(PathBuf::from(v));
            }
            "--root" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --root");
                    return ExitCode::from(2);
                };
                root_override = Some(PathBuf::from(v));
            }
            "--scan" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --scan");
                    return ExitCode::from(2);
                };
                scan_dirs.push(PathBuf::from(v));
            }
            "--asset" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --asset");
                    return ExitCode::from(2);
                };
                asset_paths.push(PathBuf::from(v));
            }
            "--eager" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --eager");
                    return ExitCode::from(2);
                };
                eager_paths.push(PathBuf::from(v));
            }
            "--exclude" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --exclude");
                    return ExitCode::from(2);
                };
                excludes.push(v.clone());
            }
            "--ext" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --ext");
                    return ExitCode::from(2);
                };
                for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    extensions.push(part.to_string());
                }
            }
            "--policy" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --policy");
                    return ExitCode::from(2);
                };
                policy_path = Some(PathBuf::from(v));
            }
            "-d" | "--ini" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for -d/--ini");
                    return ExitCode::from(2);
                };
                let (k, val) = v.split_once('=').unwrap_or((v.as_str(), "1"));
                ini_defaults.push((k.to_string(), val.to_string()));
            }
            "-j" | "--jobs" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for -j/--jobs");
                    return ExitCode::from(2);
                };
                let Ok(n) = v.parse::<usize>() else {
                    eprintln!("Invalid integer for -j/--jobs: {v}");
                    return ExitCode::from(2);
                };
                jobs = Some(n.max(1));
            }
            "--runtime" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("Missing value for --runtime");
                    return ExitCode::from(2);
                };
                runtime_override = Some(PathBuf::from(v));
            }
            "--minimal" => use_minimal_runtime = true,
            "--composer" => use_composer = true,
            "--no-dev" => include_dev = false,
            "-q" | "--quiet" => quiet = true,
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("Unknown option: {other}");
                return ExitCode::from(2);
            }
            positional => {
                if entry.is_none() {
                    entry = Some(PathBuf::from(positional));
                } else {
                    scan_dirs.push(PathBuf::from(positional));
                }
            }
        }
        i += 1;
    }

    let Some(entry_path) = entry else {
        eprintln!("Missing entrypoint file. Use: php-rs build --bundle <entry.php> -o <output>");
        return ExitCode::from(2);
    };
    let entry_canon = match std::fs::canonicalize(&entry_path) {
        Ok(p) if p.is_file() => p,
        Ok(_) => {
            eprintln!("Entrypoint is not a file: {}", entry_path.display());
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!(
                "Failed to resolve entrypoint '{}': {e}",
                entry_path.display()
            );
            return ExitCode::from(1);
        }
    };

    let root = match root_override {
        Some(r) => std::fs::canonicalize(&r).unwrap_or(r),
        None => entry_canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };

    let output_path = output.unwrap_or_else(|| {
        let stem = entry_canon
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app");
        if prx_only {
            PathBuf::from(format!("{stem}.prx"))
        } else {
            PathBuf::from(stem)
        }
    });

    // Validate extension selection up front so invalid `--ext` fails at build time.
    let target_registry = if extensions.is_empty() {
        php_engine::builtins::extensions::shared_registry()
    } else {
        let names: Vec<&str> = extensions.iter().map(String::as_str).collect();
        match ExtensionRegistry::select_builtins(&names) {
            Ok(reg) => Arc::new(reg),
            Err(e) => {
                eprintln!("Invalid --ext selection: {e}");
                return ExitCode::from(2);
            }
        }
    };

    let mut composer_files_candidates: HashSet<PathBuf> = HashSet::new();
    if use_composer {
        match discover_composer_paths(&root, include_dev) {
            Ok((paths, files)) => {
                scan_dirs.extend(paths);
                for f in files {
                    if let Ok(c) = std::fs::canonicalize(&f) {
                        composer_files_candidates.insert(c.clone());
                        scan_dirs.push(c);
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

    let mut php_files = Vec::new();
    for dir in &scan_dirs {
        let Ok(canon) = std::fs::canonicalize(dir) else {
            if !use_composer {
                eprintln!("Failed to resolve scan path '{}'", dir.display());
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
    // Never duplicate the entrypoint script itself into the symbol index.
    php_files.retain(|p| p != &entry_canon);

    let eager_canon: HashSet<PathBuf> = eager_paths
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();

    let mut work: Vec<BundleFileWork> = Vec::new();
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
        let is_eager = eager_canon.contains(&abs_path)
            || (!has_symbols && composer_files_candidates.contains(&abs_path));
        if !has_symbols && !is_eager {
            continue;
        }
        let rel_bytes = path_relative_bytes(&abs_path, &root);
        let mut virtual_path = Vec::with_capacity(DEFAULT_VIRTUAL_ROOT.len() + 1 + rel_bytes.len());
        virtual_path.extend_from_slice(DEFAULT_VIRTUAL_ROOT);
        virtual_path.push(b'/');
        virtual_path.extend_from_slice(&rel_bytes);
        work.push(BundleFileWork {
            rel_bytes,
            virtual_path,
            source,
            mtime_ns,
            content_hash: chash,
            scanned,
            is_eager,
            precompiled: None,
        });
    }

    // Parallel AOT precompilation against the exact target extension registry.
    let ctx = PrecompileContext::from_extensions(target_registry);
    if !work.is_empty() {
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
                        item.precompiled =
                            ctx_ref.precompile_source(&item.source, &item.virtual_path, true);
                    }
                });
            }
        });
    }

    let mut idx_builder = SymbolIndexBuilder::new();
    let mut fallback_assets: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for item in work {
        // If an indexed file couldn't be precompiled (e.g. anonymous class),
        // also embed its raw bytes as an asset so runtime fallback works offline.
        if item.precompiled.is_none() {
            fallback_assets.push((item.rel_bytes.clone(), item.source));
        }
        let mut fflags = 0u16;
        if item.scanned.has_conditional {
            fflags |= FILE_FLAG_CONDITIONAL;
        }
        if item.is_eager {
            fflags |= FILE_FLAG_SIDE_EFFECTS;
        }
        let fid = idx_builder.add_file_with_template(
            item.rel_bytes,
            item.mtime_ns,
            item.content_hash,
            fflags,
            item.precompiled,
        );
        for (name, kind) in &item.scanned.classes {
            idx_builder.add_class(name, *kind, fid);
        }
        for name in &item.scanned.functions {
            idx_builder.add_function(name, fid);
        }
        for name in &item.scanned.constants {
            idx_builder.add_constant(name, fid);
        }
        if item.is_eager {
            idx_builder.add_eager_file(fid);
        }
    }

    let idx_bytes = if idx_builder.file_count() > 0 {
        idx_builder.build(DEFAULT_VIRTUAL_ROOT, FLAG_AUTHORITATIVE)
    } else {
        Vec::new()
    };

    let entry_source = match std::fs::read(&entry_canon) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Failed to read entrypoint '{}': {e}", entry_canon.display());
            return ExitCode::from(1);
        }
    };
    let entry_rel = path_relative_bytes(&entry_canon, &root);
    let mut entry_virtual = Vec::with_capacity(DEFAULT_VIRTUAL_ROOT.len() + 1 + entry_rel.len());
    entry_virtual.extend_from_slice(DEFAULT_VIRTUAL_ROOT);
    entry_virtual.push(b'/');
    entry_virtual.extend_from_slice(&entry_rel);
    let entry_precompiled = ctx.precompile_source(&entry_source, &entry_virtual, true);

    let sandbox_policy = match &policy_path {
        Some(p) => match php_engine::sandbox::SandboxPolicy::from_file(p) {
            Ok(pol) => Some(pol),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let mut bundle_builder = PrxBundleBuilder::new(entry_rel, entry_source)
        .virtual_root(DEFAULT_VIRTUAL_ROOT.to_vec())
        .entry_precompiled(entry_precompiled)
        .extensions(extensions)
        .ini_defaults(ini_defaults)
        .sandbox_policy(sandbox_policy)
        .symbol_index(idx_bytes);

    let mut asset_files: Vec<PathBuf> = Vec::new();
    for ap in &asset_paths {
        let Ok(canon) = std::fs::canonicalize(ap) else {
            eprintln!("Failed to resolve asset path '{}'", ap.display());
            return ExitCode::from(1);
        };
        if canon.is_file() {
            asset_files.push(canon);
        } else if canon.is_dir() {
            collect_all_files(&canon, &excludes, &mut asset_files);
        }
    }
    asset_files.sort();
    asset_files.dedup();

    let mut seen_assets: HashSet<Vec<u8>> = HashSet::new();
    for af in asset_files {
        let Ok(bytes) = std::fs::read(&af) else {
            continue;
        };
        let rel = path_relative_bytes(&af, &root);
        if seen_assets.insert(rel.clone()) {
            bundle_builder.add_asset(rel, bytes);
        }
    }
    for (rel, bytes) in fallback_assets {
        if seen_assets.insert(rel.clone()) {
            bundle_builder.add_asset(rel, bytes);
        }
    }

    let payload = match bundle_builder.build() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to serialize .prx bundle: {e}");
            return ExitCode::from(1);
        }
    };

    if prx_only {
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Err(e) = std::fs::write(&output_path, &payload) {
            eprintln!("Failed to write '{}': {e}", output_path.display());
            return ExitCode::from(1);
        }
        if !quiet {
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            println!(
                "Built .prx archive {} ({:.1} KiB: {} indexed files [{}/{} precompiled], {} assets) in {:.1} ms",
                output_path.display(),
                payload.len() as f64 / 1024.0,
                idx_builder.file_count(),
                idx_builder.precompiled_count(),
                idx_builder.file_count(),
                seen_assets.len(),
                elapsed_ms,
            );
        }
        return ExitCode::SUCCESS;
    }

    let runtime_exe = match runtime_override {
        Some(p) => p,
        None if use_minimal_runtime => match locate_minimal_runtime() {
            Some(p) => p,
            None => {
                eprintln!(
                    "Unable to locate `php-rs-runtime`. Build it first with:\n  \
                     cargo build --profile runtime -p php-runtime\n\
                     or pass --runtime /path/to/php-rs-runtime"
                );
                return ExitCode::from(1);
            }
        },
        None => match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Failed to locate current php-rs runtime binary: {e}");
                return ExitCode::from(1);
            }
        },
    };
    let final_size =
        match PrxBundleBuilder::write_single_binary(&runtime_exe, &output_path, &payload) {
            Ok(sz) => sz,
            Err(e) => {
                eprintln!(
                    "Failed to emit single-file binary '{}': {e}",
                    output_path.display()
                );
                return ExitCode::from(1);
            }
        };

    // On macOS arm64, appending bytes invalidates the copied Mach-O ad-hoc
    // signature; re-sign ad-hoc so the executable runs cleanly without SIGKILL.
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&output_path)
            .output();
        match status {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                eprintln!(
                    "Warning: codesign failed for '{}': {}",
                    output_path.display(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Err(e) => {
                eprintln!("Warning: unable to run codesign: {e}");
            }
        }
    }

    if !quiet {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "Built single-file executable {} ({:.2} MiB; payload {:.1} KiB: {} indexed files [{}/{} precompiled], {} assets) in {:.1} ms",
            output_path.display(),
            final_size as f64 / (1024.0 * 1024.0),
            payload.len() as f64 / 1024.0,
            idx_builder.file_count(),
            idx_builder.precompiled_count(),
            idx_builder.file_count(),
            seen_assets.len(),
            elapsed_ms,
        );
    }
    ExitCode::SUCCESS
}

fn locate_minimal_runtime() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("PHPRS_RUNTIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let bin_dir = exe.parent()?;
    // 1. Sibling binary next to `php-rs` (e.g. installed `/usr/local/bin/php-rs-runtime`)
    let sibling = bin_dir.join("php-rs-runtime");
    if sibling.is_file() {
        return Some(sibling);
    }
    // 2. Workspace target profiles (`target/runtime/php-rs-runtime`, `target/release/...`, `target/debug/...`)
    let target_dir = bin_dir.parent()?;
    for profile in ["runtime", "release", "debug"] {
        let candidate = target_dir.join(profile).join("php-rs-runtime");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn collect_all_files(dir: &Path, excludes: &[String], out: &mut Vec<PathBuf>) {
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
            collect_all_files(&path, excludes, out);
        } else if meta.is_file() {
            out.push(path);
        }
    }
}
