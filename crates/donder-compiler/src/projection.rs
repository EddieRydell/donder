//! Closed-show demand. All observations still use the authored layout.
//! Only the raster, routing sources and storage-indexed columns are compact.
use donder_ir::{
    Definitions, Domain, ExprId, Literal, Observation, Op, Program, Scope, TargetId, Type,
};
use donder_values::Scalar;
use std::collections::{BTreeMap, BTreeSet};

/// Work at a visible coordinate visits its entire fixture, including
/// unpatched pixels. Cache both the projected cardinality and its aggregate
/// number of fixture steps so repeated clips never rescan the layout.
#[derive(Default)]
struct Extent {
    visible: u32,
    steps: u64,
    whole_physical: bool,
    member_physical: bool,
}

impl Extent {
    fn observe(&mut self, fixture: u32) {
        self.visible += 1;
        self.steps += u64::from(fixture);
    }
    fn visits(&self, count: u32) -> u32 {
        let active = u64::from(self.visible);
        if active == 0 {
            return 0;
        }
        // A nested fold may repeat a coordinate. Scale by the mean fixture
        // length without overflowing the intermediate multiplication.
        let n = u64::from(count);
        let total = (self.steps / active) * n + ((self.steps % active) * n).div_ceil(active);
        total.min(u64::from(u32::MAX)) as u32
    }
}
pub(super) struct Projection {
    /// Reachable checked nodes, including retained and off-target subgraphs.
    pub(super) original: usize,
    pub(super) geometry: crate::geometry::Facts,
    layout: Extent,
    targets: BTreeMap<TargetId, Extent>,
    pub(super) logical: Vec<usize>,
    dense: Vec<u32>,
    pub(super) groups: u32,
    pub(super) partial: bool,
}

fn disabled(defs: &Definitions, id: ExprId) -> bool {
    let term = defs.term(id).unwrap();
    term.op == Op::Layer
        && matches!(
            defs.term(term.children[0]).unwrap().op,
            Op::Literal(Literal::Scalar(Scalar::Bool(false)))
        )
}

