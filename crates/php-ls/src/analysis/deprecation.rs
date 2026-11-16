//! Declaration deprecation data shared by diagnostics and completion.

use super::IndexedRecords;

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct Deprecation {
    pub message: Option<Box<str>>,
    pub since: Option<Box<str>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Notice<'a> {
    pub message: Option<&'a str>,
    pub since: Option<&'a str>,
}

fn documented(doc: Option<&str>) -> Option<&str> {
    let doc = doc?;
    if !doc.contains("@deprecated") {
        return None;
    }
    doc.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("@deprecated")?;
        (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
    })
}

pub(crate) fn builtin(deprecated: bool, doc: Option<&str>) -> Option<Notice<'_>> {
    let message = documented(doc);
    (deprecated || message.is_some()).then_some(Notice {
        message: message.filter(|message| !message.is_empty()),
        since: None,
    })
}

impl IndexedRecords {
    pub(crate) fn deprecation(&self, index: usize) -> Option<Notice<'_>> {
        let decl = self.decls.get(index)?;
        if let Ok(position) = self
            .deprecations
            .binary_search_by_key(&index, |(ordinal, _)| *ordinal)
        {
            let attribute = &self.deprecations[position].1;
            return Some(Notice {
                message: attribute
                    .message
                    .as_deref()
                    .or_else(|| documented(decl.doc.as_deref()))
                    .filter(|message| !message.is_empty()),
                since: attribute.since.as_deref(),
            });
        }
        builtin(false, decl.doc.as_deref())
    }
}
