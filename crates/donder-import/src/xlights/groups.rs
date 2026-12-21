//! SubModel::type=ranges and ModelGroup::ResetModel. Partition, never
//! duplicate, pixels shared by submodels. Original node ordinals still
//! select their own patch, so non-contiguous sets split routes.
use super::{DVec3, Error, Node};
use crate::setup::{Fixture, Patch, Setup};
use donder_model::data::{Member, Name};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Groups(BTreeMap<String, String>);

fn ranges(n: &Node, total: usize) -> Result<BTreeSet<usize>, Error> {
    if n.attr("type").is_some_and(|s| s != "ranges") {
        return Err(Error("buffer-rectangle submodel".into()));
    }
    let mut selected = BTreeSet::new();
    let keep = n
        .attr("layout")
        .is_some_and(|s| s.eq_ignore_ascii_case("keep xy"))
        || n.attr("bufferstyle") == Some("Keep XY");
    let mut count = 0;
    for (_, row) in n.attrs.iter().filter(|(k, _)| k.starts_with("line")) {
        for token in row
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != "0")
        {
            let parse = |s: &str| {
                s.trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|&x| x <= 1_000_000)
                    .ok_or_else(|| Error(format!("invalid node range {token}")))
            };
            let (a, b) = token.split_once('-').unwrap_or((token, token));
            let (a, b) = (parse(a)?, parse(b)?);
            let (lo, hi) = (a.min(b), a.max(b));
            if keep && hi > total {
                return Err(Error("Keep XY references missing nodes".into()));
            }
            count += hi - lo + 1;
            if count > 1_000_000 {
                return Err(Error("too many node references".into()));
            }
            selected.extend((lo.max(1)..=hi.min(total)).map(|i| i - 1));
        }
    }
    if selected.is_empty() {
        return Err(Error("empty submodel".into()));
    }
    Ok(selected)
}

impl Groups {
    pub(super) fn model(
        &mut self,
        setup: &mut Setup,
        n: &Node,
        name: &str,
        points: Vec<DVec3>,
        patch: Option<Vec<Patch>>,
    ) {
        let mut memberships = vec![Vec::new(); points.len()];
        let mut submodels = Vec::new();
        for sub in n.children.iter().filter(|c| c.name == "subModel") {
            let label = sub.attr("name").unwrap_or("part");
            match ranges(sub, points.len()) {
                Ok(nodes) => {
                    for i in nodes {
                        memberships[i].push(submodels.len());
                    }
                    submodels.push(label);
                }
                Err(e) => setup
                    .report
                    .messages
                    .push(format!("{name}/{label} omitted: {e}")),
            }
        }
        let mut chunks: BTreeMap<Vec<usize>, usize> = BTreeMap::new();
        let mut parts: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
        for (i, set) in memberships.into_iter().enumerate() {
            let idx = chunks.entry(set.clone()).or_insert_with(|| {
                parts.push((set, Vec::new()));
                parts.len() - 1
            });
            parts[*idx].1.push(i);
        }
        let mut matches = vec![Vec::new(); submodels.len()];
        for (i, (keys, _)) in parts.iter().enumerate() {
            for &k in keys {
                matches[k].push(i);
            }
        }
        let mut fixtures = Vec::new();
        for (i, (keys, indices)) in parts.iter().enumerate() {
            let label = if parts.len() == 1 {
                name.into()
            } else if let Some(&k) = keys.iter().find(|&&k| matches[k].len() == 1) {
                format!("{name}_{}", submodels[k])
            } else {
                format!("{name}_{}", i + 1)
            };
            let label = setup.names.fresh(&label);
            setup.fixtures.push(Fixture {
                name: label.clone(),
                points: indices.iter().map(|&i| points[i]).collect(),
                patch: patch.as_ref().map_or_else(Vec::new, |p| {
                    indices.iter().map(|&i| p[i].clone()).collect()
                }),
            });
            fixtures.push(label);
        }
        let mut register = |name: String, items: Vec<String>| {
            let label = if items.len() == 1 {
                items[0].clone()
            } else {
                let label = setup.names.fresh(&name);
                setup.groups.push((
                    label.clone(),
                    items.into_iter().map(|s| Member::Name(Name(s))).collect(),
                ));
                label
            };
            self.0.insert(name, label);
        };
        register(name.to_owned(), fixtures.clone());
        for (s, indices) in submodels.into_iter().zip(matches) {
            register(
                format!("{name}/{s}"),
                indices.iter().map(|&i| fixtures[i].clone()).collect(),
            );
        }
    }

    pub(super) fn finish(mut self, setup: &mut Setup, source: &Node) {
        let mut groups = Vec::new();
        for n in source.descendants().filter(|n| n.name == "modelGroup") {
            let source = n.attr("name").unwrap_or("group");
            let name = setup.names.fresh(source);
            self.0.insert(source.into(), name.clone());
            groups.push((name, n));
        }
        let mut pending = Vec::new();
        for (name, n) in groups {
            let mut seen = BTreeSet::new();
            let mut children = Vec::new();
            for key in n
                .attr("models")
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                if let Some(id) = self.0.get(key) {
                    if seen.insert(id) {
                        children.push(id.clone());
                    }
                } else {
                    setup
                        .report
                        .messages
                        .push(format!("{name} omits unavailable member {key}"));
                }
            }
            pending.push((name, children));
        }
        // Discard empty groups and parents whose last child was omitted.
        let mut known = setup
            .fixtures
            .iter()
            .map(|f| f.name.clone())
            .chain(setup.groups.iter().map(|g| g.0.clone()))
            .collect::<BTreeSet<_>>();
        loop {
            let len = known.len();
            for (name, children) in &pending {
                if children.iter().any(|s| known.contains(s)) {
                    known.insert(name.clone());
                }
            }
            if known.len() == len {
                break;
            }
        }
        for (name, children) in pending {
            if known.contains(&name) {
                setup.groups.push((
                    name,
                    children
                        .into_iter()
                        .filter(|s| known.contains(s))
                        .map(|s| Member::Name(Name(s)))
                        .collect(),
                ));
            } else {
                setup
                    .report
                    .messages
                    .push(format!("{name} omitted: no imported members"));
            }
        }
    }
}
