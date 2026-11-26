use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{Result, binary, install, lockfile::Json, plugin, script_callbacks};

pub(super) struct Scripts<'a> {
    manifest: &'a Value,
    manifest_file: PathBuf,
    scripts: Option<&'a Map<String, Value>>,
    root: &'a Path,
    bin: PathBuf,
    environment: BTreeMap<OsString, Option<OsString>>,
    stack: Vec<ScriptFrame>,
    callback_session: Option<Box<script_callbacks::Session>>,
    active_plugins: BTreeSet<String>,
    listener_events: bool,
    next_event: i64,
    dev: bool,
    named: bool,
    timeout: Duration,
    quiet: bool,
}

struct ScriptFrame {
    id: i64,
    name: String,
    arguments: Vec<String>,
    event: CallbackEvent,
}

#[derive(Clone, Copy)]
enum CallbackEvent {
    Script { optimize: Option<bool> },
    Package { operation: usize },
}

enum ScriptOutcome {
    Success,
    CallbackFailed,
    Exit(ExitCode),
}

impl ScriptOutcome {
    fn record(&mut self, result: script_callbacks::Outcome) -> Option<Self> {
        match result {
            script_callbacks::Outcome::Exit(status) => Some(Self::Exit(status)),
            script_callbacks::Outcome::Continue { failed, stopped } => {
                if failed {
                    *self = Self::CallbackFailed;
                }
                if stopped {
                    Some(std::mem::replace(self, Self::Success))
                } else {
                    None
                }
            }
        }
    }

    fn status(self) -> ExitCode {
        match self {
            Self::Success => ExitCode::SUCCESS,
            Self::CallbackFailed => ExitCode::FAILURE,
            Self::Exit(status) => status,
        }
    }
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = install::Options::default();
    let mut script = None;
    let mut arguments = Vec::new();
    let mut parse_options = true;
    let mut list = false;
    let mut dev = false;
    let mut timeout = None;

    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer script arguments must be UTF-8")?;
        if parse_options {
            match arg.as_str() {
                "--" => parse_options = false,
                "-h" | "--help" => {
                    println!(
                        "Usage: php-rs composer run-script [--timeout SECONDS] [--no-dev] <script> [-- <args>...]"
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                "-l" | "--list" => list = true,
                "--dev" => dev = true,
                "--no-dev" => options.no_dev = true,
                "--no-plugins" => options.no_plugins = true,
                "--no-interaction" | "-n" | "--no-ansi" | "--ansi" => {}
                "-d" | "--working-dir" => {
                    options.directory = args.next().ok_or("missing working directory")?.into();
                }
                "--timeout" => {
                    let value = args.next().ok_or("missing --timeout value")?;
                    timeout = Some(parse_timeout(&value.to_string_lossy())?);
                }
                _ if arg.starts_with("--working-dir=") => {
                    options.directory = arg["--working-dir=".len()..].into();
                }
                _ if arg.starts_with("--timeout=") => {
                    timeout = Some(parse_timeout(&arg["--timeout=".len()..])?);
                }
                _ if arg.starts_with('-') => {
                    return Err(format!("unsupported run-script option: {arg}").into());
                }
                _ => push_argument(arg, &mut script, &mut arguments),
            }
        } else {
            push_argument(arg, &mut script, &mut arguments);
        }
    }

    options.no_dev &= !dev;
    let root = if options.directory.as_os_str().is_empty() {
        env::current_dir()?
    } else {
        options.directory.canonicalize()?
    };
    let path = super::manifest_path(&root);
    let bytes = fs::read(&path)?;
    let manifest = install::json_from_bytes(&path, &bytes)?;
    if list {
        list_scripts(&bytes, &manifest)?;
        return Ok(ExitCode::SUCCESS);
    }
    let name = script.ok_or("Missing required argument \"script\"")?;
    let mut scripts = install::scripts(&root, &manifest, &options)?;
    scripts.activate_installed_plugins(&bytes, options.no_plugins)?;
    if !scripts.has_listener(&name)? {
        return Err(format!("Script \"{name}\" is not defined in this package").into());
    }
    scripts.timeout = match timeout {
        Some(timeout) => timeout,
        None => configured_timeout(&manifest)?,
    };
    scripts.dispatch_with(&name, &arguments)
}

pub(super) fn run_named(
    command: &str,
    mut args: impl Iterator<Item = OsString>,
) -> Result<ExitCode> {
    let mut options = install::Options::default();
    let mut arguments = Vec::new();
    let mut parse_options = true;
    let mut forwarding = true;
    let mut dev = false;
    let mut help = false;
    let mut quiet = false;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer script arguments must be UTF-8")?;
        if parse_options {
            match arg.as_str() {
                "--" => parse_options = false,
                "--help" | "-h" => help = true,
                "--quiet" | "-q" => quiet = true,
                "--no-scripts" => options.no_scripts = true,
                "--no-plugins" => options.no_plugins = true,
                "--no-dev" if forwarding => options.no_dev = true,
                "--dev" if forwarding => dev = true,
                "--no-dev" | "--dev" | "--no-interaction" | "-n" | "--ansi" | "--no-ansi"
                | "--no-cache" | "--profile" | "--verbose" | "-v" | "-vv" | "-vvv" => {}
                "-d" | "--working-dir" => {
                    options.directory = args.next().ok_or("missing working directory")?.into();
                }
                _ if arg.starts_with("--working-dir=") => {
                    options.directory = arg["--working-dir=".len()..].into();
                }
                _ if arg.starts_with('-') && arg != "-" => {
                    // Composer ignores script command input errors and keeps the parsed arguments.
                    forwarding = false;
                }
                _ if forwarding => arguments.push(arg),
                _ => {}
            }
        } else if forwarding {
            arguments.push(arg);
        }
    }
    options.no_dev &= !dev;

