//! LSP feature handlers. Every module owns its request methods and returns
//! `None` for methods it does not handle, so `protocol.rs` stays a flat list.

pub mod code_actions;
pub mod code_lens;
pub mod completion;
mod css;
pub mod definition;
pub mod diagnostics;
mod embedded_echo;
mod embedded_formatting;
pub mod folding;
pub mod formatting;
pub mod hierarchy;
pub mod hover;
mod implement_methods;
pub mod inlay_hints;
pub mod inline_values;
mod javascript;
pub mod links;
pub mod references;
pub mod rename;
pub mod selection;
pub mod semantic_tokens;
pub mod signature;
pub mod symbols;
pub mod util;

use lsp_server::{Request, Response};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn params<T: DeserializeOwned>(request: &Request) -> Option<T> {
    serde_json::from_value(request.params.clone()).ok()
}

pub fn ok<T: Serialize>(request: &Request, value: T) -> Response {
    Response::new_ok(
        request.id.clone(),
        serde_json::to_value(value).unwrap_or(serde_json::Value::Null),
    )
}

pub fn null(request: &Request) -> Response {
    ok(request, serde_json::Value::Null)
}

pub fn cancelled(request: &Request) -> Response {
    Response::new_err(
        request.id.clone(),
        lsp_server::ErrorCode::RequestCanceled as i32,
        "request cancelled".to_owned(),
    )
}
