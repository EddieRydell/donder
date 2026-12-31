use super::{DesktopState, lock_unpoisoned};
use donder_editor::dto::{
    ComputeBackend, ExportProgress, GuiDocumentRequest, PreviewAppearance, SequenceExportOptions,
};
use donder_model::SequenceId;
use donder_project_io::ProjectSession;
use donder_runtime::PreparedShow;

use std::sync::Arc;

impl DesktopState {
    fn sequence_export_session(
        &self,
        request: &GuiDocumentRequest,
    ) -> Result<(Arc<ProjectSession>, SequenceId), String> {
        let _authoring = lock_unpoisoned(&self.authoring);
        self.export_session_locked(request)
    }

    fn export_session_locked(
        &self,
        request: &GuiDocumentRequest,
    ) -> Result<(Arc<ProjectSession>, SequenceId), String> {
        if request.project_revision != self.snapshot().project_revision {
            return Err(
                "The project changed. Reopen sequence export to use the current outputs.".into(),
            );
        }
        self.load_for_path(camino::Utf8Path::new(&request.path))?;
        let session = self
            .project_session()
            .ok_or("Open a valid project to export.")?;
        let resolved = donder_editor::resolve_request(&session, request)?;
        let id = SequenceId::try_from(resolved.object).map_err(|_| "Open a sequence to export.")?;
        if session
            .project()
            .show_has_broken_scripts(donder_model::ShowId::Sequence(id))
        {
            return Err("Repair the broken scripts in this sequence before exporting.".into());
        }
        Ok((session, id))
    }

    /// The sequence's declared name, which export files are named after.
    pub(crate) fn sequence_export_name(
        &self,
        request: &GuiDocumentRequest,
    ) -> Result<String, String> {
        let (session, id) = self.sequence_export_session(request)?;
        Ok(session.address_of(id).object().to_string())
    }

    pub(crate) fn sequence_export_options(
        &self,
        request: &GuiDocumentRequest,
    ) -> Result<SequenceExportOptions, String> {
        let (session, id) = self.sequence_export_session(request)?;
        let Some(sequence) = session.project().get::<donder_model::Sequence>(id) else {
            unreachable!("the export request resolved to this sequence");
        };
        let frame_rate = sequence.frame_rate;
        let ports = donder_editor::exports::ports(&session)?;
        Ok(SequenceExportOptions {
            ports,
            fseq_step_millis: donder_output::FseqStep::nearest(frame_rate).millis(),
            fseq_smooth_step_millis: donder_output::FseqStep::SMOOTH_MILLIS,
        })
    }

    /// Prepare the sequence for the selected outputs, in selection order.
    fn prepare_selected_outputs(
        &self,
        request: &GuiDocumentRequest,
        selected: &[u32],
    ) -> Result<(Arc<ProjectSession>, SequenceId, PreparedShow, Vec<String>), String> {
        let (session, id) = self.sequence_export_session(request)?;
        let donder_editor::exports::OutputSelection { ports, labels } =
            donder_editor::exports::select_outputs(&session, selected)?;
        let prepared = donder_compiler::Compiler::default()
            .compile(
                session
                    .project()
                    .show(
                        donder_model::ShowId::Sequence(id),
                        donder_model::Retain::Outputs(&ports),
                    )
                    .map_err(|e| e.to_string())?
                    .program(),
            )
            .map_err(|e| e.to_string())?;
        Ok((session, id, prepared, labels))
    }

    pub(crate) fn prepare_show_export(
        &self,
        request: &GuiDocumentRequest,
        selected: &[u32],
    ) -> Result<Vec<u8>, String> {
        let (_, _, prepared, _) = self.prepare_selected_outputs(request, selected)?;
        Ok(prepared.encode())
    }