    let root = if options.directory.as_os_str().is_empty() {
        env::current_dir()?
    } else {
        options.directory.canonicalize()?
    };
    let path = super::manifest_path(&root);
    let bytes = super::update::read_optional(&path)?;
    let project = bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Json>(bytes).ok());
    let undefined = || format!("Command \"{command}\" is not defined.");
    let project = project.ok_or_else(undefined)?;
    let name = resolve_command(&project, command, quiet).ok_or_else(undefined)?;
    if help {
        if !quiet {
            let description = project
                .get("scripts-descriptions")
                .and_then(|value| value.get(name));
            if let Some(Json::Text(description)) = description {
                println!("{description}");
            } else {
                println!("Runs the {name} script as defined in composer.json");
            }
            println!("Usage: php-rs composer {name} [--dev] [--no-dev] [--] [<args>...]");
        }
        return Ok(ExitCode::SUCCESS);
    }
    if options.no_scripts {
        return Ok(ExitCode::SUCCESS);
    }
    let manifest = serde_json::to_value(&project)?;
    let mut scripts = install::scripts(&root, &manifest, &options)?;
    scripts.timeout = configured_timeout(&manifest)?;
    scripts.quiet = quiet;
    scripts.named = true;
    scripts.activate_installed_plugins(
        bytes.as_deref().expect("loaded project"),
        options.no_plugins,
    )?;
    scripts.dispatch_with(name, &arguments)
}

fn resolve_command<'a>(project: &'a Json, command: &str, quiet: bool) -> Option<&'a str> {
    let Some(Json::Object(scripts)) = project.get("scripts") else {
        return None;
    };
    let aliases = project.get("scripts-aliases");
    let mut commands = HashMap::new();
    for name in scripts.keys().map(String::as_str) {
        if reserved_event(name) {
            continue;
        }
        if super::reserved_command(name) || commands.contains_key(name) {
            if !quiet {
                eprintln!(
                    "A script named {name} would override a Composer command and has been skipped"
                );
            }
            continue;
        }
        commands.insert(name, name);
        if let Some(Json::List(aliases)) = aliases.and_then(|aliases| aliases.get(name)) {
            for alias in aliases {
                if let Json::Text(alias) = alias {
                    commands.insert(alias.as_str(), name);
                }
            }
        }
    }
    commands.get(command).copied()
}

fn reserved_event(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().replace('_', "-").as_str(),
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
    )
}

pub(super) fn exec(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut command = None;
    let mut arguments = Vec::new();
    let mut list = false;
    let mut parse_options = true;
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer exec arguments must be UTF-8")?;
        if parse_options {
            match arg.as_str() {
                "--" => parse_options = false,
                "-h" | "--help" => {
                    println!("Usage: php-rs composer exec [--list] [binary [-- <args>...]]");
                    return Ok(ExitCode::SUCCESS);
                }
                "-l" | "--list" => list = true,
                "-d" | "--working-dir" => {
                    directory = args.next().ok_or("missing working directory")?.into();
                }
                "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" | "--no-ansi"
                | "--ansi" => {}
                _ if arg.starts_with("--working-dir=") => {
                    directory = arg["--working-dir=".len()..].into();
                }
                _ if arg.starts_with('-') => {
                    return Err(format!("unsupported exec option: {arg}").into());
                }
                _ => push_argument(arg, &mut command, &mut arguments),
            }
        } else {
            push_argument(arg, &mut command, &mut arguments);
        }
    }
    let root = directory.canonicalize()?;
    let manifest = install::read_json(&super::manifest_path(&root))?;
    let vendor = install::configured_vendor_directory(&manifest);
    let bin = root.join(
        binary::configured_directory(&manifest, &vendor).unwrap_or_else(|| vendor.join("bin")),
    );
    if list || command.is_none() {
        list_binaries(&manifest, &bin)?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut scripts = Scripts::new(&manifest, &root, bin, false, true);
    scripts.timeout = configured_timeout(&manifest)?;
    scripts
        .run_handler(
            "__exec_command",
            &command.expect("checked binary"),
            &arguments,
            false,
        )
        .map(ScriptOutcome::status)
}

