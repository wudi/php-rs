//! Reconcile resolved document paths with the paths used by workspace scans.

use std::path::{Path, PathBuf};

use lsp_types::Uri;

use super::Server;
use crate::uri;

#[derive(PartialEq, Eq)]
pub(super) struct RootAlias {
    root: PathBuf,
    resolved: PathBuf,
}

impl RootAlias {
    #[cfg(unix)]
    fn from_root(root: &Path) -> Option<Self> {
        let resolved = root.canonicalize().ok()?;
        (resolved != root).then(|| Self {
            root: root.to_owned(),
            resolved,
        })
    }
}

impl Server {
    pub(super) fn update_workspace_roots(&mut self, roots: Vec<PathBuf>) {
        // Windows canonicalize returns verbatim device paths even for
        // ordinary workspaces. Keep the client's paths on that platform.
        #[cfg(unix)]
        let aliases: Vec<_> = roots
            .iter()
            .filter_map(|root| RootAlias::from_root(root))
            .collect();
        #[cfg(not(unix))]
        let aliases = Vec::new();
        let remap = (!self.root_aliases.is_empty() || !aliases.is_empty())
            && (self.root_aliases != aliases || self.roots != roots);
        self.roots = roots;
        self.root_aliases = aliases;
        if !remap {
            return;
        }

        // Keep both buffers if the client explicitly opened two URIs for
        // one file. Give the workspace spelling the indexed workspace slot.
        let mut documents: Vec<_> = std::mem::take(&mut self.documents)
            .into_values()
            .map(|document| {
                let original = document
                    .client_uri
                    .as_ref()
                    .and_then(uri::to_path)
                    .unwrap_or_else(|| document.path.clone());
                let workspace = self.workspace_path(original.clone());
                (original, workspace, document)
            })
            .collect();
        documents.sort_unstable_by(|(a, aw, _), (b, bw, _)| (a != aw, a).cmp(&(b != bw, b)));
        for (original, workspace, mut document) in documents {
            let path = if self.documents.contains_key(&workspace) {
                original
            } else {
                workspace
            };
            if document.path != path {
                self.forget_document_analysis(&document.path);
                self.remove_indexed_disk_file(&document.path);
                document.path.clone_from(&path);
            }
            self.documents.insert(path, document);
        }
    }

    pub(crate) fn workspace_path(&self, path: PathBuf) -> PathBuf {
        if self.root_aliases.is_empty() || self.roots.iter().any(|root| path.starts_with(root)) {
            return path;
        }
        self.root_aliases
            .iter()
            .filter_map(|alias| {
                let suffix = path.strip_prefix(&alias.resolved).ok()?;
                Some((alias.resolved.as_os_str().len(), &alias.root, suffix))
            })
            .min_by_key(|(length, _, _)| std::cmp::Reverse(*length))
            .map(|(_, root, suffix)| root.join(suffix))
            .unwrap_or(path)
    }

    pub(super) fn client_path(&self, uri: &Uri) -> Option<PathBuf> {
        let path = uri::to_path(uri)?;
        if !self.root_aliases.is_empty()
            && self
                .documents
                .get(&path)
                .is_some_and(|document| document.client_uri.as_ref() == Some(uri))
        {
            return Some(path);
        }
        Some(self.workspace_path(path))
    }

    pub(crate) fn open_client_document(
        &mut self,
        uri: Uri,
        version: i32,
        text: String,
    ) -> Option<PathBuf> {
        let original = uri::to_path(&uri)?;
        let mut path = self.workspace_path(original.clone());
        if let Some(other) = self.documents.get(&path)
            && let Some(other) = other.client_uri.as_ref().and_then(uri::to_path)
            && other != original
        {
            if original == path {
                self.move_open_document(&path, other);
            } else {
                path = original;
            }
        }
        self.open_document(path.clone(), version, text);
        if let Some(document) = self.documents.get_mut(&path) {
            document.client_uri = Some(uri);
        }
        Some(path)
    }

