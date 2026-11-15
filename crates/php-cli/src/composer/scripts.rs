use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::Result;

pub(super) struct Scripts<'a> {
    scripts: Option<&'a Map<String, Value>>,
    root: &'a Path,
    bin: PathBuf,
    environment: BTreeMap<OsString, Option<OsString>>,
    stack: Vec<String>,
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
        if scripts.is_some() {
            environment.insert(
                "COMPOSER_DEV_MODE".into(),
                Some(if dev { "1" } else { "0" }.into()),
            );
        }
        Self {
            scripts,
            root,
            bin,
            environment,
            stack: Vec::new(),
        }
    }

    pub(super) fn set_root_version(&mut self, version: &str) {
        self.environment
            .insert("COMPOSER_ROOT_VERSION".into(), Some(version.into()));
    }

    pub(super) fn has_listener(&self, name: &str) -> bool {
        self.scripts
            .is_some_and(|scripts| scripts.contains_key(name))
            && !env::var("COMPOSER_SKIP_SCRIPTS")
                .is_ok_and(|names| names.split(',').any(|event| event.trim() == name))
    }

    pub(super) fn dispatch(&mut self, name: &str) -> Result<ExitCode> {
        self.dispatch_with(name, &[])
    }

    fn dispatch_with(&mut self, name: &str, arguments: &[String]) -> Result<ExitCode> {
        if !self.has_listener(name) {
            return Ok(ExitCode::SUCCESS);
        }
        if self.stack.iter().any(|event| event == name) {
            return Err(format!("Circular call to script handler '{name}' detected").into());
        }
        let value = &self.scripts.expect("has listener")[name];
        let lines = value
            .as_array()
            .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
        self.stack.push(name.into());
        let result = (|| {
            for line in lines {
                let line = line
                    .as_str()
                    .ok_or("Composer script handler must be a string")?;
                let status = self.run_handler(name, line, arguments)?;
                if status != ExitCode::SUCCESS {
                    return Ok(status);
                }
            }
            Ok(ExitCode::SUCCESS)
        })();
        self.stack.pop();
        result
    }

    fn run_handler(
        &mut self,
        event: &str,
        handler: &str,
        arguments: &[String],
    ) -> Result<ExitCode> {
        if handler.is_empty() {
            return Ok(ExitCode::SUCCESS);
        }
        let without_args = handler.contains("@no_additional_args");
        let handler = handler
            .replace(" @no_additional_args", "")
            .replace("@no_additional_args", "");
        let arguments = if without_args { &[] } else { arguments };
        if let Some(value) = handler.strip_prefix("@putenv ") {
            eprintln!("> {handler}");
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
            self.environment.insert(key.into(), value);
            return Ok(ExitCode::SUCCESS);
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
            {
                eprintln!("You made a reference to a non-existent script {handler}");
                return Ok(ExitCode::SUCCESS);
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
            let status = self.dispatch_with(&name, &forwarded)?;
            if status != ExitCode::SUCCESS {
                eprintln!("Script {handler} was called via {event}");
            }
            return Ok(status);
        }
        if !handler.contains(' ')
            && (handler.contains("::") || (handler.contains('\\') && handler.ends_with("Command")))
        {
            return Err(format!("PHP callback script {handler} is not yet supported").into());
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
        if !handler.starts_with("@composer ") {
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
        let mut child = Command::new("/bin/sh");
        child.arg("-c").arg(shell_command).current_dir(self.root);
        child.env("COMPOSER_BINARY", env::current_exe()?);
        child.env("PHP_BINARY", env::current_exe()?);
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
        let status = child.status()?;
        let code = status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(1));
        if code != 0 {
            eprintln!(
                "Script {handler} handling the {event} event returned with error code {code}"
            );
        }
        Ok(ExitCode::from(code.clamp(0, 255) as u8))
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