fn list_binaries(manifest: &Value, bin: &Path) -> Result<()> {
    let mut installed = match fs::read_dir(bin) {
        Ok(entries) => entries
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .map(|entry| entry.file_name())
            .filter(|name| !name.as_encoded_bytes().starts_with(b"."))
            .collect::<Vec<_>>(),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Vec::new()
        }
        Err(error) => return Err(error.into()),
    };
    installed.sort_unstable();
    let mut names: Vec<String> = Vec::new();
    for name in installed {
        let name = name.to_string_lossy();
        if name
            .strip_suffix(".bat")
            .is_none_or(|base| names.last().is_none_or(|previous| previous != base))
        {
            names.push(name.into_owned());
        }
    }
    names.extend(
        manifest["bin"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let name = Path::new(entry.as_str()?).file_name()?.to_string_lossy();
                Some(format!("{name} (local)"))
            }),
    );
    if names.is_empty() {
        return Err(format!(
            "No binaries found in composer.json or in bin-dir ({})",
            bin.display()
        )
        .into());
    }
    println!("Available binaries:");
    for name in names {
        println!("- {name}");
    }
    Ok(())
}

fn configured_timeout(manifest: &Value) -> Result<Duration> {
    match env::var("COMPOSER_PROCESS_TIMEOUT") {
        Ok(value) if !value.is_empty() => parse_timeout(&value),
        _ => match &manifest["config"]["process-timeout"] {
            Value::Null => Ok(Duration::from_secs(300)),
            Value::String(value) => parse_timeout(value),
            value => parse_timeout(&value.to_string()),
        },
    }
}

fn push_argument(arg: String, script: &mut Option<String>, arguments: &mut Vec<String>) {
    if script.is_none() {
        *script = Some(arg);
    } else {
        arguments.push(arg);
    }
}

fn parse_timeout(value: &str) -> Result<Duration> {
    if !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(seconds) = value.parse()
    {
        return Ok(Duration::from_secs(seconds));
    }
    Err("Timeout value must be numeric and positive if defined, or 0 for forever".into())
}

fn list_scripts(bytes: &[u8], manifest: &Value) -> Result<()> {
    let Json::Object(project) = serde_json::from_slice(bytes)? else {
        return Ok(());
    };
    let Some(Json::Object(scripts)) = project.get("scripts") else {
        return Ok(());
    };
    if scripts.is_empty() {
        return Ok(());
    }
    const EVENTS: &[&str] = &[
        "pre-install-cmd",
        "post-install-cmd",
        "pre-update-cmd",
        "post-update-cmd",
        "pre-status-cmd",
        "post-status-cmd",
        "pre-autoload-dump",
        "post-autoload-dump",
        "post-root-package-install",
        "post-create-project-cmd",
        "pre-archive-cmd",
        "post-archive-cmd",
    ];
    let rows: Vec<_> = scripts
        .keys()
        .map(|name| {
            let description = if EVENTS.contains(&name.as_str()) {
                String::new()
            } else {
                manifest["scripts-descriptions"][name].as_str().map_or_else(
                    || format!("Runs the {name} script as defined in composer.json"),
                    str::to_owned,
                )
            };
            (name, description)
        })
        .collect();
    let width = rows
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    let description_width = rows
        .iter()
        .map(|(_, description)| description.chars().count())
        .max()
        .unwrap_or(0);
    eprintln!("scripts:");
    for (name, description) in rows {
        println!("  {name:width$} {description:description_width$} ");
    }
    Ok(())
}

