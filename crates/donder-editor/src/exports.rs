use crate::dto::SequenceExportPort;
use donder_model::{ControllerId, ControllerOutput};
use donder_project_io::ProjectSession;
use std::num::NonZeroU32;
/// An output of the project's controllers: an E1.31 or Art-Net controller's
/// universes, or one Donder port.
struct ExportOutput {
    controller: ControllerId,
    output: ControllerOutput,
    label: String,
    width: u32,
    fseq_channel: Option<NonZeroU32>,
}

fn outputs(session: &ProjectSession) -> Result<Vec<ExportOutput>, String> {
    let project = session.project();
    let mut outputs = Vec::new();
    for controller in project.controllers() {
        let id = controller.id();
        let address = session.address_of(id);
        for (output, width) in controller.outputs() {
            let label = controller.output_label(output);
            outputs.push(ExportOutput {
                controller: id,
                output,
                label: format!("{}#{} / {label}", address.document(), address.object()),
                width,
                fseq_channel: controller.fseq_channel(),
            });
        }
    }
    Ok(outputs)
}

pub fn ports(session: &ProjectSession) -> Result<Vec<SequenceExportPort>, String> {
    let ports = outputs(session)?
        .into_iter()
        .enumerate()
        .map(|(index, output)| {
            Ok(SequenceExportPort {
                index: u32::try_from(index).map_err(|_| "Too many outputs to export.")?,
                label: output.label,
                channels: output.width,
                fseq_channel: output.fseq_channel.map(NonZeroU32::get),
            })
        })
        .collect::<Result<_, String>>()?;
    Ok(ports)
}
pub struct OutputSelection {
    pub ports: Vec<(ControllerId, ControllerOutput)>,
    pub labels: Vec<String>,
}
pub fn select_outputs(
    session: &ProjectSession,
    selected: &[u32],
) -> Result<OutputSelection, String> {
    if selected.is_empty() {
        return Err("Choose at least one output.".into());
    }
    let available = outputs(session)?;
    let mut indices = std::collections::BTreeSet::new();
    let mut ports = Vec::new();
    let mut labels = Vec::new();
    for index in selected {
        if !indices.insert(*index) {
            continue;
        }
        let output = available
            .get(*index as usize)
            .ok_or("Selected output is unavailable.")?;
        ports.push((output.controller, output.output));
        labels.push(output.label.clone());
    }
    Ok(OutputSelection { ports, labels })
}
