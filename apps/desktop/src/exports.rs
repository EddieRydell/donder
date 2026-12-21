//! Desktop exports capture one accepted snapshot. Output indices are resolved
//! in the revision that supplied the checklist and keep the requested order.
use crate::{GuiDocumentRequest, Host, Result};
use donder_machine::Executable;
use donder_model::{
    Output, Selection,
    data::{Declaration, Id, Protocol},
};
use donder_project_io::ProjectSession;
use donder_runtime::Player;
use serde::Serialize;
use specta::Type;
use std::{
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
};
use tauri::{State, ipc::Channel};

#[derive(Clone, Serialize, Type)]
#[serde(tag = "stage", rename_all = "camelCase")]
pub(crate) enum ExportProgress {
    Preparing,
    PreparingAudio,
    Rendering { completed: u32, total: u32 },
    Saving,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
struct ExportPort {
    index: usize,
    label: String,
    channels: usize,
    fseq_channel: Option<u32>,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SequenceExportOptions {
    ports: Vec<ExportPort>,
    fseq_step_millis: u8,
    fseq_smooth_step_millis: u8,
}
#[tauri::command]
#[specta::specta]
pub(crate) fn sequence_export_options(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
) -> Result<SequenceExportOptions> {
    let state = host.lock()?;
    let (w, id) = state.document(&request)?;
    let seq = crate::audio::sequence(w.session(), id)?;
    let p = &w.session().project;
    let ports = p
        .outputs(&Selection::All)
        .map_err(|e| e.message)?
        .into_iter()
        .enumerate()
        .map(|(index, (out, channels))| {
            let name = &p.names[&out.controller];
            let Ok(Declaration::Controller(c)) = p.get(out.controller) else {
                return Err("Missing controller".to_string());
            };
            let (label, channel) = match &c.protocol {
                Protocol::E131 { fseq_channel, .. } | Protocol::ArtNet { fseq_channel, .. } => {
                    (name.clone(), *fseq_channel)
                }
                Protocol::Donder { ports, .. } => {
                    (format!("{} / {}", name, ports[out.port].name), None)
                }
            };
            Ok(ExportPort {
                index,
                label,
                channels,
                fseq_channel: channel
                    .map(u32::try_from)
                    .transpose()
                    .map_err(|e| e.to_string())?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(SequenceExportOptions {
        ports,
        fseq_step_millis: (1000. / seq.frame_rate as f64).round().clamp(1., 255.) as u8,
        fseq_smooth_step_millis: 10,
    })
}

struct Export {
    session: Arc<ProjectSession>,
    sequence: Id,
    outputs: Vec<Output>,
}
impl Export {
    fn capture(host: &Host, r: &GuiDocumentRequest, indices: Vec<usize>) -> Result<Self> {
        let state = host.lock()?;
        let (w, sequence) = state.document(r)?;
        let session = w.snapshot();
        crate::audio::sequence(&session, sequence)?;
        let available = session
            .project
            .outputs(&Selection::All)
            .map_err(|e| e.message)?;
        let mut outputs = Vec::new();
        for i in indices {
            let (out, _) = available.get(i).ok_or("Invalid output index")?;
            if outputs.contains(out) {
                return Err("Select an output only once".into());
            }
            outputs.push(*out);
        }
        if outputs.is_empty() {
            return Err("Select at least one output".into());
        }
        Ok(Self {
            session,
            sequence,
            outputs,
        })
    }
    fn write(self, path: &Path, fseq: Option<(u8, Channel<ExportProgress>)>) -> Result<String> {
        let send = |stage| {
            if let Some((_, channel)) = &fseq {
                let _ = channel.send(stage);
            }
        };
        send(ExportProgress::Preparing);
        let prepared = crate::playback::compile(
            self.session.clone(),
            self.sequence,
            &Selection::Ports(self.outputs),
            &Default::default(),
        )?;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("No export folder")?)
            .map_err(|e| e.to_string())?;
        if let Some((step, _)) = &fseq {
            let exec = Executable::shared(prepared.image)
                .map_err(|e| format!("Could not load export: {e:?}"))?;
            let mut player =
                Player::new(exec).map_err(|e| format!("Could not allocate export: {e:?}"))?;
            let duration = crate::audio::sequence(&self.session, self.sequence)?.duration;
            donder_output::export_fseq(
                BufWriter::new(&mut file),
                &self.session.project,
                &prepared.outputs,
                &mut player,
                duration,
                *step,
                |completed, total| send(ExportProgress::Rendering { completed, total }),
            )
            .map_err(|e| e.to_string())?;
        } else {
            file.write_all(&prepared.image).map_err(|e| e.to_string())?;
        }
        send(ExportProgress::Saving);
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        file.persist(path).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    }
    async fn save(self, fseq: Option<(u8, Channel<ExportProgress>)>) -> Result<Option<String>> {
        let extension = if fseq.is_some() { "fseq" } else { "dondershow" };
        let name = &self.session.project.names[&self.sequence];
        let Some(file) = rfd::AsyncFileDialog::new()
            .add_filter(extension, &[extension])
            .set_file_name(format!("{name}.{extension}"))
            .save_file()
            .await
        else {
            return Ok(None);
        };
        tauri::async_runtime::spawn_blocking(move || self.write(file.path(), fseq))
            .await
            .map_err(|e| e.to_string())?
            .map(Some)
    }
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn export_show_file(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    selected: Vec<usize>,
) -> Result<Option<String>> {
    Export::capture(&host, &request, selected)?.save(None).await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn export_fseq_file(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    selected: Vec<usize>,
    step: u8,
    progress: Channel<ExportProgress>,
) -> Result<Option<String>> {
    Export::capture(&host, &request, selected)?
        .save(Some((step, progress)))
        .await
}

#[test]
fn saved_image_keeps_requested_port_order_and_the_players_packed_bytes() {
    use donder_model::data::Target;
    use donder_values::Tick;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let folder = tempfile::tempdir_in(repo.join("target")).unwrap();
    let starter = repo.join("examples/starter");
    let original = donder_project_io::load(&starter).unwrap();
    let path = "controllers/controllers.data.donder";
    let mut controllers = fs_err::read_to_string(starter.join(path)).unwrap();
    controllers.push_str(
        r#"
Controller spare {
  description: none,
  protocol: Donder {
    device: "123456abcdef",
    ports: [DonderPort { name: "spare", description: none, output: 1, slots: 6 }],
  },
}
"#,
    );
    let mut session = original
        .with_text(&[(path.into(), controllers)].into())
        .unwrap();
    let sequence = session.find(Target::Sequence, "layer_test").unwrap();
    session.demand(sequence).unwrap();
    let spare = session.find(Target::Controller, "spare").unwrap();
    let main = session
        .find(Target::Controller, "output_controller")
        .unwrap();
    let outputs = [spare, main]
        .map(|controller| Output {
            controller,
            port: 0,
        })
        .to_vec();
    let file = folder.path().join("sample.dondershow");
    Export {
        session: Arc::new(session),
        sequence,
        outputs,
    }
    .write(&file, None)
    .unwrap();
    let image = Executable::owned(fs_err::read(file).unwrap()).unwrap();
    let mut player = Player::new(image).unwrap();
    let frame = player.render(Tick(4_000_000));
    let ports = frame
        .ports()
        .map(|bytes| bytes.collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0], [0; 6]);
    assert_eq!(ports[1].len(), 10_170);
    // The first pixel is #fff0d8 in GRB channel order.
    assert_eq!(&ports[1][..6], &[240, 255, 216, 0, 0, 0]);
}
