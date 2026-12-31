//! A Vixen timed sequence (`.tim`) as a new sequence of a project whose
//! setup was imported from the same Vixen profile: each effect becomes clips
//! of the standard library's likeness of it, on the fixture or group its
//! target element is, in a layer of its own Vixen layer; the layers mix as
//! Vixen's layer mixing filters do, through the operator library.

pub(crate) mod clip;
mod effects;
mod report;
mod targets;
pub(crate) mod tim;
pub(crate) mod values;

use crate::report::ImportOptions;
use crate::setup::ImportError;
use crate::vixen::config::Config;
use crate::xml;
use camino::Utf8PathBuf;
use donder_language::surface::DeclarationKind;
use donder_language::{values::Color, values::Identifier};
use donder_model::{
    AssetId, ClipId, Composition, CompositionGraph, CompositionGraphNode, CompositionGraphNodeId,
    CompositionGraphNodeKind, EffectGraphEdge, GraphNodePosition, GraphOperatorNode, Layer,
    LayerId, Mark, MarkCollection, MarkCollectionId, ParamValue, ScriptDefinition, ScriptId,
    Sequence, SequenceAudio, SequenceId,
};
use donder_project_io::ProjectSession;
use effects::{Context, Kind, MarkRef};
use indexmap::IndexMap;
use report::Report;
pub use report::{Drop, VixenSequenceReport};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// The effect library the likenesses come from, relative to the project root.
const EFFECTS: &str = "effects/standard.donder";
/// The operator library Vixen's layer mixing filters come from.
const OPERATORS: &str = "operators/standard.donder";

#[derive(Clone, Debug)]
pub struct VixenSequenceOptions {
    /// The Vixen profile folder the project's setup was imported from.
    pub profile: Utf8PathBuf,
    /// The `.tim` file.
    pub sequence: Utf8PathBuf,
    /// The new sequence's name.
    pub name: String,
    /// The preview the setup import placed shapes from, when the profile has
    /// several.
    pub preview: Option<String>,
}

fn sequence_error(message: impl Into<String>) -> ImportError {
    ImportError::Sequence(message.into())
}

/// The definitions of `kind` that `document` declares, by name.
fn library(
    session: &ProjectSession,
    document: &str,
    kind: DeclarationKind,
) -> HashMap<String, ScriptId> {
    session
        .project()
        .reusable::<ScriptDefinition>()
        .iter()
        .filter(|(_, definition)| definition.kind() == kind)
        .filter(|(id, _)| session.address_of(**id).document().as_str() == document)
        .map(|(id, definition)| (definition.name().to_owned(), *id))
        .collect()
}

/// A name of Donder's identifiers, unique among `taken`.
fn unique(text: &str, taken: &mut HashSet<String>) -> Identifier {
    let name = donder_language::unique_name(donder_language::object_name(text).as_str(), |name| {
        taken.contains(name)
    });
    taken.insert(name.as_str().to_string());
    name
}

