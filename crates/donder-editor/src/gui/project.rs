use donder_language::surface::DeclarationKind;
use donder_language::values::{Color, Curve, CurvePoint, Gradient, GradientSpace, GradientStop};
use donder_model::{
    ConsoleId, ControllerId, CurveDefinition, CurveId, FixtureDefinition, FixtureDefinitionId,
    GradientDefinition, GradientId, InputDeviceId, ScriptDefinition, SequenceId, ShowId,
};
use donder_project_io::ProjectSession;

use super::model::object_ref;
use super::{GuiMutationError, ResolvedGuiObject};
use crate::dto::{
    GuiDocument, ObjectKind, PartialObjectError, ProjectCurve, ProjectGradient, ProjectGuiDocument,
    ProjectGuiEdit, ProjectScriptKind, ProjectScriptRef, QuarantinedItem,
};

/// A new sequence's or console's frame rate: Perform's target rate.
const NEW_FRAME_RATE: u32 = 100;
/// A new sequence's length.
const NEW_SEQUENCE_SECONDS: f64 = 60.0;

pub(super) fn edit_project(
    session: &mut ProjectSession,
    edit: ProjectGuiEdit,
) -> Result<(), GuiMutationError> {
    use super::ownership::add_in_own_file;
    match edit {
        ProjectGuiEdit::AddSequence {
            initial_color,
            name,
        } => {
            let color = super::model::parse_color(&initial_color)?;
            let duration = super::checked_gui_duration(NEW_SEQUENCE_SECONDS)?;
            let id = SequenceId(session.new_id());
            let sequence = new_sequence(duration, color);
            add_in_own_file(session, id, sequence, &name)
        }
        ProjectGuiEdit::AddConsole {
            initial_color,
            name,
        } => {
            let color = super::model::parse_color(&initial_color)?;
            let id = ConsoleId(session.new_id());
            let console = donder_model::Console {
                description: None,
                frame_rate: NEW_FRAME_RATE,
                composition: donder_model::Composition::default(color),
                always: Vec::new(),
                events: Vec::new(),
            };
            add_in_own_file(session, id, console, &name)
        }
        ProjectGuiEdit::AddInputDevice {
            driver,
            controls,
            name,
        } => {
            let id = InputDeviceId(session.new_id());
            let device = super::input_device::domain_input_device(None, driver, controls)?;
            add_in_own_file(session, id, device, &name)
        }
        ProjectGuiEdit::AddController {
            config,
            ports,
            name,
        } => {
            let id = ControllerId(session.new_id());
            let controller = super::controller::domain_controller(None, config, ports)?;
            add_in_own_file(session, id, controller, &name)
        }
        ProjectGuiEdit::AddFixture { name } => {
            let id = FixtureDefinitionId(session.new_id());
            let fixture = FixtureDefinition {
                description: None,
                elements: Vec::new(),
            };
            add_in_own_file(session, id, fixture, &name)
        }
        ProjectGuiEdit::AddCurve { name } => {
            let id = CurveId(session.new_id());
            let curve = CurveDefinition {
                description: None,
                curve: Curve {
                    points: vec![
                        CurvePoint {
                            position: 0.0,
                            value: 0.0,
                        },
                        CurvePoint {
                            position: 1.0,
                            value: 1.0,
                        },
                    ],
                },
            };
            add_in_own_file(session, id, curve, &name)
        }
        ProjectGuiEdit::AddGradient { name } => {
            let id = GradientId(session.new_id());
            let black = Color::from_hex("#000000")
                .unwrap_or_else(|| unreachable!("literal hex color is valid"));
            let white = Color::from_hex("#ffffff")
                .unwrap_or_else(|| unreachable!("literal hex color is valid"));
            let gradient = GradientDefinition {
                description: None,
                gradient: Gradient {
                    space: GradientSpace::Oklab,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: black,
                        },
                        GradientStop {
                            position: 1.0,
                            color: white,
                        },
                    ],
                },
            };
            add_in_own_file(session, id, gradient, &name)
        }
    }
}

