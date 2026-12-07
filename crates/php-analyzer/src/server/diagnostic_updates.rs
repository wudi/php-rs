//! Coalesce cross-file diagnostic invalidations between client messages.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lsp_server::{ErrorCode, Request, RequestId};
use lsp_types::notification::PublishDiagnostics;
use lsp_types::request::{Request as _, WorkspaceDiagnosticRefresh};
use lsp_types::{Diagnostic, PublishDiagnosticsParams};

use super::Server;
use crate::features::diagnostics;
use crate::features::diagnostics::workspace::{Job, ParsedFile};

const DEBOUNCE: Duration = Duration::from_millis(40);

#[derive(Default)]
pub(super) struct DiagnosticUpdates {
    due: Option<Instant>,
    push: VecDeque<PathBuf>,
    published: HashMap<PathBuf, (i32, Vec<Diagnostic>)>,
    pull_in_flight: Option<RequestId>,
    pub(super) workspace_requested: bool,
    workspace_jobs: VecDeque<Job>,
    /// (live index epoch, workspace diagnostics epoch) after a local edit.
    local_revision: Option<(u64, u64)>,
}

/// Only changes to cross-file evidence invalidate other buffers while typing.
pub(super) fn declarations_changed(
    previous: Option<&crate::analysis::IndexedRecords>,
    current: &crate::analysis::IndexedRecords,
) -> bool {
    let Some(previous) = previous else {
        return !current.decls.is_empty()
            || !current.class_aliases.is_empty()
            || !current.defined_constants.is_empty();
    };
    previous.contexts != current.contexts
        || previous.heritage != current.heritage
        || previous.class_aliases != current.class_aliases
        || previous.defined_constants != current.defined_constants
        || previous.literal_constants != current.literal_constants
        || previous.constant_values != current.constant_values
        || previous.deprecations != current.deprecations
        || previous.trait_method_rules != current.trait_method_rules
        || previous.hooked_properties != current.hooked_properties
        || previous.dynamic_classes != current.dynamic_classes
        || previous.body_returns != current.body_returns
        || previous.callable_body_returns != current.callable_body_returns
        || previous.decls.len() != current.decls.len()
        || previous.decls.iter().zip(&current.decls).any(|(old, new)| {
            old.kind != new.kind
                || old.name != new.name
                || old.fqn != new.fqn
                || old.container != new.container
                || old.ctx != new.ctx
                || old.doc != new.doc
                || old.params != new.params
                || old.detail != new.detail
                || old.return_type != new.return_type
                || old.type_text != new.type_text
        })
}

impl Server {
    pub(crate) fn workspace_diagnostic_epoch(&self) -> u64 {
        let epoch = self.index.epoch();
        self.diagnostic_updates
            .local_revision
            .filter(|&(live, _)| live == epoch)
            .map_or(epoch, |(_, stable)| stable)
    }

    pub(super) fn record_local_diagnostic_edit(&mut self, path: &Path, stable_epoch: u64) {
        self.diagnostic_updates.local_revision = Some((self.index.epoch(), stable_epoch));
        self.workspace_diagnostic_cache.invalidate(path);
    }

    pub(super) fn workspace_diagnostics_active(&self) -> bool {
        !self.shutdown_received
            && !self.diagnostic_updates.workspace_jobs.is_empty()
            && self.scan_priorities.is_none()
            && !self.refreshing
            && self.refresh_pending.is_empty()
    }

    pub(super) fn workspace_diagnostic_events(
        &self,
    ) -> Option<&crossbeam_channel::Receiver<ParsedFile>> {
        self.diagnostic_updates
            .workspace_jobs
            .front()?
            .parser_events(self)
    }

    pub(super) fn receive_workspace_diagnostic(
        &mut self,
        parsed: Result<ParsedFile, crossbeam_channel::RecvError>,
    ) {
        if let Some(job) = self.diagnostic_updates.workspace_jobs.front_mut() {
            job.receive_parsed(parsed);
        }
    }

    pub(super) fn workspace_progress_pending(&self) -> bool {
        self.diagnostic_updates
            .workspace_jobs
            .front()
            .is_some_and(|job| job.progress_pending(self))
    }

    pub(super) fn take_workspace_progress(&mut self) -> Option<lsp_server::Message> {
        self.diagnostic_updates
            .workspace_jobs
            .front_mut()?
            .take_progress()
    }

    pub(super) fn enqueue_workspace_diagnostics(&mut self, request: Request) -> crate::Result<()> {
        match Job::new(self, request, true) {
            Ok(job) => self.diagnostic_updates.workspace_jobs.push_back(job),
            Err(response) => self.connection.sender.send(response.into())?,
        }
        Ok(())
    }

