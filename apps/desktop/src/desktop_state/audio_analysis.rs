//! Deriving the data effects read from asset files, audio analyses and font
//! rasters, in the background. Results are derived data: they replace the
//! current snapshot under a new revision, so renders, devices and the GUI
//! follow, but add no history and dirty no document.
use super::{DesktopState, lock_unpoisoned};
use camino::Utf8PathBuf;
use donder_model::{AssetId, Derivation, Derived};
use donder_project_io::ProjectSession;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The derivations a project has no result for, by asset file.
pub(crate) struct DerivationPayload {
    project_epoch: u32,
    files: Vec<(Utf8PathBuf, Vec<Derivation>)>,
    /// Results known without reading a file. They are not cached: a watcher
    /// reload may make a previously missing asset available.
    immediate: Vec<(Derivation, Derived)>,
}

/// Results the worker keeps by file and settings, so an undo, redo or reload
/// that brings back a derivation takes its result at once.
#[derive(Default)]
pub(crate) struct DerivedResults(
    HashMap<(Utf8PathBuf, Derivation), Derived>,
    HashMap<Utf8PathBuf, Option<std::time::SystemTime>>,
);

impl DerivedResults {
    /// The result of each payload derivation, deriving the ones not kept.
    pub(crate) fn derive(
        &mut self,
        payload: DerivationPayload,
    ) -> (u32, Vec<(Derivation, Derived)>) {
        let mut results = payload.immediate;
        for (path, derivations) in payload.files {
            let modified = fs_err::metadata(&path).and_then(|m| m.modified()).ok();
            if self.1.insert(path.clone(), modified) != Some(modified) {
                self.0.retain(|(file, _), _| file != &path);
            }
            // Asset ids differ between loads; the file and settings do not.
            let key = |derivation: &Derivation| (path.clone(), derivation.with_asset(AssetId(0)));
            let missing: Vec<Derivation> = derivations
                .iter()
                .filter(|derivation| !self.0.contains_key(&key(derivation)))
                .cloned()
                .collect();
            if !missing.is_empty() {
                let derived = donder_project_io::assets::derive(path.as_std_path(), &missing);
                for (derivation, derived) in missing.iter().zip(derived) {
                    self.0.insert(key(derivation), derived);
                }
            }
            for derivation in derivations {
                let derived = self.0[&key(&derivation)].clone();
                results.push((derivation, derived));
            }
        }
        (payload.project_epoch, results)
    }
}

impl DesktopState {
    /// Derive the data `session`'s effects read that it has no result for.
    pub(super) fn schedule_derivations(&self, session: &ProjectSession) {
        let mut files: Vec<(Utf8PathBuf, Vec<Derivation>)> = Vec::new();
        let mut immediate = Vec::new();
        for derivation in session.project().pending_derivations() {
            let Some(asset) = session.asset(derivation.asset()) else {
                continue;
            };
            let Some(path) = asset.available_path() else {
                immediate.push((
                    derivation,
                    Derived::Failed(
                        asset
                            .unavailable_reason()
                            .unwrap_or_else(|| unreachable!("the asset has no available path"))
                            .into(),
                    ),
                ));
                continue;
            };
            match files.iter_mut().find(|(existing, _)| existing == path) {
                Some((_, derivations)) => derivations.push(derivation),
                None => files.push((path.to_path_buf(), vec![derivation])),
            }
        }
        if files.is_empty() && immediate.is_empty() {
            return;
        }
        self.derivations.schedule(DerivationPayload {
            project_epoch: self.snapshot().project_epoch,
            files,
            immediate,
        });
    }

    /// Give the current project the derived data it still lacks.
    pub(crate) fn complete_derivations(
        &self,
        project_epoch: u32,
        results: Vec<(Derivation, Derived)>,
    ) {
        let _authoring = lock_unpoisoned(&self.authoring);
        if self.snapshot().project_epoch != project_epoch {
            return;
        }
        let Some(session) = self.project_session() else {
            return;
        };
        let pending = session.project().pending_derivations();
        let results = results
            .into_iter()
            .filter(|(derivation, _)| pending.contains(derivation))
            .collect::<Vec<_>>();
        if results.is_empty() {
            return;
        }
        let mut candidate = (*session).clone();
        if let Err(error) = candidate.with_derived(results) {
            self.snapshot_with_error(&error.to_string());
            return;
        }
        if let Err(error) = self.accept_gui_sources(
            Arc::new(candidate),
            BTreeMap::new(),
            "Read the effects' assets",
            None,
        ) {
            self.snapshot_with_error(&error);
        }
    }
}

impl DesktopState {
    /// A draft reads the same band cache as admission, without publishing a snapshot.
    pub(crate) fn preview_audio_curve(
        &self,
        request: &donder_editor::dto::GuiDocumentRequest,
        settings: donder_editor::dto::AudioCurveSettings,
        clip: Option<u32>,
    ) -> Result<Vec<donder_editor::dto::SequenceCurvePoint>, String> {
        let id = self
            .resolve_sequence_id(request)
            .ok_or("The sequence changed.")?;
        let session = self.project_session().ok_or("No open project.")?;
        let project = session.project();
        let sequence = project
            .get::<donder_model::Sequence>(id)
            .ok_or("Sequence missing.")?;
        let (start, duration) = if let Some(id) = clip {
            let (start, duration) = sequence
                .composition
                .clip(donder_model::ClipId(id))
                .and_then(|c| c.timing())
                .ok_or("Clip missing.")?;
            (
                donder_model::sample_time(start),
                donder_model::sample_duration(duration),
            )
        } else {
            (
                donder_language::time::SampleTime::default(),
                donder_model::sample_duration(&sequence.duration),
            )
        };
        let settings = settings.into_curve()?;
        let key = settings
            .derivation(&sequence.audio)
            .ok_or("Choose sequence audio.")?;
        let curve = if let Some(curve) = settings.resolve(project, &sequence.audio, start, duration)
        {
            curve
        } else {
            let path = session
                .asset(key.asset())
                .and_then(|a| a.available_path())
                .ok_or("Audio file missing.")?;
            let (_, values) = lock_unpoisoned(&self.derived_results).derive(DerivationPayload {
                project_epoch: self.snapshot().project_epoch,
                files: vec![(path.to_owned(), vec![key])],
                immediate: vec![],
            });
            match values.first().map(|(_, result)| result) {
                Some(Derived::Band(levels)) => settings.envelope(levels, start, duration),
                Some(Derived::Failed(error)) => return Err(error.clone()),
                _ => return Err("Audio analysis unavailable.".into()),
            }
        };
        Ok(donder_editor::audio_curve_points(&curve))
    }
}