/// The layer graph: each Vixen layer's light, top first, mixed onto the next
/// lower through the filter of the layer above it.
fn graph(
    layers: &[(LayerId, Identifier, Option<tim::Filter>)],
    operators: &HashMap<String, ScriptId>,
    report: &mut Report,
) -> Result<CompositionGraph, ImportError> {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut next = 1;
    let mut id = || {
        let id = CompositionGraphNodeId(next);
        next += 1;
        id
    };
    let mut layer_nodes = Vec::new();
    for (index, (layer_id, _, _)) in layers.iter().enumerate() {
        let node = id();
        nodes.push(CompositionGraphNode {
            id: node.clone(),
            position: GraphNodePosition {
                x: 80.0,
                y: 60.0 + 120.0 * index as f32,
            },
            kind: CompositionGraphNodeKind::Layer {
                layer_id: layer_id.clone(),
            },
        });
        layer_nodes.push(node);
    }
    let mut names: HashSet<String> = layers
        .iter()
        .map(|(_, name, _)| name.as_str().to_string())
        .collect();
    let input = |name: &str| {
        Identifier::new(name.to_string())
            .unwrap_or_else(|_| unreachable!("input names are identifiers"))
    };
    let mut above = layer_nodes[0].clone();
    for index in 1..layers.len() {
        let (_, high_name, filter) = &layers[index - 1];
        let (operator, params, inputs): (&str, Vec<(&str, ParamValue)>, (&str, &str)) = match filter
        {
            None | Some(tim::Filter::HighestValue) => ("Max", Vec::new(), ("a", "b")),
            Some(tim::Filter::Unknown(type_id)) => {
                report.unknown_filters.push(type_id.clone());
                ("Max", Vec::new(), ("a", "b"))
            }
            Some(tim::Filter::ProportionalMix) => ("ProportionalMix", Vec::new(), ("high", "low")),
            Some(tim::Filter::IntensityOverlay) => {
                ("IntensityOverlay", Vec::new(), ("high", "low"))
            }
            Some(tim::Filter::Mask) => ("Mask", Vec::new(), ("high", "low")),
            Some(tim::Filter::MaskAndFill { exclude_zero }) => (
                "MaskFill",
                vec![("exclude_zero", ParamValue::Bool(*exclude_zero))],
                ("high", "low"),
            ),
            Some(tim::Filter::ColorChange) => ("ColorChange", Vec::new(), ("high", "low")),
            Some(tim::Filter::MultiplyColor) => ("Darken", Vec::new(), ("high", "low")),
            Some(tim::Filter::LumaKey { lower, upper }) => (
                "LumaKey",
                vec![
                    ("lower", ParamValue::Float(*lower as f32)),
                    ("upper", ParamValue::Float(*upper as f32)),
                ],
                ("high", "low"),
            ),
            Some(tim::Filter::ChromaKey(key)) => (
                "ChromaKey",
                vec![
                    ("key_hue", ParamValue::Float(key.key_hue as f32)),
                    ("hue_tolerance", ParamValue::Float(key.hue_tolerance as f32)),
                    (
                        "key_saturation",
                        ParamValue::Float(key.key_saturation as f32),
                    ),
                    (
                        "saturation_tolerance",
                        ParamValue::Float(key.saturation_tolerance as f32),
                    ),
                    ("lower", ParamValue::Float(key.lower as f32)),
                    ("upper", ParamValue::Float(key.upper as f32)),
                ],
                ("high", "low"),
            ),
        };
        let script = operators.get(operator).copied().ok_or_else(|| {
            sequence_error(format!(
                "{OPERATORS} has no operator {operator}; use the library the starter project ships"
            ))
        })?;
        let node = id();
        nodes.push(CompositionGraphNode {
            id: node.clone(),
            position: GraphNodePosition {
                x: 400.0,
                y: 60.0 + 120.0 * index as f32,
            },
            kind: CompositionGraphNodeKind::Operator(GraphOperatorNode {
                name: unique(&format!("{}_mix", high_name.as_str()), &mut names),
                operator: script,
                params: params
                    .into_iter()
                    .map(|(name, value)| (input(name), value))
                    .collect::<IndexMap<_, _>>(),
                raw_params: Default::default(),
                param_error: None,
            }),
        });
        edges.push(EffectGraphEdge {
            from: above,
            to: node.clone(),
            input: Some(input(inputs.0)),
        });
        edges.push(EffectGraphEdge {
            from: layer_nodes[index].clone(),
            to: node.clone(),
            input: Some(input(inputs.1)),
        });
        above = node;
    }
    let root = id();
    nodes.push(CompositionGraphNode {
        id: root.clone(),
        position: GraphNodePosition { x: 640.0, y: 60.0 },
        kind: CompositionGraphNodeKind::Root,
    });
    edges.push(EffectGraphEdge {
        from: above,
        to: root,
        input: None,
    });
    Ok(CompositionGraph { nodes, edges })
}

