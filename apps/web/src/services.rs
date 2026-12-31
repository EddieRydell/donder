use super::*;
use donder_editor::{ProjectSearch, exports, resolve_request};
use donder_output::FseqStep;

#[wasm_bindgen]
pub struct FseqExport {
    stream: donder_output::FseqStream,
    header: Vec<u8>,
}

#[wasm_bindgen]
impl FseqExport {
    pub fn header(&self) -> Vec<u8> {
        self.header.clone()
    }
    pub fn frames(&self) -> u32 {
        self.stream.frames()
    }
    pub fn channels(&self) -> u32 {
        self.stream.channels()
    }
    pub fn next_chunk(&mut self) -> Result<Vec<u8>, String> {
        self.stream
            .next_chunk()
            .map_err(|_| "Could not allocate an FSEQ frame.".into())
    }
}

impl Editor {
    fn prepare_outputs(
        &self,
        request: &str,
        selected: &[u32],
    ) -> Result<
        (
            donder_runtime::PreparedShow,
            exports::OutputSelection,
            SequenceId,
        ),
        String,
    > {
        let session = self.session()?;
        let id = self.sequence_id(request)?;
        let selection = exports::select_outputs(session, selected)?;
        let show = session
            .project()
            .show(ShowId::Sequence(id), Retain::Outputs(&selection.ports))
            .map_err(|e| e.to_string())?;
        let prepared = donder_compiler::Compiler::default()
            .compile(show.program())
            .map_err(|e| e.to_string())?;

        Ok((prepared, selection, id))
    }
    fn sequence_id(&self, request: &str) -> Result<SequenceId, String> {
        let request = serde_json::from_str(request).map_err(|e| e.to_string())?;
        SequenceId::try_from(resolve_request(self.session()?, &request)?.object)
            .map_err(|_| "Open a sequence first.".into())
    }
    fn audio(&self, id: SequenceId) -> Result<&donder_project_io::ReferencedAsset, String> {
        let s = self.session()?;
        let sequence = s
            .project()
            .get::<donder_model::Sequence>(id)
            .ok_or("Missing sequence.")?;
        s.audio_asset(&sequence.audio)
            .ok_or_else(|| "Choose sequence audio.".into())
    }
}
#[wasm_bindgen]
impl Editor {
    pub fn search(&self, request: &str, drafts: &str) -> Result<String, String> {
        let mut search =
            ProjectSearch::new(serde_json::from_str(request).map_err(|e| e.to_string())?);
        let drafts: BTreeMap<Utf8PathBuf, String> =
            serde_json::from_str(drafts).map_err(|e| e.to_string())?;
        for path in self.tree()?.paths() {
            search.filename(path.as_str());
            if let Some(text) = self.sources.get(path) {
                search.content(
                    path.as_str(),
                    drafts.get(path).map_or(text.as_str(), String::as_str),
                );
            }
            if search.response.truncated {
                break;
            }
        }
        Ok(json!(search.response).to_string())
    }
    pub fn beats(&self, request: &str) -> Result<String, String> {
        let asset = self.audio(self.sequence_id(request)?)?;
        let path = &asset.relative_path;
        let bytes = self.bytes(self.session()?, path)?;
        let audio = donder_audio_analysis::decode_bytes(path.as_std_path(), bytes)
            .map_err(|e| e.to_string())?;
        let beats = donder_audio_analysis::analyze_beats(&audio).map_err(|e| e.to_string())?;
        Ok(json!(donder_editor::dto::SequenceBeatDetection {
            beats_seconds: beats.beats,
            downbeats_seconds: beats.downbeats
        })
        .to_string())
    }
    pub fn audio_visualization(
        &self,
        request: &str,
        include_spectrogram: bool,
    ) -> Result<Vec<u8>, String> {
        let asset = self.audio(self.sequence_id(request)?)?;
        let path = &asset.relative_path;
        let bytes = self.bytes(self.session()?, path)?;
        let decoded = donder_audio_analysis::decode_bytes(path.as_std_path(), bytes)
            .map_err(|e| e.to_string())?;
        let sample_rate = decoded.sample_rate;
        let mono = decoded.mono_f32();
        let waveform = donder_audio_analysis::build_waveform_pyramid(&mono, sample_rate);
        let spectrogram = if include_spectrogram {
            Some(
                donder_audio_analysis::build_spectrogram_pyramid(&mono, sample_rate)
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        let spc_len = spectrogram.as_ref().map_or(0, |s| s.bytes.len());
        let mut out = Vec::with_capacity(16 + waveform.bytes.len() + spc_len);
        out.extend_from_slice(&waveform.duration_seconds.to_le_bytes());
        out.extend_from_slice(&(waveform.bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(spc_len as u32).to_le_bytes());
        out.extend_from_slice(&waveform.bytes);
        if let Some(spc) = spectrogram {
            out.extend_from_slice(&spc.bytes);
        }
        Ok(out)
    }
    pub fn curve(
        &self,
        request: &str,
        settings: &str,
        clip: Option<u32>,
    ) -> Result<String, String> {
        let s = self.session()?;
        let settings = serde_json::from_str(settings).map_err(|e| e.to_string())?;
        let points = donder_editor::preview_audio_curve(
            s,
            self.sequence_id(request)?,
            settings,
            clip,
            |_, key| {
                let path = &s.asset(key.asset()).ok_or("Missing audio.")?.relative_path;
                donder_project_io::assets::derive_bytes(
                    path.as_std_path(),
                    self.bytes(s, path)?,
                    &[key],
                )
                .pop()
                .ok_or_else(|| "No analysis.".into())
            },
        )?;
        Ok(json!(points).to_string())
    }
    pub fn export_options(&self, request: &str) -> Result<String, String> {
        let session = self.session()?;
        let seq = session
            .project()
            .get::<donder_model::Sequence>(self.sequence_id(request)?)
            .ok_or("Sequence missing.")?;
        Ok(json!(donder_editor::dto::SequenceExportOptions {
            ports: exports::ports(session)?,
            fseq_step_millis: FseqStep::nearest(seq.frame_rate).millis(),
            fseq_smooth_step_millis: FseqStep::SMOOTH_MILLIS
        })
        .to_string())
    }
    pub fn export_outputs(&self, request: &str, selected: Vec<u32>) -> Result<Vec<u8>, String> {
        Ok(self.prepare_outputs(request, &selected)?.0.encode())
    }
    pub fn export_fseq(
        &self,
        request: &str,
        selected: Vec<u32>,
        step: u8,
    ) -> Result<FseqExport, String> {
        let (prepared, selection, id) = self.prepare_outputs(request, &selected)?;
        let stream = donder_output::FseqStream::new(
            prepared,
            donder_output::setup_fseq_channel(self.session()?.project()),
            FseqStep::from_millis(step).ok_or("Invalid frame step.")?,
        )
        .map_err(|e| e.describe(|index| &selection.labels[index]).to_string())?;
        let media = self
            .audio(id)
            .ok()
            .filter(|a| a.is_available())
            .and_then(|a| a.relative_path.file_name());

        let header = stream
            .header(media)
            .map_err(|e| e.describe(|index| &selection.labels[index]).to_string())?;
        Ok(FseqExport { stream, header })
    }
    pub fn clipboard(
        &mut self,
        request: &str,
        operation: &str,
        data: &str,
        text: &str,
    ) -> Result<String, String> {
        let request: GuiDocumentRequest =
            serde_json::from_str(request).map_err(|e| e.to_string())?;
        let before = self.session()?;
        let mut candidate = before.clone();
        let (copied, outcome) = match operation {
            "copy" | "cut" => {
                let selection = serde_json::from_str(data).map_err(|e| e.to_string())?;
                if operation == "copy" {
                    donder_editor::copy_selection(&candidate, &request, &selection)
                } else {
                    donder_editor::cut_selection(&mut candidate, &request, &selection)
                }
                .map_err(|e| {
                    donder_editor::refusal(before, &candidate, &request, None, e)
                        .message()
                        .to_owned()
                })?
            }
            "paste" => {
                let anchor = serde_json::from_str(data).map_err(|e| e.to_string())?;
                let pasted = donder_project_io::read_sequence_clipboard(&candidate, text)?
                    .ok_or("Copy some clips or marks first.")?;
                (
                    None,
                    donder_editor::paste(&mut candidate, &request, anchor, &pasted).map_err(
                        |e| {
                            donder_editor::refusal(before, &candidate, &request, None, e)
                                .message()
                                .to_owned()
                        },
                    )?,
                )
            }
            _ => return Err("Unknown clipboard command.".into()),
        };
        if operation != "copy" {
            self.persist(candidate, self.sources.clone())?;
        }
        Ok(json!({"text":copied,"selection":outcome.selection,"change":GuiDocumentChange::Document{document:project_gui_document(self.session.as_ref(),&request)}}).to_string())
    }
}
