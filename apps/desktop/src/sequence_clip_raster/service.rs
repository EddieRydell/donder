use super::worker::RasterWorker;
use donder_editor::dto::{
    ClipRasterSettings, GuiDocumentRequest, SequenceClipRaster, SequenceClipRasterRequest,
    SequenceClipRasterResponse, SequenceClipRasterResultBatch,
};
use donder_model::{AutomationTarget, Clip, Sequence, SequenceId};
use donder_project_io::ProjectSession;
use donder_runtime::PreparedShow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Past this many bytes of rasters, the ones off screen longest are dropped
/// and render again when they come back into view.
const RASTER_BYTE_BUDGET: usize = 48 * 1024 * 1024;
/// Nearby off-screen clips pre-rendered around the viewport so short scrolls
/// show thumbnails immediately without burning CPU across the entire sequence.
const RASTER_LOOKAHEAD_CLIPS: usize = 24;

pub(crate) struct SequenceClipRasterService {
    worker: RasterWorker,
    open: Option<OpenSequence>,
    /// Latest CPU-VM `PreparedShow` delivered by `render_refresh`, retained even
    /// if it arrives before the frontend's first `request` for that sequence.
    latest_prepared: Option<(Arc<ProjectSession>, SequenceId, PreparedShow)>,
    /// Raster revisions only grow, across sequences too, so a client never
    /// mistakes a new raster for one it already has.
    revision: u32,
}

/// The rasters of the sequence the editor shows.
struct OpenSequence {
    path: String,
    object_key: String,
    sequence_id: SequenceId,
    project: Arc<ProjectSession>,
    prepared: Option<PreparedShow>,
    prepare_failed: bool,
    settings: ClipRasterSettings,
    clips: HashMap<u32, CachedRaster>,
    /// Effect clips sorted by start time (nanoseconds), for bounded lookahead around visible clips.
    time_order: Vec<(u128, u32)>,
    visible: Vec<u32>,
    /// Clip ids last submitted to the worker, to avoid aborting identical work.
    submitted_work: Vec<u32>,
    bytes: usize,
    /// Increases with each request, to find the clips off screen longest.
    tick: u64,
}

struct CachedRaster {
    clip: Arc<Clip>,
    state: RasterState,
    revision: u32,
    seen: u64,
}

enum RasterState {
    Pending,
    /// Dropped for the byte budget; renders again once visible.
    Evicted,
    Ready {
        columns: u32,
        rows: u32,
        pixels_rgba: Arc<[u8]>,
    },
}

impl SequenceClipRasterService {
    pub(crate) fn new() -> Self {
        Self {
            worker: RasterWorker::new(),
            open: None,
            latest_prepared: None,
            revision: 0,
        }
    }

    /// Show `request`'s sequence from `project`: clips the snapshot changed
    /// render again, visible clips first plus a small lookahead window.
    pub(crate) fn request(
        &mut self,
        settings: ClipRasterSettings,
        project: Option<Arc<ProjectSession>>,
        sequence_id: Option<SequenceId>,
        prepared: Option<PreparedShow>,
        request: SequenceClipRasterRequest,
    ) -> SequenceClipRasterResponse {
        let (Some(project), Some(sequence_id)) = (project, sequence_id) else {
            self.close();
            return SequenceClipRasterResponse { pending: 0 };
        };
        let Some(sequence) = project.project().get::<donder_model::Sequence>(sequence_id) else {
            self.close();
            return SequenceClipRasterResponse { pending: 0 };
        };
        let reopen = !self.open.as_ref().is_some_and(|open| {
            open.path == request.document.path
                && open.object_key == request.document.object_key
                && open.sequence_id == sequence_id
                && open.settings == settings
        });
        if reopen {
            self.open = None;
        }
        let open = self.open.get_or_insert_with(|| OpenSequence {
            path: request.document.path.clone(),
            object_key: request.document.object_key.clone(),
            sequence_id,
            project: Arc::clone(&project),
            prepared: None,
            prepare_failed: false,
            settings: settings.clone(),
            clips: HashMap::new(),
            time_order: Vec::new(),
            visible: Vec::new(),
            submitted_work: Vec::new(),
            bytes: 0,
            tick: 0,
        });
        let snapshot_changed = !Arc::ptr_eq(&open.project, &project);
        let previous = std::mem::replace(&mut open.project, Arc::clone(&project));
        if snapshot_changed || reopen {
            open.prepared = None;
            open.prepare_failed = false;
            open.submitted_work.clear();
        }
        if let Some(prepared) = prepared {
            self.latest_prepared = Some((Arc::clone(&project), sequence_id, prepared.clone()));
            open.prepared = Some(prepared);
            open.prepare_failed = false;
        } else if open.prepared.is_none()
            && let Some((_, _, cached)) = self
                .latest_prepared
                .as_ref()
                .filter(|(p, id, _)| Arc::ptr_eq(p, &project) && *id == sequence_id)
        {
            open.prepared = Some(cached.clone());
            open.prepare_failed = false;
        }
        let previous_sequence = previous
            .project()
            .get::<donder_model::Sequence>(sequence_id);
        open.sync(
            &project,
            sequence,
            previous_sequence.filter(|_| !reopen),
            &previous,
        );
        open.tick += 1;
        open.visible = request.visible_clip_ids;
        for id in &open.visible {
            if let Some(clip) = open.clips.get_mut(id) {
                clip.seen = open.tick;
            }
        }
        self.dispatch_work()
    }

