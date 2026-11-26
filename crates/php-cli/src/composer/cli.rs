use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use serde_json::{Value, json};

use super::{
    Result, audit, install, lockfile, manifest_filename, repository_config,
    script_callbacks::PluginCommandInfo, scripts, update::read_optional,
};

pub(super) struct CommandMeta {
    pub(super) name: &'static str,
    pub(super) aliases: &'static [&'static str],
    pub(super) description: &'static str,
}

pub(super) const COMMANDS: &[CommandMeta] = &[
    CommandMeta {
        name: "about",
        aliases: &[],
        description: "Shows a short information about Composer",
    },
    CommandMeta {
        name: "archive",
        aliases: &[],
        description: "Creates an archive of this composer package",
    },
    CommandMeta {
        name: "audit",
        aliases: &[],
        description: "Checks for security vulnerability advisories for installed packages",
    },
    CommandMeta {
        name: "browse",
        aliases: &["home"],
        description: "Opens the package's repository URL or homepage in your browser",
    },
    CommandMeta {
        name: "bump",
        aliases: &[],
        description: "Increases the lower limit of your composer.json requirements to the currently installed versions",
    },
    CommandMeta {
        name: "check-platform-reqs",
        aliases: &[],
        description: "Check that platform requirements are satisfied",
    },
    CommandMeta {
        name: "clear-cache",
        aliases: &["clearcache", "cc"],
        description: "Clears composer's internal package cache",
    },
    CommandMeta {
        name: "completion",
        aliases: &[],
        description: "Dump the shell completion script",
    },
    CommandMeta {
        name: "config",
        aliases: &[],
        description: "Sets config options",
    },
    CommandMeta {
        name: "create-project",
        aliases: &[],
        description: "Creates new project from a package into given directory",
    },
    CommandMeta {
        name: "depends",
        aliases: &["why"],
        description: "Shows which packages cause the given package to be installed",
    },
    CommandMeta {
        name: "diagnose",
        aliases: &[],
        description: "Diagnoses the system to identify common errors",
    },
    CommandMeta {
        name: "dump-autoload",
        aliases: &["dumpautoload"],
        description: "Dumps the autoloader",
    },
    CommandMeta {
        name: "exec",
        aliases: &[],
        description: "Executes a vendored binary/script",
    },
    CommandMeta {
        name: "fund",
        aliases: &[],
        description: "Discover how to help fund the maintenance of your dependencies",
    },
    CommandMeta {
        name: "global",
        aliases: &["g"],
        description: "Allows running commands in the global composer dir ($COMPOSER_HOME)",
    },
    CommandMeta {
        name: "help",
        aliases: &[],
        description: "Display help for a command",
    },
    CommandMeta {
        name: "init",
        aliases: &[],
        description: "Creates a basic composer.json file in current directory",
    },
    CommandMeta {
        name: "install",
        aliases: &["i"],
        description: "Installs the project dependencies from the composer.lock file if present, or falls back on the composer.json",
    },
    CommandMeta {
        name: "licenses",
        aliases: &[],
        description: "Shows information about licenses of dependencies",
    },
    CommandMeta {
        name: "list",
        aliases: &[],
        description: "List commands",
    },
    CommandMeta {
        name: "outdated",
        aliases: &[],
        description: "Shows a list of installed packages that have updates available, including their latest version",
    },
    CommandMeta {
        name: "policy",
        aliases: &[],
        description: "Manages custom dependency policies and their sources",
    },
    CommandMeta {
        name: "prohibits",
        aliases: &["why-not"],
        description: "Shows which packages prevent the given package from being installed",
    },
    CommandMeta {
        name: "reinstall",
        aliases: &[],
        description: "Uninstalls and reinstalls the given package names",
    },
    CommandMeta {
        name: "remove",
        aliases: &["rm", "uninstall"],
        description: "Removes a package from the require or require-dev",
    },
    CommandMeta {
        name: "repository",
        aliases: &["repo"],
        description: "Manages repositories",
    },
    CommandMeta {
        name: "require",
        aliases: &["r"],
        description: "Adds required packages to your composer.json and installs them",
    },
    CommandMeta {
        name: "run-script",
        aliases: &["run"],
        description: "Runs the scripts defined in composer.json",
    },
    CommandMeta {
        name: "search",
        aliases: &[],
        description: "Searches for packages",
    },
    CommandMeta {
        name: "self-update",
        aliases: &["selfupdate"],
        description: "Updates composer.phar to the latest version",
    },
    CommandMeta {
        name: "show",
        aliases: &["info"],
        description: "Shows information about packages",
    },
    CommandMeta {
        name: "status",
        aliases: &[],
        description: "Shows a list of locally modified packages",
    },
    CommandMeta {
        name: "suggests",
        aliases: &["suggest"],
        description: "Shows package suggestions",
    },
    CommandMeta {
        name: "update",
        aliases: &["u", "upgrade"],
        description: "Updates your dependencies to the latest version according to composer.json, and updates the composer.lock file",
    },
    CommandMeta {
        name: "validate",
        aliases: &[],
        description: "Validates a composer.json and composer.lock",
    },
];

