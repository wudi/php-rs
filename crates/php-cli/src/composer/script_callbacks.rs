use std::env;
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;

use php_engine::{Vm, zval::Zval};
use serde_json::Value;

use super::{Result, autoload, dump_autoload, script_services, update::read_optional};

const API: &str = "PhpRs\\Composer\\ScriptCallbacks";

pub(super) enum Outcome {
    Continue { failed: bool, stopped: bool },
    Exit(ExitCode),
}

#[derive(Debug)]
pub(super) struct RequestExit(pub(super) ExitCode);

impl std::fmt::Display for RequestExit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PHP script ended the Composer request")
    }
}

impl std::error::Error for RequestExit {}

pub(super) struct Session {
    vm: Vm,
    services: Rc<script_services::Context>,
    inventory: Option<(Option<Vec<u8>>, bool)>,
    quiet: bool,
}

impl Session {
    pub(super) fn new(
        root: &Path,
        manifest_path: &Path,
        manifest: &Value,
        quiet: bool,
    ) -> Result<Self> {
        let mut vm = php_cli::build_vm(&[]);
        vm.cwd = php_engine::zval::ZStr::from(root.as_os_str().as_encoded_bytes());
        script_services::register(&mut vm);
        vm.repl_start();
        if quiet {
            vm.capture_output();
        }
        let loader = include_str!("runtime/ClassLoader.php");
        vm.repl_eval_named(
            loader
                .strip_prefix("<?php")
                .expect("PHP class loader")
                .as_bytes(),
            b"Composer ClassLoader",
        );
        vm.repl_eval_named(
            include_bytes!("runtime/script-services.php.inc"),
            b"Composer script services",
        );
        vm.repl_eval_named(
            include_bytes!("runtime/script-plugins.php.inc"),
            b"Composer plugin runtime",
        );
        vm.repl_eval_named(
            include_bytes!("runtime/script-callbacks.php.inc"),
            b"Composer script callbacks",
        );
        vm.repl_eval_named(
            include_bytes!("runtime/script-package-events.php.inc"),
            b"Composer package events",
        );
        if vm.exception.is_some() || vm.bailout {
            vm.uncaught_exception();
            return Err("could not start the Composer script callback runtime".into());
        }
        let mut session = Self {
            vm,
            services: Rc::new(script_services::Context::new(
                root.to_owned(),
                manifest_path.to_owned(),
                manifest.clone(),
            )),
            inventory: None,
            quiet,
        };
        let binary = env::current_exe()?;
        for key in ["COMPOSER_BINARY", "PHP_BINARY"] {
            session.set_env(key, Some(&binary.to_string_lossy()));
        }
        Ok(session)
    }

    pub(super) fn prepare(
        &mut self,
        root: &Path,
        vendor: &Path,
        manifest: &Value,
        dev: bool,
    ) -> Result<()> {
        let path = vendor.join("composer/installed.json");
        let inventory = read_optional(&path)?;
        if self
            .inventory
            .as_ref()
            .is_some_and(|(previous, previous_dev)| previous == &inventory && *previous_dev == dev)
        {
            return Ok(());
        }
        let packages = if let Some(bytes) = &inventory {
            let snapshot = super::install::json_from_bytes(&path, bytes)?;
            let mut packages = dump_autoload::installed_packages(&snapshot, vendor)?;
            packages.retain(|package| {
                !package.is_metapackage()
                    && (dev || !package.dev)
                    && vendor.join(&package.autoload_path).is_dir()
            });
            packages
        } else {
            Vec::new()
        };
        let json = autoload::script_loader(root, vendor, manifest, &packages, dev)?;
        self.call(
            "load",
            vec![
                Zval::from(vendor.to_string_lossy().into_owned()),
                Zval::from(json),
            ],
        )
        .ok_or("could not register Composer script autoload rules")?;
        self.inventory = Some((inventory, dev));
        Ok(())
    }

    pub(super) fn run(&mut self, name: &str, context: &Value) -> Result<Outcome> {
        self.services.begin_callback();
        let outcome = self.call(
            "run",
            vec![
                Zval::from(name),
                Zval::from(serde_json::to_string(context)?),
            ],
        );
        self.callback_outcome(outcome)
    }

    pub(super) fn has_listeners(&mut self, name: &str) -> Result<bool> {
        match self.call("hasListeners", vec![Zval::from(name)]) {
            Some(Zval::Bool(has)) => Ok(has),
            _ => Err("Composer listener lookup did not return a result".into()),
        }
    }

