//! Vixen's Lip Sync: a mouth that shows each phoneme of a phoneme mark
//! collection, or one phoneme throughout. Face mapping lights the elements
//! whose Face property ticks the phoneme, in their color: a Set Level clip
//! per element and phoneme stretch. Image mapping shows the map's picture of
//! the phoneme: a Picture clip per stretch. The profile's element Face
//! properties and its lip sync map library are read once per profile.

use super::picture;
use super::text::{self, windowed};
use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::tim::MarkKind;
use crate::vixen::sequence::values::{self, VixenCurve, WHITE};
use crate::xml::{self, Element};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::values::Color;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const FACE_PROPERTY: &str = "eda73851-8350-4d3f-9df2-0d3b34e70bb6";
const MAP_LIBRARY: &str = "a475c535-73fa-4d31-a1bc-ed2b50ad21cf";
/// Gaps between marks longer than this show REST.
const GAP: Duration = Duration::from_millis(10);

const PHONEMES: [&str; 11] = [
    "AI", "E", "O", "U", "FV", "L", "MBP", "WQ", "ETC", "REST", "Unknown",
];

/// An element's Face property.
struct Face {
    /// The phonemes it lights for, upper case.
    phonemes: HashSet<String>,
    outlines: bool,
    eyes_open: bool,
    eyes_closed: bool,
    color: Color,
}

/// A map of the lip sync map library.
struct Map {
    name: String,
    matrix: bool,
    strings_are_rows: bool,
    default: bool,
}

#[derive(Default)]
struct Profile {
    /// Face properties by element node id.
    faces: HashMap<String, Face>,
    maps: Vec<Map>,
}

fn property_ids(node: &Element, out: &mut HashMap<String, String>) {
    let id = node
        .attribute("id")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    for property in node
        .children("Properties")
        .flat_map(|properties| properties.children("Property"))
    {
        if property
            .attribute("typeId")
            .is_some_and(|ty| ty.trim().eq_ignore_ascii_case(FACE_PROPERTY))
            && let Some(instance) = property.attribute("instanceId")
        {
            out.insert(instance.trim().to_ascii_lowercase(), id.clone());
        }
    }
    for child in node.children("Node") {
        property_ids(child, out);
    }
}

