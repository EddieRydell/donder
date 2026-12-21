mod deviation;
mod free;
mod jobs;
mod wide;
use super::{CompileError, Impl, Plan, Rule, Saturated};
use crate::{
    Target,
    graph::{Extent, Node},
};
use donder_ir::{Binder, ClipId, Clock, Definitions, Domain, Literal, Op, Scope, TargetId};
use donder_machine::Width;
use donder_values::{Primitive, Scalar};
use egg::Id;
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Site {
    pub origin: Option<(ClipId, Clock)>,
    pub target: TargetId,
    pub scope: Scope,
    pub copies: u8,
    physical_count: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Demand {
    Value,
    Table,
    Deposit,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Key {
    pub(super) class: Id,
    width: Option<Width>,
    count: u32,
    pub(super) clip: Option<Site>,
    demand: Demand,
    procedure: bool,
    remapped: bool,
    inside_target: bool,
    bound: BTreeSet<Binder>,
}
type Choices = Vec<Rc<Plan>>;
type Ready = BTreeMap<Key, Choices>;

// Drop only alternatives that cannot improve a derivation in any context.
// Applying this before free-variable propagation keeps irrelevant recursive
// matches from spreading every binder across the entire component.
fn alternatives(sat: &Saturated, class: Id) -> impl Iterator<Item = &Impl<Id>> {
    let nodes = &sat.graph[class].nodes;
    let immediate = nodes
        .iter()
        .any(|n| matches!(n, Node::Implementation(w) if w.rule == Rule::Immediate));
    nodes.iter().filter_map(move |n| {
        let Node::Implementation(w) = n else {
            return None;
        };
        // Wherever a scalar conditional is legal, the literal is legal
        // too (including a procedure). It needs no branch or operands.
        if immediate && matches!(w.rule, Rule::Case | Rule::Branch) {
            return None;
        }
        // Branch always passes the same demand, coordinate and binders.
        // A layer read changes demand and a case can bind its payload.
        // Leave those cycle checks to the full keys in jobs::build.
        if w.rule == Rule::Branch && w.inputs().contains(&class) {
            return None;
        }
        Some(w)
    })
}

impl Key {
    #[cfg(any(test, feature = "tooling"))]
    pub(super) fn scope(&self) -> crate::ExecutionScope {
        crate::ExecutionScope {
            clip: self.clip.and_then(|s| s.origin.map(|p| p.0)),
            width: self.width,
            elements: self.count,
            binders: self.bound.iter().copied().collect(),
            procedure: self.procedure,
        }
    }
    fn child(
        &self,
        w: &Impl<Id>,
        index: usize,
        projection: &crate::projection::Projection,
    ) -> Self {
        let mut k = self.clone();
        k.class = w.inputs()[index];
        k.demand = match (w.rule, index) {
            (Rule::Prefix | Rule::ArrayRead | Rule::ReadLayer, 0) => Demand::Table,
            (Rule::BatchLayer, _) => Demand::Deposit,
            _ => Demand::Value,
        };
        k.remapped = matches!(w.rule, Rule::Point | Rule::Lookup) && index == 0;
        // Target guards constrain only the current pixel. A remapped
        // producer, spatial iteration or materialized stage can visit
        // coordinates outside that domain, even deep in its children.
        if k.remapped
            || k.demand == Demand::Table
            || matches!(
                w.rule,
                Rule::SpatialFold | Rule::Stage | Rule::Table | Rule::LayerTable
            )
            || matches!(w.erasure.op, Op::Scan(..))
        {
            k.inside_target = false;
        }
        if w.rule == Rule::ReadLayer {
            k.bound.clear();
            k.width = Some(Width::One);
            k.count = projection.len();
        }
        match w.erasure.op {
            Op::Clip(id, target, scope, clock) => {
                k.inside_target = true;
                let (visible, physical_count) = projection.clip(target, scope);
                k.clip = Some(Site {
                    origin: Some((id, clock)),
                    target,
                    scope,
                    copies: w.copies,
                    physical_count,
                });
                if self.width.is_some() {
                    k.count = visible;
                }
            }
            Op::At if w.rule == Rule::Point && index == 0 && self.width.is_none() => {
                // The explicit pixel supplies geometry inside a uniform step.
                k.width = Some(Width::One);
            }
            Op::At if matches!(w.rule, Rule::ArrayRead | Rule::Prefix) && index == 0 => {
                // A shared stage has no access to a consumer's lexical
                // slots. Its own seed and step must derive without them.
                k.bound.clear();
                k.width = Some(Width::One);
                k.count = 1;
            }
            Op::Show(_) => {
                if let Rule::Map(width) = w.rule {
                    k.width = Some(width);
                    k.count = projection.len();
                }
            }
            Op::Lambda(x) => {
                k.procedure = true;
                k.bound = BTreeSet::from([x]);
            }
            Op::Tabulate(_, i) if w.rule == Rule::BuildRow => {
                k.bound.insert(i);
            }
            Op::Tabulate(_, i) if w.rule == Rule::Table => {
                let Some(Extent::Fixed(lo, hi)) = w.scan else {
                    unreachable!()
                };
                k.width = None;
                k.count = hi.abs_diff(lo);
                k.bound.insert(i);
            }
            Op::Scan(_, a, i) => {
                k.width = match w.scan {
                    Some(Extent::Fixed(..)) => None,
                    _ => Some(Width::One),
                };
                k.count = match w.scan {
                    Some(Extent::Pixels(lo, hi)) => {
                        let rows = projection.len();
                        if index == 0 {
                            rows
                        } else {
                            rows.saturating_mul(hi.max(lo).abs_diff(lo))
                        }
                    }
                    Some(Extent::Fixtures(groups)) => {
                        if index == 0 {
                            groups
                        } else {
                            projection.len()
                        }
                    }
                    Some(Extent::Fixed(lo, hi)) => {
                        if index == 0 {
                            1
                        } else {
                            hi.max(lo).abs_diff(lo)
                        }
                    }
                    None => unreachable!(),
                };
                if index == 1 {
                    k.bound.extend([a, i]);
                }
            }
            Op::CaseOpt(x) if index == 2 => {
                k.bound.insert(x);
            }
            Op::Let(x) if index == 1 => {
                k.bound.insert(x);
            }
            Op::Tabulate(_, i) if w.rule == Rule::BoundSample => {
                k.bound.insert(i);
            }
            Op::Fold(ref d, a, i) if index + 1 == w.inputs().len() => {
                if *d == Domain::Fixture {
                    k.count = projection.fixture_steps(self.clip.map(|s| s.target), self.count);
                }
                k.bound.extend([a, i]);
            }
            _ => {}
        }
        k
    }

    fn supports(
        &self,
        w: &Impl<Id>,
        target: Target,
        projection: &crate::projection::Projection,
    ) -> bool {
        if self.demand
            != match w.rule {
                Rule::Stage | Rule::Table | Rule::LayerTable | Rule::BatchLayer => Demand::Table,
                Rule::Deposit | Rule::MaskedDeposit => Demand::Deposit,
                _ => Demand::Value,
            }
        {
            return false;
        }
        if let Some((x, _)) = w.previous
            && !self.bound.contains(&x)
        {
            return false;
        }
        // A strict field selector or let observes the caller coordinate.
        // Only a delayed producer may be evaluated after the coordinate switch.
        if self.remapped
            && !matches!(
                w.rule,
                Rule::Sample | Rule::BoundSample | Rule::Layer | Rule::ReadLayer | Rule::Mix
            )
        {
            return false;
        }
        if self.procedure
            && !matches!(
                w.rule,
                Rule::Immediate
                    | Rule::Argument
                    | Rule::Primitive
                    | Rule::Reuse
                    | Rule::Fused
                    | Rule::Product
                    | Rule::Project
                    | Rule::Branch
                    | Rule::RangeFold
                    | Rule::Bind
            )
        {
            return false;
        }
        match w.rule {
            Rule::BatchLayer | Rule::LayerTable | Rule::ReadLayer => {
                self.bound.is_empty() && self.width.is_some() && self.clip.is_none()
            }
            Rule::Procedure => self.bound.is_empty() && self.clip.is_none(),
            Rule::Map(Width::Sixteen) | Rule::Broadcast(Width::Sixteen) => {
                target.max_width == Width::Sixteen
            }
            Rule::Table | Rule::Stage => {
                self.bound.is_empty()
                    && self.width.is_some()
                    && (!matches!(w.scan, Some(Extent::Fixtures(_)))
                        || matches!(w.erasure.op, Op::Scan(Domain::Fixture, ..))
                        || self.clip.is_none_or(|s| s.physical_count))
            }
            Rule::ConstantCoordinate => {
                let scope = self.clip.map(|s| (s.target, s.scope));
                self.inside_target
                    && self.width.is_some()
                    && matches!(w.erasure.op, Op::Observe(o) if projection.geometry.constant(scope, o).is_some())
            }
            Rule::SharedCoordinate => self.width.is_some() && self.clip.is_some(),
            Rule::ArrayRead | Rule::Prefix => true,
            Rule::Point => true,
            // The caller index is the physical fixture index outside a clip.
            Rule::Current => self.width.is_some() && self.clip.is_none(),
            Rule::Pixel
            | Rule::BoundSample
            | Rule::Membership
            | Rule::SpatialFold
            | Rule::Lookup
            | Rule::ReadColumn
            | Rule::Coordinate
            | Rule::MaskedClip
            | Rule::MaskedVoices => self.width.is_some(),
            Rule::Argument => matches!(w.erasure.op,Op::Var(x) if self.bound.contains(&x)),
            _ => true,
        }
    }
    fn issues(&self, weight: u64) -> u64 {
        let lanes = self.width.unwrap_or(Width::One).lanes();
        u64::from(self.count) * weight + u64::from(self.count.div_ceil(lanes))
    }
}

fn weight(p: Primitive) -> u64 {
    use Primitive::{Atan2, Cos, Div, Exp, FloorDiv, Log, Pow, Rem, Sin, Sqrt, Tan};
    match p {
        Div | FloorDiv | Rem => 4,
        Sin | Cos | Tan | Atan2 | Log | Exp | Sqrt | Pow => 16,
        _ => 1,
    }
}

// Ceil(work * active / duration) without forming the potentially overflowing
// product. Use it for each expression behind an invocation's activity guard.
fn invocation_work(work: u64, clock: Clock, copies: u8, duration: u32) -> u64 {
    match clock {
        Clock::Played => work.saturating_mul(u64::from(copies)),
        Clock::Timed {
            start,
            duration: span,
        } => {
            let active = u64::from(duration.saturating_sub(start.0).min(span.0));
            let total = u64::from(duration);
            (work / total) * active + ((work % total) * active).div_ceil(total)
        }
    }
}

// Structural ordering is independent of allocation addresses. An identical
// back-pointer can be skipped without recursively comparing both subgraphs.
impl Ord for Plan {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn children(a: &[Rc<Plan>], b: &[Rc<Plan>]) -> std::cmp::Ordering {
            for (x, y) in a.iter().zip(b) {
                if !Rc::ptr_eq(x, y) {
                    let order = x.cmp(y);
                    if !order.is_eq() {
                        return order;
                    }
                }
            }
            a.len().cmp(&b.len())
        }
        self.work
            .cmp(&other.work)
            .then_with(|| self.key.cmp(&other.key))
            .then_with(|| self.direct.cmp(&other.direct))
            .then_with(|| self.compact.cmp(&other.compact))
            .then_with(|| self.source.cmp(&other.source))
            .then_with(|| {
                if Rc::ptr_eq(&self.witness, &other.witness) {
                    std::cmp::Ordering::Equal
                } else {
                    self.witness.cmp(&other.witness)
                }
            })
            .then_with(|| children(&self.inputs, &other.inputs))
            .then_with(|| children(&self.stages, &other.stages))
    }
}
impl PartialOrd for Plan {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Plan {
    // Local work excludes hoisted materializations, and local storage
    // excludes all shared blocks. The stage list is a dependency-ordered
    // union, so a common ancestor of two staged consumers occurs once here.
    // Include it when ranking alternatives and at the entry boundary only.
    fn estimate(&self) -> (u64, u64) {
        let mut work = self.work;
        let mut compact = self.compact;
        for stage in &self.stages {
            let copies = stage.key.clip.map_or(1, |s| u64::from(s.copies));
            compact = compact.saturating_add(stage.compact.saturating_mul(copies));
            // Each materialization visits every cell for every copy. Its
            // guarded expressions were costed in push. Procedures execute
            // only when charged by the caller.
            if stage.witness.rule != Rule::Procedure {
                work = work.saturating_add(stage.work.saturating_mul(copies));
            }
        }
        (work, compact)
    }
    fn contains(&self, key: &Key) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending = vec![self];
        while let Some(plan) = pending.pop() {
            if &plan.key == key {
                return true;
            }
            if seen.insert(std::ptr::from_ref(plan)) {
                pending.extend(plan.inputs.iter().map(Rc::as_ref));
            }
        }
        false
    }
    fn seed(key: &Key, w: &Impl<Id>, sat: &Saturated, pixels: u32) -> Self {
        let simple = key.issues(1);
        let mut compact = 1;
        let work = match w.rule {
            Rule::RowRead | Rule::PreviousRead => simple,
            Rule::BuildRow => {
                let row = w.sort.row().unwrap();
                compact += u64::from(row.storage().unwrap_or(u32::MAX));
                simple.saturating_mul(u64::from(row.hi.abs_diff(row.lo)))
            }
            Rule::Optional | Rule::Case | Rule::Variant | Rule::Payload => simple,
            Rule::Invoke => 2 * simple,
            Rule::Procedure => 0,
            Rule::Text => {
                let n = (donder_values::TEXT_LIMIT + 1) as u64;
                compact += n;
                simple.saturating_mul(n)
            }
            Rule::TextLength
            | Rule::Immediate
            | Rule::QueryTime
            | Rule::Argument
            | Rule::Coordinate
            | Rule::SharedCoordinate
            | Rule::ConstantCoordinate
            | Rule::Branch
            | Rule::RangeFold => simple,
            Rule::ReadColumn => {
                compact += u64::from(pixels);
                simple
            }
            Rule::Primitive | Rule::Fused | Rule::Reuse => {
                let k = w.kernel.expect("typed kernel");
                let copies = if w.rule == Rule::Reuse {
                    k.inputs().len() as u64 - 1
                } else {
                    0
                };
                compact += copies;
                key.issues(weight(k.primitive())) + copies * simple
            }
            Rule::Map(width) | Rule::Broadcast(width) => {
                compact += u64::from(width.lanes());
                let Op::Show(show) = &w.erasure.op else {
                    unreachable!("output")
                };
                let packing = show.routes.iter().fold(0u64, |sum, r| {
                    sum.saturating_add(
                        (r.pixels.len() as u64).saturating_mul(1 + r.encoding.width() as u64),
                    )
                });
                packing
                    .saturating_add(u64::from(pixels) + u64::from(pixels.div_ceil(width.lanes())))
            }
            Rule::Membership => 3 * simple,
            Rule::SpatialFold | Rule::Pixel => simple,
            Rule::BoundSample => 2 * simple,
            Rule::Point => 5 * simple,
            Rule::Lookup => {
                compact += 4 * u64::from(pixels);
                5 * simple
            }
            Rule::Product | Rule::Sample | Rule::Current => 0,
            Rule::Resource => simple,
            Rule::SelectAsset => simple.saturating_mul(2 + 4 * w.resources.len() as u64),
            Rule::Table | Rule::Stage => match w.scan {
                Some(Extent::Fixed(lo, hi)) => u64::from(hi.max(lo).abs_diff(lo)) + 1,
                Some(Extent::Pixels(lo, hi)) => {
                    (u64::from(hi.max(lo).abs_diff(lo)) + 1) * u64::from(pixels)
                }
                Some(Extent::Fixtures(n)) => u64::from(n) + u64::from(pixels),
                None => unreachable!(),
            },
            Rule::ArrayRead => 5 * simple,
            Rule::Prefix | Rule::Project | Rule::Bind => simple,
            Rule::Inspect => simple,
            Rule::Voices | Rule::MaskedVoices => 6 * simple * u64::from(w.copies),
            Rule::Timed => 4 * simple,
            Rule::MaskedClip => {
                compact += u64::from(pixels);
                4 * simple
            }
            Rule::BatchLayer => {
                compact += 3 * u64::from(pixels);
                simple
            }
            Rule::Deposit | Rule::MaskedDeposit => {
                if w.rule == Rule::MaskedDeposit {
                    compact += u64::from(pixels);
                }
                // One test per render. Only active clips execute a pixel pass.
                2
            }
            Rule::ReadLayer => 2 * simple,
            Rule::LayerTable => {
                compact += 3 * u64::from(pixels);
                simple.saturating_mul(2 + w.inputs().len() as u64)
            }
            Rule::Layer | Rule::Mix => simple.saturating_mul(1 + w.inputs().len() as u64),
        };
        Self {
            work,
            compact,
            key: key.clone(),
            source: sat.origins[&key.class],
            direct: Rule::DIRECT.contains(&w.rule),
            witness: Rc::new(w.clone()),
            inputs: vec![],
            stages: vec![],
        }
    }
    fn append(&self, child: &Rc<Plan>, duration: u32) -> Option<Self> {
        let mut next = self.clone();
        next.push(child, duration)?;
        Some(next)
    }
    fn push(&mut self, child: &Rc<Plan>, duration: u32) -> Option<()> {
        let index = self.inputs.len();

        let mut storage = child.compact;
        if index == 0 && matches!(self.witness.rule, Rule::Table | Rule::Stage) {
            // Before appending the first input, work is the number of
            // stored cells, including one seed per row.
            let words = super::extent(&child.witness.sort).unwrap_or(u32::MAX);
            storage = storage.saturating_add(self.work.saturating_mul(u64::from(words)));
        }
        let extra = match (&self.witness.erasure.op, index) {
            // The machine always iterates and stores the whole span. Each
            // seed and step expression has its own activity guard. A table's
            // unused seed has no input expression and no guard.
            (Op::Scan(..) | Op::Tabulate(..), _)
                if matches!(self.witness.rule, Rule::Stage | Rule::Table)
                    && self.key.clip.is_some() =>
            {
                let (_, clock) = self.key.clip.and_then(|s| s.origin).expect("stage clock");
                (4 * child.key.issues(1))
                    .saturating_add(invocation_work(child.work, clock, 1, duration))
            }
            (Op::Tabulate(..), _) if self.witness.rule == Rule::BuildRow => {
                let row = self.witness.sort.row().unwrap();
                child
                    .work
                    .saturating_mul(u64::from(row.hi.abs_diff(row.lo)))
            }
            (Op::At, 0) if matches!(self.witness.rule, Rule::ArrayRead | Rule::Prefix) => {
                // Only absolute tables can supply a uniform invocation.
                if self.key.width.is_none()
                    && !matches!(child.witness.scan, Some(Extent::Fixed(..)))
                {
                    return None;
                }
                storage = 0;
                0
            }
            (Op::Mix, 0) if self.witness.rule == Rule::ReadLayer => {
                storage = 0;
                0
            }
            (Op::Apply, 0) if self.witness.rule == Rule::Invoke => {
                storage = 0;
                child.work
            }
            (Op::Show(_), _) => {
                let (work, compact) = child.estimate();
                storage = compact;
                work
            }
            (Op::Fold(Domain::Fixture, ..), 1) => child.work.saturating_add(child.key.issues(1)),
            (Op::Fold(..), 1) if self.witness.rule == Rule::SpatialFold => child
                .work
                .saturating_add(self.key.issues(1))
                .saturating_mul(self.witness.elements as u64),
            (Op::Fold(..), 3) => {
                let bound = |i: usize| match self.inputs[i].witness.erasure.op {
                    Op::Literal(Literal::Scalar(Scalar::Int(v))) => Some(v),
                    _ => None,
                };
                let trips = match (bound(0), bound(1)) {
                    (Some(lo), Some(hi)) if hi > lo => hi.abs_diff(lo),
                    (Some(_), Some(_)) => 0,
                    _ => 8,
                };
                child
                    .work
                    .saturating_add(self.key.issues(1))
                    .saturating_mul(u64::from(trips))
            }
            (Op::Clip(_, _, _, clock), _) => {
                storage = storage.saturating_mul(u64::from(self.witness.copies));
                let mut work = child.work;
                if matches!(self.witness.rule, Rule::Deposit | Rule::MaskedDeposit) {
                    // Membership scans the domain, but read / lighten /
                    // write is performed only on the matching pixels.
                    if self.witness.rule == Rule::MaskedDeposit {
                        work = work.saturating_add(u64::from(self.key.count));
                    }
                    work = work.saturating_add(3 * u64::from(child.key.count));
                }
                let guarded = invocation_work(work, *clock, self.witness.copies, duration);
                if self.witness.rule == Rule::MaskedClip {
                    // The clock guard runs only inside the membership guard.
                    guarded.saturating_add(4 * child.key.issues(1))
                } else {
                    guarded
                }
            }
            (Op::If | Op::CaseOpt(_), 2) => child.work.saturating_sub(self.inputs[1].work),
            (Op::Layer, _)
                if self.witness.rule != Rule::BatchLayer
                    && index > 0
                    && matches!(
                        self.inputs[0].witness.erasure.op,
                        Op::Literal(Literal::Scalar(Scalar::Bool(false)))
                    ) =>
            {
                0
            }
            _ => child.work,
        };
        self.inputs.push(child.clone());
        let stages = &mut self.stages;
        if !matches!(self.witness.erasure.op, Op::Show(_)) {
            for producer in child.stages.iter().chain(
                matches!(
                    child.witness.rule,
                    Rule::Table
                        | Rule::Stage
                        | Rule::LayerTable
                        | Rule::BatchLayer
                        | Rule::Procedure
                )
                .then_some(child),
            ) {
                if let Some(previous) = stages.iter().find(|s| s.key == producer.key) {
                    if previous != producer {
                        return None;
                    }
                } else {
                    stages.push(producer.clone());
                }
            }
        }
        self.work = self.work.saturating_add(extra);
        self.compact = self.compact.saturating_add(storage);
        self.direct &= child.direct;
        Some(())
    }
}

// Count structural pruning separately from discarded cyclic derivations.
// Reserve the cheapest direct plan and the smallest storage estimate even
// when a large class offers many equally fast alternatives.
fn retain(choices: &mut Choices, limit: usize, pruned: &mut usize) {
    choices.sort_by(|a, b| a.estimate().0.cmp(&b.estimate().0).then_with(|| a.cmp(b)));
    choices.dedup();
    reserve(choices, limit, pruned, Rc::as_ref);
}
fn reserve<T>(choices: &mut Vec<T>, limit: usize, pruned: &mut usize, plan: impl Fn(&T) -> &Plan) {
    if choices.len() <= limit {
        return;
    }
    *pruned += choices.len() - limit;
    let direct = choices.iter().position(|p| plan(p).direct);
    let compact = choices
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| plan(p).estimate().1)
        .unwrap()
        .0;
    // A materialized layer pays the whole producer cost at its first
    // consumer. Retain a cheap read for later fan-out, before the parent
    // can see that several operands share the same producer.
    let shared = (limit >= 4)
        .then(|| {
            choices
                .iter()
                .enumerate()
                .filter(|(_, choice)| {
                    plan(choice)
                        .stages
                        .iter()
                        .any(|s| matches!(s.witness.rule, Rule::LayerTable | Rule::BatchLayer))
                })
                .min_by_key(|(_, choice)| {
                    let p = plan(choice);
                    (p.compact, p.estimate().1, p.work)
                })
                .map(|(i, _)| i)
        })
        .flatten();
    let mut budget = limit
        - 1
        - usize::from(direct.is_some_and(|i| i != compact))
        - usize::from(shared.is_some_and(|i| i != compact && Some(i) != direct));
    let mut index = 0;
    choices.retain(|_| {
        let reserved = Some(index) == direct || index == compact || Some(index) == shared;
        index += 1;
        if reserved {
            true
        } else if budget > 0 {
            budget -= 1;
            true
        } else {
            false
        }
    });
}