pub(super) enum ResolvedCommand {
    Builtin(&'static str),
    Plugin(String, PathBuf),
    Script(String),
    Ambiguous(Vec<String>),
    Unknown,
}

fn working_dir_from_args(args: &[OsString]) -> PathBuf {
    let mut dir = PathBuf::from(".");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("-d" | "--working-dir") => {
                if let Some(next) = iter.next() {
                    dir = PathBuf::from(next);
                }
            }
            Some(opt) if opt.starts_with("--working-dir=") => {
                dir = PathBuf::from(&opt["--working-dir=".len()..]);
            }
            _ => {}
        }
    }
    dir.canonicalize().unwrap_or(dir)
}

fn has_no_plugins(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg.to_str() == Some("--no-plugins"))
}

pub(super) fn find_parent_manifest_dir(start: &Path) -> Option<PathBuf> {
    let manifest_name = manifest_filename();
    if start.join(&manifest_name).is_file() {
        return None;
    }
    let global = repository_config::global(start).ok().flatten();
    let setting = global
        .as_ref()
        .and_then(|g| g.get("config"))
        .and_then(|c| c.get("use-parent-dir"));
    let allowed = match setting {
        Some(lockfile::Json::Bool(true)) => true,
        Some(lockfile::Json::Text(mode)) if mode.eq_ignore_ascii_case("true") => true,
        _ => false,
    };
    if !allowed {
        return None;
    }
    let mut current = start.parent();
    while let Some(dir) = current {
        if dir.join(&manifest_name).is_file() {
            return Some(dir.to_path_buf());
        }
        current = dir.parent();
    }
    None
}

fn load_project_scripts_and_plugins(
    root: &Path,
    no_plugins: bool,
) -> (Vec<String>, Vec<PluginCommandInfo>) {
    let manifest_path = super::manifest_path(root);
    let Ok(source) = fs::read(&manifest_path) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(manifest) = serde_json::from_slice::<Value>(&source) else {
        return (Vec::new(), Vec::new());
    };
    let script_names: Vec<String> = manifest["scripts"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k.clone())
        .collect();
    let plugin_commands = if no_plugins {
        Vec::new()
    } else {
        discover_plugin_commands_in(root, &source, &manifest).unwrap_or_default()
    };
    (script_names, plugin_commands)
}

fn discover_plugin_commands_in(
    root: &Path,
    source: &[u8],
    manifest: &Value,
) -> Result<Vec<PluginCommandInfo>> {
    let vendor_dir = install::vendor_directory(manifest)?;
    if !root
        .join(&vendor_dir)
        .join("composer/installed.json")
        .is_file()
    {
        return Ok(Vec::new());
    }
    let mut options = install::Options::default();
    options.no_interaction = true;
    let mut runner = install::scripts(root, manifest, &options)?;
    runner.activate_installed_plugins(source, false)?;
    if runner.active_plugin_names().is_empty() {
        return Ok(Vec::new());
    }
    runner.discover_plugin_commands()
}