    pub(super) fn begin_listeners(&mut self, context: &Value) -> Result<Outcome> {
        self.services.begin_callback();
        let outcome = self.call(
            "beginListeners",
            vec![Zval::from(serde_json::to_string(context)?)],
        );
        self.callback_outcome(outcome)
    }

    pub(super) fn end_listeners(&mut self, id: i64) -> Result<Outcome> {
        self.services.begin_callback();
        let outcome = self.call("endListeners", vec![Zval::Long(id)]);
        self.callback_outcome(outcome)
    }

    fn callback_outcome(&self, outcome: Option<Zval>) -> Result<Outcome> {
        if self.vm.exiting || self.vm.bailout {
            return Err(
                RequestExit(ExitCode::from(self.vm.exit_status.clamp(0, 255) as u8)).into(),
            );
        }
        match outcome {
            Some(Zval::Long(4)) => Ok(Outcome::Exit(ExitCode::FAILURE)),
            Some(Zval::Long(flags)) => Ok(Outcome::Continue {
                failed: flags & 1 != 0,
                stopped: flags & 2 != 0,
            }),
            _ => Err("Composer script callback did not return a dispatch result".into()),
        }
    }

    pub(super) fn has_package_listeners(&mut self) -> Result<bool> {
        match self.call("hasPackageListeners", Vec::new()) {
            Some(Zval::Bool(has)) => Ok(has),
            _ => Err("Composer package listener lookup did not return a result".into()),
        }
    }

    pub(super) fn begin_package_operations(&mut self, data: &Value) -> Result<()> {
        self.call(
            "beginPackageOperations",
            vec![Zval::from(serde_json::to_string(data)?)],
        )
        .ok_or("could not initialize Composer package operations")?;
        Ok(())
    }

    pub(super) fn apply_package_operation(&mut self, index: usize) -> Result<()> {
        self.call("applyPackageOperation", vec![Zval::Long(index as i64)])
            .ok_or("could not apply Composer package operation")?;
        Ok(())
    }

    pub(super) fn package_event(&mut self, index: usize, name: &str, dev: bool) -> Result<()> {
        self.services.begin_callback();
        let result = self.call(
            "packageEvent",
            vec![
                Zval::Long(index as i64),
                Zval::from(name),
                Zval::Bool(dev),
                Zval::Bool(self.quiet),
            ],
        );
        match self.callback_outcome(result)? {
            Outcome::Continue { .. } => Ok(()),
            Outcome::Exit(_) => Err(format!("Composer listener failed for {name}").into()),
        }
    }

    pub(super) fn plugins(&mut self, operation: &str, data: &impl serde::Serialize) -> Result<()> {
        self.services.begin_callback();
        let result = self.call(
            "plugins",
            vec![
                Zval::from(operation),
                Zval::from(serde_json::to_string(data)?),
                Zval::Bool(self.quiet),
            ],
        );
        if self.vm.exiting || self.vm.bailout {
            return Err(
                RequestExit(ExitCode::from(self.vm.exit_status.clamp(0, 255) as u8)).into(),
            );
        }
        match result {
            Some(Zval::Null) => Ok(()),
            Some(Zval::Str(message)) => Err(format!(
                "Composer plugin {operation} failed: {}",
                message.to_string_lossy()
            )
            .into()),
            _ => Err(format!("Composer plugin {operation} did not return a result").into()),
        }
    }

    pub(super) fn finish(&mut self, id: i64) {
        if !self.vm.exiting && !self.vm.bailout {
            self.call("finish", vec![Zval::Long(id)]);
        }
    }

    pub(super) fn set_env(&mut self, name: &str, value: Option<&str>) {
        let assignment = match value {
            Some(value) => format!("{name}={value}"),
            None => name.to_owned(),
        };
        self.vm
            .call_value(&Zval::from("putenv"), vec![Zval::from(assignment)]);
    }

    fn call(&mut self, method: &str, arguments: Vec<Zval>) -> Option<Zval> {
        let result = script_services::with_context(&self.services, || {
            self.vm
                .call_value(&Zval::from(format!("{API}::{method}")), arguments)
        });
        if self.vm.exception.is_some() {
            self.vm.uncaught_exception();
        }
        self.flush();
        result
    }

    fn flush(&mut self) {
        if self.quiet {
            self.vm.take_output();
            self.vm.capture_output();
        } else {
            use std::io::Write;
            let _ = self.vm.out.flush();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        script_services::with_context(&self.services, || self.vm.shutdown());
    }
}