    /// Supply the compiled CPU-VM `PreparedShow` from `render_refresh` so the
    /// raster worker starts immediately without a second compiler instance.
    pub(crate) fn set_prepared(
        &mut self,
        project: &Arc<ProjectSession>,
        sequence_id: SequenceId,
        prepared: PreparedShow,
    ) {
        self.latest_prepared = Some((Arc::clone(project), sequence_id, prepared.clone()));
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !Arc::ptr_eq(&open.project, project) || open.sequence_id != sequence_id {
            return;
        }
        open.prepared = Some(prepared);
        open.prepare_failed = false;
        open.submitted_work.clear();
        let _ = self.dispatch_work();
    }

    /// Record that compiling the open sequence failed so clients stop polling.
    pub(crate) fn set_prepare_failed(
        &mut self,
        project: &Arc<ProjectSession>,
        sequence_id: SequenceId,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !Arc::ptr_eq(&open.project, project) || open.sequence_id != sequence_id {
            return;
        }
        open.prepared = None;
        open.prepare_failed = true;
        open.submitted_work.clear();
        self.worker.cancel();
    }

    fn dispatch_work(&mut self) -> SequenceClipRasterResponse {
        let Some(open) = self.open.as_mut() else {
            self.worker.cancel();
            return SequenceClipRasterResponse { pending: 0 };
        };
        if open.prepare_failed {
            self.worker.cancel();
            return SequenceClipRasterResponse { pending: 0 };
        }
        let work = open.work();
        let pending = work.len() as u32;
        if work.is_empty() {
            open.submitted_work.clear();
            self.worker.cancel();
            return SequenceClipRasterResponse { pending: 0 };
        }
        let Some(prepared) = open.prepared.clone() else {
            // Wait for `render_refresh` to supply the compiled show.
            self.worker.cancel();
            return SequenceClipRasterResponse { pending };
        };
        let work_ids: Vec<u32> = work.iter().map(|(id, _)| *id).collect();
        if open.submitted_work != work_ids {
            open.submitted_work = work_ids;
            self.worker.submit(prepared, open.settings.clone(), work);
        }
        SequenceClipRasterResponse { pending }
    }

