//! Editable xLights sequences. Model names use the exact IDs assigned by
//! the layout builder, including groups and names that normalize identically.
use crate::{
    Drop, FileReader, ImportError, VixenSequenceReport as Report,
    show::Media,
    vixen::sequence::{
        MappedSequence,
        clip::{ClipSpec, Value},
        tim::Layer,
        values::solid,
    },
    xml::{self, Element},
};
use camino::Utf8Path;
use donder_language::{
    DonderDuration, DonderTime, TargetScope,
    values::{Color, Identifier},
};
use donder_model::{FixtureId, Mark, MarkCollection, MarkCollectionId};
use donder_project_io::ProjectSession;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Duration,
};

fn error(why: &str) -> ImportError {
    ImportError::Sequence(format!("Invalid xLights sequence: {why}"))
}

fn setting<'a>(element: &'a Element, key: &str, table: &[&'a str]) -> Result<&'a str, ImportError> {
    let Some(id) = element.attribute(key) else {
        return Ok("");
    };
    id.parse::<usize>()
        .ok()
        .and_then(|i| table.get(i).copied())
        .ok_or_else(|| error("invalid effect or palette index"))
}

fn effect(name: &str) -> Option<&'static str> {
    Some(match name {
        "On" => "On",
        "Color Wash" => "ColorWash",
        "Single Strand" => "SingleStrand",
        "Pinwheel" => "Pinwheel",
        "Shockwave" => "Shockwave",
        "Galaxy" => "Galaxy",
        "Wave" => "Wave",
        "Morph" => "Morph",
        "Ripple" => "Ripple",
        "Lightning" => "Lightning",
        "Spirals" => "Spirals",
        "Shape" => "Shape",
        "Meteors" => "Meteors",
        "Garlands" => "Garlands",
        "Fan" => "Fan",
        "Bars" => "Bars",
        "Twinkle" => "Twinkle",
        "Fire" => "Fire",
        "Butterfly" => "Butterfly",
        _ => return None,
    })
}