pub(super) fn relax(
    sat: &Saturated,
    target: Target,
    defs: &Definitions,
    limit: usize,
) -> Result<(Choices, usize), CompileError> {
    let root = Key {
        class: sat.root,
        width: None,
        count: 1,
        clip: None,
        demand: Demand::Value,
        procedure: false,
        remapped: false,
        inside_target: false,
        bound: BTreeSet::new(),
    };
    let Op::Show(show) = &defs.term(sat.origins[&sat.root]).expect("root").op else {
        unreachable!("show")
    };
    let pixels = sat.projection.len();
    let (jobs, order) = jobs::build(sat, target, root);
    let mut ready: Vec<Choices> = vec![vec![]; jobs.len()];
    let mut pruned = 0;
    // Process each component in dependency order before revisiting
    // consumers. A low-numbered, high-fan-in user may gain thousands
    // of producers in a single pass. Coalesce those notifications.
    let mut pending = std::collections::VecDeque::new();
    let mut queued = vec![false; jobs.len()];
    let mut order = order.into_iter().peekable();
    while let Some(&first) = order.peek() {
        let group = jobs[first].component;
        while let Some(id) = order.next_if(|&id| jobs[id].component == group) {
            queued[id] = true;
            pending.push_back(id);
        }
        while let Some(id) = pending.pop_front() {
            queued[id] = false;
            let job = &jobs[id];
            let key = &job.key;
            let mut choices = ready[id].clone();
            for &(w, ref inputs) in &job.options {
                if inputs.iter().any(|&i| ready[i].is_empty()) {
                    continue;
                }
                let seed = Plan::seed(key, w, sat, pixels);
                if inputs.len() > 8 && inputs.iter().all(|&i| jobs[i].component != group) {
                    choices.extend(wide::merge(
                        seed,
                        inputs.iter().map(|&i| &ready[i]),
                        show.duration.0,
                        limit,
                        &mut pruned,
                    ));
                    continue;
                }
                let mut partial = vec![Rc::new(seed)];
                for &input in inputs {
                    let mut next = vec![];
                    for child in &ready[input] {
                        if jobs[input].component == group && child.contains(key) {
                            continue;
                        }
                        for p in &partial {
                            if let Some(combo) = p.append(child, show.duration.0) {
                                next.push(Rc::new(combo));
                            }
                        }
                    }
                    retain(&mut next, limit, &mut pruned);
                    partial = next;
                    if partial.is_empty() {
                        break;
                    }
                }
                choices.extend(partial);
            }
            retain(&mut choices, limit, &mut pruned);
            if !choices.is_empty() && ready[id] != choices {
                ready[id] = choices;
                for &user in &job.users {
                    if jobs[user].component == group && !queued[user] {
                        queued[user] = true;
                        pending.push_back(user);
                    }
                }
            }
        }
    }
    let mut complete = std::mem::take(&mut ready[0]);
    if complete.is_empty() {
        // Interning visits users before dependencies. Follow only blocked
        // inputs from the root so a failed alternative under an otherwise
        // solved job cannot mask the actual coverage gap.
        let mut missing = 0;
        let mut blocked = vec![0];
        let mut seen = vec![false; jobs.len()];
        while let Some(id) = blocked.pop() {
            if std::mem::replace(&mut seen[id], true) {
                continue;
            }
            let job = &jobs[id];
            if job.options.is_empty() {
                missing = id;
                break;
            }
            if job.component > jobs[missing].component {
                missing = id;
            }
            for (_, inputs) in &job.options {
                blocked.extend(inputs.iter().copied().filter(|&i| ready[i].is_empty()));
            }
        }
        return Err(CompileError::Coverage(
            sat.origins[&jobs[missing].key.class],
        ));
    }
    if pruned > 0 {
        let ready = jobs
            .into_iter()
            .zip(ready)
            .filter(|(_, v)| !v.is_empty())
            .map(|(job, v)| (Rc::unwrap_or_clone(job.key), v))
            .collect();
        deviation::explore(
            &mut complete,
            &ready,
            sat,
            pixels,
            show.duration.0,
            &mut pruned,
        );
    }
    Ok((complete, pruned))
}

