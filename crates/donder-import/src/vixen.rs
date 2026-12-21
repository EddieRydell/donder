//! VixenLights/Vixen e111ae41963abfa48b70f884445950e94e432e02.
//! Join XmlSystemConfigFilePolicy and XmlModuleDataModelSerializer by
//! instance, then resolve the same element identities for setup and .tim.
mod groups;
mod library;
mod patch;
pub(crate) mod sequence;
mod shapes;
#[cfg(test)]
mod tests;
use crate::{
    Error, Options,
    setup::Setup,
    xml::{self, Node},
};
pub(crate) use library::{color, curve, gradient};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) struct Profile {
    pub(super) system: Node,
    pub(super) modules: Node,
    pub(super) interval_ms: f32,
    pub(super) targets: BTreeMap<String, String>,
    pub(super) setup: Setup,
}

fn entries<'a>(n: &'a Node, key: &str) -> &'a [Node] {
    n.child(key).map_or(&[], |c| c.children.as_slice())
}
fn guid(s: &str) -> String {
    s.trim().trim_matches(['{', '}']).to_ascii_lowercase()
}
fn id(n: &Node, field: &str) -> String {
    guid(n.attr(field).unwrap_or(""))
}
type Store<'a> = BTreeMap<String, &'a Node>;

pub(super) fn read(folder: &Path, options: &Options) -> Result<Profile, Error> {
    let path = folder.join("SystemData");
    let system = xml::read(&path.join("SystemConfig.xml"))?;
    let modules = xml::read(&path.join("ModuleStore.xml"))?;
    let interval_ms = system
        .value("DefaultUpdateInterval")
        .unwrap_or("50")
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
        .ok_or_else(|| Error("Invalid Vixen update interval".into()))?;
    let mut store = BTreeMap::new();
    for module in modules.descendants().filter(|n| n.name == "Module") {
        if let Some(data) = module.children.first() {
            let instance = id(module, "moduleInstance");
            if !instance.is_empty() {
                store.insert(instance, data);
            }
        }
    }
    let disabled = entries(&system, "DisabledDevices")
        .iter()
        .map(|d| id(d, "id"))
        .collect::<BTreeSet<_>>();
    let choices = entries(&system, "Previews")
        .iter()
        .filter(|p| {
            !disabled.contains(&id(p, "instanceId"))
                && options
                    .preview
                    .as_deref()
                    .is_none_or(|s| p.attr("name") == Some(s))
        })
        .collect::<Vec<_>>();
    let preview = match choices.as_slice() {
        [] => return Err(Error("No matching enabled Vixen preview".into())),
        [item] => store
            .get(&id(item, "instanceId"))
            .ok_or_else(|| Error("Missing Vixen preview module data".into()))?,
        _ => {
            return Err(Error(
                "Several enabled Vixen previews match. Choose one by name with --preview".into(),
            ));
        }
    };
    if preview.child("DisplayItems").is_none() {
        return Err(Error("Vixen preview has no DisplayItems".into()));
    }
    let mut setup = Setup::default();
    library::load(&modules, &mut setup)?;
    let patches = patch::load(&system, &store, &disabled, &mut setup)?;
    let mut groups = groups::Groups::read(&system);
    let mut seen = BTreeSet::new();
    for item in entries(preview, "DisplayItems") {
        let Some(shape) = item.child("Shape") else {
            return Err(Error("Display item has no Shape".into()));
        };
        let kind = shape
            .attr("type")
            .unwrap_or(&shape.name)
            .rsplit(':')
            .next()
            .unwrap_or_default();
        let name = shape
            .value("Name")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| kind.strip_prefix("Preview").unwrap_or(kind));
        let pixels = match shapes::pixels(shape, kind) {
            Ok(p) => p,
            Err(e) => {
                setup.report.messages.push(format!("{name} omitted: {e}"));
                continue;
            }
        };
        if !pixels
            .iter()
            .any(|(node, _)| groups.channels.contains_key(node))
        {
            setup
                .report
                .messages
                .push(format!("{name} omitted: no linked elements"));
            continue;
        }
        let mut leaves = BTreeSet::new();
        if pixels
            .iter()
            .filter_map(|(node, _)| groups.channels.get(node))
            .any(|c| seen.contains(c) || !leaves.insert(c.clone()))
        {
            setup.report.messages.push(format!(
                "{name} omitted: more than one pixel uses the same element"
            ));
            continue;
        }
        seen.extend(leaves);
        groups.place(&mut setup, &patches, name, pixels);
    }
    let targets = groups.finish(&mut setup);
    Ok(Profile {
        setup,
        targets,
        interval_ms,
        system,
        modules,
    })
}
