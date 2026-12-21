//! Model::SetFromXml and the model-specific InitModel functions place
//! nodes independently of controller availability. Keep the original names
//! for starts, submodels and groups until all links have been resolved.
use crate::{
    Error, Options, Report,
    setup::{Patch, Setup},
    xml::{self, Node},
};
use donder_model::data::Encoding;
use donder_project_io::ProjectSession;
use glam::{DQuat, DVec3};
use std::{collections::BTreeMap, path::Path};
mod grid;
mod groups;
mod models;
mod network;
#[cfg(test)]
mod tests;

pub(super) fn number(n: &Node, key: &str, default: f64) -> Result<f64, Error> {
    let Some(s) = n.attr(key).filter(|s| !s.is_empty()) else {
        return Ok(default);
    };
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| Error(format!("invalid {key}: {s}")))
}
pub(super) fn count(n: &Node, key: &str, default: usize) -> Result<usize, Error> {
    // XmlDeserializingModelFactory::ReadPositiveAttrWithParmFallback.
    let kind = n.attr("DisplayAs").unwrap_or("");
    let params = match kind {
        "Arches" => ["NumArches", "NodesPerArch", "LightsPerNode"],
        "Candy Canes" => ["NumCanes", "NodesPerCane", "LightsPerNode"],
        "Spinner" => ["NumStrings", "NodesPerArm", "ArmsPerString"],
        "Star" => ["NumStrings", "NodesPerString", "StarPoints"],
        "Circle" => ["NumStrings", "NodesPerString", "centerPercent"],
        "Window Frame" => ["TopNodes", "SideNodes", "BottomNodes"],
        "Single Line" | "Poly Line" | "Wreath" => ["NumStrings", "NodesPerString", "LightsPerNode"],
        _ => ["NumStrings", "NodesPerString", "StrandsPerString"],
    };
    let named = match key {
        "parm1" => params[0],
        "parm2" => params[1],
        "parm3" => params[2],
        _ => key,
    };
    let key = if n.attr(named).is_some() { named } else { key };
    let v = number(n, key, default as f64)?;
    if !(0.0..=1_000_000.).contains(&v) || v.fract() != 0. {
        return Err(Error(format!("invalid {key} count")));
    }
    Ok(v as usize)
}
fn vec3(n: &Node, [x, y, z]: [&str; 3], default: f64) -> Result<DVec3, Error> {
    Ok(DVec3::new(
        number(n, x, default)?,
        number(n, y, default)?,
        number(n, z, default)?,
    ))
}
fn origin(n: &Node) -> Result<DVec3, Error> {
    vec3(n, ["WorldPosX", "WorldPosY", "WorldPosZ"], 0.)
}
fn span(n: &Node) -> Result<DVec3, Error> {
    vec3(n, ["X2", "Y2", "Z2"], 0.)
}

