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
    pub formatting_layout: bool,
    pub formatting_embedded: bool,
    pub diagnostics: Diagnostics,
    pub inlay_hints: InlayHints,
    pub builtins: bool,
    pub document_root: Option<std::path::PathBuf>,
    pub code_lens_command: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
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
    pub return_types: bool,
    pub phpdoc_types: bool,
    pub unreachable_code: bool,
    pub deprecated_symbols: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InlayHints {
    pub parameter_names: bool,
    pub closure_parameter_types: bool,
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
            formatting_layout: false,
            formatting_embedded: false,
            diagnostics: Diagnostics::default(),
            inlay_hints: InlayHints::default(),
            builtins: true,
            document_root: None,
            code_lens_command: None,
        }
    }
}

impl Diagnostics {
    pub(crate) fn any_enabled(&self) -> bool {
        self.undefined_class
            || self.undefined_function
            || self.undefined_member
            || self.undefined_variable
            || self.undefined_property
            || self.undefined_constant
            || self.undefined_class_constant
            || self.type_errors
            || self.return_types
            || self.phpdoc_types
            || self.unreachable_code
            || self.deprecated_symbols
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
            return_types: false,
            phpdoc_types: false,
            unreachable_code: false,
            deprecated_symbols: false,
        }
    }
}

impl Default for InlayHints {
    fn default() -> Self {
        Self {
            parameter_names: true,
            closure_parameter_types: true,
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
        assert!(!config.formatting_layout);
        assert!(!config.formatting_embedded);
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
            "phpLs": { "indexVendor": false, "formattingLayout": true, "formattingEmbedded": true, "inlayHints": { "returnTypes": true } }
        }));
        assert!(!nested.index_vendor);
        assert!(nested.formatting_layout);
        assert!(nested.formatting_embedded);
        assert!(nested.inlay_hints.return_types);
        assert_eq!(nested.extensions, ["php", "inc", "phtml"]);
    }
}