#[cfg(test)]
mod tests {
    use super::{Choices, Key, Node, Plan, Rc, Saturated, Target, Width, relax};
    use crate::{CompileError, Compiler, Rule, graph::saturate, support::finish};
    use donder_ir::{Builder, Observation, Op, Pixel};
    use donder_values::{Number, Primitive};

    // Independent depth-first Cartesian enumeration for this acyclic graph.
    fn enumerate(g: &Saturated, key: &Key, t: Target) -> Choices {
        let mut all = vec![];
        for node in &g.graph[key.class].nodes {
            let Node::Implementation(w) = node else {
                continue;
            };
            if !key.supports(w, t, &g.projection) {
                continue;
            }
            let mut products = vec![Rc::new(Plan::seed(key, w, g, g.projection.len()))];
            for i in 0..w.inputs().len() {
                let variants = enumerate(
                    g,
                    &super::free::Free::infer(g).restrict(key.child(w, i, &g.projection)),
                    t,
                );
                let mut pairs = vec![];
                for x in &products {
                    for y in &variants {
                        if let Some(plan) = x.append(y, 1_000_000) {
                            pairs.push(Rc::new(plan));
                        }
                    }
                }
                products = pairs;
            }
            all.extend(products);
        }
        all
    }

    #[test]
    fn resolved_boolean_matches_do_not_reenter_their_own_class() {
        use donder_ir::{Literal, Type};
        use donder_values::{Kind, Scalar};
        let mut b = Builder::new(vec![Pixel {
            fixture: 0,
            local: 0,
            strand: 0,
            along: 0,
            position: [Number::ZERO; 3],
        }])
        .unwrap();
        let mut yes = b
            .add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
            .unwrap();
        let no = b
            .add(Op::Literal(Literal::Scalar(Scalar::Bool(false))), [])
            .unwrap();
        let absent = b.add(Op::Skip(Type::Scalar(Kind::Int)), []).unwrap();
        for _ in 0..64 {
            let binder = b.binder(Type::Scalar(Kind::Int)).unwrap();
            yes = b.add(Op::CaseOpt(binder), [absent, yes, no]).unwrap();
        }
        let v = b.add(Op::Prim(Primitive::Float), [yes]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [v, v, v]).unwrap();
        let program = finish(b, rgb);
        let graph = saturate(&program, &Rule::DIRECT, false);
        let (plans, _) = relax(&graph, Target::DESKTOP, program.definitions(), 4).unwrap();
        let (jobs, _) = super::jobs::build(&graph, Target::DESKTOP, plans[0].key.clone());
        assert!(
            jobs.iter()
                .flat_map(|j| &j.options)
                .any(|(w, _)| w.rule == Rule::Immediate)
        );
        assert!(
            jobs.iter()
                .flat_map(|j| &j.options)
                .all(|(w, _)| w.rule != Rule::Case)
        );
    }