pub(super) fn project_root(session: &ProjectSession, resolved: &ResolvedGuiObject) -> GuiDocument {
    let project = session.project();
    let root = project.root();
    let outputs = match super::patch::project_outputs(session) {
        Ok(outputs) => outputs,
        Err(reason) => return super::blocked(reason, Vec::new()),
    };
    // Session ids follow declaration order, even for mutual imports.
    // Body load order must never reorder the project page.
    let mut sequences = session
        .source()
        .documents()
        .values()
        .flat_map(|document| document.objects())
        .filter_map(|object| SequenceId::try_from(object.id()).ok())
        .collect::<Vec<_>>();
    sequences.sort_unstable();
    let mut partial_errors = Vec::new();
    for &id in &sequences {
        if let Some((error_count, message)) = project.show_broken_summary(ShowId::Sequence(id)) {
            let source_ref = object_ref(session, id);
            partial_errors.push(PartialObjectError {
                path: source_ref.path,
                object_key: source_ref.object_key,
                kind: ObjectKind::Sequence,
                message,
                error_count,
            });
        }
    }
    for &id in project.reusable::<donder_model::Console>().keys() {
        if let Some((error_count, message)) = project.show_broken_summary(ShowId::Console(id)) {
            let source_ref = object_ref(session, id);
            partial_errors.push(PartialObjectError {
                path: source_ref.path,
                object_key: source_ref.object_key,
                kind: ObjectKind::Console,
                message,
                error_count,
            });
        }
    }
    GuiDocument::Project {
        document: Box::new(ProjectGuiDocument {
            description: root.description.clone(),
            path: resolved.identity.document().to_string(),
            object_key: resolved.identity.object().to_string(),
            sequences: sequences
                .into_iter()
                .map(|id| object_ref(session, id))
                .collect(),
            consoles: project
                .reusable::<donder_model::Console>()
                .keys()
                .map(|id| object_ref(session, *id))
                .collect(),
            new_sequence_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::Sequence,
            ),
            new_console_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::Console,
            ),
            layout_ref: object_ref(session, root.layout),
            outputs,
            controllers: project
                .controllers()
                .map(|controller| {
                    super::controller::project_controller(session, &controller.id(), &controller)
                })
                .collect(),
            input_devices: project
                .input_devices()
                .map(|device| {
                    super::input_device::project_input_device(session, &device.id(), &device)
                })
                .collect(),
            fixtures: project
                .reusable::<FixtureDefinition>()
                .keys()
                .map(|id| object_ref(session, *id))
                .collect(),
            curves: project
                .reusable::<CurveDefinition>()
                .iter()
                .map(|(id, definition)| ProjectCurve {
                    source_ref: object_ref(session, *id),
                    description: definition.description.clone(),
                    points: super::model::curve_points(&definition.curve),
                })
                .collect(),
            gradients: project
                .reusable::<GradientDefinition>()
                .iter()
                .map(|(id, definition)| ProjectGradient {
                    source_ref: object_ref(session, *id),
                    description: definition.description.clone(),
                    gradient: super::model::gradient_dto(&definition.gradient),
                })
                .collect(),
            scripts: project
                .reusable::<ScriptDefinition>()
                .iter()
                .filter(|(_, definition)| !definition.is_broken())
                .map(|(id, definition)| ProjectScriptRef {
                    source_ref: object_ref(session, *id),
                    kind: match definition.kind() {
                        DeclarationKind::Effect => ProjectScriptKind::Effect,
                        DeclarationKind::Operator => ProjectScriptKind::Operator,
                    },
                })
                .collect(),
            quarantined: session
                .quarantined()
                .values()
                .map(quarantined_item)
                .collect(),
            partial_errors,
            key_codes: super::input_device::key_codes(),
            input_limits: super::input_device::input_limits(),
            new_controller_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::Controller,
            ),
            new_input_device_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::InputDevice,
            ),
            new_fixture_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::FixtureDefinition,
            ),
            new_curve_name: super::model::new_object_name(session, donder_model::ObjectKind::Curve),
            new_gradient_name: super::model::new_object_name(
                session,
                donder_model::ObjectKind::Gradient,
            ),
        }),
    }
}

fn quarantined_item(entry: &donder_project_io::QuarantinedDocument) -> QuarantinedItem {
    let name = entry
        .objects
        .first()
        .map(|object| object.name().to_string())
        .unwrap_or_else(|| {
            let file = entry.path.file_name().unwrap_or(entry.path.as_str());
            file.strip_suffix(".data.donder")
                .or_else(|| file.strip_suffix(".donder"))
                .unwrap_or(file)
                .to_string()
        });
    let kind = entry
        .objects
        .first()
        .map(|object| ObjectKind::from(object.kind))
        .or_else(|| infer_quarantined_kind(entry));
    let primary = entry.diagnostics.first();
    let message = if entry.missing {
        "File not found on disk.".to_string()
    } else {
        primary
            .map(|diagnostic| diagnostic.message.clone())
            .unwrap_or_else(|| "This file contains errors.".to_string())
    };
    QuarantinedItem {
        path: entry.path.to_string(),
        name,
        kind,
        message,
        range: primary.and_then(|diagnostic| diagnostic.range.clone()),
        missing: entry.missing,
        error_count: u32::try_from(entry.diagnostics.len()).unwrap_or(u32::MAX),
    }
}

fn infer_quarantined_kind(entry: &donder_project_io::QuarantinedDocument) -> Option<ObjectKind> {
    if entry.format == donder_project_io::SourceDocumentFormat::Script {
        return Some(ObjectKind::Script);
    }
    let first = entry.path.as_str().split('/').next()?;
    match first {
        "sequences" => Some(ObjectKind::Sequence),
        "consoles" => Some(ObjectKind::Console),
        "controllers" => Some(ObjectKind::Controller),
        "input_devices" => Some(ObjectKind::InputDevice),
        "fixtures" => Some(ObjectKind::Fixture),
        "curves" => Some(ObjectKind::Curve),
        "gradients" => Some(ObjectKind::Gradient),
        "effects" | "operators" | "scripts" => Some(ObjectKind::Script),
        _ => None,
    }
}

/// A new sequence: the default layer drawn to the output, and one empty
/// collection of marks.
fn new_sequence(
    duration: donder_language::DonderDuration,
    color: donder_language::values::Color,
) -> donder_model::Sequence {
    donder_model::Sequence {
        description: None,
        duration,
        frame_rate: NEW_FRAME_RATE,
        audio: donder_model::SequenceAudio::None,
        composition: donder_model::Composition {
            marks: vec![donder_model::MarkCollection {
                id: donder_model::MarkCollectionId(0),
                name: donder_language::values::Identifier::new("marks".to_string())
                    .unwrap_or_else(|_| unreachable!("literal names are valid")),
                description: None,
                display_color: color,
                marks: Vec::new(),
            }],
            ..donder_model::Composition::default(color)
        },
    }
}