impl<'a> Scripts<'a> {
    pub(super) fn new(
        manifest: &'a Value,
        root: &'a Path,
        bin: PathBuf,
        enabled: bool,
        dev: bool,
    ) -> Self {
        let scripts = enabled.then(|| manifest["scripts"].as_object()).flatten();
        let mut environment = BTreeMap::new();
        if let Some(home) = super::global::home() {
            environment.insert("COMPOSER".into(), None);
            if env::var_os("COMPOSER_HOME").is_some_and(|path| Path::new(&path).is_relative()) {
                environment.insert("COMPOSER_HOME".into(), Some(home.as_os_str().to_owned()));
            }
        }
        if scripts.is_some() {
            environment.insert(
                "COMPOSER_DEV_MODE".into(),
                Some(if dev { "1" } else { "0" }.into()),
            );
        }
        Self {
            manifest,
            manifest_file: super::manifest_path(root),
            scripts,
            root,
            bin,
            environment,
            stack: Vec::new(),
            callback_session: None,
            active_plugins: BTreeSet::new(),
            listener_events: enabled,
            next_event: 0,
            dev,
            named: false,
            timeout: Duration::ZERO,
            quiet: false,
        }
    }

    pub(super) fn set_root_version(&mut self, version: &str) {
        self.environment
            .insert("COMPOSER_ROOT_VERSION".into(), Some(version.into()));
    }

    pub(super) fn set_manifest_path(&mut self, path: &Path) {
        self.manifest_file = self.root.join(path);
        self.environment.insert(
            "COMPOSER".into(),
            (path != self.root.join("composer.json")).then(|| path.as_os_str().to_owned()),
        );
    }