    #[test]
    fn a_procedure_keeps_its_argument_but_not_a_dead_literal_dependency() {
        use donder_ir::{Literal, Type};
        use donder_values::{Kind, Scalar};

        let mut b = Builder::new(vec![Pixel {
            fixture: 0,
            local: 0,
            strand: 0,
            along: 0,
            position: [Number::ZERO; 3],
        }])
        .unwrap();
        let [no, yes] = [false, true].map(|v| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Bool(v))), [])
                .unwrap()
        });
        let x = b.binder(Type::Scalar(Kind::Float)).unwrap();
        let value = b.add(Op::Var(x), []).unwrap();
        let arg = b.add(Op::Prim(Primitive::Present), [value]).unwrap();
        // The dead arm reads x. After selecting the first arm this class
        // contains both a literal and a recursive conditional.
        let always = b.add(Op::If, [yes, yes, arg]).unwrap();
        let choice = b.add(Op::If, [arg, always, no]).unwrap();
        let same = b.add(Op::If, [arg, choice, choice]).unwrap();
        let helper = b.add(Op::Lambda(x), [same]).unwrap();
        let time = b.add(Op::Observe(Observation::Time), []).unwrap();
        let call = b.add(Op::Apply, [helper, time]).unwrap();
        let v = b.add(Op::Prim(Primitive::Float), [call]).unwrap();
        let color = b.add(Op::Prim(Primitive::Rgb), [v; 3]).unwrap();
        let p = finish(b, color);
        let mut rules = Rule::DIRECT.to_vec();
        rules.extend([Rule::Procedure, Rule::Invoke]);
        let g = saturate(&p, &rules, true);
        let (plans, _) = relax(&g, Target::DESKTOP, p.definitions(), 4).unwrap();
        let (jobs, _) = super::jobs::build(&g, Target::DESKTOP, plans[0].key.clone());
        let branch = jobs
            .iter()
            .find(|j| j.key.procedure && j.options.iter().any(|(w, _)| w.rule == Rule::Branch))
            .unwrap();
        assert!(branch.key.bound.contains(&x));
        assert!(g.graph[branch.key.class].nodes.iter().any(|n| {
            matches!(n, Node::Implementation(w)
                if w.rule == Rule::Branch && w.inputs().contains(&branch.key.class))
        }));
        let (_, inputs) = branch
            .options
            .iter()
            .find(|(w, _)| w.rule == Rule::Branch)
            .unwrap();
        assert!(inputs.iter().all(|&i| jobs[i].key != branch.key));
        let literal = &jobs[inputs[1]];
        assert!(literal.key.procedure && literal.key.bound.is_empty());
        assert!(
            literal
                .options
                .iter()
                .any(|(w, _)| w.rule == Rule::Immediate)
        );
    }

    #[test]
    fn nested_stages_agree_across_direct_and_indirect_reads() {
        use donder_ir::{Domain, Literal, Type};
        use donder_values::{Kind, Scalar};

        let mut b = Builder::new(
            (0..17)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    strand: 0,
                    along: local,
                    position: [Number::ZERO; 3],
                })
                .collect(),
        )
        .unwrap();
        let mut int = |i| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(i))), [])
                .unwrap()
        };
        let zero = int(0);
        let one = int(1);
        let hi = int(3);
        let ty = Type::Scalar(Kind::Int);
        let a = b.binder(ty.clone()).unwrap();
        let i = b.binder(ty.clone()).unwrap();
        let prev = b.add(Op::Var(a), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [prev, prev]).unwrap();
        let first = b
            .add(Op::Scan(Domain::Range, a, i), [zero, hi, one, step])
            .unwrap();
        let a = b.binder(ty.clone()).unwrap();
        let i = b.binder(ty).unwrap();
        let prev = b.add(Op::Var(a), []).unwrap();
        let j = b.add(Op::Var(i), []).unwrap();
        let delta = b.add(Op::At, [first, j, zero]).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [prev, delta]).unwrap();
        let second = b
            .add(Op::Scan(Domain::Range, a, i), [zero, hi, zero, step])
            .unwrap();
        let ix = b.add(Op::Observe(Observation::Index), []).unwrap();
        let mut read = |field| {
            let n = b.add(Op::At, [field, ix, zero]).unwrap();
            b.add(Op::Prim(Primitive::Float), [n]).unwrap()
        };
        let x = read(first);
        let y = read(second);
        let rgb = b.add(Op::Prim(Primitive::Rgb), [x, y, y]).unwrap();
        let p = finish(b, rgb);
        let mut rules = Rule::DIRECT.to_vec();
        rules.extend([Rule::Map(Width::Sixteen), Rule::Fused, Rule::Reuse]);
        let g = saturate(&p, &rules, false);
        let t = Target::DESKTOP;
        let defs = p.definitions();
        let (bounded, pruned) = relax(&g, t, defs, 4).unwrap();
        let mut all = enumerate(&g, &bounded[0].key, t);
        all.sort();
        // Two strip widths and three implementations of the first
        // addition. There are three paths to it, but all must agree.
        assert_eq!(all.len(), 6);
        assert!(pruned > 0);
        assert!(bounded.iter().all(|plan| all.contains(plan)));
        assert_eq!(bounded[0].work, all[0].work);
        assert!(bounded.iter().any(|plan| plan.direct));
        for plan in &all {
            let entry = &plan.inputs[0];
            assert_eq!(entry.stages.len(), 2);
            let first = &entry.stages[0];
            let second = &entry.stages[1];
            assert!(second.stages.as_slice() == [first.clone()]);
            assert!(plan.visit(defs, &g.projection, |_, _, _, _| {}).is_ok());
            // Each stage stores four cells, loads a seed, then executes
            // three steps. The second performs four operations per step.
            assert_eq!(second.work, 4 + 2 + 3 * 4 * 2);
            let step = &first.inputs[1];
            let fused = step.witness.rule == Rule::Fused;
            assert_eq!(first.work, 4 + 2 + 3 * if fused { 4 } else { 6 });
            // One map, the RGB kernel, and three channels of three
            // operations (fetch, index and conversion), plus both stages.
            let dispatches = if plan.witness.rule == Rule::Map(Width::One) {
                17
            } else {
                2
            };
            assert_eq!(plan.work, 11 * (17 + dispatches) + first.work + second.work);
            assert_eq!(
                plan.compact,
                1 + u64::from(entry.key.width.unwrap().lanes())
                    + entry.compact
                    + first.compact
                    + second.compact
            );
        }
    }

    fn timed_scan() -> (donder_ir::Program, donder_ir::ClipId, donder_ir::Clock) {
        use donder_ir::{Clock, Domain, Literal, Scope, Show, Type};
        use donder_values::{Color, Kind, Scalar, Tick};

        let mut b = Builder::new(vec![Pixel {
            fixture: 0,
            local: 0,
            strand: 0,
            along: 0,
            position: [Number::ZERO; 3],
        }])
        .unwrap();
        let target = b.target(vec![vec![0]]).unwrap();
        let mut literal = |s| b.add(Op::Literal(Literal::Scalar(s)), []).unwrap();
        let yes = literal(Scalar::Bool(true));
        let black = literal(Scalar::Color(Color::BLACK));
        let lo = literal(Scalar::Int(0));
        let hi = literal(Scalar::Int(3));
        let a = b.binder(Type::Scalar(Kind::Color)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let time = b.add(Op::Observe(Observation::Time), []).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [time; 3]).unwrap();
        let scan = b
            .add(Op::Scan(Domain::Range, a, i), [lo, hi, black, rgb])
            .unwrap();
        let index = b.add(Op::Observe(Observation::Index), []).unwrap();
        let sample = b.add(Op::At, [scan, index, black]).unwrap();
        let x = b.binder(Domain::signal().index_type()).unwrap();
        let field = b.add(Op::Tabulate(Domain::signal(), x), [sample]).unwrap();
        let clock = Clock::Timed {
            start: Tick(100),
            duration: Tick(250),
        };
        let id = b.clip_id();
        let clip = b
            .add(Op::Clip(id, target, Scope::WholeTarget, clock), [field])
            .unwrap();
        let layer = b.add(Op::Layer, [yes, clip]).unwrap();
        let show = Show {
            duration: Tick(1000),
            rate: 100.try_into().unwrap(),
            outputs: vec![],
            routes: vec![],
            always: vec![],
            transitions: vec![],
        };
        let root = b.add(Op::Show(show), [layer]).unwrap();
        (b.finish(root).unwrap(), id, clock)
    }

    #[test]
    fn a_layer_can_read_its_own_class_under_a_table_demand() {
        let (p, _, _) = timed_scan();
        let mut rules = Rule::DIRECT.to_vec();
        rules.extend([Rule::ReadLayer, Rule::LayerTable]);
        let g = saturate(&p, &rules, true);
        let (plans, _) = relax(&g, Target::DESKTOP, p.definitions(), 4).unwrap();
        let (jobs, _) = super::jobs::build(&g, Target::DESKTOP, plans[0].key.clone());
        let (reader, table) = jobs
            .iter()
            .find_map(|j| {
                j.options
                    .iter()
                    .find(|(w, _)| w.rule == Rule::ReadLayer)
                    .map(|(_, args)| (j, &jobs[args[0]]))
            })
            .unwrap();
        assert_eq!(reader.key.class, table.key.class);
        assert_eq!(reader.key.demand, super::Demand::Value);
        assert_eq!(table.key.demand, super::Demand::Table);
        assert!(
            table
                .options
                .iter()
                .any(|(w, _)| w.rule == Rule::LayerTable)
        );
    }

    #[test]
    fn timed_clip_discounts_guarded_expressions_but_visits_every_stage_cell() {
        use donder_machine::Instruction;
        let (p, id, clock) = timed_scan();
        let g = saturate(&p, &Rule::DIRECT, false);
        let (plans, _) = relax(&g, Target::DESKTOP, p.definitions(), 4).unwrap();
        let plan = &plans[0];
        let entry = &plan.inputs[0];
        let clip = &entry.inputs[1];
        assert_eq!(clip.witness.rule, Rule::Timed);
        // Four guard operations, then one quarter of index and fetch.
        assert_eq!(clip.inputs[0].work, 4);
        assert_eq!(clip.work, 4 * 2 + 1);
        assert_eq!(entry.stages.len(), 1);
        let stage = &entry.stages[0];
        assert_eq!(stage.key.clip.unwrap().origin, Some((id, clock)));
        // Four cell stores and guards, then a quarter of the seed and
        // three RGB steps. Each guard uses four simple instructions.
        let seed = &stage.inputs[0];
        let step = &stage.inputs[1];
        assert_eq!((seed.work, step.work), (2, 24));
        assert_eq!(stage.work, 4 + 4 * 4 * 2 + 1 + 6);
        // One pixel and one dispatch, with the full stage paid once.
        assert_eq!(plan.work, 2 + entry.work + stage.work);
        let mut order = vec![];
        plan.visit(p.definitions(), &g.projection, |_, i, _, _| match i {
            Some(Instruction::Stage(_)) => order.push("stage"),
            Some(Instruction::Active(..)) => order.push("guard"),
            _ => {}
        })
        .unwrap();
        assert_eq!(order, ["stage", "guard", "guard", "guard"]);
    }

    #[test]
    fn timed_and_played_work_saturate_at_full_width() {
        use donder_ir::Clock;
        use donder_values::Tick;
        let timed = Clock::Timed {
            start: Tick(1),
            duration: Tick(u32::MAX - 1),
        };
        assert_eq!(
            super::invocation_work(u64::MAX, timed, 1, u32::MAX),
            u64::MAX - (u64::from(u32::MAX) + 2)
        );
        assert_eq!(super::invocation_work(7, timed, 1, 2), 4);
        assert_eq!(super::invocation_work(7, timed, 1, 1), 0);
        assert_eq!(
            super::invocation_work(u64::MAX, Clock::Played, 16, 1),
            u64::MAX
        );
    }

    #[test]
    fn bounded_vs_exhaustive() {
        let mut b = Builder::new(
            (0..17)
                .map(|local| Pixel {
                    fixture: 0,
                    local,
                    strand: 0,
                    along: local,
                    position: [Number::ZERO; 3],
                })
                .collect(),
        )
        .unwrap();
        let t = b.add(Op::Observe(Observation::Fraction), []).unwrap();
        let f = b.add(Op::Prim(Primitive::Add), [t, t]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [f, f, f]).unwrap();
        let p = finish(b, rgb);
        let mut rules = Rule::DIRECT.to_vec();
        rules.extend([Rule::Map(Width::Sixteen), Rule::Fused, Rule::Reuse]);
        let g = saturate(&p, &rules, true);
        let defs = p.definitions();
        let t = Target::DESKTOP;
        let (bounded, pruned) = relax(&g, t, defs, 4).unwrap();
        let all = enumerate(&g, &bounded[0].key, t);
        assert_eq!(all.len(), 66);
        assert!(pruned > 0);
        // The sole consumer of f uses it three times. Varying f at all
        // those uses must discover more plans than the root's four.
        assert!((5..=16).contains(&bounded.len()));
        assert!(bounded.iter().any(|p| p.direct));
        assert!(bounded.iter().all(|p| all.contains(p)));
        let scored = |p: &Rc<Plan>| {
            let (l, _, _) = p.visit(defs, &g.projection, |_, _, _, _| {}).unwrap();
            (p.work, l.required(), l.image_bytes())
        };
        let mut compiler = Compiler::default();
        let minimum = all.iter().map(scored).map(|s| s.1).min().unwrap();
        for region in [minimum, u32::MAX] {
            let best = all
                .iter()
                .map(scored)
                .filter(|s| s.1 <= region)
                .min()
                .unwrap();
            let layout = compiler
                .compile(&p, &Target { region, ..t })
                .unwrap()
                .layout();
            assert_eq!(
                (
                    compiler.evidence().work,
                    layout.required(),
                    layout.image_bytes()
                ),
                best
            );
            assert!(compiler.evidence().pruned > 0);
            assert_eq!(compiler.evidence().emissions, 1);
        }
        assert!(matches!(
            compiler.compile(
                &p,
                &Target {
                    region: minimum - 1,
                    ..t
                }
            ),
            Err(CompileError::SearchExhausted { .. })
        ));
        assert_eq!(compiler.evidence().emissions, 0);
    }
}
