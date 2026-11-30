//! What a Vixen effect plays on: its target element node as the project's
//! fixture or group of the same elements, and the element tree around it,
//! which effects that walk elements or strings read.

use crate::vixen::ElementTargets;
use crate::vixen::config::Config;
use donder_model::{DonderProject, FixtureId};
use std::collections::{HashMap, HashSet};

pub(crate) struct Targets<'a> {
    config: &'a Config,
    /// The fixture or group of the project each element node is.
    fixtures: HashMap<&'a str, FixtureId>,
}

/// Why an effect's target has no fixture or group in the project.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Unplaced {
    /// The effect names no element node, or one the profile lacks.
    Missing,
    /// A single element: one pixel or one string's light.
    Element(String),
    /// A group whose elements no shape of the preview places, or that is
    /// not exactly a fixture or group of the setup import.
    Group(String),
    /// The setup import's fixture or group by this name is not in the
    /// project's layout.
    Renamed(String),
}

impl<'a> Targets<'a> {
    pub(crate) fn new(
        config: &'a Config,
        names: &'a ElementTargets,
        project: &DonderProject,
    ) -> Self {
        let layout = project.layout();
        let by_name: HashMap<&str, FixtureId> = layout
            .fixtures
            .iter()
            .map(|fixture| (fixture.name.as_str(), fixture.id))
            .collect();
        let fixtures = names
            .iter()
            .filter_map(|(node, name)| {
                let id = by_name.get(donder_language::object_name(name).as_str())?;
                Some((node.as_str(), *id))
            })
            .collect();
        Self { config, fixtures }
    }

    /// The project fixture or group that element node `node` is.
    pub(crate) fn fixture(
        &self,
        node: &str,
        names: &ElementTargets,
    ) -> Result<FixtureId, Unplaced> {
        if let Some(id) = self.fixtures.get(node) {
            return Ok(*id);
        }
        let Some(entry) = self.config.nodes.get(node) else {
            return Err(Unplaced::Missing);
        };
        Err(match names.get(node) {
            Some(name) => Unplaced::Renamed(name.clone()),
            None if entry.channel.is_some() => Unplaced::Element(entry.name.clone()),
            None => Unplaced::Group(entry.name.clone()),
        })
    }

    pub(crate) fn name(&self, node: &str) -> &str {
        self.config
            .nodes
            .get(node)
            .map_or("", |entry| entry.name.as_str())
    }

    pub(crate) fn is_leaf(&self, node: &str) -> bool {
        self.config
            .nodes
            .get(node)
            .is_some_and(|entry| entry.channel.is_some())
    }

    pub(crate) fn children(&self, node: &str) -> &'a [String] {
        self.config
            .nodes
            .get(node)
            .map_or(&[], |entry| entry.children.as_slice())
    }

    /// The distinct leaves under `node`, depth first in child order, as
    /// Vixen's `GetLeafEnumerator().Distinct()`.
    pub(crate) fn leaves(&self, node: &str) -> Vec<&'a str> {
        fn walk<'a>(
            config: &'a Config,
            node: &'a str,
            seen: &mut HashSet<&'a str>,
            out: &mut Vec<&'a str>,
        ) {
            let Some((key, entry)) = config.nodes.get_key_value(node) else {
                return;
            };
            if entry.channel.is_some() {
                if seen.insert(key.as_str()) {
                    out.push(key.as_str());
                }
                return;
            }
            for child in &entry.children {
                walk(config, child, seen, out);
            }
        }
        let mut out = Vec::new();
        if let Some((key, _)) = self.config.nodes.get_key_value(node) {
            walk(self.config, key.as_str(), &mut HashSet::new(), &mut out);
        }
        out
    }

    /// The nodes `depth` levels of children below `node`, as an effect's
    /// `DepthOfEffect` picks them; none found, the leaves.
    pub(crate) fn at_depth(&self, node: &str, depth: u32) -> Vec<&'a str> {
        if depth == 0 {
            return self.leaves(node);
        }
        let Some((key, _)) = self.config.nodes.get_key_value(node) else {
            return Vec::new();
        };
        let mut level: Vec<&'a str> = vec![key.as_str()];
        for _ in 0..depth {
            let next: Vec<&'a str> = level
                .iter()
                .flat_map(|node| self.children(node).iter().map(String::as_str))
                .collect();
            if next.is_empty() {
                break;
            }
            level = next;
        }
        let mut seen = HashSet::new();
        level.retain(|node| seen.insert(*node));
        if level == [key.as_str()] {
            self.leaves(node)
        } else {
            level
        }
    }

    /// The strings of a pixel effect's buffer: the distinct nodes under
    /// `node`, itself included, that are parents of leaves, in discovery
    /// order, each with its leaves.
    pub(crate) fn strings(&self, node: &str) -> Vec<(&'a str, Vec<&'a str>)> {
        fn walk<'a>(
            config: &'a Config,
            node: &'a str,
            seen: &mut HashSet<&'a str>,
            out: &mut Vec<(&'a str, Vec<&'a str>)>,
        ) {
            let Some((key, entry)) = config.nodes.get_key_value(node) else {
                return;
            };
            if entry.channel.is_some() || !seen.insert(key.as_str()) {
                return;
            }
            let leaves: Vec<&'a str> = entry
                .children
                .iter()
                .filter_map(|child| config.nodes.get_key_value(child.as_str()))
                .filter(|(_, child)| child.channel.is_some())
                .map(|(child, _)| child.as_str())
                .collect();
            if !leaves.is_empty() {
                out.push((key.as_str(), leaves));
            }
            for child in &entry.children {
                walk(config, child, seen, out);
            }
        }
        let mut out = Vec::new();
        if let Some((key, _)) = self.config.nodes.get_key_value(node) {
            walk(self.config, key.as_str(), &mut HashSet::new(), &mut out);
        }
        out
    }
}