impl Projection {
    pub(super) fn new(program: &Program) -> Self {
        let defs = program.definitions();
        let pixels = defs.pixels();
        let root = defs.term(program.root()).unwrap();
        let Op::Show(show) = &root.op else {
            unreachable!()
        };
        let mut keep = vec![defs.logical_preview(); pixels.len()];
        for route in &show.routes {
            for &i in &route.pixels {
                keep[i] = true
            }
        }
        // Input-index and fixture-prefix operations may depend on either side
        // of a wiring split. Close demand through the reachable signal graph.
        if !defs.logical_preview() && keep.contains(&true) {
            loop {
                let mut changed = false;
                let mut fixtures = false;
                let mut pending = vec![(root.children[0], false)];
                let mut seen = BTreeSet::new();
                while let Some((id, clip)) = pending.pop() {
                    if !seen.insert((id, clip)) || disabled(defs, id) {
                        continue;
                    }
                    let t = defs.term(id).unwrap();
                    match t.op {
                        Op::Clip(_, target, ..)
                            if !defs
                                .target(target)
                                .unwrap()
                                .iter()
                                .flatten()
                                .any(|&i| keep[i]) =>
                        {
                            continue;
                        }
                        Op::Tabulate(Domain::Layout, _)
                        | Op::Fold(Domain::Layout, ..)
                        | Op::Scan(Domain::Layout, ..) => {
                            keep.fill(true);
                            break;
                        }
                        Op::Fold(Domain::Target(target), ..)
                        | Op::Scan(Domain::Target(target), ..) => {
                            for &i in defs.target(target).unwrap().iter().flatten() {
                                changed |= !keep[i];
                                keep[i] = true
                            }
                        }
                        Op::Fold(Domain::Fixture, ..) | Op::Scan(..) => fixtures = true,
                        Op::At
                            if defs.ty(t.children[0]) == Some(&Type::signal())
                                && (clip
                                    || !matches!(
                                        defs.term(t.children[1]).unwrap().op,
                                        Op::Observe(Observation::Index)
                                    )) =>
                        {
                            fixtures = true
                        }
                        _ => (),
                    }
                    let scoped = clip || matches!(t.op, Op::Clip(..));
                    pending.extend(t.children.iter().map(|&child| (child, scoped)));
                }
                if fixtures {
                    let touched = keep
                        .iter()
                        .zip(pixels)
                        .filter_map(|(&yes, p)| yes.then_some(p.fixture))
                        .collect::<BTreeSet<_>>();
                    for (live, p) in keep.iter_mut().zip(pixels) {
                        if touched.contains(&p.fixture) {
                            changed |= !*live;
                            *live = true
                        }
                    }
                }
                if !changed || keep.iter().all(|&x| x) {
                    break;
                }
            }
        }
        let mut dense = vec![u32::MAX; pixels.len()];
        let mut logical = Vec::new();
        let mut groups = BTreeSet::new();
        let mut partial = false;
        for (i, &live) in keep.iter().enumerate() {
            if live {
                groups.insert(pixels[i].fixture);
                dense[i] = logical.len() as u32;
                logical.push(i);
            }
        }
        for (i, p) in pixels.iter().enumerate() {
            partial |= !keep[i] && groups.contains(&p.fixture);
        }
        let mut sizes = BTreeMap::new();
        for p in pixels {
            *sizes.entry(p.fixture).or_insert(0u32) += 1;
        }
        let mut layout = Extent::default();
        for &i in &logical {
            layout.observe(sizes[&pixels[i].fixture]);
        }
        let mut targets = BTreeMap::new();
        let mut geometry = crate::geometry::Facts::default();
        let mut seen = BTreeSet::new();
        let mut pending = vec![program.root()];
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let t = defs.term(id).unwrap();
            pending.extend(t.children.iter().copied());
            if let Op::Clip(_, target, scope, _) = t.op {
                geometry.analyze(defs, target, scope);
                targets.entry(target).or_insert_with(|| {
                    let members = defs.target(target).expect("admitted target");
                    let total = members.iter().map(Vec::len).sum::<usize>();
                    let mut extent = Extent {
                        whole_physical: true,
                        member_physical: true,
                        ..Extent::default()
                    };
                    for member in members {
                        for &i in member {
                            let size = sizes[&pixels[i].fixture];
                            extent.whole_physical &= size as usize == total;
                            extent.member_physical &= size as usize == member.len();
                            if keep[i] {
                                extent.observe(size)
                            }
                        }
                    }
                    extent
                });
            }
        }
        Self {
            original: seen.len(),
            geometry,
            layout,
            targets,
            dense,
            logical,
            groups: groups.len() as u32,
            partial,
        }
    }
    // A prefix table indexed by fixture coordinates can stand in for
    // 0..Count only when the invocation preserves each fixture's length.
    pub(super) fn clip(&self, target: TargetId, scope: Scope) -> (u32, bool) {
        let extent = &self.targets[&target];
        let physical = match scope {
            Scope::WholeTarget => extent.whole_physical,
            Scope::PerFixture => extent.member_physical,
        };
        (extent.visible, physical)
    }
    pub(super) fn fixture_steps(&self, target: Option<TargetId>, count: u32) -> u32 {
        target
            .map_or(&self.layout, |id| &self.targets[&id])
            .visits(count)
    }
    pub(super) fn len(&self) -> u32 {
        self.logical.len() as u32
    }
    pub(super) fn address(&self, i: usize) -> Option<u32> {
        (self.dense[i] != u32::MAX).then_some(self.dense[i])
    }

    /// A removed signal contributes black, including when it is the only
    /// input to an operator. The operator itself must still be evaluated.
    pub(super) fn black(&self, defs: &Definitions, id: ExprId) -> bool {
        disabled(defs, id)
            || matches!(defs.term(id).unwrap().op,Op::Clip(_,target,..) if
            self.targets[&target].visible==0)
    }
}