    fn root_script(&self, name: &str) -> Option<&'a Value> {
        if env::var("COMPOSER_SKIP_SCRIPTS")
            .is_ok_and(|names| names.split(',').any(|event| event.trim() == name))
        {
            return None;
        }
        self.scripts?.get(name)
    }

    fn has_php_listener(&mut self, name: &str) -> Result<bool> {
        if self.listener_events
            && let Some(session) = self.callback_session.as_deref_mut()
        {
            return session.has_listeners(name);
        }
        Ok(false)
    }

    pub(super) fn has_listener(&mut self, name: &str) -> Result<bool> {
        if self.root_script(name).is_some() {
            Ok(true)
        } else {
            self.has_php_listener(name)
        }
    }

    pub(super) fn enable_plugin_events(&mut self) {
        self.listener_events = true;
        self.environment.insert(
            "COMPOSER_DEV_MODE".into(),
            Some(if self.dev { "1" } else { "0" }.into()),
        );
    }

    pub(super) fn dispatch(&mut self, name: &str) -> Result<ExitCode> {
        self.dispatch_hook(name, None)
    }

    pub(super) fn dispatch_autoload(&mut self, name: &str, optimize: bool) -> Result<ExitCode> {
        self.dispatch_hook(name, Some(optimize))
    }

    fn dispatch_hook(&mut self, name: &str, optimize: Option<bool>) -> Result<ExitCode> {
        // Composer ignores listener return values when dispatching lifecycle hooks.
        match self.dispatch_event(name, &[], CallbackEvent::Script { optimize })? {
            ScriptOutcome::Exit(status) => Ok(status),
            ScriptOutcome::Success | ScriptOutcome::CallbackFailed => Ok(ExitCode::SUCCESS),
        }
    }

    fn dispatch_with(&mut self, name: &str, arguments: &[String]) -> Result<ExitCode> {
        self.dispatch_event(name, arguments, CallbackEvent::Script { optimize: None })
            .map(ScriptOutcome::status)
    }

    fn dispatch_event(
        &mut self,
        name: &str,
        arguments: &[String],
        event: CallbackEvent,
    ) -> Result<ScriptOutcome> {
        let root_script = self.root_script(name);
        let listeners = self.has_php_listener(name)?;
        if root_script.is_none() && !listeners {
            return Ok(ScriptOutcome::Success);
        }
        if self.stack.iter().any(|frame| frame.name == name) {
            return Err(format!("Circular call to script handler '{name}' detected").into());
        }
        let lines = root_script.map_or(&[][..], |value| {
            value
                .as_array()
                .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
        });
        let id = self.next_event;
        self.next_event += 1;
        self.stack.push(ScriptFrame {
            id,
            name: name.into(),
            arguments: arguments.to_vec(),
            event,
        });
        let result = (|| {
            let mut outcome = ScriptOutcome::Success;
            if listeners {
                let context = self.callback_context();
                let session = self
                    .callback_session
                    .as_deref_mut()
                    .expect("listener session");
                if let Some(exit) = outcome.record(session.begin_listeners(&context)?) {
                    return Ok(exit);
                }
            }
            for line in lines {
                let line = line
                    .as_str()
                    .ok_or("Composer script handler must be a string")?;
                if let Some(callback) = php_callback(line) {
                    if let Some(exit) = outcome.record(self.run_callback(&callback)?) {
                        return Ok(exit);
                    }
                } else {
                    match self.run_handler(name, line, arguments, !self.named)? {
                        ScriptOutcome::Success => {}
                        ScriptOutcome::CallbackFailed => outcome = ScriptOutcome::CallbackFailed,
                        exit @ ScriptOutcome::Exit(_) => return Ok(exit),
                    }
                }
            }
            if listeners {
                let session = self
                    .callback_session
                    .as_deref_mut()
                    .expect("listener session");
                if let Some(exit) = outcome.record(session.end_listeners(id)?) {
                    return Ok(exit);
                }
            }
            Ok(outcome)
        })();
        self.stack.pop();
        if let Some(session) = &mut self.callback_session {
            session.finish(id);
        }
        result
    }

    fn prepare_session(&mut self) -> Result<()> {
        if self.callback_session.is_none() {
            let mut session = Box::new(script_callbacks::Session::new(
                self.root,
                &self.manifest_file,
                self.manifest,
                self.quiet,
            )?);
            for (key, value) in &self.environment {
                let value = value.as_deref().map(|value| value.to_string_lossy());
                session.set_env(&key.to_string_lossy(), value.as_deref());
            }
            self.callback_session = Some(session);
        }
        Ok(())
    }

    pub(super) fn active_plugin_names(&self) -> Vec<String> {
        self.active_plugins.iter().cloned().collect()
    }

    pub(super) fn has_download_listeners(&mut self) -> Result<bool> {
        match self.callback_session.as_deref_mut() {
            Some(session) => session.has_download_listeners(),
            None => Ok(false),
        }
    }

    pub(super) fn pre_file_download(
        &mut self,
        url: &str,
        kind: &str,
        context: &Value,
        transport_options: &Value,
    ) -> Result<script_callbacks::PreFileDownloadOutcome> {
        self.prepare_session()?;
        self.callback_session
            .as_deref_mut()
            .expect("download callback session")
            .pre_file_download(url, kind, context, transport_options)
    }

    pub(super) fn post_file_download(
        &mut self,
        file_name: Option<&Path>,
        checksum: Option<&str>,
        url: &str,
        kind: &str,
        context: &Value,
    ) -> Result<()> {
        self.prepare_session()?;
        self.callback_session
            .as_deref_mut()
            .expect("download callback session")
            .post_file_download(file_name, checksum, url, kind, context)
    }

    pub(super) fn has_custom_installers(&mut self) -> Result<bool> {
        match self.callback_session.as_deref_mut() {
            Some(session) => session.has_custom_installers(),
            None => Ok(false),
        }
    }

    pub(super) fn resolve_install_path(&mut self, package: &Value) -> Result<Option<String>> {
        match self.callback_session.as_deref_mut() {
            Some(session) => session.resolve_install_path(package),
            None => Ok(None),
        }
    }

    pub(super) fn custom_install_op(&mut self, op: &str, data: &Value) -> Result<()> {
        if let Some(session) = self.callback_session.as_deref_mut() {
            session.custom_install_op(op, data)?;
        }
        Ok(())
    }

    pub(super) fn discover_plugin_commands(
        &mut self,
    ) -> Result<Vec<script_callbacks::PluginCommandInfo>> {
        match self.callback_session.as_deref_mut() {
            Some(session) => session.discover_plugin_commands(),
            None => Ok(Vec::new()),
        }
    }

    pub(super) fn run_plugin_command(&mut self, name: &str, args: &[String]) -> Result<ExitCode> {
        self.prepare_session()?;
        self.callback_session
            .as_deref_mut()
            .expect("plugin command session")
            .run_plugin_command(name, args)
    }

    pub(super) fn activate_installed_plugins(
        &mut self,
        source: &[u8],
        disabled: bool,
    ) -> Result<()> {
        self.activate_installed_plugins_interactive(source, disabled, false)
    }

    pub(super) fn activate_installed_plugins_interactive(
        &mut self,
        source: &[u8],
        disabled: bool,
        interactive: bool,
    ) -> Result<()> {
        if disabled {
            return Ok(());
        }
        let vendor = self
            .root
            .join(install::configured_vendor_directory(self.manifest));
        let path = vendor.join("composer/installed.json");
        let Some(bytes) = super::update::read_optional(&path)? else {
            return Ok(());
        };
        let inventory = install::json_from_bytes(&path, &bytes)?;
        let mut entries = plugin::installed_entries(Some(&inventory), &vendor).peekable();
        if entries.peek().is_none() {
            return Ok(());
        }
        let lock_path = super::lockfile::path_for_manifest(&self.manifest_file);
        let lock = if self.manifest["config"]["lock"] != false {
            super::update::read_optional(&lock_path)?
                .map(|bytes| install::json_from_bytes(&lock_path, &bytes))
                .transpose()?
        } else {
            None
        };
        let plugins = plugin::allowed_with_interaction(
            self.root,
            source,
            lock.as_ref(),
            entries,
            interactive,
        )?;
        self.activate_plugins(&vendor, &plugins)
    }

    pub(super) fn reload_installed_plugins(&mut self, source: &[u8], disabled: bool) -> Result<()> {
        self.activate_installed_plugins(source, disabled)?;
        if self.active_plugins.is_empty() {
            return Ok(());
        }
        let removals: Vec<_> = self
            .active_plugins
            .iter()
            .map(|name| (name, false))
            .collect();
        let session = self
            .callback_session
            .as_deref_mut()
            .expect("plugin session");
        session.plugins("remove", &removals)?;
        self.active_plugins.clear();
        self.activate_installed_plugins(source, disabled)
    }

    pub(super) fn has_package_scripts(&self) -> bool {
        [
            "pre-package-install",
            "post-package-install",
            "pre-package-update",
            "post-package-update",
            "pre-package-uninstall",
            "post-package-uninstall",
        ]
        .into_iter()
        .any(|name| self.root_script(name).is_some())
    }

    pub(super) fn has_package_listeners(&mut self) -> Result<bool> {
        match self.callback_session.as_deref_mut() {
            Some(session) => session.has_package_listeners(),
            None => Ok(false),
        }
    }

    pub(super) fn begin_package_operations(&mut self, data: &Value) -> Result<()> {
        self.prepare_session()?;
        self.callback_session
            .as_deref_mut()
            .expect("package callback session")
            .begin_package_operations(data)
    }

    pub(super) fn apply_package_operation(&mut self, index: usize) -> Result<()> {
        if let Some(session) = self.callback_session.as_deref_mut() {
            session.apply_package_operation(index)?;
        }
        Ok(())
    }

    pub(super) fn package_operation(
        &mut self,
        index: usize,
        phase: &str,
        kind: &str,
    ) -> Result<()> {
        let name = format!("{phase}-package-{kind}");
        let result =
            self.dispatch_event(&name, &[], CallbackEvent::Package { operation: index })?;
        if let ScriptOutcome::Exit(status) = result {
            return Err(script_callbacks::RequestExit(status).into());
        }
        if phase == "pre" {
            self.callback_session
                .as_deref_mut()
                .expect("package callback session")
                .apply_package_operation(index)?;
        }
        Ok(())
    }

    pub(super) fn retire_plugin(&mut self, name: &str, uninstall: bool) -> Result<()> {
        if self.active_plugins.contains(name) {
            self.callback_session
                .as_deref_mut()
                .expect("plugin session")
                .plugins("remove", &[(name, uninstall)])?;
            self.active_plugins.remove(name);
        }
        Ok(())
    }

    pub(super) fn will_activate_plugins(&self, plugins: &[plugin::Plugin]) -> bool {
        plugins
            .iter()
            .any(|plugin| !self.active_plugins.contains(&plugin.name))
    }

    pub(super) fn activate_plugins(
        &mut self,
        vendor: &Path,
        plugins: &[plugin::Plugin],
    ) -> Result<()> {
        let additions: Vec<_> = plugins
            .iter()
            .filter(|plugin| !self.active_plugins.contains(&plugin.name))
            .collect();
        if additions.is_empty() {
            return Ok(());
        }
        self.prepare_session()?;
        let session = self
            .callback_session
            .as_deref_mut()
            .expect("plugin session");
        session.prepare(self.root, vendor, self.manifest, true)?;
        session.plugins("activate", &additions)?;
        self.active_plugins
            .extend(additions.into_iter().map(|plugin| plugin.name.clone()));
        Ok(())
    }

    pub(super) fn retire_plugins(
        &mut self,
        incoming: &[install::Package],
        downloads: &BTreeSet<String>,
        permitted: &[plugin::Plugin],
        reinstall: bool,
    ) -> Result<()> {
        if self.active_plugins.is_empty() {
            return Ok(());
        }
        let mut changes = Vec::new();
        for name in &self.active_plugins {
            let present = incoming
                .iter()
                .any(|package| package.name == *name && plugin::is_plugin(&package.metadata));
            if !present
                || downloads.contains(name)
                || !permitted.iter().any(|plugin| plugin.name == *name)
            {
                changes.push((
                    name.as_str(),
                    !present || (reinstall && downloads.contains(name)),
                ));
            }
        }
        if !changes.is_empty() {
            self.callback_session
                .as_deref_mut()
                .expect("plugin session")
                .plugins("remove", &changes)?;
            let changes: BTreeSet<_> = changes
                .into_iter()
                .map(|(name, _)| name.to_owned())
                .collect();
            self.active_plugins.retain(|name| !changes.contains(name));
        }
        Ok(())
    }

    fn callback_context(&self) -> Value {
        let frames: Vec<_> = self.stack.iter().enumerate().map(|(index, frame)| {
            let flags = if let CallbackEvent::Script { optimize: Some(optimize) } = frame.event {
                json!({"optimize": optimize})
            } else if self.named && index == 0 {
                let arguments = frame.arguments.iter().map(|argument| shell_quote(argument)).collect::<Vec<_>>();
                json!({"script-alias-input": arguments.join(" ")})
            } else {
                json!([])
            };
            let mut item = json!({"id": frame.id, "name": frame.name, "arguments": frame.arguments, "flags": flags});
            if let CallbackEvent::Package { operation } = frame.event {
                item["operation"] = json!(operation);
            }
            item
        }).collect();
        json!({"events": frames, "dev": self.dev, "quiet": self.quiet, "echo": !self.named})
    }

    fn run_callback(&mut self, callback: &str) -> Result<script_callbacks::Outcome> {
        self.prepare_session()?;
        let context = self.callback_context();
        let session = self
            .callback_session
            .as_deref_mut()
            .expect("script callback session");
        let vendor = self
            .root
            .join(install::configured_vendor_directory(self.manifest));
        session.prepare(self.root, &vendor, self.manifest, self.dev)?;
        session.run(callback, &context)
    }

    fn run_command_class(&mut self, class: &str) -> Result<script_callbacks::Outcome> {
        self.prepare_session()?;
        let context = self.callback_context();
        let session = self
            .callback_session
            .as_deref_mut()
            .expect("script command class session");
        let vendor = self
            .root
            .join(install::configured_vendor_directory(self.manifest));
        session.prepare(self.root, &vendor, self.manifest, self.dev)?;
        session.run_command_class(class, &context)
    }

    fn run_handler(
        &mut self,
        event: &str,
        handler: &str,
        arguments: &[String],
        echo: bool,
    ) -> Result<ScriptOutcome> {
        let echo = echo && !self.quiet;
        if handler.is_empty() {
            return Ok(ScriptOutcome::Success);
        }
        let without_args = handler.contains("@no_additional_args");
        let handler = handler
            .replace(" @no_additional_args", "")
            .replace("@no_additional_args", "");
        let arguments = if without_args { &[] } else { arguments };
        if let Some(value) = handler.strip_prefix("@putenv ") {
            if echo {
                eprintln!("> {handler}");
            }
            let (key, value) = match value.split_once('=') {
                Some((name, value)) => (name, Some(OsString::from(value))),
                None => (value, None),
            };
            if key.is_empty()
                || key.contains('\0')
                || value
                    .as_ref()
                    .is_some_and(|value| value.as_encoded_bytes().contains(&0))
            {
                return Err("invalid @putenv assignment".into());
            }
            if let Some(session) = &mut self.callback_session {
                let text = value.as_deref().map(|value| value.to_string_lossy());
                session.set_env(key, text.as_deref());
            }
            self.environment.insert(key.into(), value);
            return Ok(ScriptOutcome::Success);
        }
        if let Some(alias) = handler.strip_prefix('@')
            && !handler.starts_with("@php ")
            && !handler.starts_with("@composer ")
        {
            let mut tokens = shlex::split(alias)
                .ok_or("invalid Composer script alias argument quoting")?
                .into_iter();
            let name = tokens.next().ok_or("empty Composer script alias")?;
            if !self
                .scripts
                .is_some_and(|scripts| scripts.contains_key(&name))
                && !self.has_php_listener(&name)?
            {
                if !self.quiet {
                    eprintln!("You made a reference to a non-existent script {handler}");
                }
                return Ok(ScriptOutcome::Success);
            }
            let mut forwarded = Vec::new();
            let mut inserted = false;
            for argument in tokens {
                if argument == "@additional_args" {
                    forwarded.extend_from_slice(arguments);
                    inserted = true;
                } else {
                    forwarded.push(argument);
                }
            }
            if !inserted {
                forwarded.extend_from_slice(arguments);
            }
            let status =
                self.dispatch_event(&name, &forwarded, CallbackEvent::Script { optimize: None })?;
            if matches!(status, ScriptOutcome::Exit(_)) && !self.quiet {
                eprintln!("Script {handler} was called via {event}");
            }
            return Ok(status);
        }
        if !handler.contains(' ')
            && handler.contains('\\')
            && !handler.contains("::")
            && handler
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'\\')
        {
            let outcome = self.run_command_class(&handler)?;
            if !matches!(outcome, script_callbacks::Outcome::Exit(code) if code == ExitCode::from(254))
            {
                return Ok(match outcome {
                    script_callbacks::Outcome::Exit(status) => ScriptOutcome::Exit(status),
                    script_callbacks::Outcome::Continue { failed, .. } => {
                        if failed {
                            ScriptOutcome::CallbackFailed
                        } else {
                            ScriptOutcome::Success
                        }
                    }
                });
            }
        }
        if !handler.contains(' ') && handler.contains("::") {
            let outcome = self.run_callback(&handler)?;
            return Ok(match outcome {
                script_callbacks::Outcome::Exit(status) => ScriptOutcome::Exit(status),
                script_callbacks::Outcome::Continue { failed, .. } => {
                    if failed {
                        ScriptOutcome::CallbackFailed
                    } else {
                        ScriptOutcome::Success
                    }
                }
            });
        }
        let args = arguments
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let command = if handler.contains("@additional_args") {
            handler.replace("@additional_args", &args)
        } else if args.is_empty() {
            handler.clone()
        } else {
            format!("{handler} {args}")
        };
        if echo && !handler.starts_with("@composer ") {
            eprintln!("> {command}");
        }
        let executable = env::current_exe()?;
        let executable = shell_quote(
            executable
                .to_str()
                .ok_or("php-rs path must be UTF-8 for script execution")?,
        );
        let shell_command = if let Some(command) = command.strip_prefix("@php ") {
            format!("{executable} {command}")
        } else if let Some(command) = command
            .strip_prefix("@composer ")
            .or_else(|| command.strip_prefix("composer "))
        {
            format!("{executable} composer {command}")
        } else {
            command
        };
        let mut child = if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.arg("/C").arg(shell_command);
            cmd
        } else {
            let mut cmd = Command::new("/bin/sh");
            cmd.arg("-c").arg(shell_command);
            cmd
        };
        child.current_dir(self.root);
        child.env("COMPOSER_BINARY", env::current_exe()?);
        child.env("PHP_BINARY", env::current_exe()?);
        if let Some(locked) = super::install::current_locked_dirs() {
            child.env("PHP_RS_COMPOSER_LOCKED_DIRS", locked);
        }
        for (key, value) in &self.environment {
            if let Some(value) = value {
                child.env(key, value);
            } else {
                child.env_remove(key);
            }
        }
        if self.bin.is_dir() {
            let path = self
                .environment
                .get(&OsString::from("PATH"))
                .cloned()
                .unwrap_or_else(|| env::var_os("PATH"))
                .unwrap_or_default();
            let mut paths = env::split_paths(&path).collect::<Vec<_>>();
            if !paths.contains(&self.bin) {
                paths.insert(0, self.bin.clone());
            }
            child.env("PATH", env::join_paths(paths)?);
        }
        if self.quiet {
            child.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let status = execute(&mut child, self.timeout, &handler)?;
        #[cfg(unix)]
        let code = status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1));
        #[cfg(not(unix))]
        let code = status.code().unwrap_or(1);
        if code != 0 && !self.quiet {
            eprintln!(
                "Script {handler} handling the {event} event returned with error code {code}"
            );
        }
        Ok(if code == 0 {
            ScriptOutcome::Success
        } else {
            ScriptOutcome::Exit(ExitCode::from(code.clamp(0, 255) as u8))
        })
    }
}

