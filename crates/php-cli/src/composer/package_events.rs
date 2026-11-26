use std::ops::Range;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::{Result, audit, install::Package, plugin, scripts::Scripts};

#[derive(Serialize)]
pub(super) struct Operation {
    kind: &'static str,
    package: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    initial: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alias_normalized: Option<String>,
}

impl Operation {
    pub(super) fn install(package: &Package) -> Self {
        Self::incoming("install", package, None)
    }

    pub(super) fn update(initial: &Value, package: &Package) -> Self {
        Self::incoming("update", package, Some(initial.clone()))
    }

    fn incoming(kind: &'static str, package: &Package, initial: Option<Value>) -> Self {
        Self {
            kind,
            package: Value::Object(package.metadata.clone()),
            initial,
            alias: None,
            alias_normalized: None,
        }
    }

    pub(super) fn uninstall(package: &Value) -> Self {
        Self {
            kind: "uninstall",
            package: package.clone(),
            initial: None,
            alias: None,
            alias_normalized: None,
        }
    }

    pub(super) fn mark_alias_installed(
        package: &Package,
        alias: String,
        alias_normalized: String,
    ) -> Self {
        Self {
            kind: "markAliasInstalled",
            package: Value::Object(package.metadata.clone()),
            initial: None,
            alias: Some(alias),
            alias_normalized: Some(alias_normalized),
        }
    }

    pub(super) fn is_alias_op(&self) -> bool {
        matches!(self.kind, "markAliasInstalled" | "markAliasUninstalled")
    }

    fn plugin_batch(&self) -> bool {
        self.kind != "uninstall" && self.package.as_object().is_some_and(plugin::is_plugin)
    }

    fn name(&self) -> &str {
        self.package["name"]
            .as_str()
            .expect("validated package name")
    }
}

pub(super) struct Transaction {
    operations: Vec<Operation>,
    batches: Vec<Range<usize>>,
    reinstall_boundary: Option<usize>,
}

impl Transaction {
    pub(super) fn new(operations: Vec<Operation>, reinstall: bool) -> Self {
        let reinstall_boundary = if reinstall {
            operations
                .iter()
                .position(|operation| operation.kind != "uninstall")
        } else {
            None
        };
        let mut batches = Vec::new();
        let mut start = 0;
        for (index, operation) in operations.iter().enumerate() {
            if reinstall_boundary == Some(index) && start < index {
                batches.push(start..index);
                start = index;
            }
            if operation.plugin_batch() {
                if start < index {
                    batches.push(start..index);
                }
                batches.push(index..index + 1);
                start = index + 1;
            }
        }
        if start < operations.len() {
            batches.push(start..operations.len());
        }
        Self {
            operations,
            batches,
            reinstall_boundary,
        }
    }

    pub(super) fn prepare(
        &self,
        scripts: &mut Scripts<'_>,
        previous: Option<&Value>,
    ) -> Result<()> {
        let installed: Vec<_> = previous
            .into_iter()
            .flat_map(audit::installed_entries)
            .collect();
        scripts.begin_package_operations(&json!({
            "installed": installed,
            "operations": self.operations,
            "reinstall_boundary": self.reinstall_boundary,
        }))?;
        if let Some(batch) = self.batches.first() {
            self.pre_events(scripts, batch.clone())?;
        }
        Ok(())
    }

    fn pre_events(&self, scripts: &mut Scripts<'_>, batch: Range<usize>) -> Result<()> {
        for index in batch {
            if self.operations[index].is_alias_op() {
                continue;
            }
            scripts.package_operation(index, "pre", self.operations[index].kind)?;
        }
        Ok(())
    }

    pub(super) fn complete(
        &self,
        scripts: &mut Scripts<'_>,
        vendor: &Path,
        plugins: &[plugin::Plugin],
    ) -> Result<()> {
        for (position, batch) in self.batches.iter().enumerate() {
            if position > 0 {
                self.pre_events(scripts, batch.clone())?;
            }
            for index in batch.clone() {
                let operation = &self.operations[index];
                if operation.is_alias_op() {
                    scripts.apply_package_operation(index)?;
                    continue;
                }
                if operation.kind != "install" {
                    scripts.retire_plugin(operation.name(), operation.kind == "uninstall")?;
                }
                if operation.plugin_batch()
                    && let Some(plugin) = plugins
                        .iter()
                        .find(|plugin| plugin.name == operation.name())
                {
                    scripts.activate_plugins(vendor, std::slice::from_ref(plugin))?;
                }
            }
            for index in batch.clone() {
                if self.operations[index].is_alias_op() {
                    continue;
                }
                scripts.package_operation(index, "post", self.operations[index].kind)?;
            }
        }
        Ok(())
    }
}