// BoxedScreenLocation::TranslatePoint
pub(super) fn boxed(n: &Node, mut local: Vec<DVec3>) -> Result<Vec<DVec3>, Error> {
    let xyz = origin(n)?;
    let scale = vec3(n, ["ScaleX", "ScaleY", "ScaleZ"], 1.)?;
    let [x, y, z] = vec3(n, ["RotateX", "RotateY", "RotateZ"], 0.)?
        .to_array()
        .map(f64::to_radians);
    let rotation =
        DQuat::from_rotation_z(z) * DQuat::from_rotation_y(y) * DQuat::from_rotation_x(x);
    for p in &mut local {
        *p = xyz + rotation * (*p * scale);
    }
    Ok(local)
}
fn string_type(n: &Node) -> Result<Encoding, Error> {
    let kind = n.attr("StringType").unwrap_or("RGB Nodes");
    let Some(order) = kind.strip_suffix(" Nodes") else {
        return Err(Error(format!("unsupported string type {kind}")));
    };
    let bytes = order
        .bytes()
        .map(|c| match c {
            b'R' => 0,
            b'G' => 1,
            b'B' => 2,
            b'W' => 3,
            _ => -1,
        })
        .collect::<Vec<_>>();
    if (0..bytes.len() as i64).all(|c| bytes.contains(&c)) {
        match *bytes.as_slice() {
            [r, g, b] => return Ok(Encoding::Rgb { order: (r, g, b) }),
            [r, g, b, w] => {
                return Ok(Encoding::Rgbw {
                    order: (r, g, b, w),
                });
            }
            _ => {}
        }
    }
    Err(Error(format!("unsupported string type {kind}")))
}
fn settings(n: &Node, name: &str) -> Result<Patch, Error> {
    for k in n.attrs.keys() {
        if n.attr("DisplayAs") == Some("Poly Line")
            && ["Seg", "Corner"].iter().any(|prefix| {
                k.strip_prefix(prefix)
                    .is_some_and(|i| i.parse::<u32>().is_ok())
            })
        {
            continue;
        }
        match k.as_str() {
            // Node placement, wiring, dimming, and preview membership.
            "name"
            | "DisplayAs"
            | "StringType"
            | "StartSide"
            | "Dir"
            | "parm1"
            | "parm2"
            | "parm3"
            | "LayoutGroup"
            | "StartChannel"
            | "Active"
            | "ShadowModelFor"
            | "Advanced"
            | "RGBWHandling"
            | "ModelBrightness"
            | "Controller"
            | "ScaleX"
            | "ScaleY"
            | "ScaleZ"
            | "RotateX"
            | "RotateY"
            | "RotateZ"
            | "WorldPosX"
            | "WorldPosY"
            | "WorldPosZ"
            | "X2"
            | "Y2"
            | "Z2"
            | "NumPoints"
            | "PointData"
            | "cPointData"
            | "CustomModel"
            | "Depth"
            | "Height"
            | "Angle"
            | "AlternateNodes"
            | "TreeSpiralRotations"
            | "TreeBottomTopRatio"
            | "InsideOut"
            | "Rotation"
            | "StarStartLocation"
            | "LayerSizes"
            | "StarRatio"
            | "StartAngle"
            | "Hollow"
            | "ZigZag"
            | "Arc"
            | "Gap"
            | "DropPattern"
            | "PolyStrings"
            | "MultiStrings"
            | "NumStrings"
            | "NodesPerString"
            | "StrandsPerString"
            | "NumArches"
            | "NodesPerArch"
            | "LightsPerNode"
            | "NumCanes"
            | "NodesPerCane"
            | "NodesPerArm"
            | "ArmsPerString"
            | "TopNodes"
            | "SideNodes"
            | "BottomNodes"
            | "StarPoints"
            | "centerPercent"
            | "Vertical"
            | "NoZig"
            | "TreeDegrees"
            | "TreeType"
            | "TreeRotation"
            | "TreePerspective"
            | "StrandDir"
            | "exportFirstStrand"
            | "StartLatitude"
            | "EndLatitude"
            | "Degrees"
            | "ArchesSkew"
            | "arc"
            | "starSizes"
            | "circleSizes"
            | "CandyCaneReverse"
            | "CandyCaneSticks"
            | "CandyCaneSkew"
            | "ModelHeight"
            | "starCenterPercent"
            | "CandyCaneHeight"
            | "Alternate"
            | "CustomWidth"
            | "CustomHeight" => {}
            // Display, naming and controller upload metadata.
            "Antialias"
            | "PixelSize"
            | "Transparency"
            | "BlackTransparency"
            | "versionNumber"
            | "StrandNames"
            | "NodeNames"
            | "PixelCount"
            | "PixelType"
            | "PixelSpacing"
            | "Description"
            | "Locked"
            | "FromBase"
            | "ControllerName"
            | "ModelChain"
            | "ModelBrightnessOverride"
            | "TagColour"
            | "TagColor"
            | "ModelSize"
            | "LowDefinition"
            | "Selected" => {}
            _ => return Err(Error(format!("unknown model attribute {k}"))),
        }
    }
    if matches!(n.attr("Active"), Some("0" | "false")) {
        return Err(Error("inactive model".into()));
    }
    if n.attr("ShadowModelFor").is_some_and(|s| !s.is_empty()) {
        return Err(Error("shadow model".into()));
    }
    if !matches!(
        n.attr("LayoutGroup"),
        Some("Default" | "All Previews" | "All")
    ) {
        return Err(Error("different preview".into()));
    }
    if matches!(n.attr("Advanced"), Some("1" | "true")) {
        return Err(Error("individual string start channels".into()));
    }
    if n.attr("StartChannel")
        .and_then(|s| s.strip_prefix(['@', '>', '<']))
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(other, _)| other == name)
    {
        return Err(Error("self-referencing start channel".into()));
    }
    let encoding = string_type(n)?;
    if matches!(encoding, Encoding::Rgbw { .. })
        && n.attr("RGBWHandling").is_some_and(|s| s != "R=G=B -> W")
    {
        return Err(Error("unsupported RGBW handling".into()));
    }
    let mut brightness = number(n, "ModelBrightness", 0.)?;
    let mut gamma = 1.;
    for child in &n.children {
        match child.name.as_str() {
            "ControllerConnection" => {
                if count(child, "ts", 1)? > 1 {
                    return Err(Error("multiple smart receiver strings".into()));
                }
            }
            "faceInfo" | "stateInfo" | "subModel" | "Aliases" | "dimensions" => {}
            "dimmingCurve" => {
                let Some(curve) = child.child("all").filter(|_| child.children.len() == 1) else {
                    return Err(Error("separate dimming curves".into()));
                };
                if curve.attr("filename").is_some_and(|s| !s.is_empty()) {
                    return Err(Error("dimming curve file".into()));
                }
                brightness = number(curve, "brightness", 0.)?;
                gamma = number(curve, "gamma", 1.)?;
            }
            t => return Err(Error(format!("unknown child {t}"))),
        }
    }
    if gamma <= 0. || !(-100.0..=100.).contains(&brightness) {
        return Err(Error("invalid dimming".into()));
    }
    Ok(Patch {
        bank: 0,
        channel: 0,
        encoding,
        gamma: gamma as f32,
        brightness: ((brightness + 100.) / 100.).min(1.) as f32,
    })
}

