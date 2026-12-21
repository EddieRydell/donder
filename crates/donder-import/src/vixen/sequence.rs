//! The Vixen DataContract saves effect timing, settings, layer assignment
//! and targets in separate tables. Join by instance identity, never position.
mod assets;
mod effects;
mod layers;
mod mapping;
#[cfg(test)]
mod tests;

use crate::{
    Error, Options, Report, identifier,
    setup::Names,
    xml::{self, Node as Xml},
};
use donder_model::{
    Definition, Parameter, ResourceKind, Type,
    data::*,
    edit::{Edit, Item},
};
use donder_project_io::ProjectSession;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path as FilePath,
    sync::Arc,
};

fn bad(message: impl Into<String>) -> Error {
    Error(message.into())
}
fn guid(s: &str) -> String {
    s.trim().trim_matches(['{', '}']).to_ascii_lowercase()
}
fn typed(n: &Xml) -> &str {
    n.attr("type")
        .unwrap_or(&n.name)
        .rsplit(':')
        .next()
        .unwrap_or_default()
}
fn entries<'a>(n: &'a Xml, field: &str) -> &'a [Xml] {
    n.child(field).map_or(&[], |c| c.children.as_slice())
}
fn link(id: Id) -> Link {
    Link { id, member: None }
}
fn member(id: Id, name: &str) -> Link {
    Link {
        id,
        member: Some(MemberRef::Name(name.into())),
    }
}

// .NET serializes TimeSpan as an XML day/time duration. Keep all seven
// available fractional digits until the model rounds the playback clock.
fn duration(text: &str) -> Result<Duration, Error> {
    let issue = || bad(format!("Invalid Vixen time '{text}'"));
    let mut text = text.trim().strip_prefix('P').ok_or_else(issue)?;
    let mut total = 0u64;
    let mut any = false;
    for (suffix, factor) in [('D', 86400_u64), ('H', 3600), ('M', 60), ('S', 1)] {
        if suffix == 'H' && !text.is_empty() {
            text = text.strip_prefix('T').ok_or_else(issue)?;
        }
        let Some((number, rest)) = text.split_once(suffix) else {
            continue;
        };
        let (whole, sub) = number.split_once('.').unwrap_or((number, ""));
        let n = whole.parse::<u64>().map_err(|_| issue())?;
        if !sub.is_empty()
            && (suffix != 'S' || sub.len() > 9 || !sub.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(issue());
        }
        let nanos = if sub.is_empty() {
            0
        } else {
            sub.parse::<u64>().map_err(|_| issue())? * 10u64.pow(9 - sub.len() as u32)
        };
        total = n
            .checked_mul(factor * 1_000_000_000)
            .and_then(|t| t.checked_add(nanos))
            .and_then(|t| total.checked_add(t))
            .ok_or_else(issue)?;
        text = rest;
        any = true;
    }
    if !any || !text.is_empty() {
        return Err(issue());
    }
    Ok(Duration(total))
}
fn required<'a>(n: &'a Xml, key: &str) -> Result<&'a str, Error> {
    n.value(key)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad(format!("Missing {key} on {}", n.name)))
}
fn definitions<'a>(
    session: &'a ProjectSession,
    name: &str,
    operator: bool,
) -> Result<(Id, &'a Definition), Error> {
    let folder = if operator { "operators" } else { "effects" };
    let id = session
        .find_address(&format!("{folder}/standard.donder"), name)
        .or_else(|| {
            session.find(
                if operator {
                    Target::Operator
                } else {
                    Target::Effect
                },
                name,
            )
        })
        .ok_or_else(|| bad(format!("Missing library {folder} definition {name}")))?;
    Ok((id, session.project.definition(&link(id), operator)?))
}
fn marks(doc: &Xml, owner: Id) -> Result<(Vec<MarkCollection>, BTreeMap<String, Link>), Error> {
    let mut rows = Vec::new();
    let mut links = BTreeMap::new();
    let mut names = Names::default();
    for collection in entries(doc, "LabeledMarkCollections")
        .iter()
        .chain(entries(doc, "MarkCollections"))
    {
        let name = names.fresh(collection.value("Name").unwrap_or("marks"));
        let mut times = Vec::new();
        let marks = collection
            .child("_marks")
            .or_else(|| collection.child("Marks"));
        for m in marks.into_iter().flat_map(|m| &m.children) {
            let start = duration(m.value("StartTime").unwrap_or(&m.text))?;
            let length = m
                .value("Duration")
                .map(duration)
                .transpose()?
                .unwrap_or(Duration(0));
            let label = m
                .value("Text")
                .filter(|s| !s.is_empty())
                .map(|s| s.replace(['\r', '\n'], " "));
            times.push(MarkTime(start, length, label));
        }
        let color = collection
            .child("Decorator")
            .and_then(|d| d.child("Color"))
            .or_else(|| collection.child("Color"))
            .and_then(|n| super::color(n).ok())
            .unwrap_or([255; 3]);
        if let Some(id) = collection.value("Id") {
            links.insert(guid(id), member(owner, &name));
        }
        rows.push(MarkCollection {
            name: Name(name),
            description: None,
            color,
            times,
        });
    }
    Ok((rows, links))
}