    /// The rasters rendered after revision `since`.
    pub(crate) fn take_results(
        &mut self,
        request: GuiDocumentRequest,
        since: u32,
    ) -> SequenceClipRasterResultBatch {
        for outcome in self.worker.drain() {
            let Some(open) = self.open.as_mut() else {
                continue;
            };
            let Some(entry) = open.clips.get_mut(&outcome.clip_id) else {
                continue;
            };
            if !Arc::ptr_eq(&entry.clip, &outcome.clip)
                || !matches!(entry.state, RasterState::Pending | RasterState::Evicted)
            {
                continue;
            }
            self.revision = self.revision.wrapping_add(1);
            entry.revision = self.revision;
            let raster = outcome.raster;
            open.bytes += raster.pixels_rgba.len();
            entry.state = RasterState::Ready {
                columns: raster.columns,
                rows: raster.rows,
                pixels_rgba: raster.pixels_rgba,
            };
        }
        let mut batch = SequenceClipRasterResultBatch {
            revision: self.revision,
            rasters: Vec::new(),
            pending: 0,
        };
        let Some(open) = self
            .open
            .as_mut()
            .filter(|open| open.path == request.path && open.object_key == request.object_key)
        else {
            return batch;
        };
        open.enforce_budget();
        batch.pending = if open.prepare_failed {
            0
        } else {
            open.work().len() as u32
        };
        if batch.pending == 0 {
            open.submitted_work.clear();
        }
        for (&clip_id, entry) in &open.clips {
            if let RasterState::Ready { columns, rows, .. } = &entry.state
                && entry.revision > since
            {
                batch.rasters.push(SequenceClipRaster {
                    clip_id,
                    revision: entry.revision,
                    columns: *columns,
                    rows: *rows,
                    pixels_rgba_token: format!("{clip_id}-{}", entry.revision),
                });
            }
        }
        batch
    }

    /// The pixels named by a token of [`Self::take_results`].
    pub(crate) fn pixels_rgba_for_token(&self, token: &str) -> Option<Vec<u8>> {
        let (clip_id, revision) = token.split_once('-')?;
        let (clip_id, revision) = (clip_id.parse::<u32>().ok()?, revision.parse::<u32>().ok()?);
        let entry = self.open.as_ref()?.clips.get(&clip_id)?;
        match &entry.state {
            RasterState::Ready { pixels_rgba, .. } if entry.revision == revision => {
                Some(pixels_rgba.to_vec())
            }
            _ => None,
        }
    }

    fn close(&mut self) {
        self.open = None;
        self.worker.cancel();
    }
}

impl OpenSequence {
    /// Keep the rasters of clips `previous` shared with `sequence` in an
    /// unchanged context; every other clip renders again.
    fn sync(
        &mut self,
        project: &ProjectSession,
        sequence: &Sequence,
        previous: Option<&Sequence>,
        previous_project: &ProjectSession,
    ) {
        let context = previous.filter(|previous| {
            project
                .project()
                .only_sequences_differ_from(previous_project.project())
                && previous.frame_rate == sequence.frame_rate
                && previous.composition.marks == sequence.composition.marks
        });
        // Automations drive the parameters of the clips they bind.
        let automated: HashSet<_> = context
            .filter(|previous| !automations(previous).eq(automations(sequence)))
            .map(|previous| {
                automated_clips(previous)
                    .chain(automated_clips(sequence))
                    .collect()
            })
            .unwrap_or_default();
        if context.is_none() {
            self.clips.clear();
            self.bytes = 0;
        }
        let mut clips = HashMap::with_capacity(sequence.composition.clips.len());
        // Automations and clips with broken scripts draw no raster.
        let scripts = project
            .project()
            .reusable::<donder_model::ScriptDefinition>();
        for clip in effect_clips(sequence) {
            if clip
                .effect()
                .and_then(|effect| scripts.get(&effect.definition))
                .is_some_and(donder_model::ScriptDefinition::is_broken)
            {
                continue;
            }
            let id = clip.id.0;
            let entry = match self.clips.remove(&id) {
                Some(entry) if Arc::ptr_eq(&entry.clip, clip) && !automated.contains(&id) => entry,
                stale => {
                    if let Some(RasterState::Ready { pixels_rgba, .. }) =
                        stale.map(|entry| entry.state)
                    {
                        self.bytes -= pixels_rgba.len();
                    }
                    CachedRaster {
                        clip: Arc::clone(clip),
                        state: RasterState::Pending,
                        revision: 0,
                        seen: 0,
                    }
                }
            };
            clips.insert(id, entry);
        }
        for removed in self.clips.drain() {
            if let (
                _,
                CachedRaster {
                    state: RasterState::Ready { pixels_rgba, .. },
                    ..
                },
            ) = removed
            {
                self.bytes -= pixels_rgba.len();
            }
        }
        self.clips = clips;
        self.time_order = effect_clips(sequence)
            .map(|clip| {
                let start_nanos = clip.timing().map_or(0, |(start, _)| start.as_nanos());
                (start_nanos, clip.id.0)
            })
            .collect();
        self.time_order.sort_unstable();
    }