fn parameters(
    settings: &str,
    palette: &str,
    inline: &str,
    kind: &str,
    report: &mut Report,
) -> Vec<(&'static str, Value)> {
    let fields: BTreeMap<_, _> = [settings, palette, inline]
        .into_iter()
        .flat_map(|s| s.split(','))
        .filter_map(|s| s.trim().split_once('='))
        .collect();
    let mut colors = Vec::new();
    for i in 1..=8 {
        let enabled = fields.get(format!("C_CHECKBOX_Palette{i}").as_str());
        if enabled != Some(&"1") {
            continue;
        }
        if let Some(color) = fields
            .get(format!("C_BUTTON_Palette{i}").as_str())
            .and_then(|s| Color::from_hex(s))
        {
            colors.push(solid(color));
        } else {
            report.approximate(kind, "non-solid palette entry omitted");
        }
    }
    if colors.is_empty() {
        colors.push(solid(Color::from_bytes([255; 3])));
        report.approximate(kind, "no usable palette color, using white");
    }
    let mut params = vec![
        ("colors", Value::Gradients(colors)),
        ("tint", Value::Gradient(solid(Color::from_bytes([255; 3])))),
    ];
    // Required curve parameters use normalized values. Constant sliders
    // become flat curves, including when the source omitted its defaults.
    let flat = |v: f64| {
        Value::Curve(
            crate::vixen::sequence::values::VixenCurve::flat(v.clamp(0., 100.)).normalized(),
        )
    };
    let defaults: &[(&str, f64)] = match kind {
        "Shockwave" => &[("center_x", 50.), ("center_y", 50.)],
        "Pinwheel" => &[("arm_size", 25.), ("thickness", 42.), ("speed", 20.)],
        "Spirals" => &[("rotation", 50.), ("thickness", 50.)],
        "Shape" => &[("shapes", 4.)],
        "Meteors" => &[("speed", 20.)],
        "Fan" => &[
            ("center_x", 50.),
            ("center_y", 50.),
            ("start_radius", 0.),
            ("end_radius", 4.),
        ],
        "Twinkle" => &[("density", 10.)],
        _ => &[],
    };
    for &(key, value) in defaults {
        params.push((key, flat(value)));
    }

    for (key, text) in fields {
        let numeric = |factor: f64| {
            text.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(|n| Value::Float(n * factor))
        };
        let flag = || match text {
            "1" => Some(Value::Bool(true)),
            "0" => Some(Value::Bool(false)),
            _ => None,
        };
        let (param, value) = match (kind, key) {
            (_, "C_SLIDER_Brightness") => ("brightness", numeric(0.01)),
            (_, "T_TEXTCTRL_Fadein") => ("fade_in", numeric(1.0)),
            (_, "T_TEXTCTRL_Fadeout") => ("fade_out", numeric(1.0)),
            ("On", "E_TEXTCTRL_Eff_On_Start" | "E_SLIDER_Eff_On_Start") => {
                ("start_level", numeric(0.01))
            }
            ("On", "E_TEXTCTRL_Eff_On_End" | "E_SLIDER_Eff_On_End") => ("end_level", numeric(0.01)),
            ("On", "E_TEXTCTRL_Eff_On_Cycles")
            | ("ColorWash", "E_TEXTCTRL_ColorWash_Cycles")
            | ("Bars", "E_TEXTCTRL_Bars_Cycles")
            | ("Ripple", "E_TEXTCTRL_Ripple_Cycles") => ("cycles", numeric(1.0)),
            ("On", "E_CHECKBOX_On_Shimmer") | ("ColorWash", "E_CHECKBOX_ColorWash_Shimmer") => {
                ("shimmer", flag())
            }
            ("ColorWash", "E_CHECKBOX_ColorWash_HFade") => ("horizontal_fade", flag()),
            ("ColorWash", "E_CHECKBOX_ColorWash_VFade") => ("vertical_fade", flag()),
            ("Pinwheel", "E_SLIDER_Pinwheel_Speed") | ("Meteors", "E_SLIDER_Meteors_Speed") => {
                ("speed", text.parse::<f64>().ok().map(|v| flat(v * 2.)))
            }
            ("Pinwheel", "E_SLIDER_Pinwheel_Thickness")
            | ("Spirals", "E_SLIDER_Spirals_Thickness") => {
                ("thickness", text.parse().ok().map(flat))
            }
            ("Pinwheel", "E_SLIDER_Pinwheel_ArmSize") => {
                ("arm_size", text.parse::<f64>().ok().map(|v| flat(v / 4.)))
            }
            ("Twinkle", "E_SLIDER_Twinkle_Count") => (
                "density",
                text.parse::<f64>().ok().map(|v| flat((v - 2.) / 0.98)),
            ),
            ("Pinwheel", "E_SLIDER_Pinwheel_Arms") => ("arms", numeric(1.0)),
            ("Pinwheel", "E_SLIDER_Pinwheel_Twist") => ("twist", numeric(1.0)),
            ("Bars", "E_SLIDER_Bars_BarCount") => ("repeats", numeric(1.0)),
            ("Bars", "E_CHECKBOX_Bars_3D") | ("Ripple", "E_CHECKBOX_Ripple3D") => {
                ("three_d", flag())
            }
            ("Bars", "E_CHECKBOX_Bars_Highlight") => {
                report.approximate(kind, "bar highlight");
                continue;
            }
            ("Shockwave", "E_SLIDER_Shockwave_CenterX") => {
                ("center_x", text.parse().ok().map(flat))
            }
            ("Shockwave", "E_SLIDER_Shockwave_CenterY") => {
                ("center_y", text.parse().ok().map(flat))
            }
            ("Shockwave", "E_SLIDER_Shockwave_Start_Radius") => ("start_radius", numeric(1.0)),
            ("Shockwave", "E_SLIDER_Shockwave_End_Radius") => ("end_radius", numeric(1.0)),
            ("Shockwave", "E_SLIDER_Shockwave_Start_Width") => ("start_width", numeric(1.0)),
            ("Shockwave", "E_SLIDER_Shockwave_End_Width") => ("end_width", numeric(1.0)),
            ("Shockwave", "E_SLIDER_Shockwave_Accel") => ("acceleration", numeric(1.0)),
            ("Shockwave", "E_CHECKBOX_Shockwave_Blend_Edges") => ("blend_edges", flag()),
            ("Twinkle", "E_SLIDER_Twinkle_Steps") => ("steps", numeric(1.0)),
            ("Fire", "E_SLIDER_Fire_Height") => ("height", numeric(1.0)),
            ("Fire", "E_SLIDER_Fire_HueShift") => ("hue_shift", numeric(1.0)),
            ("Meteors", "E_SLIDER_Meteors_Count") => ("amount", numeric(1.0)),
            ("Meteors", "E_SLIDER_Meteors_Length") => ("length", numeric(1.0)),
            ("SingleStrand", "E_SLIDER_Number_Chases") => ("chases", numeric(1.0)),
            ("SingleStrand", "E_SLIDER_Color_Mix1") => ("chase_size", numeric(1.0)),
            _ if key.starts_with("C_BUTTON_Palette") || key.starts_with("C_CHECKBOX_Palette") => {
                continue;
            }
            _ => {
                report.approximate(kind, key);
                continue;
            }
        };
        if let Some(value) = value {
            params.retain(|(key, _)| *key != param);
            params.push((param, value));
        } else {
            report.unreadable(kind, key, text);
        }
    }
    params
}

