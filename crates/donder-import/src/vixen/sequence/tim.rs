//! A Vixen timed sequence (`.tim`): its effects with their parameters, its
//! layers and their mixing filters, its mark collections and its audio, as
//! `TimedSequenceData` stores them in versions 2 to 9.

use super::values::{self, BadValue};
use crate::setup::ImportError;
use crate::vixen::contract;
use crate::xml::{self, Element};
use camino::Utf8Path;
use std::collections::HashMap;
use std::time::Duration;

/// The Nutcracker effect, which Vixen 3.10 removed.
pub(crate) const NUTCRACKER: &str = "82334cb3-9472-42fe-a221-8482f5c731db";

pub(crate) struct Tim {
    /// The migration version the file was saved at.
    pub(crate) version: u32,
    pub(crate) length: Duration,
    pub(crate) effects: Vec<EffectNode>,
    /// Top layer first; the last is the default layer.
    pub(crate) layers: Vec<Layer>,
    pub(crate) marks: Vec<Marks>,
    /// The audio file's name in the profile's `Media` folder.
    pub(crate) audio: Option<String>,
}

pub(crate) struct EffectNode {
    /// The effect module, by type id.
    pub(crate) type_id: String,
    pub(crate) start: Duration,
    pub(crate) duration: Duration,
    /// The element node it plays on; Vixen uses only the first.
    pub(crate) target: Option<String>,
    /// Its layer, an index of [`Tim::layers`].
    pub(crate) layer: usize,
    /// Its parameters, or `None` when the file saved none, so every one is
    /// its constructor's default.
    pub(crate) data: Option<Element>,
}

pub(crate) struct Layer {
    pub(crate) name: String,
    /// How this layer, with everything above it, mixes onto the next lower
    /// layer; the default layer has none.
    pub(crate) filter: Option<Filter>,
}