pub(super) fn run_plugin_command(
    root: &Path,
    name: &str,
    args: impl Iterator<Item = OsString>,
) -> Result<ExitCode> {
    let manifest_path = super::manifest_path(root);
    let source = fs::read(&manifest_path)?;
    let manifest = install::json_from_bytes(&manifest_path, &source)?;
    let mut options = install::Options::default();
    let collected: Vec<String> = args
        .filter_map(|a| a.into_string().ok())
        .filter(|a| !matches!(a.as_str(), "--no-plugins" | "--no-interaction" | "-n"))
        .collect();
    options.no_interaction = true;
    let mut runner = install::scripts(root, &manifest, &options)?;
    runner.activate_installed_plugins(&source, false)?;
    runner.run_plugin_command(name, &collected)
}

fn canonical_builtin(name: &str) -> Option<&'static str> {
    if name == "_complete" {
        return Some("_complete");
    }
    for cmd in COMMANDS {
        if cmd.name == name || cmd.aliases.contains(&name) {
            return Some(cmd.name);
        }
    }
    None
}

pub(super) fn resolve_command(
    input: &str,
    global_args: &[OsString],
    rest_args: &[OsString],
) -> ResolvedCommand {
    if let Some(canonical) = canonical_builtin(input) {
        return ResolvedCommand::Builtin(canonical);
    }
    if input.starts_with('-') {
        return ResolvedCommand::Unknown;
    }
    let all_args: Vec<OsString> = global_args
        .iter()
        .chain(rest_args.iter())
        .cloned()
        .collect();
    let root = working_dir_from_args(&all_args);
    let no_plugins = has_no_plugins(&all_args);
    let (project_scripts, plugin_commands) = load_project_scripts_and_plugins(&root, no_plugins);

    // Exact plugin command or alias match
    for cmd in &plugin_commands {
        if cmd.name == input || cmd.aliases.iter().any(|a| a == input) {
            return ResolvedCommand::Plugin(cmd.name.clone(), root);
        }
    }
    // Exact project script match
    if project_scripts.iter().any(|s| s == input) {
        return ResolvedCommand::Script(input.to_owned());
    }

    // Symfony-style unambiguous prefix matching (supports colon-separated segments too, e.g. `d-a` or `inst`)
    let mut matches: BTreeMap<String, MatchKind> = BTreeMap::new();
    for cmd in COMMANDS {
        if prefix_matches(input, cmd.name)
            || cmd.aliases.iter().any(|alias| prefix_matches(input, alias))
        {
            matches.insert(cmd.name.to_owned(), MatchKind::Builtin(cmd.name));
        }
    }
    for cmd in &plugin_commands {
        if prefix_matches(input, &cmd.name)
            || cmd.aliases.iter().any(|alias| prefix_matches(input, alias))
        {
            matches
                .entry(cmd.name.clone())
                .or_insert_with(|| MatchKind::Plugin(cmd.name.clone()));
        }
    }
    for script in &project_scripts {
        if prefix_matches(input, script) {
            matches
                .entry(script.clone())
                .or_insert_with(|| MatchKind::Script(script.clone()));
        }
    }

    match matches.len() {
        0 => ResolvedCommand::Unknown,
        1 => match matches.into_values().next().unwrap() {
            MatchKind::Builtin(name) => ResolvedCommand::Builtin(name),
            MatchKind::Plugin(name) => ResolvedCommand::Plugin(name, root),
            MatchKind::Script(name) => ResolvedCommand::Script(name),
        },
        _ => ResolvedCommand::Ambiguous(matches.into_keys().collect()),
    }
}