/// The frame time the profile renders Vixen effects at.
fn frame_time(root: &xml::Element) -> Duration {
    let millis = crate::vixen::contract::text(root, "DefaultUpdateInterval")
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .unwrap_or(50);
    Duration::from_millis(millis)
}

/// Import the Vixen sequence into the project as a new sequence.
pub fn import_vixen_sequence(
    session: &mut ProjectSession,
    options: &VixenSequenceOptions,
) -> Result<VixenSequenceReport, ImportError> {
    let profile_options = ImportOptions {
        preview: options.preview.clone(),
        ..ImportOptions::default()
    };
    let (_, names) =
        crate::vixen::read_with_targets(&crate::DiskReader, &options.profile, &profile_options)?;
    let profile = SequenceProfile::read(&crate::DiskReader, &options.profile, names)?;
    profile.import(
        session,
        &crate::DiskReader,
        options,
        &mut crate::show::Media::Disk,
    )
}

pub(crate) struct SequenceProfile {
    config: Config,
    names: crate::vixen::ElementTargets,
    frame: Duration,
}

impl SequenceProfile {
    pub(crate) fn read(
        reader: &dyn crate::FileReader,
        folder: &camino::Utf8Path,
        names: crate::vixen::ElementTargets,
    ) -> Result<Self, ImportError> {
        let config_path = folder.join(crate::vixen::SYSTEM_CONFIG_FILE);
        let config_root = xml::read_file_from(reader, &config_path)?;
        let config = Config::read(&config_root).map_err(|message| ImportError::Xml {
            path: config_path.clone(),
            message,
        })?;
        let frame = frame_time(&config_root);
        Ok(Self {
            config,
            names,
            frame,
        })
    }