fn read_profile(profile: &Utf8Path) -> Profile {
    let mut read = Profile::default();
    let data = profile.join("SystemData");
    let Ok(config) = xml::read_file(&data.join("SystemConfig.xml")) else {
        return read;
    };
    let mut instances = HashMap::new();
    for node in config
        .children("Nodes")
        .flat_map(|nodes| nodes.children("Node"))
    {
        property_ids(node, &mut instances);
    }
    let modules = xml::read_kept(&data.join("ModuleStore.xml"), |element| {
        element.name == "Module"
            && element.attribute("moduleType").is_some_and(|ty| {
                ty.eq_ignore_ascii_case(FACE_PROPERTY) || ty.eq_ignore_ascii_case(MAP_LIBRARY)
            })
    })
    .unwrap_or_default();
    for module in &modules {
        let ty = module
            .attribute("moduleType")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let instance = module
            .attribute("moduleInstance")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let Some(body) = module.children.first() else {
            continue;
        };
        if ty == FACE_PROPERTY {
            let Some(node) = instances.get(&instance) else {
                continue;
            };
            let pairs = |name: &str| -> Vec<(String, bool)> {
                contract::field(body, name)
                    .map(|list| {
                        list.children
                            .iter()
                            .filter_map(|pair| {
                                Some((
                                    contract::text(pair, "Key")?.trim().to_string(),
                                    contract::text(pair, "Value")?.trim() == "true",
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let components: HashMap<String, bool> = pairs("FaceComponents").into_iter().collect();
            let on = |name: &str| components.get(name).copied().unwrap_or(false);
            read.faces.insert(
                node.clone(),
                Face {
                    phonemes: pairs("PhonemeList")
                        .into_iter()
                        .filter(|(_, on)| *on)
                        .map(|(name, _)| name.to_uppercase())
                        .collect(),
                    outlines: on("Outlines"),
                    eyes_open: on("EyesOpen"),
                    eyes_closed: on("EyesClosed"),
                    color: values::drawing_color(body, "DefaultColor").unwrap_or(WHITE),
                },
            );
        } else if let Some(library) = contract::field(body, "_library") {
            for pair in &library.children {
                let Some(value) = contract::field(pair, "Value") else {
                    continue;
                };
                let flag = |name: &str| {
                    contract::text(value, name).is_some_and(|text| text.trim() == "true")
                };
                read.maps.push(Map {
                    name: contract::text(pair, "Key").unwrap_or_default().to_string(),
                    matrix: flag("IsMatrix"),
                    strings_are_rows: flag("StringsAreRows"),
                    default: flag("IsDefaultMapping"),
                });
            }
        }
    }
    read
}

fn profile(path: &Utf8Path) -> Arc<Profile> {
    static PROFILES: OnceLock<Mutex<HashMap<Utf8PathBuf, Arc<Profile>>>> = OnceLock::new();
    let profiles = PROFILES.get_or_init(Default::default);
    let mut profiles = profiles
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    profiles
        .entry(path.to_owned())
        .or_insert_with(|| Arc::new(read_profile(path)))
        .clone()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eyes {
    Off,
    Open,
    Closed,
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let static_phoneme = cx.choice("StaticPhoneme", "REST", |text| {
        PHONEMES.iter().find(|name| **name == text).copied()
    });
    let mapping = cx.text("PhonemeMapping").unwrap_or_default().to_string();
    let mut faces = cx.choice("MappingType", true, |text| match text {
        "Map" => Some(false),
        "FaceDefinition" => Some(true),
        _ => None,
    });
    // LyricData is the timeline's caption only.
    let _ = cx.text("LyricData");
    let mut orientation = cx.choice("Orientation", "Horizontal", text::orientation);
    let mut by_marks = cx.choice("LipSyncMode", true, |text| match text {
        "Phoneme" => Some(false),
        "MarkCollection" => Some(true),
        _ => None,
    });
    let mut scale_to_grid = cx.boolean("ScaleToGrid", true);
    let mut percent = cx.int("ScalePercent", 100);
    let y_curve = cx.curve("YOffsetCurve", VixenCurve::flat(50.0));
    let x_curve = cx.curve("XOffsetCurve", VixenCurve::flat(50.0));
    let marks_id = cx.text("MarkCollectionId").map(str::to_string);
    let mut level = cx.int("Level", 100);
    let show_outline = cx.boolean("ShowOutline", true);
    let allow_gaps = cx.boolean("AllowMarkGaps", false);
    let eyes = cx.choice("EyeMode", Eyes::Open, |text| match text {
        "Off" => Some(Eyes::Off),
        "Open" => Some(Eyes::Open),
        "Closed" => Some(Eyes::Closed),
        _ => None,
    });

    let library = profile(cx.profile);
    let named = library.maps.iter().find(|map| map.name == mapping);
    // Vixen's migrations of sequences saved before versions 5 and 6.
    if cx.version < 5
        && let Some(map) = named.filter(|map| map.matrix)
    {
        if level == 0 {
            level = 100;
        }
        if percent == 0 {
            percent = 100;
        }
        orientation = if map.strings_are_rows {
            "Horizontal"
        } else {
            "Vertical"
        };
        scale_to_grid = true;
    }
    if cx.version < 6 && !named.is_some_and(|map| map.matrix) {
        faces = true;
    }

    // The phoneme mark collection: the one named, or the first.
    let start = cx.node.start;
    let end = start + cx.node.duration;
    let collection = match marks_id
        .as_deref()
        .filter(|id| !id.trim().is_empty() && !id.starts_with("00000000-"))
    {
        Some(id) => cx.marks.get(id),
        None => cx
            .marks
            .values()
            .filter(|marks| marks.kind == MarkKind::Phoneme)
            .min_by_key(|marks| marks.id.0),
    };
    if !cx
        .marks
        .values()
        .any(|marks| marks.kind == MarkKind::Phoneme)
    {
        by_marks = false;
    }
    let mut stretches: Vec<(Duration, Duration, String)> = Vec::new();
    if by_marks {
        let Some(collection) = collection else {
            return Ok(Vec::new());
        };
        let mut at = start;
        for (mark_start, duration, label) in &collection.marks {
            let mark_end = *mark_start + *duration;
            if mark_end <= start || *mark_start > end {
                continue;
            }
            let (from, to) = ((*mark_start).max(start), mark_end.min(end));
            if !allow_gaps && from > at + GAP {
                stretches.push((at, from, "REST".into()));
            }
            stretches.push((from, to, label.trim().to_uppercase()));
            at = at.max(to);
        }
        if !allow_gaps && end > at + GAP {
            stretches.push((at, end, "REST".into()));
        }
    } else {
        stretches.push((start, end, static_phoneme.to_uppercase()));
    }
    stretches.retain(|(from, to, _)| to > from);

    let clip =
        |cx: &Context<'_>, target, effect, params, from: Duration, to: Duration| -> ClipSpec {
            let mut clip = cx.clip(target, effect, params);
            clip.start = from;
            clip.duration = to - from;
            clip
        };
    let mut clips = Vec::new();
    if faces {
        let node = cx.target_node().unwrap_or_default().to_string();
        let mut nodes = vec![node.clone()];
        let mut index = 0;
        while index < nodes.len() {
            let children: Vec<String> = cx.targets.children(&nodes[index]).to_vec();
            for child in children {
                if !nodes.contains(&child) {
                    nodes.push(child);
                }
            }
            index += 1;
        }
        for node in nodes {
            let Some(face) = library.faces.get(&node) else {
                continue;
            };
            let fixture = match cx.fixture(&node) {
                Ok(fixture) => fixture,
                Err(_) => {
                    let name = cx.targets.name(&node).to_string();
                    cx.approximate(&format!(
                        "Face element {name}: no fixture of the project, unlit"
                    ));
                    continue;
                }
            };
            let light = vec![
                ("light_color", Value::Color(face.color)),
                ("intensity", Value::Float(1.0)),
            ];
            let always = (face.outlines && show_outline)
                || (face.eyes_open && eyes == Eyes::Open)
                || (face.eyes_closed && eyes == Eyes::Closed);
            if always {
                clips.push(clip(cx, fixture, "SetLevel", light, start, end));
                continue;
            }
            // Neighbouring stretches of lit phonemes are one clip.
            let mut lit: Vec<(Duration, Duration)> = Vec::new();
            for (from, to, phoneme) in &stretches {
                if !face.phonemes.contains(phoneme) {
                    continue;
                }
                match lit.last_mut() {
                    Some(last) if last.1 == *from => last.1 = *to,
                    _ => lit.push((*from, *to)),
                }
            }
            for (from, to) in lit {
                clips.push(clip(cx, fixture, "SetLevel", light.clone(), from, to));
            }
        }
        return Ok(clips);
    }

    // Image mapping: the map's picture of each phoneme.
    let Some(map) = named
        .or_else(|| library.maps.iter().find(|map| map.default))
        .or_else(|| library.maps.first())
    else {
        cx.approximate("PhonemeMapping: the profile has no lip sync map; unlit");
        return Ok(Vec::new());
    };
    let map_name = map.name.clone();
    let grid = text::grid(cx, orientation);
    if x_curve.constant() != Some(50.0) || y_curve.constant() != Some(50.0) {
        cx.approximate("Image mapping offsets: shares of the grid, not of the grid and image");
    }
    let length = cx.node.duration.as_secs_f64();
    let mut images: HashMap<String, Option<(Value, u32)>> = HashMap::new();
    for (from, to, phoneme) in &stretches {
        if !images.contains_key(phoneme) {
            let found = picture::module_file(
                cx,
                &format!("LipSync/{map_name}"),
                &format!("{phoneme}.bmp"),
            );
            let image = found.and_then(|source| {
                let relative = picture::copy_image(
                    cx,
                    &source,
                    &format!("images/lipsync/{map_name}"),
                    phoneme,
                )?;
                picture::image(cx, &relative)
            });
            images.insert(phoneme.clone(), image);
        }
        let Some((image, native)) = images[phoneme].clone() else {
            continue;
        };
        let span = (
            (*from - start).as_secs_f64() / length,
            (*to - start).as_secs_f64() / length,
        );
        let params = vec![
            ("picture", image),
            ("native_size", Value::Float(f64::from(native))),
            (
                "fit",
                Value::Option(if scale_to_grid { "Fit" } else { "Scale" }),
            ),
            ("scale", Value::Float(percent as f64 / 100.0)),
            (
                "intensity",
                Value::Float(f64::from(level.clamp(0, 100) as i32) / 100.0),
            ),
            (
                "x_offset",
                windowed(&x_curve, span, |c| (c - 50.0) / 50.0, &[]),
            ),
            (
                "y_offset",
                windowed(&y_curve, span, |c| (c - 50.0) / 50.0, &[]),
            ),
            ("positioning", grid.positioning.clone()),
            ("gradient", Value::Gradient(values::solid(WHITE))),
        ];
        clips.push(clip(cx, target, "Picture", params, *from, *to));
    }
    Ok(clips)
}
