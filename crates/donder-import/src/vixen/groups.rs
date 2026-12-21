//! XmlElementNodeSerializer identifies a leaf by channel and permits a
//! node to be repeated under several parents. Keep that identity when a
//! preview shape is split by the wiring.
use super::patch::Wiring;
use super::{Node, entries, id};
use crate::setup::{Fixture, Setup};
use donder_model::data::{Member, Name, Slice};
use glam::DVec3;
use std::collections::{BTreeMap, BTreeSet};

struct Group {
    id: String,
    name: String,
    children: Vec<String>,
    leaves: BTreeSet<String>,
}
#[derive(Default)]
pub(super) struct Groups {
    pub(super) channels: BTreeMap<String, String>,
    nodes: Vec<Group>,
    // channel to (fixture index, pixel index)
    placed: BTreeMap<String, (usize, usize)>,
    exact: BTreeMap<BTreeSet<String>, String>,
}
impl Groups {
    pub(super) fn read(system: &Node) -> Self {
        let mut groups = Self::default();
        let mut seen = BTreeSet::new();
        for root in entries(system, "Nodes") {
            groups.read_group(root, &mut seen);
        }
        groups
    }
    fn read_group(&mut self, node: &Node, seen: &mut BTreeSet<String>) -> BTreeSet<String> {
        let key = id(node, "id");
        if let Some(c) = node.attr("channelId") {
            let c = super::guid(c);
            self.channels.insert(key, c.clone());
            return BTreeSet::from([c]);
        }
        let mut children = Vec::new();
        let mut leaves = BTreeSet::new();
        for child in node.children.iter().filter(|c| c.name == "Node") {
            leaves.extend(self.read_group(child, seen));
            children.push(id(child, "id"));
        }
        if seen.insert(key.clone()) {
            let name = node.attr("name").unwrap_or("group").to_owned();
            self.nodes.push(Group {
                id: key,
                name,
                children,
                leaves: leaves.clone(),
            });
        }
        leaves
    }
    pub(super) fn place(
        &mut self,
        setup: &mut Setup,
        wiring: &Wiring,
        name: &str,
        pixels: Vec<(String, DVec3)>,
    ) {
        let mut pixels = pixels
            .into_iter()
            .map(|(node, p)| {
                let leaf = self.channels.get(&node);
                (leaf, p, leaf.and_then(|c| wiring.get(c)))
            })
            .collect::<Vec<_>>();
        let patched = pixels.iter().all(|p| p.2.is_some());
        let mut ends = Vec::new();
        if patched {
            pixels.sort_by_key(|p| {
                let q = &p.2.unwrap().0;
                (q.bank, q.channel)
            });
            for i in 1..pixels.len() {
                if !pixels[i].2.unwrap().0.follows(&pixels[i - 1].2.unwrap().0) {
                    ends.push(i);
                }
            }
        } else {
            setup.report.messages.push(format!("{name} unpatched: missing element, unsupported filter, or outputs not consecutive in one active universe"));
        }
        ends.push(pixels.len());
        let mut start = 0;
        for (i, &end) in ends.iter().enumerate() {
            let span = &pixels[start..end];
            let leaves = span
                .iter()
                .filter_map(|p| p.0.cloned())
                .collect::<BTreeSet<_>>();
            let exact = leaves.len() == span.len();
            let own = if ends.len() == 1 {
                name.to_owned()
            } else {
                format!("{name}_{}", i + 1)
            };
            let best = self.nodes.iter().find(|g| exact && g.leaves == leaves);
            let name = setup.names.fresh(best.map_or(&own, |g| &g.name));
            if exact {
                self.exact.insert(leaves, name.clone());
            }
            if patched && span.iter().any(|p| p.2.unwrap().1) {
                setup.report.messages.push(format!(
                    "{name}: fitted brightness and gamma from dimming curves"
                ));
            }
            for (at, (leaf, _, _)) in span.iter().enumerate() {
                if let Some(leaf) = *leaf {
                    self.placed.insert(leaf.clone(), (setup.fixtures.len(), at));
                }
            }
            let patch = if patched {
                span.iter().map(|p| p.2.unwrap().0.clone()).collect()
            } else {
                Vec::new()
            };
            setup.fixtures.push(Fixture {
                name,
                points: span.iter().map(|p| p.1).collect(),
                patch,
            });
            start = end;
        }
    }
    pub(super) fn finish(self, setup: &mut Setup) -> BTreeMap<String, String> {
        let mut targets = BTreeMap::new();
        for group in self.nodes {
            if let Some(name) = self.exact.get(&group.leaves) {
                targets.insert(group.id, name.clone());
                continue;
            }
            let mut members = Vec::new();
            let mut by_fixture: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
            for leaf in group.children.iter().filter_map(|c| self.channels.get(c)) {
                if let Some(&(fi, at)) = self.placed.get(leaf) {
                    by_fixture.entry(fi).or_default().insert(at);
                }
            }
            let mut added = BTreeSet::new();
            for child in group.children {
                if let Some(name) = targets.get(&child) {
                    if added.insert(name.clone()) {
                        members.push(Member::Name(Name(name.clone())));
                    }
                    continue;
                }
                let Some(&(fi, _)) = self.channels.get(&child).and_then(|c| self.placed.get(c))
                else {
                    continue;
                };
                let Some(mut positions) = by_fixture.remove(&fi) else {
                    continue;
                };
                let f = &setup.fixtures[fi];
                if positions.len() == f.points.len() {
                    if added.insert(f.name.clone()) {
                        members.push(Member::Name(Name(f.name.clone())));
                    }
                    continue;
                }
                while let Some(start) = positions.pop_first() {
                    let mut end = start + 1;
                    while positions.remove(&end) {
                        end += 1;
                    }
                    members.push(Member::Slice(Slice {
                        fixture: Name(f.name.clone()),
                        start: start as i64,
                        count: (end - start) as i64,
                    }));
                }
            }
            if members.is_empty() {
                setup.report.messages.push(format!(
                    "{} omitted: group has no imported elements",
                    group.name
                ));
            } else {
                let name = setup.names.fresh(&group.name);
                targets.insert(group.id, name.clone());
                setup.groups.push((name, members));
            }
        }
        targets
    }
}