    pub(crate) fn import(
        &self,
        session: &mut ProjectSession,
        reader: &dyn crate::FileReader,
        options: &VixenSequenceOptions,
        media: &mut crate::show::Media,
    ) -> Result<Report, ImportError> {
        let sequence = tim::read(reader, &options.sequence)?;
        let name = Identifier::new(options.name.clone()).map_err(|_| {
            sequence_error(format!(
                "`{}` is not a sequence name; use lower case letters, digits and underscores",
                options.name
            ))
        })?;

        let targets = targets::Targets::new(&self.config, &self.names, session.project());
        let project_root = session.source().project_root().to_owned();
        let mut report = Report::default();
        let audio = sequence
            .audio
            .as_deref()
            .map(|song| {
                media.song(
                    &project_root,
                    &options.profile.join("Media"),
                    song,
                    &mut report,
                )
            })
            .transpose()?
            .flatten();
        let mut audio_source = audio
            .as_ref()
            .map(|relative| effects::Song::new(project_root.join(relative)));
        // Mark collections, each with a name of its own.
        let mut mark_names = HashSet::new();
        let mut marks = Vec::new();
        let mut mark_refs = HashMap::new();
        for collection in &sequence.marks {
            let id = MarkCollectionId(marks.len() as u32);
            let entries: Vec<(Duration, Duration, String)> = collection
                .marks
                .iter()
                .filter(|mark| mark.start < sequence.length)
                .map(|mark| {
                    (
                        mark.start,
                        mark.duration.min(sequence.length - mark.start),
                        mark.text.clone(),
                    )
                })
                .collect();
            marks.push(MarkCollection {
                id,
                name: unique(&collection.name, &mut mark_names),
                description: Some(format!("Vixen mark collection {}.", collection.name)),
                display_color: Color::from_bytes([0x38, 0xbd, 0xf8]),
                marks: entries
                    .iter()
                    .map(|(start, duration, text)| Mark {
                        time: donder_language::DonderTime(*start),
                        duration: donder_language::DonderDuration(*duration),
                        label: (!text.trim().is_empty()).then(|| text.clone()),
                    })
                    .collect(),
            });
            mark_refs.insert(
                collection.id.clone(),
                MarkRef {
                    id,
                    kind: collection.kind,
                    marks: entries,
                },
            );
        }
        report.mark_collections = marks.len();

        // Each effect's clips, by its Vixen layer.
        let empty = xml::Element {
            name: String::new(),
            attributes: Vec::new(),
            children: Vec::new(),
            text: String::new(),
        };
        let mut layer_clips: Vec<Vec<(clip::ClipSpec, String)>> =
            vec![Vec::new(); sequence.layers.len()];
        for node in &sequence.effects {
            let Some(kind) = Kind::of(&node.type_id) else {
                *report
                    .dropped
                    .entry((format!("effect {}", node.type_id), Drop::NotMapped))
                    .or_default() += 1;
                continue;
            };
            let effect = kind.name().to_string();
            if node.duration.is_zero() || node.start >= sequence.length {
                *report.dropped.entry((effect, Drop::Empty)).or_default() += 1;
                continue;
            }
            let mut cx = Context {
                effect: effect.clone(),
                data: node.data.as_ref().unwrap_or(&empty),
                node,
                targets: &targets,
                names: &self.names,
                frame: self.frame,
                marks: &mark_refs,
                profile: &options.profile,
                project: &project_root,
                version: sequence.version,
                audio: audio_source.as_mut(),
                report: &mut report,
            };
            match effects::map(kind, &mut cx) {
                Ok(specs) if specs.is_empty() => {
                    *report.dropped.entry((effect, Drop::Dark)).or_default() += 1;
                }
                Ok(specs) => {
                    *report.played.entry(effect.clone()).or_default() += 1;
                    for mut spec in specs {
                        // Clips end with the sequence, on whole microseconds of
                        // the playback clock so rounding keeps them inside it.
                        let whole = |time: Duration| Duration::from_micros(time.as_micros() as u64);
                        let start = whole(spec.start);
                        let end = whole((spec.start + spec.duration).min(sequence.length));
                        if start >= end {
                            continue;
                        }
                        spec.start = start;
                        spec.duration = end - start;
                        layer_clips[node.layer].push((spec, effect.clone()));
                    }
                }
                Err(why) => {
                    *report.dropped.entry((effect, why)).or_default() += 1;
                }
            }
        }

        MappedSequence {
            source: "Vixen",
            effects: EFFECTS,
            layers: sequence.layers,
            layer_clips,
            marks,
            length: sequence.length,
            audio,
            report,
        }
        .install(session, &options.sequence, name)
    }
}

pub(crate) struct MappedSequence {
    pub(crate) source: &'static str,
    pub(crate) effects: &'static str,
    pub(crate) layers: Vec<tim::Layer>,
    pub(crate) layer_clips: Vec<Vec<(clip::ClipSpec, String)>>,
    pub(crate) marks: Vec<MarkCollection>,
    pub(crate) length: Duration,
    pub(crate) audio: Option<String>,
    pub(crate) report: Report,
}

