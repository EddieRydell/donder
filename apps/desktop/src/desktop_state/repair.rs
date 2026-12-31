use std::collections::BTreeSet;
use std::sync::Arc;

use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{
    AppSnapshot, ObjectKind, PartialObjectError, ProjectRepairPlan, RepairChoice,
    ScriptImpactNotice,
};
use donder_project_io::{
    DeferredUsageReport, IoDiagnostic, ProjectSession, SharedSources, SourceDocumentFormat,
};

use super::working_copy::DocumentChange;
use super::{DesktopState, lock_unpoisoned};

pub(super) struct UsageScanPayload {
    pub(super) epoch: u32,
    pub(super) root: Utf8PathBuf,
    pub(super) deferred_paths: Vec<Utf8PathBuf>,
    pub(super) open_overrides: SharedSources,
}

impl DesktopState {
    pub(super) fn load_project_usage_cache(&self, root: &Utf8Path) {
        self.checks.usage_scan.invalidate_pending();
        let cached = self.persistence.load_usage_cache(root.as_str());
        *lock_unpoisoned(&self.checks.usage_cache) = cached;
        *lock_unpoisoned(&self.checks.deferred_usage) = DeferredUsageReport::default();
    }

    pub(super) fn refresh_deferred_usage(
        &self,
        session: Option<&ProjectSession>,
    ) -> DeferredUsageReport {
        let report = match session {
            Some(session) => {
                let cache = lock_unpoisoned(&self.checks.usage_cache);
                donder_project_io::check_deferred_usage(session, &cache)
            }
            None => DeferredUsageReport::default(),
        };
        *lock_unpoisoned(&self.checks.deferred_usage) = report.clone();
        report
    }

    pub(super) fn schedule_usage_scan(
        &self,
        root: &Utf8Path,
        epoch: u32,
        session: &ProjectSession,
    ) {
        let deferred_paths: Vec<Utf8PathBuf> = session.deferred_sequences().cloned().collect();
        if deferred_paths.is_empty() {
            return;
        }
        let open_overrides: SharedSources = {
            let workspace = lock_unpoisoned(&self.workspace);
            deferred_paths
                .iter()
                .filter_map(|path| {
                    let doc = workspace.documents.get(path)?;
                    Some((path.clone(), Arc::clone(&doc.buffer.text)))
                })
                .collect()
        };
        self.checks.usage_scan.schedule(UsageScanPayload {
            epoch,
            root: root.to_owned(),
            deferred_paths,
            open_overrides,
        });
    }

    pub(super) fn run_usage_scan(&self, payload: UsageScanPayload) {
        let mut cache = lock_unpoisoned(&self.checks.usage_cache).clone();
        let changed = cache.update_from_disk_parallel(
            &payload.root,
            &payload.deferred_paths,
            &payload.open_overrides,
        );
        if changed {
            self.persistence
                .save_usage_cache(payload.root.as_str(), &cache);
        }
        {
            let cache = cache;
            let _authoring = lock_unpoisoned(&self.authoring);
            let current = self.snapshot();
            if current.project_epoch == payload.epoch {
                *lock_unpoisoned(&self.checks.usage_cache) = cache;
                let session = self.project_session();
                let previous = lock_unpoisoned(&self.checks.deferred_usage).clone();
                let next = self.refresh_deferred_usage(session.as_deref());
                if next != previous || changed {
                    let deferred_diags = next.diagnostics();
                    let active = current.active_file.as_deref();
                    let impact = self.compute_script_impact(session.as_deref(), active);
                    let updated = self.update_snapshot(|snapshot| {
                        if let Some(session) = session.as_deref() {
                            merge_deferred_diagnostics(
                                &mut snapshot.diagnostics,
                                session,
                                deferred_diags,
                            );
                        }
                        snapshot.script_impact = impact;
                    });
                    if let Some(check) = lock_unpoisoned(&self.checks.project_check).as_mut() {
                        Arc::make_mut(check).set_diagnostics(&updated.diagnostics);
                    }
                }
            }
        }
        if changed {
            crate::memory::reclaim_allocator_memory();
        }
    }

    pub(super) fn deferred_usage_partial_errors(&self) -> Vec<PartialObjectError> {
        lock_unpoisoned(&self.checks.deferred_usage)
            .issues
            .iter()
            .map(|issue| PartialObjectError {
                path: issue.path.to_string(),
                object_key: issue.object_key.clone(),
                kind: ObjectKind::Sequence,
                message: issue.first_message.clone(),
                error_count: issue.error_count,
            })
            .collect()
    }

