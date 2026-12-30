use crate::state_tasks::LatestScheduler;
use donder_editor::dto::ClipRasterSettings;
use donder_model::Clip;
use donder_runtime::PreparedShow;
use donder_runtime::{RenderedRaster, render_clip_raster};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

/// Clips to render, in order, from the already-compiled sequence show. A newer
/// job replaces it at the next clip boundary.
pub(super) struct RasterJob {
    generation: u64,
    prepared: PreparedShow,
    settings: ClipRasterSettings,
    clips: Vec<(u32, Arc<Clip>)>,
}

/// A finished clip. `clip` is the allocation it was rendered from, so the
/// service can tell whether the clip changed while it rendered.
pub(super) struct RasterOutcome {
    pub(super) clip_id: u32,
    pub(super) clip: Arc<Clip>,
    pub(super) raster: RenderedRaster,
}

/// Renders on the desktop's latest-request scheduler using the shared
/// `PreparedShow` produced by `render_refresh` (no second compiler instance).
pub(super) struct RasterWorker {
    scheduler: LatestScheduler<RasterJob>,
    results: mpsc::Receiver<RasterOutcome>,
    latest: Arc<AtomicU64>,
}

impl RasterWorker {
    pub(super) fn new() -> Self {
        let (result_sender, results) = mpsc::channel();
        let latest = Arc::new(AtomicU64::new(0));
        let scheduler = LatestScheduler::new({
            let latest = Arc::clone(&latest);
            move |job| render(job, &result_sender, &latest)
        });
        Self {
            scheduler,
            results,
            latest,
        }
    }

    /// Render `clips` in order from `prepared`, replacing any earlier job.
    pub(super) fn submit(
        &self,
        prepared: PreparedShow,
        settings: ClipRasterSettings,
        clips: Vec<(u32, Arc<Clip>)>,
    ) {
        let generation = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        self.scheduler.schedule(RasterJob {
            generation,
            prepared,
            settings,
            clips,
        });
    }

    pub(super) fn cancel(&self) {
        self.latest.fetch_add(1, Ordering::Relaxed);
        self.scheduler.invalidate_pending();
    }

    pub(super) fn drain(&self) -> impl Iterator<Item = RasterOutcome> + '_ {
        self.results.try_iter()
    }
}

fn render(mut job: RasterJob, results: &mpsc::Sender<RasterOutcome>, latest: &AtomicU64) {
    let current = || latest.load(Ordering::Relaxed) == job.generation;
    for (clip_id, clip) in job.clips.drain(..) {
        if !current() {
            break;
        }
        let Some(raster) =
            render_clip_raster(&job.prepared, clip_id, job.settings.max_rows, &current)
        else {
            break;
        };
        // A closed receiver means the service is gone; nothing reads results.
        if results
            .send(RasterOutcome {
                clip_id,
                clip,
                raster,
            })
            .is_err()
        {
            return;
        }
    }
}