impl MappedSequence {
    pub(crate) fn install(
        self,
        session: &mut ProjectSession,
        path: &camino::Utf8Path,
        name: Identifier,
    ) -> Result<Report, ImportError> {
        let Self {
            source,
            effects,
            layers: source_layers,
            layer_clips,
            marks,
            length,
            audio,
            mut report,
        } = self;
        let effects_library = library(session, effects, DeclarationKind::Effect);
        if effects_library.is_empty() {
            return Err(sequence_error(format!(
                "the project has no {effects}; use the starter project's"
            )));
        }
        let operators = library(session, OPERATORS, DeclarationKind::Operator);
        let definitions = session.project().reusable::<ScriptDefinition>().clone();
        // A Donder layer for each Vixen layer that plays something.
        let mut layer_names = HashSet::new();
        let mut layers = Vec::new();
        let mut placed = Vec::new();
        let mut clip_names = HashSet::new();
        for (index, specs) in layer_clips.into_iter().enumerate() {
            if specs.is_empty() {
                continue;
            }
            let original = &source_layers[index];
            let layer_id = LayerId(layers.len() as u32);
            let layer_name = unique(&original.name, &mut layer_names);
            for (spec, effect) in specs {
                let script = effects_library.get(spec.effect).copied().ok_or_else(|| {
                    sequence_error(format!(
                        "{effects} has no effect {}; use the library the starter project ships",
                        spec.effect
                    ))
                })?;
                let declarations = definitions
                    .get(&script)
                    .unwrap_or_else(|| unreachable!("the library's effects are the project's"))
                    .params();
                let id = ClipId(placed.len() as u32);
                let clip_name = unique(
                    &format!("{}_{}", spec.effect, placed.len() + 1),
                    &mut clip_names,
                );
                let description = format!("{source} {effect} at {:.3}s.", spec.start.as_secs_f64());
                placed.push((
                    spec,
                    id,
                    clip_name,
                    description,
                    layer_id.clone(),
                    script,
                    declarations,
                ));
            }
            layers.push((layer_id, layer_name, original.filter.clone()));
        }
        if layers.is_empty() {
            layers.push((LayerId(0), unique("default", &mut layer_names), None));
        }
        // The clips, their fonts and images as `assets` has them.
        let build = |assets: &HashMap<Utf8PathBuf, AssetId>| -> Result<Vec<Arc<donder_model::Clip>>, ImportError> {
        placed
            .iter()
            .map(|(spec, id, name, description, layer, script, declarations)| {
                let clip = clip::clip(spec, *id, name.clone(), description.clone(), layer.clone(), (*script, declarations), assets)?;
                Ok(Arc::new(clip))
            })
            .collect()
    };
        let clips = build(&HashMap::new())?;
        report.clips = clips.len();
        report.layers = layers.len();

        let graph = graph(&layers, &operators, &mut report)?;
        let composition = Composition {
            marks,
            layers: layers
                .iter()
                .map(|(id, name, _)| Layer {
                    id: id.clone(),
                    name: name.clone(),
                    description: None,
                    color: Color::from_bytes([0x50, 0xa0, 0xff]),
                    enabled: true,
                })
                .collect(),
            graph,
            clips,
        };
        let mut new = Sequence {
            description: Some(format!(
                "Imported from the {source} sequence {}.",
                path.file_name().unwrap_or(path.as_str())
            )),
            duration: donder_language::DonderDuration(length),
            // Donder plays smoothly at its own rate; Vixen's frames are only
            // when Vixen rendered.
            frame_rate: 100,
            audio: SequenceAudio::None,
            composition,
        };

        // The sequence and its song go into a copy of the session, which
        // replaces it only when both are in.
        let mut candidate = session.clone();
        let id = SequenceId(candidate.new_id());
        let document = candidate.edit(|edit| {
            let document = edit.add_object_document(id.into(), name)?;
            edit.project_mut().put((id, new.clone()))?;
            Ok::<_, donder_project_io::SessionEditError>(document)
        })?;
        if let Some(relative) = audio {
            let asset = candidate
                .reference_asset(&document, &relative)
                .map_err(|error| sequence_error(format!("audio file {relative}: {error}")))?;
            new.audio = SequenceAudio::Asset(asset);
        }
        // The fonts and images the clips name, which the effects copied into
        // the project.
        let mut assets = HashMap::new();
        for (spec, ..) in &placed {
            for file in spec.params.iter().flat_map(|(_, value)| value.assets()) {
                if !assets.contains_key(file) {
                    let asset = candidate
                        .reference_asset(&document, file.as_str())
                        .map_err(|error| sequence_error(format!("file {file}: {error}")))?;
                    assets.insert(file.clone(), asset);
                }
            }
        }
        if !assets.is_empty() {
            new.composition.clips = build(&assets)?;
        }
        if new.audio != SequenceAudio::None || !assets.is_empty() {
            candidate.put((id, new)).map_err(|error| {
                sequence_error(format!(
                    "the sequence with its audio and files is not valid: {error:?}"
                ))
            })?;
        }
        *session = candidate;
        Ok(report)
    }
}