    pub(crate) fn prepare_fseq_export(
        &self,
        request: &GuiDocumentRequest,
        selected: &[u32],
        step_millis: u8,
        mut progress: impl FnMut(ExportProgress),
    ) -> Result<Vec<u8>, String> {
        let step = donder_output::FseqStep::from_millis(step_millis)
            .ok_or("The FSEQ frame step must be at least 1 ms.")?;
        progress(ExportProgress::Preparing);
        let compute = self.persistence.settings().compute_backend;
        match compute {
            ComputeBackend::Cpu => {
                let (session, id, prepared, labels) =
                    self.prepare_selected_outputs(request, selected)?;
                let Some(sequence) = session.project().get::<donder_model::Sequence>(id) else {
                    unreachable!("the export request resolved to this sequence");
                };
                let media = session
                    .audio_asset(&sequence.audio)
                    .filter(|asset| asset.is_available())
                    .and_then(|asset| asset.relative_path.file_name());
                donder_output::encode_fseq(
                    prepared,
                    donder_output::setup_fseq_channel(session.project()),
                    step,
                    media,
                    |completed, total| progress(ExportProgress::Rendering { completed, total }),
                )
                .map_err(|error| error.describe(|index| &labels[index]).to_string())
            }
            ComputeBackend::Gpu => {
                let (session, id) = self.sequence_export_session(request)?;
                let donder_editor::exports::OutputSelection { ports, labels } =
                    donder_editor::exports::select_outputs(&session, selected)?;
                let selected_show = session
                    .project()
                    .show(
                        donder_model::ShowId::Sequence(id),
                        donder_model::Retain::Outputs(&ports),
                    )
                    .map_err(|e| e.to_string())?;
                let Some(sequence) = session.project().get::<donder_model::Sequence>(id) else {
                    unreachable!("the export request resolved to this sequence");
                };
                let media = session
                    .audio_asset(&sequence.audio)
                    .filter(|asset| asset.is_available())
                    .and_then(|asset| asset.relative_path.file_name());
                let mut exporter_slot = lock_unpoisoned(&self.playback.gpu_fseq_exporter);
                let exporter = exporter_slot.get_or_insert_with(Box::default);
                let gpu_show = exporter
                    .compiler
                    .compile_gpu(selected_show.program())
                    .map_err(|e| e.to_string())?;
                let batch_frames = donder_gpu::recommended_batch_frames(&gpu_show.data);
                let ctx = match &mut exporter.gpu {
                    Some(ctx) => ctx,
                    slot @ None => {
                        slot.insert(donder_gpu::GpuContext::new().map_err(|e| e.to_string())?)
                    }
                };
                let playback = donder_gpu::GpuPlayback::new(ctx, &gpu_show, batch_frames)
                    .map_err(|e| e.to_string())?;
                let ctx_ref: &donder_gpu::GpuContext = ctx;
                donder_output::encode_fseq_packed(
                    gpu_show.data,
                    donder_output::setup_fseq_channel(session.project()),
                    step,
                    media,
                    batch_frames,
                    |offsets, channels| {
                        let plan = playback.data().gpu_output_plan(offsets, channels);
                        let packer = playback.create_output_packer(ctx_ref, &plan);
                        Ok((playback, packer))
                    },
                    |(playback, packer), slot, times| {
                        playback
                            .submit_batch_packed(ctx_ref, packer, slot, times)
                            .map_err(|e| e.to_string())
                    },
                    |(playback, packer), pending, out| {
                        playback
                            .collect_batch_packed(ctx_ref, packer, pending, out)
                            .map_err(|e| e.to_string())
                    },
                    |completed, total| progress(ExportProgress::Rendering { completed, total }),
                )
                .map_err(|error| error.describe(|index| &labels[index]).to_string())
            }
        }
    }

    pub(crate) fn prepare_attached_preview(
        &self,
        epoch: u32,
        request: &GuiDocumentRequest,
        appearance: PreviewAppearance,
        export: donder_editor::dto::PreviewExport,
        file: &mut std::fs::File,
    ) -> Result<(), String> {
        let (session, id) = {
            let _authoring = lock_unpoisoned(&self.authoring);
            let snapshot = self.snapshot();
            if snapshot.project_epoch != epoch
                || snapshot.active_file.as_deref() != Some(&request.path)
                || snapshot.project_health != donder_editor::dto::ProjectHealth::Ready
            {
                return Err("The open sequence changed. Refresh context.".into());
            }
            self.export_session_locked(request)?
        };
        let compute = self.persistence.settings().compute_backend;
        lock_unpoisoned(&self.playback.preview_exporter)
            .get_or_insert_with(Box::default)
            .export(
                &session,
                id,
                (appearance, self.preview_view()),
                export,
                compute,
                file,
                |_| {},
            )
    }

    pub(crate) fn prepare_preview_export(
        &self,
        request: &GuiDocumentRequest,
        appearance: PreviewAppearance,
        export: donder_editor::dto::PreviewExport,
        output: &mut (impl std::io::Write + std::io::Seek),
        progress: impl FnMut(ExportProgress),
    ) -> Result<(), String> {
        let (session, id) = self.sequence_export_session(request)?;
        let compute = self.persistence.settings().compute_backend;
        lock_unpoisoned(&self.playback.preview_exporter)
            .get_or_insert_with(Box::default)
            .export(
                &session,
                id,
                (appearance, self.preview_view()),
                export,
                compute,
                output,
                progress,
            )
    }

    /// Exports look at the layout as the Preview window does: flat, or in 3D
    /// from the usual angle.
    fn preview_view(&self) -> donder_preview::PreviewView {
        if self.persistence.settings().preview_three_d {
            donder_preview::PreviewView::Orbit(donder_preview::PreviewOrbit::ANGLED)
        } else {
            donder_preview::PreviewView::Flat
        }
    }
}
