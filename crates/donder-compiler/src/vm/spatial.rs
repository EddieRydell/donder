//! Spatial join for an ordered reduction. Visit particles in the original
//! order, probing a strip-local rectangle index for the participating pixels.
//! The test and its continuation share the exact squared distance.
use super::facts::{Disk, Facts, Fold, Kernel};
use crate::vm::Registers;
use crate::vm::VReg;
use donder_language::{ir::Reducer, values::Value};

impl Facts {
    pub(super) fn index_disks(&mut self, g: &Registers) -> bool {
        for i in 0..self.nodes.len() {
            let owner = self.nodes[i];
            let Some((disk, region, test, disk_node, filter)) = self.disk(g, owner) else {
                continue;
            };
            // If `cx`, `cy`, or `cutoff` was a field lookup consumed by a
            // fused `FloatTable` consumer, unconsume it so `I::Disk` can read
            // its scalar slot directly while the consumer keeps reading the table.
            for &s in &[disk.center[0], disk.center[1], disk.cutoff] {
                if self[s].consumed && self[s].lookup {
                    self[s].consumed = false;
                }
            }
            let nodes = &mut self.regions[region].nodes;
            nodes.retain(|&n| n != disk.distance && n != test && n != disk_node && n != filter);
            // A guarded lookup was local to the true arm. It reads an
            // already materialized field at the current, in-range index.
            if self[disk.cutoff]
                .region
                .is_some_and(|r| self[disk_node].children.contains(&r))
            {
                self.regions[region].nodes.push(disk.cutoff);
                self[disk.cutoff].region = Some(region);
            }
            if let Some((arm, _)) = disk.trailing {
                let arm_nodes = self.regions[arm].nodes.clone();
                for n in arm_nodes {
                    if self[n].destination == Some(filter) {
                        self[n].destination = None;
                    }
                }
            }
            // Sink any nodes in `region` not needed to compute the disk's own
            // inputs (`center`, `cutoff`, `enabled`) behind `I::Disk` so they
            // only execute on lanes (and strips) that actually pass the disk.
            let sink_target = disk
                .trailing
                .map(|(arm, _)| arm)
                .unwrap_or(self[owner].children[1]);
            let mut needed = std::collections::HashSet::new();
            let mut stack: Vec<VReg> = [disk.center[0], disk.center[1], disk.cutoff]
                .into_iter()
                .chain(disk.enabled)
                .collect();
            while let Some(v) = stack.pop() {
                if !needed.insert(v) {
                    continue;
                }
                if self[v].region == Some(region) {
                    stack.extend(self[v].args.iter().copied());
                    for &child_r in &self[v].children {
                        let mut rstack = vec![child_r];
                        while let Some(cr) = rstack.pop() {
                            for &cn in &self.regions[cr].nodes {
                                stack.push(cn);
                                rstack.extend(self[cn].children.iter().copied());
                            }
                        }
                    }
                }
            }
            let mut stay = Vec::new();
            let mut sink = Vec::new();
            for &n in &self.regions[region].nodes {
                if needed.contains(&n) {
                    stay.push(n);
                } else {
                    sink.push(n);
                }
            }
            if !sink.is_empty() {
                self.regions[region].nodes = stay;
                for &n in &sink {
                    self[n].region = Some(sink_target);
                    let children = self[n].children.clone();
                    for c in children {
                        self.regions[c].parent = sink_target;
                    }
                }
                let tail = std::mem::take(&mut self.regions[sink_target].nodes);
                sink.extend(tail);
                self.regions[sink_target].nodes = sink;
            }
            self.disks.insert(owner, disk);
        }
        !self.disks.is_empty()
    }

    fn disk(&self, g: &Registers, owner: VReg) -> Option<(Disk, usize, VReg, VReg, VReg)> {
        let id = g.fold(owner)?;
        let data = g.loop_(id);
        if !matches!(
            data.reducer,
            Reducer::Sum | Reducer::Min | Reducer::Max | Reducer::First | Reducer::Last
        ) || !g.loops_of(owner).is_empty()
            || !g.uniform_index(data.index)
            || !g.uniform_index(data.start)
            || !g.uniform_index(data.end)
        {
            return None;
        }
        let fold = &self[owner];
        if !self.products.is_empty()
            || !matches!(fold.fold, Some(Fold::Ordered { .. }))
            || !matches!(fold.kernel, Kernel::Direct)
            || fold.region.is_none()
        {
            return None;
        }
        let filter = fold.guard.as_ref().map(|v| v.rest).or(data.filter)?;
        let region = self[filter].region?;
        if region != *fold.children.get(2..)?.last().unwrap_or(&fold.children[0]) {
            return None;
        }
        let (disk_node, trailing, ([test, flag, distance, cutoff], inclusive)) =
            if let Some(matched) = g.disk_test(filter) {
                (filter, None, matched)
            } else {
                let [cond, rest, no] = g.select(filter)?;
                if !matches!(g.constant_value(no), Some(Value::Bool(false)))
                    || self[filter].children.len() != 2
                    || !self.regions[self[filter].children[1]].nodes.is_empty()
                    || self[cond].region != Some(region)
                    || !matches!(self[cond].kernel, Kernel::Direct)
                    || self[cond].users.iter().any(|&n| n != filter)
                {
                    return None;
                }
                let matched = g.disk_test(cond)?;
                (cond, Some((self[filter].children[0], rest)), matched)
            };
        let enabled = (test != disk_node).then_some(flag);
        if !matches!(self[distance].kernel, Kernel::Pair { .. }) {
            return None;
        }
        let [x, cx, y, cy] = g.square_distance(distance)?;
        if data.body == filter
            || self[distance].region != Some(region)
            || self[distance].destination.is_some()
            || [cx, cy, cutoff]
                .iter()
                .any(|&n| self[n].consumed && !self[n].lookup)
            || [x, y]
                .iter()
                .any(|&n| self[n].region.is_some_and(|r| Some(r) != fold.region))
            || !matches!(self[filter].kernel, Kernel::Direct)
            || !matches!(self[test].kernel, Kernel::Direct)
            || (test != disk_node && self[test].users.iter().any(|&n| n != disk_node))
            || self[filter]
                .users
                .iter()
                .any(|&n| n != owner && self[n].region.is_some())
        {
            return None;
        }
        // Removing a branch is valid only if its sole non-test operation
        // is a field read. Never speculate an arbitrary cutoff computation.
        for &arm in &self[disk_node].children {
            if self.regions[arm]
                .nodes
                .iter()
                .any(|&n| n != test && !(n == cutoff && self[n].lookup))
            {
                return None;
            }
        }
        // Rejected lanes have no distance. All other uses must be dominated
        // by the trailing filter arm or the successful contribution block.
        let trailing_arm = trailing.map(|(arm, _)| arm);
        for &user in &self[distance].users {
            if user == test || (user == owner && data.body == distance) {
                continue;
            }
            let mut r = self[user].region?;
            while r != fold.children[1] && Some(r) != trailing_arm {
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
                trailing,
            },
            region,
            test,
            disk_node,
            filter,
        ))
    }
}