enum MatchKind {
    Builtin(&'static str),
    Plugin(String),
    Script(String),
}

fn prefix_matches(input: &str, candidate: &str) -> bool {
    if candidate.starts_with(input) {
        return true;
    }
    // Symfony Console namespace prefix matching (`foo:bar` matched by `f:b`)
    if input.contains(':') && candidate.contains(':') {
        let in_parts: Vec<&str> = input.split(':').collect();
        let cand_parts: Vec<&str> = candidate.split(':').collect();
        if in_parts.len() == cand_parts.len() {
            return in_parts
                .iter()
                .zip(cand_parts.iter())
                .all(|(i, c)| c.starts_with(i));
        }
    }
    false
}

pub(super) fn about(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer about");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-d" | "--working-dir") => {
                let _ = args.next();
            }
            Some(opt) if opt.starts_with("--working-dir=") => {}
            Some(
                "--no-ansi" | "--ansi" | "-n" | "--no-interaction" | "--no-plugins"
                | "--no-scripts" | "-q" | "--quiet" | "-v" | "-vv" | "-vvv",
            ) => {}
            _ => {}
        }
    }
    println!(
        "Composer - Dependency Manager for PHP - version php-rs {}",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "Composer is a dependency manager tracking local dependencies of your projects and libraries."
    );
    println!("See https://getcomposer.org/ for more information.");
    Ok(ExitCode::SUCCESS)
}

