//! Conversions between LSP URIs and local paths.
//!
//! `lsp_types::Uri` wraps `fluent-uri` and is not a `url::Url`; the `url`
//! crate does the percent-decoding and platform path handling. `untitled:`
//! documents have no path, so they get a synthetic one: the features are
//! path-keyed, and `from_path` turns the key back into the client's URI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use lsp_types::Uri;

/// Directory holding synthetic paths for `untitled:` documents.
const VIRTUAL_ROOT: &str = "/__php-analyzer-untitled__";

/// Converts a `file://` URI to a local path, and an `untitled:` URI to a
/// synthetic one. Other schemes yield `None`.
pub fn to_path(uri: &Uri) -> Option<PathBuf> {
    let url = url::Url::parse(uri.as_str()).ok()?;
    url.to_file_path()
        .ok()
        .or_else(|| (url.scheme() == "untitled").then(|| virtual_path(uri.as_str())))
}

/// Converts a local path to its URI, undoing [`to_path`] for synthetic paths.
pub fn from_path(path: &Path) -> Option<Uri> {
    if let Ok(encoded) = path.strip_prefix(VIRTUAL_ROOT) {
        return decode_virtual(encoded.to_str()?)?.parse().ok();
    }
    let url = url::Url::from_file_path(path).ok()?;
    url.as_str().parse().ok()
}

fn virtual_path(uri: &str) -> PathBuf {
    let mut encoded = String::with_capacity(uri.len() * 2);
    for byte in uri.as_bytes() {
        let _ = write!(encoded, "{byte:02x}");
    }
    Path::new(VIRTUAL_ROOT).join(encoded)
}

fn decode_virtual(encoded: &str) -> Option<String> {
    let digits = encoded.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..digits.len())
        .step_by(2)
        .map(|at| {
            let pair = std::str::from_utf8(&digits[at..at + 2]).ok()?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect();
    String::from_utf8(bytes?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_paths_with_spaces() {
        let path = std::env::temp_dir().join("php ls/ünïcode.php");
        let uri = from_path(&path).expect("file uri");
        assert!(uri.as_str().starts_with("file://"));
        assert_eq!(to_path(&uri), Some(path));
    }

    #[test]
    fn rejects_non_file_uris() {
        let uri: Uri = "https://example.com/x.php".parse().unwrap();
        assert_eq!(to_path(&uri), None);
    }

    #[test]
    fn round_trips_untitled_documents() {
        let uri: Uri = "untitled:Untitled-1".parse().unwrap();
        let path = to_path(&uri).expect("synthetic path");
        assert!(path.starts_with(VIRTUAL_ROOT));
        assert_eq!(from_path(&path), Some(uri));
    }
}