    /// Clips still to render: visible ones in the editor's order, plus a small
    /// nearby lookahead window around the viewport in time order. Evicted clips
    /// render again only when visible.
    fn work(&self) -> Vec<(u32, Arc<Clip>)> {
        let visible = self.visible.iter().copied().collect::<HashSet<_>>();
        let wanted = |id: &u32, include_evicted: bool| {
            self.clips.get(id).filter(|entry| match entry.state {
                RasterState::Pending => true,
                RasterState::Evicted => include_evicted,
                RasterState::Ready { .. } => false,
            })
        };
        let mut work: Vec<(u32, Arc<Clip>)> = self
            .visible
            .iter()
            .filter_map(|id| wanted(id, true).map(|entry| (*id, Arc::clone(&entry.clip))))
            .collect();
        if self.bytes >= RASTER_BYTE_BUDGET || self.time_order.is_empty() {
            return work;
        }
        // Center the bounded lookahead around the earliest visible clip in time.
        let anchor_nanos = self
            .visible
            .iter()
            .filter_map(|id| self.clips.get(id)?.clip.timing())
            .map(|(start, _)| start.as_nanos())
            .min()
            .unwrap_or(0);
        let center = self
            .time_order
            .partition_point(|&(start, _)| start < anchor_nanos);
        let mut added = 0usize;
        let max_offset = self.time_order.len();
        for offset in 0..max_offset {
            if added >= RASTER_LOOKAHEAD_CLIPS {
                break;
            }
            for index in [
                center.checked_add(offset),
                offset
                    .checked_sub(1)
                    .and_then(|o| center.checked_sub(o + 1)),
            ]
            .into_iter()
            .flatten()
            {
                if added >= RASTER_LOOKAHEAD_CLIPS {
                    break;
                }
                if let Some(&(_, id)) = self.time_order.get(index)
                    && !visible.contains(&id)
                    && let Some(entry) = wanted(&id, false)
                {
                    work.push((id, Arc::clone(&entry.clip)));
                    added += 1;
                }
            }
        }
        work
    }

    /// Drop the rasters off screen longest until the rest fit the budget.
    fn enforce_budget(&mut self) {
        if self.bytes <= RASTER_BYTE_BUDGET {
            return;
        }
        let visible = self.visible.iter().copied().collect::<HashSet<_>>();
        let mut candidates = self
            .clips
            .iter()
            .filter(|(id, entry)| {
                !visible.contains(id) && matches!(entry.state, RasterState::Ready { .. })
            })
            .map(|(id, entry)| (entry.seen, *id))
            .collect::<Vec<_>>();
        candidates.sort_unstable();
        for (_, id) in candidates {
            if self.bytes <= RASTER_BYTE_BUDGET {
                break;
            }
            if let Some(entry) = self.clips.get_mut(&id)
                && let RasterState::Ready { pixels_rgba, .. } =
                    std::mem::replace(&mut entry.state, RasterState::Evicted)
            {
                self.bytes -= pixels_rgba.len();
            }
        }
    }
}

fn effect_clips(sequence: &Sequence) -> impl Iterator<Item = &Arc<Clip>> {
    sequence
        .composition
        .clips
        .iter()
        .filter(|clip| clip.effect().is_some())
}

/// The automation clips, whose timing and curves drive the clips they bind.
fn automations(sequence: &Sequence) -> impl Iterator<Item = &Arc<Clip>> {
    sequence
        .composition
        .clips
        .iter()
        .filter(|clip| clip.automation().is_some())
}

fn automated_clips(sequence: &Sequence) -> impl Iterator<Item = u32> + '_ {
    automations(sequence)
        .filter_map(|clip| clip.automation())
        .flat_map(|automation| automation.bindings.iter())
        .filter_map(|binding| match &binding.target {
            AutomationTarget::ClipParam { clip_id, .. } => Some(clip_id.0),
            AutomationTarget::CompositionNodeParam { .. } => None,
        })
}