pub(crate) fn import(
    session: &mut ProjectSession,
    folder: &FilePath,
    tim: &FilePath,
    name: &str,
    opts: &Options,
) -> Result<Report, Error> {
    let profile = super::read(folder, opts)?;
    let doc = xml::read(tim)?;
    let targets = profile
        .targets
        .iter()
        .map(|(id, n)| (guid(id), n.clone()))
        .collect();
    let mut files = assets::Files::new(folder, tim, session.path());
    let mapping = mapping::Mapping::read(&profile.system, &profile.modules, &targets)?;
    let report = convert(
        session,
        &doc,
        &targets,
        name,
        profile.interval_ms,
        &mut files,
        &mapping,
    )?;
    files.copy()?;
    Ok(report)
}

fn convert(
    session: &mut ProjectSession,
    doc: &Xml,
    targets: &BTreeMap<String, String>,
    name: &str,
    interval_ms: f32,
    files: &mut assets::Files,
    mapping: &mapping::Mapping,
) -> Result<Report, Error> {
    let version = required(doc, "Version")?
        .parse::<u8>()
        .map_err(|_| bad("Expected Vixen sequence version"))?;
    if !(2..=9).contains(&version) {
        return Err(bad(format!("Unsupported Vixen sequence version {version}")));
    }
    if !interval_ms.is_finite() || interval_ms <= 0. {
        return Err(bad("Invalid Vixen update interval"));
    }
    let length = duration(required(doc, "Length")?)?;
    if length.micros() == 0 || length.micros() > u64::from(u32::MAX) {
        return Err(bad("Vixen sequence length outside playback timeline"));
    }
    let mut report = Report::default();
    let document = session.create_document(format!("sequences/{name}.data.donder"))?;
    let owner = session.reserve(document, name.into(), Target::Sequence)?;
    let layout = session.project.settings()?.layout.id;
    let geometry = session.project.geometry()?;
    let (marks, mark_ids) = marks(doc, owner)?;
    let layers = layers::Layers::new(session, doc, owner, &mut report)?;
    let mut audio = None;
    for n in entries(doc, "_mediaSurrogates") {
        if let Some(song) = n.value("FileName") {
            if audio.is_none() {
                audio = files.asset("audio", song, &mut report)?;
            } else {
                report
                    .messages
                    .push(format!("Additional media '{song}' omitted"));
            }
        }
    }
    let mut settings = BTreeMap::new();
    for model in entries(doc, "_dataModels") {
        if let Some(id) = model.value("ModuleInstanceId")
            && settings.insert(guid(id), model).is_some()
        {
            return Err(bad(format!("Duplicate effect settings '{id}'")));
        }
    }
    let mut clips = Vec::new();
    for timing in entries(doc, "_effectNodeSurrogates") {
        let id = guid(required(timing, "InstanceId")?);
        let Some(&data) = settings.get(&id) else {
            report.dropped += 1;
            report
                .messages
                .push(format!("Dropped {id}: missing effect settings"));
            continue;
        };
        let start = duration(required(timing, "StartTime")?)?;
        let span = duration(required(timing, "TimeSpan")?)?;
        let Some(remaining) = length
            .0
            .checked_sub(start.0)
            .filter(|n| *n > 0 && span.micros() > 0)
        else {
            report.dropped += 1;
            report
                .messages
                .push(format!("Dropped {id}: empty or out of range"));
            continue;
        };
        if remaining < span.0 {
            report
                .messages
                .push(format!("Cropped {id} at sequence end"))
        }
        let span = Duration(span.0.min(remaining));
        if span.micros() == 0 {
            report.dropped += 1;
            report
                .messages
                .push(format!("Dropped {id}: sub-microsecond window"));
            continue;
        }
        let mut selected = BTreeSet::new();
        for t in entries(timing, "TargetNodes") {
            let key = guid(required(t, "NodeId")?);
            if let Some(n) = targets.get(&key) {
                selected.insert(n);
            } else {
                report.messages.push(format!(
                    "{}: dropped unmapped target {}",
                    typed(data),
                    t.value("Name").unwrap_or(&key)
                ));
            }
        }
        if selected.is_empty() {
            report.dropped += 1;
            continue;
        }
        let previous = clips.len();
        for n in selected {
            let Some(members) = geometry.targets.get(n) else {
                return Err(bad(format!(
                    "Missing layout target {n}. Use the same Vixen profile and preview for setup and timed sequence."
                )));
            };
            let mut source = effects::Source {
                session,
                data,
                version,
                interval_ms,
                mark_ids: &mark_ids,
                marks: &marks,
                files,
                report: &mut report,
                members,
                mapping,
                target: n,
            };
            for c in source.convert(start, span)? {
                let n = c.target.as_deref().unwrap_or(n);
                let clip_name = identifier(&format!(
                    "{}_{}_{}",
                    n,
                    session.project.names[&c.effect],
                    clips.len() + 1
                ));
                clips.push(Arc::new(Clip {
                    name: Name(clip_name),
                    description: Some(format!(
                        "Vixen {} on {n}",
                        typed(data).trim_end_matches("Data")
                    )),
                    target: member(layout, n),
                    placement: Placement::Timed {
                        start: c.start,
                        duration: c.duration,
                    },
                    content: ClipContent::Effect {
                        layer: member(owner, layers.assigned(&id)),
                        scope: Scope::WholeTarget,
                        effect: link(c.effect),
                        params: c.params,
                    },
                }));
            }
        }
        if clips.len() > previous {
            report.played += 1
        } else {
            report.dropped += 1
        }
    }
    let sequence = Sequence {
        description: None,
        duration: length,
        frame_rate: 100,
        audio,
        marks,
        layers: layers.rows,
        clips,
        graph: layers.graph,
    };
    session.apply(&[Edit::Insert {
        owner,
        index: None,
        item: Item::Object(Declaration::Sequence(sequence)),
    }])?;
    Ok(report)
}