pub(super) fn list(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut raw = false;
    let mut format = "txt".to_owned();
    let mut directory = PathBuf::from(".");
    let mut no_plugins = false;
    let mut namespace: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer list [--raw] [--format=txt|json] [namespace]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("--raw") => raw = true,
            Some("--format") => {
                format = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .ok_or("missing --format value")?;
            }
            Some(opt) if opt.starts_with("--format=") => {
                format = opt["--format=".len()..].to_owned();
            }
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(opt) if opt.starts_with("--working-dir=") => {
                directory = opt["--working-dir=".len()..].into();
            }
            Some("--no-plugins") => no_plugins = true,
            Some(
                "--no-scripts" | "--no-interaction" | "-n" | "--no-ansi" | "--ansi" | "-q"
                | "--quiet",
            ) => {}
            Some(val) if !val.starts_with('-') => {
                namespace = Some(val.to_owned());
            }
            _ => {}
        }
    }

    let root = directory.canonicalize().unwrap_or(directory);
    let (project_scripts, plugin_commands) = load_project_scripts_and_plugins(&root, no_plugins);

    let mut entries: Vec<(String, String, Vec<String>)> = COMMANDS
        .iter()
        .map(|cmd| {
            (
                cmd.name.to_owned(),
                cmd.description.to_owned(),
                cmd.aliases.iter().map(|s| (*s).to_owned()).collect(),
            )
        })
        .collect();
    for cmd in plugin_commands {
        if cmd.hidden {
            continue;
        }
        if !entries.iter().any(|(n, _, _)| n == &cmd.name) {
            entries.push((cmd.name, cmd.description, cmd.aliases));
        }
    }
    for script in project_scripts {
        if !super::reserved_command(&script)
            && !matches!(
                script.to_ascii_lowercase().replace('_', "-").as_str(),
                "pre-install-cmd"
                    | "post-install-cmd"
                    | "pre-update-cmd"
                    | "post-update-cmd"
                    | "pre-status-cmd"
                    | "post-status-cmd"
                    | "pre-autoload-dump"
                    | "post-autoload-dump"
                    | "post-root-package-install"
                    | "post-create-project-cmd"
                    | "pre-archive-cmd"
                    | "post-archive-cmd"
                    | "pre-package-install"
                    | "post-package-install"
                    | "pre-package-update"
                    | "post-package-update"
                    | "pre-package-uninstall"
                    | "post-package-uninstall"
            )
            && !entries.iter().any(|(n, _, _)| n == &script)
        {
            entries.push((
                script.clone(),
                format!("Runs the {script} script as defined in composer.json."),
                Vec::new(),
            ));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    if let Some(ns) = &namespace {
        let prefix = format!("{ns}:");
        entries.retain(|(name, _, _)| name.starts_with(&prefix));
    }

    if format == "json" {
        let commands: Vec<Value> = entries
            .iter()
            .map(|(name, desc, aliases)| {
                json!({
                    "name": name,
                    "description": desc,
                    "aliases": aliases,
                })
            })
            .collect();
        let doc = json!({
            "application": {
                "name": "Composer",
                "version": format!("php-rs {}", env!("CARGO_PKG_VERSION")),
            },
            "commands": commands,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }

    if raw {
        let width = entries
            .iter()
            .map(|(name, _, _)| name.len())
            .max()
            .unwrap_or(0)
            + 2;
        for (name, desc, _) in &entries {
            println!("{name:<width$}{desc}");
        }
        return Ok(ExitCode::SUCCESS);
    }

    println!("Composer version php-rs {}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Usage:");
    println!("  command [options] [arguments]");
    println!();
    println!("Options:");
    println!("  -h, --help                     Display help for the given command.");
    println!("  -V, --version                  Display this application version");
    println!(
        "  -d, --working-dir=WORKING-DIR  If specified, use the given directory as working directory."
    );
    println!("      --no-plugins               Disables all plugins.");
    println!(
        "      --no-scripts               Skips the execution of all scripts defined in composer.json file."
    );
    println!("  -n, --no-interaction           Do not ask any interactive question");
    println!();
    println!("Available commands:");
    let width = entries
        .iter()
        .map(|(name, _, aliases)| {
            if aliases.is_empty() {
                name.len()
            } else {
                name.len() + 3 + aliases.join(", ").len()
            }
        })
        .max()
        .unwrap_or(0)
        + 2;
    for (name, desc, aliases) in &entries {
        let label = if aliases.is_empty() {
            name.clone()
        } else {
            format!("{name} [{}]", aliases.join("|"))
        };
        println!("  {label:<width$}{desc}");
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn help(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut global = Vec::new();
    let mut target: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer help [command_name]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-d" | "--working-dir") => {
                global.push(arg);
                if let Some(next) = args.next() {
                    global.push(next);
                }
            }
            Some(opt) if opt.starts_with("--working-dir=") => global.push(arg),
            Some("--no-plugins") => global.push(arg),
            Some(opt) if opt.starts_with('-') => {}
            Some(name) => {
                target = Some(name.to_owned());
                break;
            }
            None => {}
        }
    }
    let Some(name) = target else {
        println!("Description:");
        println!("  Display help for a command");
        println!();
        println!("Usage:");
        println!("  help [options] [--] [<command_name>]");
        return Ok(ExitCode::SUCCESS);
    };
    match resolve_command(&name, &global, &[]) {
        ResolvedCommand::Builtin(canonical) => {
            if let Some(meta) = COMMANDS.iter().find(|c| c.name == canonical) {
                println!("Description:");
                println!("  {}", meta.description);
                println!();
            }
            if let Some(run) = super::builtin_command::<std::vec::IntoIter<OsString>>(canonical) {
                let mut help_args = global;
                help_args.push(OsString::from("--help"));
                return run(help_args.into_iter());
            }
            Ok(ExitCode::SUCCESS)
        }
        ResolvedCommand::Plugin(cmd_name, root) => {
            run_plugin_command(&root, &cmd_name, [OsString::from("--help")].into_iter())
        }
        ResolvedCommand::Script(script_name) => {
            println!("Description:");
            println!("  Runs the \"{script_name}\" script as defined in composer.json.");
            println!();
            println!("Usage:");
            println!("  {script_name} [--] [<args>...]");
            Ok(ExitCode::SUCCESS)
        }
        ResolvedCommand::Ambiguous(candidates) => {
            eprintln!("Command \"{name}\" is ambiguous.");
            eprintln!("Did you mean one of these?");
            for c in candidates {
                eprintln!("    {c}");
            }
            Ok(ExitCode::FAILURE)
        }
        ResolvedCommand::Unknown => {
            eprintln!("Command \"{name}\" is not defined.");
            Ok(ExitCode::FAILURE)
        }
    }
}

pub(super) fn browse(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut homepage_only = false;
    let mut show_only = false;
    let mut packages = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!(
                    "Usage: php-rs composer browse [-H|--homepage] [-s|--show] [--working-dir DIR] [packages...]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("-H" | "--homepage") => homepage_only = true,
            Some("-s" | "--show") => show_only = true,
            Some("-d" | "--working-dir") => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            Some(opt) if opt.starts_with("--working-dir=") => {
                directory = opt["--working-dir=".len()..].into();
            }
            Some("--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" | "--no-ansi") => {}
            Some(val) if !val.starts_with('-') => packages.push(val.to_ascii_lowercase()),
            _ => {
                return Err(format!("unsupported browse option: {}", arg.to_string_lossy()).into());
            }
        }
    }
    let root = directory.canonicalize()?;
    let manifest_path = super::manifest_path(&root);
    let manifest = read_optional(&manifest_path)?
        .map(|bytes| install::json_from_bytes(&manifest_path, &bytes))
        .transpose()?;

    if packages.is_empty() {
        let Some(manifest) = &manifest else {
            return Err("No composer.json found in current directory".into());
        };
        let url = package_browse_url(manifest, homepage_only);
        return handle_browse_url(
            manifest["name"].as_str().unwrap_or("root package"),
            url.as_deref(),
            homepage_only,
            show_only,
        );
    }

    let mut installed_map: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(manifest) = &manifest {
        let vendor_dir = install::vendor_directory(manifest)?;
        let installed_path = root.join(&vendor_dir).join("composer/installed.json");
        if let Some(bytes) = read_optional(&installed_path)?
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
        {
            for entry in audit::installed_entries(&value) {
                if let Some(name) = entry["name"].as_str() {
                    installed_map.insert(name.to_ascii_lowercase(), entry.clone());
                }
            }
        }
        let lock_path = lockfile::path_for_manifest(&manifest_path);
        if let Some(bytes) = read_optional(&lock_path)?
            && let Ok(lock) = serde_json::from_slice::<Value>(&bytes)
        {
            for entry in audit::locked_entries(&lock) {
                if let Some(name) = entry["name"].as_str() {
                    installed_map
                        .entry(name.to_ascii_lowercase())
                        .or_insert_with(|| entry.clone());
                }
            }
        }
    }

    let mut exit = ExitCode::SUCCESS;
    for name in &packages {
        let Some(pkg) = installed_map.get(name) else {
            eprintln!("Package {name} not found");
            exit = ExitCode::FAILURE;
            continue;
        };
        let url = package_browse_url(pkg, homepage_only);
        if handle_browse_url(name, url.as_deref(), homepage_only, show_only)? != ExitCode::SUCCESS {
            exit = ExitCode::FAILURE;
        }
    }
    Ok(exit)
}

fn package_browse_url(pkg: &Value, homepage_only: bool) -> Option<String> {
    if homepage_only {
        return pkg["homepage"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    if let Some(url) = pkg["support"]["source"].as_str().filter(|s| !s.is_empty()) {
        return Some(url.to_owned());
    }
    if let Some(url) = pkg["source"]["url"].as_str().filter(|s| !s.is_empty()) {
        return Some(normalize_repo_url(url));
    }
    pkg["homepage"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_repo_url(raw: &str) -> String {
    let mut url = raw.trim().to_owned();
    if let Some(rest) = url.strip_prefix("git@")
        && let Some((host, path)) = rest.split_once(':')
    {
        url = format!("https://{host}/{path}");
    } else if let Some(rest) = url.strip_prefix("git://") {
        url = format!("https://{rest}");
    }
    if let Some(stripped) = url.strip_suffix(".git") {
        url = stripped.to_owned();
    }
    url
}

fn handle_browse_url(
    name: &str,
    url: Option<&str>,
    homepage_only: bool,
    show_only: bool,
) -> Result<ExitCode> {
    let Some(url) = url else {
        let kind = if homepage_only {
            "homepage"
        } else {
            "source URL or homepage"
        };
        eprintln!("Invalid or missing {kind} for {name}");
        return Ok(ExitCode::FAILURE);
    };
    if show_only || env::var_os("COMPOSER_TEST_SUITE").is_some() {
        println!("{url}");
        return Ok(ExitCode::SUCCESS);
    }
    let opened = if cfg!(target_os = "macos") {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    } else if cfg!(windows) {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    } else {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !opened {
        println!("{url}");
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn completion(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut shell: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer completion [bash|zsh|fish]");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-d" | "--working-dir") => {
                let _ = args.next();
            }
            Some(opt) if opt.starts_with('-') => {}
            Some(val) => shell = Some(val.to_ascii_lowercase()),
            None => {}
        }
    }
    let shell = shell.unwrap_or_else(|| {
        env::var("SHELL")
            .ok()
            .and_then(|s| {
                Path::new(&s)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "bash".into())
    });
    match shell.as_str() {
        "bash" => {
            println!(
                r#"_sf_composer() {{
    local cur prev words cword
    COMPREPLY=()
    cur="${{COMP_WORDS[COMP_CWORD]}}"
    local completecmd=("${{COMP_WORDS[0]}}" "_complete" "--no-interaction" "-sbash" "-c$COMP_CWORD" "-a1")
    for w in "${{COMP_WORDS[@]}}"; do
        completecmd+=("-i$w")
    done
    local sfcomplete
    if sfcomplete=$("${{completecmd[@]}}" 2>/dev/null); then
        COMPREPLY=($(compgen -W "$sfcomplete" -- "$cur"))
    fi
}}
complete -F _sf_composer composer"#
            );
            Ok(ExitCode::SUCCESS)
        }
        "zsh" => {
            println!(
                r#"#compdef composer
_sf_composer() {{
    local -a completecmd
    completecmd=($words[1] _complete --no-interaction -szsh -c$((CURRENT-1)) -a1)
    for w in $words; do
        completecmd+=(-i$w)
    done
    local -a completions
    completions=("${{(@f)$($completecmd 2>/dev/null)}}")
    compadd -a completions
}}
compdef _sf_composer composer"#
            );
            Ok(ExitCode::SUCCESS)
        }
        "fish" => {
            println!(
                r#"function _sf_composer
    set -l cmd (commandline -opc)
    set -l cur (commandline -ct)
    set -l args $cmd[1] _complete --no-interaction -sfish -c(count $cmd) -a1
    for w in $cmd $cur
        set args $args -i$w
    end
    $args 2>/dev/null
end
complete -c composer -f -a '(_sf_composer)'"#
            );
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "Shell completion is not supported for your shell: \"{other}\" (supported: \"bash\", \"zsh\", \"fish\")."
        )
        .into()),
    }
}

pub(super) fn complete(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut inputs: Vec<String> = Vec::new();
    let mut current: usize = 1;
    let mut directory = PathBuf::from(".");
    let mut no_plugins = false;

    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("Usage: php-rs composer _complete -i <input> -c <current> -s <shell>");
                return Ok(ExitCode::SUCCESS);
            }
            Some("-i" | "--input") => {
                if let Some(val) = args.next().and_then(|v| v.into_string().ok()) {
                    inputs.push(val);
                }
            }
            Some(opt) if opt.starts_with("-i") => {
                inputs.push(opt[2..].to_owned());
            }
            Some(opt) if opt.starts_with("--input=") => {
                inputs.push(opt["--input=".len()..].to_owned());
            }
            Some("-c" | "--current") => {
                if let Some(val) = args.next().and_then(|v| v.into_string().ok()) {
                    current = val.parse().unwrap_or(1);
                }
            }
            Some(opt) if opt.starts_with("-c") => {
                current = opt[2..].parse().unwrap_or(1);
            }
            Some(opt) if opt.starts_with("--current=") => {
                current = opt["--current=".len()..].parse().unwrap_or(1);
            }
            Some("-s" | "--shell" | "-a" | "--api-version") => {
                let _ = args.next();
            }
            Some("-d" | "--working-dir") => {
                if let Some(val) = args.next() {
                    directory = val.into();
                }
            }
            Some(opt) if opt.starts_with("--working-dir=") => {
                directory = opt["--working-dir=".len()..].into();
            }
            Some("--no-plugins") => no_plugins = true,
            _ => {}
        }
    }

    let root = directory.canonicalize().unwrap_or(directory);
    let prefix = inputs.get(current).map(String::as_str).unwrap_or("");
    let (project_scripts, plugin_commands) = load_project_scripts_and_plugins(&root, no_plugins);

    if prefix.starts_with('-') {
        let options = [
            "--help",
            "--version",
            "--working-dir",
            "--no-dev",
            "--no-plugins",
            "--no-scripts",
            "--no-interaction",
            "--no-cache",
            "--dry-run",
            "--verbose",
            "--quiet",
            "--no-ansi",
        ];
        for opt in options {
            if opt.starts_with(prefix) {
                println!("{opt}");
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    if current <= 1 {
        let mut names: Vec<String> = COMMANDS.iter().map(|c| c.name.to_owned()).collect();
        for cmd in plugin_commands {
            if !cmd.hidden && !names.contains(&cmd.name) {
                names.push(cmd.name);
            }
        }
        for script in project_scripts {
            if !names.contains(&script) {
                names.push(script);
            }
        }
        names.sort();
        for name in names {
            if name.starts_with(prefix) {
                println!("{name}");
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let cmd = inputs.get(1).map(String::as_str).unwrap_or("");
    if matches!(
        cmd,
        "show"
            | "info"
            | "remove"
            | "rm"
            | "uninstall"
            | "update"
            | "u"
            | "upgrade"
            | "reinstall"
            | "depends"
            | "why"
            | "prohibits"
            | "why-not"
            | "browse"
            | "home"
            | "outdated"
    ) {
        let manifest_path = super::manifest_path(&root);
        let mut pkgs: Vec<String> = Vec::new();
        if let Ok(Some(bytes)) = read_optional(&manifest_path)
            && let Ok(manifest) = serde_json::from_slice::<Value>(&bytes)
        {
            for section in ["require", "require-dev"] {
                if let Some(obj) = manifest[section].as_object() {
                    for k in obj.keys() {
                        if !lockfile::is_platform(k) && !pkgs.contains(k) {
                            pkgs.push(k.clone());
                        }
                    }
                }
            }
            if let Ok(vendor_dir) = install::vendor_directory(&manifest)
                && let Ok(Some(bytes)) =
                    read_optional(&root.join(&vendor_dir).join("composer/installed.json"))
                && let Ok(inv) = serde_json::from_slice::<Value>(&bytes)
            {
                for entry in audit::installed_entries(&inv) {
                    if let Some(name) = entry["name"].as_str() {
                        let s = name.to_owned();
                        if !pkgs.contains(&s) {
                            pkgs.push(s);
                        }
                    }
                }
            }
        }
        pkgs.sort();
        for pkg in pkgs {
            if pkg.starts_with(prefix) {
                println!("{pkg}");
            }
        }
    } else if matches!(cmd, "run-script" | "run") {
        let mut sorted = project_scripts;
        sorted.sort();
        for script in sorted {
            if script.starts_with(prefix) {
                println!("{script}");
            }
        }
    } else if cmd == "help" {
        for meta in COMMANDS {
            if meta.name.starts_with(prefix) {
                println!("{}", meta.name);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn self_update(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    while let Some(arg) = args.next() {
        if matches!(arg.to_str(), Some("-h" | "--help")) {
            println!("Usage: php-rs composer self-update [options] [--] [<version>]");
            println!();
            println!(
                "Note: php-rs embeds Composer natively; update php-rs itself to upgrade the built-in Composer."
            );
            return Ok(ExitCode::SUCCESS);
        }
    }
    println!(
        "You are already using the native built-in Composer (php-rs {}).",
        env!("CARGO_PKG_VERSION")
    );
    Ok(ExitCode::SUCCESS)
}

pub(super) fn run_named_script(
    name: &str,
    args: impl Iterator<Item = OsString>,
) -> Result<ExitCode> {
    scripts::run_named(name, args)
}