    pub(super) fn compute_script_impact(
        &self,
        session: Option<&ProjectSession>,
        active_file: Option<&str>,
    ) -> Option<ScriptImpactNotice> {
        let session = session?;
        let active = active_file?;
        let path = Utf8Path::new(active);
        if donder_project_io::source_document_format(path) != SourceDocumentFormat::Script {
            return None;
        }
        let mut affected: BTreeSet<Utf8PathBuf> =
            donder_project_io::loaded_shows_affected_by_script(session, path)
                .into_iter()
                .collect();
        {
            let deferred = lock_unpoisoned(&self.checks.deferred_usage);
            for issue in deferred.shows_affected_by_script(path) {
                affected.insert(issue.path.clone());
            }
        }
        if affected.is_empty() {
            return None;
        }
        Some(ScriptImpactNotice {
            path: active.to_string(),
            affected_count: affected.len() as u32,
        })
    }

    fn repair_sources(&self) -> SharedSources {
        let workspace = lock_unpoisoned(&self.workspace);
        workspace
            .documents
            .iter()
            .map(|(path, document)| (path.clone(), Arc::clone(&document.buffer.text)))
            .collect()
    }

    pub(crate) fn analyze_project_repairs(
        &self,
        extra_script_paths: Vec<String>,
    ) -> Result<ProjectRepairPlan, String> {
        let _authoring = self.settled_authoring();
        drop(_authoring);
        self.checks.usage_scan.finish_pending();
        let _authoring = self.settled_authoring();
        let Some(root) = self.project_root_path() else {
            return Err("No project is loaded.".into());
        };
        let snapshot = self.snapshot();
        let session = self.project_session();
        let extra_scripts: Vec<Utf8PathBuf> = extra_script_paths
            .into_iter()
            .map(Utf8PathBuf::from)
            .collect();
        if !extra_scripts.is_empty() && session.is_none() {
            return Err(
                "Wait for the project check to finish before checking affected shows.".into(),
            );
        }
        let extra_data = lock_unpoisoned(&self.checks.deferred_usage).affected_paths();
        let sources = self.repair_sources();
        let usage_cache = lock_unpoisoned(&self.checks.usage_cache).clone();
        let plan = donder_project_io::analyze_repairs(
            Some(root.as_path()),
            session.as_deref(),
            Some(&usage_cache),
            &sources,
            &snapshot.diagnostics,
            &extra_scripts,
            &extra_data,
        );
        Ok(plan)
    }

    pub(crate) fn apply_project_repairs(
        &self,
        project_epoch: u32,
        extra_script_paths: Vec<String>,
        choices: Vec<RepairChoice>,
    ) -> Result<AppSnapshot, String> {
        let _authoring = self.settled_authoring();
        let Some(root) = self.project_root_path() else {
            return Err("No project is loaded.".into());
        };
        let snapshot = self.snapshot();
        if snapshot.project_epoch != project_epoch {
            return Err("The project changed before the repairs were applied.".into());
        }
        let session = self.project_session();
        let extra_scripts: Vec<Utf8PathBuf> = extra_script_paths
            .into_iter()
            .map(Utf8PathBuf::from)
            .collect();
        let extra_data = lock_unpoisoned(&self.checks.deferred_usage).affected_paths();
        let sources = self.repair_sources();
        let usage_cache = lock_unpoisoned(&self.checks.usage_cache).clone();
        let result = donder_project_io::apply_repairs(
            Some(root.as_path()),
            session.as_deref(),
            Some(&usage_cache),
            &sources,
            &snapshot.diagnostics,
            &extra_scripts,
            &extra_data,
            &choices,
        )?;
        if result.updated_texts.is_empty() {
            let impact =
                self.compute_script_impact(session.as_deref(), snapshot.active_file.as_deref());
            return Ok(self.update_snapshot(|s| {
                s.script_impact = impact;
                s.status = result.summary;
            }));
        }
        // Update usage cache entries for any repaired deferred files immediately.
        {
            let mut cache = lock_unpoisoned(&self.checks.usage_cache);
            let mut updated_cache = false;
            for (path, text) in &result.updated_texts {
                updated_cache |= cache.update_one(path, text);
            }
            if updated_cache && let Some(root) = self.project_root_path() {
                self.persistence.save_usage_cache(root.as_str(), &cache);
            }
        }
        let changes: Vec<(Utf8PathBuf, DocumentChange)> = result
            .updated_texts
            .into_iter()
            .map(|(path, text)| {
                let change: DocumentChange = Box::new(move |_| Ok(text));
                (path, change)
            })
            .collect();
        self.change_documents_locked(project_epoch, changes, &result.summary)
    }
}

/// Replace any previously synthesized deferred-sequence diagnostics with
/// `deferred_diags`, leaving loaded/quarantined diagnostics untouched.
pub(super) fn merge_deferred_diagnostics(
    diagnostics: &mut Vec<IoDiagnostic>,
    session: &ProjectSession,
    deferred_diags: Vec<IoDiagnostic>,
) {
    diagnostics.retain(|diag| !(session.is_deferred(&diag.path) && diag.range.is_none()));
    for diag in deferred_diags {
        if !diagnostics.contains(&diag) {
            diagnostics.push(diag);
        }
    }
}