/// A layer mixing filter. `H` is the light from above, `L` the layer's own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Filter {
    HighestValue,
    ProportionalMix,
    IntensityOverlay,
    Mask,
    MaskAndFill {
        exclude_zero: bool,
    },
    ColorChange,
    MultiplyColor,
    LumaKey {
        lower: f64,
        upper: f64,
    },
    ChromaKey(ChromaKey),
    /// A filter module Vixen 3.12 does not have.
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChromaKey {
    pub(crate) lower: f64,
    pub(crate) upper: f64,
    pub(crate) key_hue: f64,
    pub(crate) hue_tolerance: f64,
    pub(crate) key_saturation: f64,
    pub(crate) saturation_tolerance: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkKind {
    Generic,
    Phrase,
    Word,
    Phoneme,
}

pub(crate) struct Marks {
    /// Its id, which effects driven by marks name.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: MarkKind,
    pub(crate) marks: Vec<Mark>,
}

pub(crate) struct Mark {
    pub(crate) start: Duration,
    pub(crate) duration: Duration,
    pub(crate) text: String,
}

fn invalid(path: &Utf8Path, message: String) -> ImportError {
    ImportError::Xml {
        path: path.to_owned(),
        message,
    }
}

fn field_error(path: &Utf8Path, error: BadValue) -> ImportError {
    invalid(
        path,
        format!("its {} is not readable: {}", error.field, error.value),
    )
}

pub(crate) fn read(reader: &dyn crate::FileReader, path: &Utf8Path) -> Result<Tim, ImportError> {
    let mut root = xml::read_file_from(reader, path)?;
    if root.name != "TimedSequenceData" {
        return Err(invalid(path, "it is not a Vixen timed sequence".into()));
    }
    let version = root
        .attribute("version")
        .and_then(|version| version.parse::<u32>().ok())
        .ok_or_else(|| invalid(path, "it has no version".into()))?;
    let length = values::time(&root, "Length").map_err(|error| field_error(path, error))?;

    // Parameters by (type id, instance id), taken out of the tree.
    let mut data: HashMap<(String, String), Element> = HashMap::new();
    if let Some(index) = root
        .children
        .iter()
        .position(|child| child.name == "_dataModels")
    {
        let models = std::mem::take(&mut root.children[index].children);
        for model in models {
            let key = (
                contract::text(&model, "ModuleTypeId")
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                contract::text(&model, "ModuleInstanceId")
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            );
            data.insert(key, model);
        }
    }

    let (layers, layer_of) = layers(path, &root)?;
    let mut effects = Vec::new();
    for node in contract::field(&root, "_effectNodeSurrogates")
        .map(|nodes| nodes.children("EffectNodeSurrogate").collect::<Vec<_>>())
        .unwrap_or_default()
    {
        let type_id = contract::text(node, "TypeId")
            .unwrap_or_default()
            .trim()
            .to_string();
        let instance = contract::text(node, "InstanceId")
            .unwrap_or_default()
            .trim()
            .to_string();
        let start = values::time(node, "StartTime").map_err(|error| field_error(path, error))?;
        let duration = values::time(node, "TimeSpan").map_err(|error| field_error(path, error))?;
        let target = contract::field(node, "TargetNodes")
            .and_then(|targets| targets.children("ChannelNodeReferenceSurrogate").next())
            .and_then(|target| contract::text(target, "NodeId"))
            .map(|id| id.trim().to_string());
        let layer = layer_of.get(&instance).copied().unwrap_or(layers.len() - 1);
        effects.push(EffectNode {
            data: data.remove(&(type_id.clone(), instance)),
            type_id,
            start,
            duration,
            target,
            layer,
        });
    }

    let marks = marks(path, &root)?;
    let audio = contract::field(&root, "_mediaSurrogates")
        .and_then(|media| media.children("MediaSurrogate").next())
        .and_then(|media| contract::text(media, "FileName"))
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    Ok(Tim {
        version,
        length,
        effects,
        layers,
        marks,
        audio,
    })
}

/// The layers, top first, and each effect's layer by its instance id.
fn layers(
    path: &Utf8Path,
    root: &Element,
) -> Result<(Vec<Layer>, HashMap<String, usize>), ImportError> {
    let Some(sequence_layers) = contract::field(root, "SequenceLayers") else {
        // Version 2: one default layer.
        return Ok((
            vec![Layer {
                name: "Default".into(),
                filter: None,
            }],
            HashMap::new(),
        ));
    };
    let surrogates: HashMap<String, (String, String)> =
        contract::field(root, "_layerMixingFilterSurrogates")
            .map(|list| {
                list.children("LayerMixingFilterSurrogate")
                    .filter_map(|surrogate| {
                        let text = |name| Some(contract::text(surrogate, name)?.trim().to_string());
                        Some((
                            text("LayerReferenceId")?,
                            (text("TypeId")?, text("InstanceId")?),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
    let filter_data: HashMap<(String, String), &Element> =
        contract::field(root, "_layerMixingFilterDataModels")
            .map(|list| {
                list.children("anyType")
                    .map(|model| {
                        let text = |name| {
                            contract::text(model, name)
                                .unwrap_or_default()
                                .trim()
                                .to_string()
                        };
                        ((text("ModuleTypeId"), text("ModuleInstanceId")), model)
                    })
                    .collect()
            })
            .unwrap_or_default();
    let mut ids = Vec::new();
    let mut layers = Vec::new();
    let mut default = None;
    for layer in contract::field(sequence_layers, "Layers")
        .map(|list| list.children("anyType").collect::<Vec<_>>())
        .unwrap_or_default()
    {
        let id = contract::text(layer, "Id")
            .unwrap_or_default()
            .trim()
            .to_string();
        let name = contract::text(layer, "LayerName")
            .unwrap_or("Layer")
            .trim()
            .to_string();
        if contract::type_name(layer) == Some("DefaultLayer") {
            default = Some(Layer { name, filter: None });
            continue;
        }
        let filter = match surrogates.get(&id) {
            Some((type_id, instance)) => {
                let data = filter_data
                    .get(&(type_id.clone(), instance.clone()))
                    .copied();
                Some(filter(type_id, data).map_err(|error| field_error(path, error))?)
            }
            None => None,
        };
        ids.push(id);
        layers.push(Layer { name, filter });
    }
    layers.push(default.unwrap_or(Layer {
        name: "Default".into(),
        filter: None,
    }));
    let map = contract::field(sequence_layers, "_effectLayerMap")
        .map(|map| {
            map.children("KeyValueOfguidguid")
                .filter_map(|pair| {
                    let effect = contract::text(pair, "Key")?.trim().to_string();
                    let layer = contract::text(pair, "Value")?.trim();
                    Some((effect, ids.iter().position(|id| id == layer)?))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((layers, map))
}

fn filter(type_id: &str, data: Option<&Element>) -> Result<Filter, BadValue> {
    let number = |name: &str, default: f64| match data {
        Some(data) => contract::double(data, name, default).map_err(|error| BadValue {
            field: error.field,
            value: error.value,
        }),
        None => Ok(default),
    };
    let flag = |name: &str, default: bool| match data {
        Some(data) => contract::boolean(data, name, default).map_err(|error| BadValue {
            field: error.field,
            value: error.value,
        }),
        None => Ok(default),
    };
    Ok(match type_id {
        "01d6d526-9586-44bb-82f4-10abacf58b61" => Filter::HighestValue,
        "1f16d67a-1fff-485c-8e76-27ff7e7d072b" => Filter::ProportionalMix,
        "43f48bf5-4088-403f-ad7a-d0ff2114ca31" => Filter::IntensityOverlay,
        "ace0f097-7982-4edc-b5dd-8989dce60e1d" => Filter::Mask,
        "24878b18-14f8-458e-abaa-3a9c9a34931c" => Filter::MaskAndFill {
            exclude_zero: flag("ExcludeZeroValues", true)?,
        },
        "93d4169e-5138-403a-b71c-a5a1ab089801" => Filter::ColorChange,
        "0c9dfc0b-8e39-4167-8036-79408c6b0b35" => Filter::MultiplyColor,
        "7583f7d4-df99-4492-8d10-257c2677ff7b" => Filter::LumaKey {
            lower: number("LowerLimit", 0.0)?,
            upper: number("UpperLimit", 1.0)?,
        },
        "2d467733-1a64-45ad-bcdc-84bf074747e6" => {
            let key = match data {
                Some(data) if contract::field(data, "KeyColor").is_some() => {
                    values::drawing_color(data, "KeyColor")?
                }
                _ => donder_language::values::Color::from_bytes([0, 255, 0]),
            };
            let (hue, saturation) = hue_saturation(key);
            let tolerance = number("HueTolerance", 5.0)?;
            Filter::ChromaKey(ChromaKey {
                lower: number("LowerLimit", 0.0)?,
                upper: number("UpperLimit", 1.0)?,
                key_hue: number("KeyHue", hue)?,
                hue_tolerance: tolerance,
                key_saturation: number("KeySaturation", saturation)?,
                saturation_tolerance: number("SaturationTolerance", tolerance / 100.0)?,
            })
        }
        other => Filter::Unknown(other.to_string()),
    })
}

/// A color's HSV hue in degrees and saturation, as .NET's `GetHue` and
/// Vixen's HSV read them.
fn hue_saturation(color: donder_language::values::Color) -> (f64, f64) {
    let [r, g, b] = [color.red, color.green, color.blue].map(f64::from);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    (hue, if max == 0.0 { 0.0 } else { delta / max })
}

fn marks(path: &Utf8Path, root: &Element) -> Result<Vec<Marks>, ImportError> {
    if let Some(labeled) = contract::field(root, "LabeledMarkCollections") {
        return labeled
            .children("anyType")
            .map(|collection| {
                let kind = match contract::text(collection, "CollectionType").map(str::trim) {
                    Some("Phrase") => MarkKind::Phrase,
                    Some("Word") => MarkKind::Word,
                    Some("Phoneme") => MarkKind::Phoneme,
                    _ => MarkKind::Generic,
                };
                let marks = contract::field(collection, "Marks")
                    .map(|marks| {
                        marks
                            .children("anyType")
                            .map(|mark| {
                                Ok(Mark {
                                    start: values::time(mark, "StartTime")?,
                                    duration: values::time(mark, "Duration")?,
                                    text: contract::text(mark, "Text")
                                        .unwrap_or_default()
                                        .to_string(),
                                })
                            })
                            .collect::<Result<Vec<_>, BadValue>>()
                    })
                    .transpose()
                    .map_err(|error| field_error(path, error))?
                    .unwrap_or_default();
                Ok(Marks {
                    id: contract::text(collection, "Id")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    name: contract::text(collection, "Name")
                        .unwrap_or("Marks")
                        .trim()
                        .to_string(),
                    kind,
                    marks,
                })
            })
            .collect();
    }
    // Versions 2 to 4: bare start times, each 450 ms long.
    let Some(legacy) = contract::field(root, "MarkCollections") else {
        return Ok(Vec::new());
    };
    legacy
        .children("MarkCollection")
        .map(|collection| {
            let marks = contract::field(collection, "Marks")
                .map(|marks| {
                    marks
                        .children("duration")
                        .map(|mark| {
                            values::duration(&mark.text)
                                .map(|start| Mark {
                                    start,
                                    duration: Duration::from_millis(450),
                                    text: String::new(),
                                })
                                .ok_or_else(|| {
                                    invalid(path, format!("a mark at {} is not a time", mark.text))
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?
                .unwrap_or_default();
            Ok(Marks {
                id: contract::text(collection, "Id")
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                name: contract::text(collection, "Name")
                    .unwrap_or("Marks")
                    .trim()
                    .to_string(),
                kind: MarkKind::Generic,
                marks,
            })
        })
        .collect()
}
