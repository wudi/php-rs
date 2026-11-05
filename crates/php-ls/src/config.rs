//! Server settings from `initializationOptions` and `workspace/didChangeConfiguration`.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    /// Index `vendor/` as a declarations-only dependency root.
    pub index_vendor: bool,
    /// Directory/file names or glob-free prefixes to skip while walking.
    pub exclude: Vec<String>,
    pub extensions: Vec<String>,
    pub max_index_files: usize,
    pub max_file_size: u64,
    pub short_open_tag: bool,
    pub diagnostics: Diagnostics,
    pub inlay_hints: InlayHints,
    pub builtins: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Diagnostics {
    pub undefined_class: bool,
    pub undefined_function: bool,
    pub undefined_member: bool,
    pub undefined_variable: bool,
    pub undefined_property: bool,
    pub undefined_constant: bool,
    pub undefined_class_constant: bool,
    pub type_errors: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InlayHints {
    pub parameter_names: bool,
    pub return_types: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            index_vendor: true,
            exclude: vec![".git".to_owned(), "node_modules".to_owned()],
            extensions: vec!["php".to_owned(), "inc".to_owned(), "phtml".to_owned()],
            max_index_files: 20_000,
            max_file_size: 2 * 1024 * 1024,
            short_open_tag: true,
            diagnostics: Diagnostics::default(),
            inlay_hints: InlayHints::default(),
            builtins: true,
        }
    }
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self {
            undefined_class: false,
            undefined_function: false,
            undefined_member: false,
            undefined_variable: false,
            undefined_property: false,
            undefined_constant: false,
            undefined_class_constant: false,
            type_errors: false,
        }
    }
}

impl Default for InlayHints {
    fn default() -> Self {
        Self {
            parameter_names: true,
            return_types: false,
        }
    }
}

impl Config {
    /// Reads settings from `initializationOptions` or the `settings` object of
    /// `didChangeConfiguration`. Accepts the object directly or nested under
    /// `phpLs`.
    pub fn from_value(value: &Value) -> Self {
        let value = value
            .get("phpLs")
            .or_else(|| value.get("php-ls"))
            .unwrap_or(value);
        serde_json::from_value(value.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults() {
        let config = Config::from_value(&json!(null));
        assert!(config.index_vendor);
        assert_eq!(config.max_index_files, 20_000);
        assert!(!config.diagnostics.undefined_class);
        assert!(!config.diagnostics.undefined_function);
        assert!(!config.diagnostics.undefined_member);
        assert!(!config.diagnostics.undefined_variable);
        assert!(!config.diagnostics.undefined_property);
        assert!(!config.diagnostics.undefined_constant);
        assert!(!config.diagnostics.undefined_class_constant);
        assert!(!config.diagnostics.type_errors);
        assert!(config.inlay_hints.parameter_names);
    }

    #[test]
    fn accepts_flat_and_nested_objects() {
        let flat = Config::from_value(&json!({ "maxIndexFiles": 5 }));
        assert_eq!(flat.max_index_files, 5);
        let nested = Config::from_value(&json!({
            "phpLs": { "indexVendor": false, "inlayHints": { "returnTypes": true } }
        }));
        assert!(!nested.index_vendor);
        assert!(nested.inlay_hints.return_types);
        assert_eq!(nested.extensions, ["php", "inc", "phtml"]);
    }
}