    pub(crate) fn opened_client_path(&self, uri: &Uri) -> Option<PathBuf> {
        let path = self.client_path(uri)?;
        let document = self.documents.get(&path)?;
        document
            .client_uri
            .as_ref()
            .is_none_or(|current| current == uri || uri::to_path(current) == uri::to_path(uri))
            .then_some(path)
    }

    fn move_open_document(&mut self, previous: &Path, path: PathBuf) {
        let mut document = self
            .documents
            .remove(previous)
            .expect("open document to move");
        self.forget_document_analysis(previous);
        self.remove_indexed_disk_file(previous);
        document.path.clone_from(&path);
        self.documents.insert(path.clone(), document);
        self.analyze_path(&path);
    }

    /// After an explicit alias buffer closes, keep the other buffer and
    /// leave any disk reload to the last close of the workspace path.
    pub(super) fn restore_other_buffer(&mut self, path: &Path) -> bool {
        if self.root_aliases.is_empty() {
            return false;
        }
        if self.workspace_path(path.to_owned()) != path {
            return true;
        }
        let other = self
            .documents
            .keys()
            .filter(|other| self.workspace_path((*other).clone()) == path)
            .min()
            .cloned();
        if let Some(other) = other {
            self.move_open_document(&other, path.to_owned());
            return true;
        }
        false
    }

    /// Keep a move in the same URI spelling as its source when the client
    /// opened that source through a resolved workspace path.
    pub(crate) fn file_move_uri(&self, source: &Path, target: &Path) -> Option<Uri> {
        if let Some(original) = self
            .documents
            .get(source)
            .and_then(|document| document.client_uri.as_ref())
            .and_then(uri::to_path)
            .filter(|original| original != source)
            && let Some(target) = self.root_aliases.iter().find_map(|alias| {
                let source_suffix = source.strip_prefix(&alias.root).ok()?;
                let target_suffix = target.strip_prefix(&alias.root).ok()?;
                (alias.resolved.join(source_suffix) == original)
                    .then(|| alias.resolved.join(target_suffix))
            })
        {
            return uri::from_path(&target);
        }
        self.uri_for(target)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn explicitly_opened_spellings_keep_independent_text_until_they_close() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().canonicalize().unwrap();
        let linked = real.join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let source = real.join("Entry.php");
        let alias = linked.join("Entry.php");
        std::fs::write(&source, "<?php class OnDisk {}").unwrap();
        let source_uri = uri::from_path(&source).unwrap();
        let alias_uri = uri::from_path(&alias).unwrap();
        let (connection, _client) = lsp_server::Connection::memory();
        let mut server = Server::new(connection, Default::default());
        server.set_roots(vec![linked]);
        assert_eq!(
            server.open_client_document(source_uri.clone(), 2, "<?php class RealBuffer {}".into()),
            Some(alias.clone())
        );
        assert_eq!(
            server.open_client_document(alias_uri.clone(), 1, "<?php class AliasBuffer {}".into()),
            Some(alias.clone())
        );
        assert_eq!(server.opened_client_path(&source_uri), Some(source.clone()));
        assert_eq!(server.opened_client_path(&alias_uri), Some(alias.clone()));
        assert_eq!(server.documents[&source].version, 2);
        assert_eq!(server.documents[&alias].version, 1);
        assert_eq!(server.index.class_decls("RealBuffer").len(), 1);
        assert_eq!(server.index.class_decls("AliasBuffer").len(), 1);

        server.close_document(&alias);
        assert_eq!(server.opened_client_path(&source_uri), Some(alias.clone()));
        assert!(server.opened_client_path(&alias_uri).is_none());
        assert_eq!(server.uri_for(&alias), Some(source_uri));
        assert_eq!(server.index.class_decls("RealBuffer").len(), 1);
        assert!(server.index.class_decls("AliasBuffer").is_empty());
        assert!(server.index.class_decls("OnDisk").is_empty());
        server.close_document(&alias);
        assert!(server.index.class_decls("RealBuffer").is_empty());
        assert_eq!(server.index.class_decls("OnDisk").len(), 1);
    }
}