fn positions(n: &Node) -> Result<Vec<DVec3>, Error> {
    let kind = n.attr("DisplayAs").unwrap_or("");
    if kind == "Sphere" || kind.starts_with("Tree") || kind.ends_with("Matrix") {
        grid::points(n)
    } else {
        models::points(n, kind)
    }
}

// RulerObject::Measure. The last ruler is the active one.
fn ruler(source: &Node) -> Result<Option<f64>, Error> {
    let Some(n) = source
        .descendants()
        .filter(|x| x.attr("DisplayAs") == Some("Ruler"))
        .last()
    else {
        return Ok(None);
    };
    let unit = match n.attr("Units") {
        None | Some("0" | "m") => 1.,
        Some("1" | "cm") => 0.01,
        Some("2" | "mm") => 0.001,
        Some("5" | "in") => 0.0254,
        Some("4" | "ft") => 0.3048,
        Some("3" | "yds") => 0.9144,
        _ => return Err(Error("Unknown ruler unit. Provide --pixel-spacing".into())),
    };
    Ok(Some(unit * number(n, "Length", 1.)? / span(n)?.length()))
}

pub(super) fn import(
    session: &mut ProjectSession,
    folder: &Path,
    options: &Options,
    spacing: f64,
) -> Result<Report, Error> {
    if options.preview.is_some() {
        return Err(Error("--preview applies only to Vixen profiles".into()));
    }
    let source = xml::read(&folder.join("xlights_rgbeffects.xml"))?;
    let outputs = xml::read(&folder.join("xlights_networks.xml"))?;
    let mut setup = Setup::default();
    let network = network::Network::read(&outputs, &mut setup)?;
    let ruler = if options.pixel_spacing.is_none() {
        ruler(&source)?
    } else {
        None
    };
    let mut models = BTreeMap::new();
    let mut candidates = Vec::new();
    let Some(items) = source.child("models") else {
        return Err(Error("No xLights models section".into()));
    };
    for n in items.children.iter().filter(|n| n.name == "model") {
        let name = n
            .attr("name")
            .ok_or_else(|| Error("Missing model name".into()))?;
        let points = positions(n);
        let channels = points.as_ref().ok().and_then(|p| {
            let width = match string_type(n) {
                Ok(Encoding::Rgb { .. }) => 3,
                Ok(Encoding::Rgbw { .. }) => 4,
                _ if n.attr("StringType")?.starts_with("Single Color") => 1,
                _ => return None,
            };
            p.len().checked_mul(width)
        });
        if models.insert(name, (n, channels)).is_some() {
            return Err(Error(format!("Repeated model name {name}")));
        }
        let candidate = settings(n, name).and_then(|patch| Ok((patch, points?)));
        match candidate {
            Err(e) => setup.report.messages.push(format!("{name} omitted: {e}")),
            Ok((patch, p)) if !p.is_empty() && p.len() <= 1_000_000 => {
                candidates.push((n, name, patch, p))
            }
            Ok(_) => setup
                .report
                .messages
                .push(format!("{name} omitted: invalid light count")),
        }
    }
    let scale = ruler.unwrap_or_else(|| {
        crate::setup::inferred_scale(spacing, candidates.iter().map(|(_, _, _, p)| p.as_slice()))
    });
    let mut ranges: BTreeMap<usize, (usize, &str)> = BTreeMap::new();
    let mut groups = groups::Groups::default();
    for (n, name, patch, points) in candidates {
        let start = network.resolve(name, &models);
        let channels = start.and_then(|start| network.patch(start, points.len(), &patch));
        if let (Some(at), Some(_)) = (start, &channels) {
            let end = at + points.len() * patch.width();
            if let Some((_, (other, earlier))) = ranges.range(..end).next_back()
                && *other > at
            {
                setup.report.messages.push(format!(
                    "{name} omitted: channels already used by {earlier}"
                ));
                continue;
            }
            ranges.insert(at, (end, name));
        } else {
            let expr = n.attr("StartChannel").unwrap_or("1");
            let reason = if start.is_none() {
                "unresolved start channel"
            } else {
                "no continuous controller output"
            };
            setup
                .report
                .messages
                .push(format!("{name} unpatched: {reason} for {expr}"));
        }
        groups.model(&mut setup, n, name, points, channels);
    }
    groups.finish(&mut setup, &source);
    setup.install(session, scale)
}
