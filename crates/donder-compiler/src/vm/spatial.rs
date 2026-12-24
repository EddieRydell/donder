//! Spatial join for an ordered reduction. Visit particles in the original
//! order, probing a strip-local rectangle index for the participating pixels.
//! The test and its continuation share the exact squared distance.
use super::facts::{Disk, Facts, Kernel};
use crate::vm::Selection;
use donder_language::ir::{Binary, Node, Op};
use donder_language::values::Value;

impl Facts {
    pub(super) fn index_disks(&mut self, g: &Selection) -> bool {
        for i in 0..self.nodes.len() {
            let owner = self.nodes[i];
            let Some((disk, region, test, filter)) = self.disk(g, owner) else {
                continue;
            };
            let nodes = &mut self.regions[region].nodes;
            nodes.retain(|&n| n != disk.distance && n != test && n != filter);
            // A guarded lookup was local to the true arm. It reads an
            // already materialized field at the current, in-range index.
            if self[disk.cutoff]
                .region
                .is_some_and(|r| self[filter].children.contains(&r))
            {
                self.regions[region].nodes.push(disk.cutoff);
                self[disk.cutoff].region = Some(region);
            }
            self.disks.insert(owner, disk);
        }
        self.execution.spatial = !self.disks.is_empty();
        self.execution.spatial
    }

    fn disk(&self, g: &Selection, owner: Node) -> Option<(Disk, usize, Node, Node)> {
        let id = self.shared_loop(g, owner)?;
        let data = g.loop_(id);
        let fold = &self[owner];
        let filter = fold.guard.as_ref().map(|v| v.rest).or(data.filter)?;
        let region = self[filter].region?;
        if region != *fold.children.get(2..)?.last().unwrap_or(&fold.children[0]) {
            return None;
        }
        let (enabled, test) = match *g.op(filter) {
            Op::Select(flag, yes, no)
                if !g.domain(flag).per_pixel()
                    && g.constant_value(no) == Some(&Value::Bool(true)) =>
            {
                (Some(flag), yes)
            }
            _ => (None, filter),
        };
        let (distance, cutoff, inclusive) = match *g.op(test) {
            Op::Binary(op @ (Binary::Less | Binary::LessEqual), d, r) => {
                (d, r, op == Binary::LessEqual)
            }
            Op::Binary(op @ (Binary::Greater | Binary::GreaterEqual), r, d) => {
                (d, r, op == Binary::GreaterEqual)
            }
            _ => return None,
        };
        let Kernel::Pair {
            distance: true,
            args: [x, cx, y, cy],
        } = self[distance].kernel
        else {
            return None;
        };
        if data.body == filter
            || self[distance].region != Some(region)
            || self[distance].destination.is_some()
            || [cx, cy, cutoff]
                .iter()
                .any(|&n| g.domain(n).per_pixel() || self[n].consumed)
            || [x, y].iter().any(|&n| {
                !g.domain(n).per_pixel()
                    || !g.loops_of(n).is_empty()
                    || self[n].region.is_some_and(|r| Some(r) != fold.region)
            })
            || !matches!(self[filter].kernel, Kernel::Direct)
            || !matches!(self[test].kernel, Kernel::Direct)
            || (test != filter && self[test].users.iter().any(|&n| n != filter))
            || self[filter]
                .users
                .iter()
                .any(|&n| n != owner && self[n].region.is_some())
        {
            return None;
        }
        // Removing a branch is valid only if its sole non-test operation
        // is a field read. Never speculate an arbitrary cutoff computation.
        for &arm in &self[filter].children {
            if self.regions[arm]
                .nodes
                .iter()
                .any(|&n| n != test && !(n == cutoff && self[n].lookup))
            {
                return None;
            }
        }
        // Rejected lanes have no distance. All other uses must be
        // dominated by the successful filter.
        for &user in &self[distance].users {
            if user == test || (user == owner && data.body == distance) {
                continue;
            }
            let mut r = self[user].region?;
            while r != fold.children[1] {
                if r == 0 {
                    return None;
                }
                r = self.regions[r].parent;
            }
        }
        Some((
            Disk {
                pixels: [x, y],
                center: [cx, cy],
                distance,
                cutoff,
                enabled,
                inclusive,
            },
            region,
            test,
            filter,
        ))
    }
}