pub(crate) fn import(
    session: &mut ProjectSession,
    reader: &dyn FileReader,
    path: &Utf8Path,
    name: Identifier,
    targets: &HashMap<String, FixtureId>,
    media: &mut Media,
) -> Result<Report, ImportError> {
    let root = xml::read_file_from(reader, path)?;
    if root.name != "xsequence" {
        return Err(error("missing xsequence"));
    }
    let head = root.child("head").ok_or_else(|| error("missing head"))?;
    let max_seconds = f64::from(u32::MAX) / f64::from(donder_language::time::MICROS_PER_SECOND);
    let seconds = head
        .child("sequenceDuration")
        .and_then(|d| d.text.trim().parse::<f64>().ok())
        .filter(|s| *s > 0.0 && *s <= max_seconds)
        .ok_or_else(|| error("invalid duration"))?;
    let length = Duration::from_millis((seconds * 1000.).round() as u64);
    let millis = |node: &Element, field: &str| {
        node.attribute(field)
            .and_then(|s| s.parse::<u64>().ok())
            .map(Duration::from_millis)
            .ok_or_else(|| error("expected millisecond timing"))
    };
    let table = |section: &str| {
        root.child(section)
            .into_iter()
            .flat_map(|v| &v.children)
            .map(|v| v.text.as_str())
            .collect::<Vec<_>>()
    };
    let palettes = table("ColorPalettes");
    let settings = table("EffectDB");
    let mut result = MappedSequence {
        source: "xLights",
        effects: "effects/xlights.donder",
        length,
        marks: vec![],
        layers: vec![],
        layer_clips: vec![],
        audio: None,
        report: Report::default(),
    };
    let mut mark_names = HashSet::new();

    for row in root
        .child("ElementEffects")
        .ok_or_else(|| error("missing ElementEffects"))?
        .children("Element")
    {
        let model = row.attribute("name").unwrap_or_default();
        if row.attribute("type") == Some("timing") {
            let mut tracks = Vec::new();
            if let Some(fixed) = row.attribute("fixed") {
                let interval = fixed
                    .parse::<u64>()
                    .ok()
                    .filter(|i| *i > 0 && length.as_millis() / u128::from(*i) <= 100_000)
                    .ok_or_else(|| error("invalid timing interval"))?;
                let mut times = vec![];
                let mut time = Duration::ZERO;
                while time < length {
                    let duration = Duration::from_millis(interval).min(length - time);
                    times.push(Mark {
                        time: DonderTime(time),
                        duration: DonderDuration(duration),
                        label: None,
                    });
                    time += duration;
                }
                tracks.push(times);
            } else {
                for layer in row.children("EffectLayer") {
                    let mut times = Vec::new();
                    for mark in layer.children("Effect") {
                        let start = millis(mark, "startTime")?;
                        let end = millis(mark, "endTime")?.min(length);
                        if start < length && start <= end {
                            times.push(Mark {
                                time: DonderTime(start),
                                duration: DonderDuration(end - start),
                                label: mark
                                    .attribute("label")
                                    .filter(|t| !t.is_empty())
                                    .map(str::to_string),
                            });
                        }
                    }
                    tracks.push(times);
                }
            }
            for marks in tracks {
                let label = donder_language::unique_name(
                    donder_language::object_name(model).as_str(),
                    |s| mark_names.contains(s),
                );
                mark_names.insert(label.as_str().to_owned());
                result.marks.push(MarkCollection {
                    id: MarkCollectionId(result.marks.len() as u32),
                    name: label,
                    description: Some(format!("xLights timing track {model}")),
                    display_color: Color::from_bytes([56, 189, 248]),
                    marks,
                });
            }
            continue;
        }
        let mut layer_index = 0;
        for layer in &row.children {
            let target = match layer.name.as_str() {
                "EffectLayer" => model.to_owned(),
                "SubModel" => format!("{model}/{}", layer.attribute("name").unwrap_or_default()),
                other => {
                    *result
                        .report
                        .dropped
                        .entry((other.to_owned(), Drop::NotMapped))
                        .or_default() += 1;
                    continue;
                }
            };
            let layers = if layer.name == "SubModel" {
                layer.children("EffectLayer").collect()
            } else {
                vec![layer]
            };
            for (index, sub) in layers.into_iter().enumerate() {
                let track = if layer.name == "EffectLayer" {
                    layer_index += 1;
                    layer_index - 1
                } else {
                    index
                };
                let mut clips = Vec::new();
                for item in sub.children("Effect") {
                    let original = item.attribute("name").unwrap_or_default();
                    let start = millis(item, "startTime")?;
                    let end = millis(item, "endTime")?.min(length);
                    let dropped = if end <= start {
                        Some(Drop::Empty)
                    } else if !targets.contains_key(&target) {
                        Some(Drop::Unplaced(format!("no imported model {target}")))
                    } else if effect(original).is_none() {
                        Some(Drop::NotMapped)
                    } else {
                        None
                    };
                    if let Some(why) = dropped {
                        *result
                            .report
                            .dropped
                            .entry((original.to_owned(), why))
                            .or_default() += 1;
                        continue;
                    }
                    let Some(kind) = effect(original) else {
                        continue;
                    };
                    let params = parameters(
                        setting(item, "ref", &settings)?,
                        setting(item, "palette", &palettes)?,
                        &item.text,
                        kind,
                        &mut result.report,
                    );
                    clips.push((
                        ClipSpec {
                            effect: kind,
                            target: targets[&target],
                            scope: TargetScope::WholeTarget,
                            start,
                            duration: end - start,
                            params,
                        },
                        original.to_owned(),
                    ));
                    *result.report.played.entry(original.to_owned()).or_default() += 1;
                }
                if !clips.is_empty() {
                    while result.layers.len() <= track {
                        result.layers.push(Layer {
                            name: format!("layer_{}", result.layers.len() + 1),
                            filter: None,
                        });
                        result.layer_clips.push(Vec::new());
                    }
                    result.layer_clips[track].extend(clips);
                }
            }
        }
    }
    result.report.mark_collections = result.marks.len();
    if result.layer_clips.is_empty() && !result.report.dropped.is_empty() {
        return Err(ImportError::Sequence(format!(
            "No supported effects target this layout. {}",
            result.report
        )));
    }
    result.report.approximate(
        "xLights",
        "Donder effect patterns and highest-value layer mixing",
    );
    if let Some(song) = head
        .child("mediaFile")
        .map(|e| e.text.trim())
        .filter(|s| !s.is_empty())
    {
        result.audio = media.song(
            session.source().project_root(),
            path.parent().unwrap_or(Utf8Path::new("")),
            song,
            &mut result.report,
        )?;
    }
    result.install(session, path, name)
}