    pub(super) fn advance_workspace_diagnostics(&mut self) -> crate::Result<()> {
        let Some(mut job) = self.diagnostic_updates.workspace_jobs.pop_front() else {
            return Ok(());
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.step(self))) {
            Ok(Some(response)) => self.connection.sender.send(response.into())?,
            Ok(None) => self.diagnostic_updates.workspace_jobs.push_front(job),
            Err(_) => self.connection.sender.send(
                job.fail(
                    self,
                    ErrorCode::InternalError,
                    "workspace diagnostics panicked",
                )
                .into(),
            )?,
        }
        Ok(())
    }

    pub(super) fn cancel_workspace_diagnostics(
        &mut self,
        id: Option<&RequestId>,
    ) -> crate::Result<()> {
        let jobs = &mut self.diagnostic_updates.workspace_jobs;
        if let Some(id) = id {
            if let Some(position) = jobs.iter().position(|job| job.request_id() == id) {
                let job = jobs.remove(position).expect("workspace job at position");
                let response = job.cancel(self);
                self.connection.sender.send(response.into())?;
            }
        } else {
            for job in std::mem::take(jobs) {
                let response = job.cancel(self);
                self.connection.sender.send(response.into())?;
            }
        }
        Ok(())
    }

    pub(crate) fn track_workspace_diagnostics(&mut self) {
        self.diagnostic_updates.workspace_requested = true;
    }

    pub(crate) fn publish_diagnostics(&mut self, path: &Path) {
        let Some(uri) = self.uri_for(path) else {
            return;
        };
        let Some(document) = self.documents.get(path) else {
            self.diagnostic_updates.published.remove(path);
            self.send_notification::<PublishDiagnostics>(PublishDiagnosticsParams::new(
                uri,
                Vec::new(),
                None,
            ));
            return;
        };
        let version = document.version;
        let items = diagnostics::diagnostics(self, path);
        if self.diagnostic_updates.published.get(path).is_some_and(
            |(published_version, published)| *published_version == version && *published == items,
        ) {
            return;
        }
        self.send_notification::<PublishDiagnostics>(PublishDiagnosticsParams::new(
            uri,
            items.clone(),
            self.diagnostic_version_support.then_some(version),
        ));
        self.diagnostic_updates
            .published
            .insert(path.to_owned(), (version, items));
    }

    pub(super) fn forget_published_diagnostics(&mut self, path: &Path) {
        self.diagnostic_updates.published.remove(path);
    }

    pub(crate) fn clear_diagnostics(&mut self, uri: lsp_types::Uri) {
        self.send_notification::<PublishDiagnostics>(PublishDiagnosticsParams::new(
            uri,
            Vec::new(),
            None,
        ));
    }

    pub(crate) fn queue_diagnostic_refresh(&mut self) {
        let workspace = self.diagnostic_updates.workspace_requested;
        if (self.documents.is_empty() && !workspace)
            || ((self.pull_diagnostics || workspace) && !self.diagnostic_refresh_support)
        {
            return;
        }
        self.diagnostic_updates.due = Some(Instant::now() + DEBOUNCE);
        self.diagnostic_updates.push.clear();
    }

    pub(super) fn semantic_index_changed(&mut self) {
        if self.config.diagnostics.any_enabled() || self.diagnostic_updates.workspace_requested {
            self.queue_diagnostic_refresh();
        }
    }

    pub(super) fn refresh_diagnostics_when_idle(&mut self) {
        if !self.initialized
            || self.shutdown_received
            || self.scan_priorities.is_some()
            || self.refreshing
            || !self.refresh_pending.is_empty()
        {
            return;
        }
        if self
            .diagnostic_updates
            .due
            .is_some_and(|due| Instant::now() >= due)
        {
            let workspace = self.diagnostic_updates.workspace_requested;
            if self.pull_diagnostics || workspace {
                if self.diagnostic_updates.pull_in_flight.is_some() {
                    return;
                }
                self.diagnostic_updates.due = None;
                if self.documents.is_empty() && !workspace {
                    return;
                }
                let id = RequestId::from("php-analyzer-diagnostic-refresh".to_owned());
                let request = Request::new(
                    id.clone(),
                    WorkspaceDiagnosticRefresh::METHOD.to_owned(),
                    (),
                );
                if self.connection.sender.send(request.into()).is_ok() {
                    self.diagnostic_updates.pull_in_flight = Some(id);
                }
                return;
            }
            self.diagnostic_updates.due = None;
            self.diagnostic_updates.push = self.documents.keys().cloned().collect();
        }
        // Yield to queued LSP messages and publication between documents.
        if let Some(path) = self.diagnostic_updates.push.pop_front()
            && self.documents.contains_key(&path)
        {
            self.publish_diagnostics(&path);
        }
    }

    pub(super) fn acknowledge_diagnostic_refresh(&mut self, id: &RequestId) {
        if self.diagnostic_updates.pull_in_flight.as_ref() == Some(id) {
            self.diagnostic_updates.pull_in_flight = None;
        }
    }
}