fn php_callback(line: &str) -> Option<Cow<'_, str>> {
    if !line.contains("::") {
        return None;
    }
    let callback = if line.contains("@no_additional_args") {
        Cow::Owned(
            line.replace(" @no_additional_args", "")
                .replace("@no_additional_args", ""),
        )
    } else {
        Cow::Borrowed(line)
    };
    (!callback.contains(' ')).then_some(callback)
}

fn execute(command: &mut Command, timeout: Duration, handler: &str) -> Result<ExitStatus> {
    if timeout.is_zero() {
        return Ok(command.status()?);
    }
    let process_group = cfg!(unix) && !io::stdin().is_terminal();
    #[cfg(unix)]
    if process_group {
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let start = Instant::now();
    let mut delay = Duration::from_micros(250);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            #[cfg(unix)]
            if process_group {
                // The child is the leader of a group created by this command.
                unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
            } else {
                let _ = child.kill();
            }
            #[cfg(not(unix))]
            {
                let _ = process_group;
                let _ = child.kill();
            }
            child.wait()?;
            return Err(format!(
                "The process \"{handler}\" exceeded the timeout of {} seconds.",
                timeout.as_secs()
            )
            .into());
        }
        thread::sleep(delay.min(remaining));
        delay = (delay * 2).min(Duration::from_millis(12));
    }
}

fn shell_quote(value: &str) -> String {
    static SAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_./:=+@-]+$").unwrap());
    if SAFE.is_match(value) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}
