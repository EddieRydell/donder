//! Preserve source group ordering and join face properties by module ID.
use super::*;

#[derive(Default)]
pub(super) struct Mapping {
    pub children: BTreeMap<String, Vec<String>>,
    pub targets: BTreeMap<String, Vec<Part>>,
    pub matrices: BTreeSet<String>,
}
pub(super) struct Part {
    pub target: String,
    pub light: Color,
    pub components: BTreeSet<String>,
    pub phonemes: BTreeSet<String>,
}
fn active(n: &Xml, key: &str) -> BTreeSet<String> {
    entries(n, key)
        .iter()
        .filter(|p| p.value("Value") == Some("true"))
        .filter_map(|p| p.value("Key"))
        .map(str::to_ascii_uppercase)
        .collect()
}
impl Mapping {
    pub(super) fn read(
        system: &Xml,
        modules: &Xml,
        targets: &BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let mut result = Self::default();
        let mut store = BTreeMap::new();
        for module in modules.descendants().filter(|n| n.name == "Module") {
            if let Some(data) = module.children.first()
                && typed(data) == "FaceData"
                && let Some(id) = module.attr("moduleInstance")
            {
                store.insert(guid(id), data);
            }
        }
        for mapping in modules
            .descendants()
            .filter(|m| m.value("IsMatrix") == Some("true"))
        {
            if let Some(name) = mapping.value("_libraryReferenceName") {
                result.matrices.insert(name.to_string());
            }
        }
        for n in system.descendants().filter(|n| n.name == "Node") {
            let Some(root) = n.attr("id").and_then(|id| targets.get(&guid(id))) else {
                continue;
            };
            let children = n
                .children
                .iter()
                .filter(|c| c.name == "Node")
                .map(|c| targets.get(&guid(c.attr("id")?)).cloned())
                .collect::<Option<Vec<_>>>();
            if let Some(children) = children
                && !children.is_empty()
                && !children.contains(root)
            {
                result.children.insert(root.clone(), children);
            }
            if store.is_empty() {
                continue;
            }
            let mut seen = BTreeSet::new();
            let mut parts = Vec::new();
            for child in std::iter::once(n).chain(n.descendants().filter(|c| c.name == "Node")) {
                let Some(target) = child.attr("id").and_then(|id| targets.get(&guid(id))) else {
                    continue;
                };
                for property in entries(child, "Properties") {
                    let Some(data) = property
                        .attr("instanceId")
                        .and_then(|id| store.get(&guid(id)))
                    else {
                        continue;
                    };
                    if !seen.insert(target) {
                        continue;
                    }
                    let light = data
                        .child("DefaultColor")
                        .map(super::super::color)
                        .transpose()?
                        .unwrap_or([255; 3]);
                    parts.push(Part {
                        target: target.clone(),
                        light,
                        components: active(data, "FaceComponents"),
                        phonemes: active(data, "PhonemeList"),
                    })
                }
            }
            if !parts.is_empty() {
                result.targets.insert(root.clone(), parts);
            }
        }
        Ok(result)
    }
}
