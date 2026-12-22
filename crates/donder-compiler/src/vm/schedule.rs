//! Index abstraction for the typed graph. Free variables determine the
//! available shapes. Consumers constrain placement by propagating demand
//! backwards. Each live term has a single record indexed by its graph ID.
use super::{
    facts::{Facts, Fold, Guard, Indexing, Region, RegionId, Searches, Stage, Term, is_leaf},
    premises::Terms,
    structural_operands,
};
use crate::semantics::Graph;
use donder_language::ir::{Domain, Loop, Node, Op, distinct};
use donder_language::values::Value;
use donder_language::vm::{Bank, Slot};

pub(super) struct BodyLiterals {
    pub(super) nodes: Vec<Node>,
    pub(super) prefer_local: bool,
}

fn guard(graph: &Graph, data: &Loop) -> Option<Guard> {
    if graph.domain(data.index).per_pixel() {
        return None;
    }
    let no = |node| graph.constant_value(node) == Some(&Value::Bool(false));
    let mut conditions = Vec::new();
    let mut rest = data.filter?;
    while let Op::Select(condition, yes, otherwise) = *graph.op(rest) {
        if graph.domain(condition).per_pixel() {
            break;
        }
        let (holds, next) = match (no(yes), no(otherwise)) {
            (false, true) => (true, yes),
            (true, false) => (false, otherwise),
            _ => break,
        };
        // The suffix is entered only if every preceding guard held.
        if !conditions.contains(&(condition, holds)) {
            conditions.push((condition, holds));
        }
        rest = next;
    }
    (!conditions.is_empty() && graph.domain(rest).per_pixel()).then_some(Guard { conditions, rest })
}

impl Facts {
    /// Both the key projection and the spatial join require one index
    /// shared by the strip. An early exit or paired accumulator changes
    /// which lanes participate, so leave those folds alone.
    pub(super) fn shared_loop(
        &self,
        g: &Graph,
        owner: Node,
    ) -> Option<donder_language::ir::LoopId> {
        use super::facts::Kernel;
        use donder_language::ir::Reducer;
        let Op::Reduce(id) = *g.op(owner) else {
            return None;
        };
        let data = g.loop_(id);
        let fold = &self[owner];
        if !self.products.is_empty()
            || !matches!(fold.fold, Some(Fold::Ordered { .. }))
            || !matches!(fold.kernel, Kernel::Direct)
            || !matches!(data.reducer, Reducer::Sum | Reducer::Min | Reducer::Max)
            || !g.loops_of(owner).is_empty()
            || fold.region.is_none()
            || [data.index, data.start, data.end]
                .iter()
                .any(|&n| g.domain(n).per_pixel())
        {
            return None;
        }
        Some(id)
    }

    /// Estimate pressure without running the cost rules during saturation.
    /// Flags use a separate file. Table entries are packed into a resource
    /// and need no individual loads unless another instruction uses them.
    pub(super) fn body_literals(&self, graph: &Graph) -> Option<BodyLiterals> {
        let limit = usize::from(Slot::SCALARS);
        if self.nodes.len() <= limit / usize::from(Bank::Color.width()) {
            return None;
        }
        let mut nodes = Vec::new();
        let mut words = 0;
        let mut preloads = 0;
        for &node in &self.nodes {
            if graph.domain(node).per_pixel() {
                continue;
            }
            let bank = Bank::for_type(graph.ty(node));
            if bank == Bank::Bool {
                continue;
            }
            if is_leaf(graph, node) {
                let users = &self[node].users;
                if users
                    .iter()
                    .all(|user| matches!(self.indexing.get(user), Some(Indexing::Table(_))))
                {
                    continue;
                }
                preloads += usize::from(bank.width());
                if matches!(
                    graph.constant_value(node),
                    Some(Value::Float(_) | Value::Int(_) | Value::Color(_))
                ) && users.iter().all(|&user| self[user].stage == Stage::Body)
                {
                    nodes.push(node);
                }
            }
            words += usize::from(bank.width());
        }
        (words > limit && !nodes.is_empty()).then_some(BodyLiterals {
            nodes,
            prefer_local: preloads > limit,
        })
    }

    fn derive(
        graph: &Graph,
        root: Node,
        execution: crate::vm::Execution,
        literals: &[Node],
    ) -> Self {
        use super::{facts::Kernel, kernel::winner};
        let mut facts = Self {
            execution: crate::vm::Execution {
                local_literals: !literals.is_empty(),
                ..execution
            },
            enums: Vec::new(),
            indexing: Default::default(),
            searches: Searches::new(),
            projections: Default::default(),
            disks: Default::default(),
            neighbors: Default::default(),
            products: Default::default(),
            terms: (0..graph.nodes().len()).map(|_| Term::default()).collect(),
            regions: vec![Region::default()],
            fields: Vec::new(),
            producers: Vec::new(),
            nodes: Vec::new(),
        };
        // Record uses as we lower from the result. A rewrite redirects
        // demand before we reach its producers, eliminating dead subgraphs.
        let mut nodes = Vec::new();
        for node in graph.nodes().rev() {
            if node != root && facts[node].users.is_empty() {
                continue;
            }
            nodes.push(node);
            if execution.search
                && let Some(search) = super::search::find(graph, node)
            {
                facts.searches.insert(node, search);
            }
            let args = if !execution.baseline
                && let Some((best, default)) = winner(graph, node)
                && matches!(facts[best].kernel, Kernel::Direct)
            {
                facts[node].kernel = Kernel::Winner { best, default };
                facts[best].kernel = Kernel::Extremum { projection: node };
                vec![best, default]
            } else {
                structural_operands(graph, node)
            };
            for &arg in &args {
                facts[arg].users.push(node);
            }
            facts[node].args = args;
        }
        nodes.reverse();
        for &node in &nodes {
            facts[node].stage = facts.stage_for(graph, node);
        }
        facts.fields(graph, &nodes, execution.store);
        for &node in &nodes {
            if let Op::Scan {
                contribution: value,
                ..
            }
            | Op::Tap {
                weight: Some(value),
                ..
            } = *graph.op(node)
                && !facts.neighbors.contains_key(&value)
            {
                let terms = facts.cone(value, Stage::Neighbor);
                facts.neighbors.insert(value, terms);
            }
        }
        for &node in &nodes {
            if let Op::Reduce(id) = *graph.op(node) {
                facts[node].fold = Some(facts.realize(graph, node, graph.loop_(id)));
            }
        }
        // Decide after staging the users. A constant must never pull a
        // query or target computation into the strip. Ordinary placement
        // finds the common enclosing region and keeps loads out of loops.
        for &node in literals {
            facts[node].stage = Stage::Body;
        }
        facts.place(graph, root, &nodes);
        if !execution.baseline {
            facts.select(graph, &nodes);
            facts.scaled_sums(graph, &nodes);
            if execution.product {
                facts.products(graph);
            }
            facts.operands(graph, &nodes);
        }
        facts.indexing(graph, &nodes);
        facts.destinations(graph, &nodes);
        facts.nodes = nodes;
        facts
    }

    fn realize(&self, g: &Graph, node: Node, data: &Loop) -> Fold {
        use donder_language::ir::Reducer as Source;
        use donder_language::vm::Reducer;
        let combine = match data.reducer {
            Source::Table | Source::RunningSum => {
                let index = self
                    .fields
                    .iter()
                    .position(|f| f.owner == node)
                    .unwrap_or_else(|| unreachable!("each authored table has a producer"));
                return Fold::Table(index);
            }
            Source::Max => Reducer::Max,
            Source::Min => Reducer::Min,
            Source::Sum => Reducer::Sum,
            Source::Any => Reducer::Any,
            Source::All => Reducer::All,
            Source::First => Reducer::First,
            Source::Last => Reducer::Last,
        };
        if let Op::Tap { scale, .. } = *g.op(data.body) {
            Fold::Stencil {
                direct: scale.filter(|&s| {
                    self.uses(s) == 1 && self.fields.iter().any(|f| f.owner == node && f.value == s)
                }),
            }
        } else if self.searches.contains_key(&node) {
            Fold::Search
        } else if let Some((pixel, count)) = self.interval(node) {
            Fold::Interval { pixel, count }
        } else {
            Fold::Ordered {
                combine,
                default: data.default,
            }
        }
    }

    pub(super) fn uses(&self, node: Node) -> usize {
        self[node].users.len()
    }

    fn stage_for(&self, graph: &Graph, node: Node) -> Stage {
        let op = graph.op(node);
        let args = &self[node].args;
        // Table construction binds its index. Only the bounds order the table.
        let args = match op {
            Op::Reduce(id) if graph.loop_(*id).reducer.tabulates() => &args[..2],
            Op::Reduce(_) => return Stage::Body,
            _ => args.as_slice(),
        };
        let inputs = args
            .iter()
            .map(|&arg| self[arg].stage)
            .max()
            .unwrap_or_default();
        let domain = graph.domain(node);
        if matches!(op, Op::Neighbor)
            || (inputs == Stage::Neighbor && !matches!(op, Op::Tap { .. } | Op::Scan { .. }))
        {
            Stage::Neighbor
        } else if is_leaf(graph, node) {
            Stage::Query
        } else if !graph.loops_of(node).is_empty()
            || domain.per_pixel()
            || domain.contains(Domain::GROUP)
        {
            Stage::Body
        } else if domain.contains(Domain::TARGET) {
            inputs.max(Stage::Target)
        } else {
            inputs
        }
    }

    /// Send uses straight to their arguments. An unused term (including
    /// a filter join replaced by uniform guards) receives no demand.
    fn place(&mut self, graph: &Graph, root: Node, nodes: &[Node]) {
        let mut binders = vec![0; graph.loop_count()];
        self[root].region = Some(0);
        for &node in nodes.iter().rev() {
            let Some(mut at) = self[node].region else {
                continue;
            };
            if let Some(id) = graph.loops_of(node).innermost() {
                let early = binders[id.index()];
                while self.regions[at].loops > self.regions[early].loops {
                    at = self.regions[at].parent;
                }
            } else {
                while self.regions[at].loops > 0 {
                    at = self.regions[at].parent;
                }
            }
            self[node].region = Some(at);
            if self[node].lookup {
                continue;
            }
            match *graph.op(node) {
                Op::LoopIndex(_) => {}
                Op::Select(condition, yes, no) if self[node].stage == Stage::Body => {
                    self.choice(node, at, condition, [yes, no]);
                }
                Op::Switch { index, ref arms } if self[node].stage == Stage::Body => {
                    self.choice(node, at, index, distinct(arms));
                }
                Op::Reduce(id)
                    if !graph.loop_(id).reducer.tabulates()
                        && !matches!(self[node].kernel, super::facts::Kernel::Winner { .. }) =>
                {
                    binders[id.index()] = self.fold(graph, node, at, graph.loop_(id));
                }
                _ => {
                    for k in 0..self[node].args.len() {
                        self.demand(self[node].args[k], at);
                    }
                }
            }
        }
        let mut placement: Vec<_> = (0..self.regions.len()).collect();
        if !self.execution.baseline {
            self.price_choices(graph, nodes, &mut placement);
        }
        for &node in nodes {
            if let Some(r) = self[node].region {
                if self[node].stage == Stage::Body || self[node].lookup {
                    self[node].region = Some(placement[r]);
                    self.regions[placement[r]].nodes.push(node);
                } else {
                    self[node].region = None;
                }
            }
        }
    }

    fn demand(&mut self, node: Node, mut at: RegionId) {
        if self[node].stage != Stage::Body && !self[node].lookup {
            return;
        }
        if let Some(mut other) = self[node].region {
            while at != other {
                if self.regions[other].depth > self.regions[at].depth {
                    other = self.regions[other].parent;
                } else {
                    at = self.regions[at].parent;
                }
            }
        }
        self[node].region = Some(at);
    }

    fn child(&mut self, parent: RegionId, is_loop: bool) -> RegionId {
        let id = self.regions.len();
        self.regions.push(Region {
            parent,
            depth: self.regions[parent].depth + 1,
            loops: self.regions[parent].loops + usize::from(is_loop),
            nodes: Vec::new(),
        });
        id
    }

    fn choice(
        &mut self,
        node: Node,
        at: RegionId,
        index: Node,
        arms: impl IntoIterator<Item = Node>,
    ) {
        self.demand(index, at);
        for arm in arms {
            let region = self.child(at, false);
            self[node].children.push(region);
            self.demand(arm, region);
        }
    }

    fn fold(&mut self, graph: &Graph, node: Node, at: RegionId, data: &Loop) -> RegionId {
        for arg in [Some(data.start), Some(data.end), data.default]
            .into_iter()
            .flatten()
        {
            self.demand(arg, at);
        }
        let body = self.child(at, true);
        self[node].children.push(body);
        if let Some(search) = self.searches.get(&node) {
            let mut inputs = search.inputs.clone();
            inputs.extend(search.pixels);
            inputs.extend(search.radii);
            for v in inputs {
                self.demand(v, at);
            }
            self.demand(data.body, body);
        } else if let Some(Fold::Interval { pixel, count }) = self[node].fold {
            self.demand(pixel, at);
            self.demand(count, at);
        } else if let Some(filter) = data.filter {
            let guards = if self.execution.baseline {
                None
            } else {
                guard(graph, data)
            };
            let mut current = body;
            let mut nested = Vec::new();
            if let Some(g) = &guards {
                for &(condition, _) in &g.conditions {
                    self.demand(condition, current);
                    current = self.child(current, false);
                    nested.push(current);
                }
            }
            self.demand(guards.as_ref().map_or(filter, |g| g.rest), current);
            let contribute = self.child(current, false);
            self.demand(data.body, contribute);
            self[node].children.push(contribute);
            self[node].children.extend(nested);
            self[node].guard = guards;
        } else {
            self.demand(data.body, body);
        }
        body
    }

    /// Charge each term once to its exclusive region. Collapse eager arms
    /// into their parents before writing the final topological order.
    fn price_choices(&mut self, graph: &Graph, nodes: &[Node], place: &mut [usize]) {
        let mut work = vec![Terms::default(); self.regions.len()];
        for &node in nodes {
            if let Some(r) = self[node].region {
                work[r] += Terms::of(graph, node);
            }
        }
        for r in (1..self.regions.len()).rev() {
            let nested = work[r];
            work[self.regions[r].parent] += nested;
        }
        for &node in nodes {
            let selector = match *graph.op(node) {
                Op::Select(c, ..) | Op::Switch { index: c, .. } => c,
                _ => continue,
            };
            let arms = &self[node].children;
            if arms.is_empty() {
                continue;
            }
            let mut cost = Terms::default();
            for &arm in arms {
                cost += work[arm];
            }
            if cost.eager(graph.domain(selector).per_pixel()) {
                for &arm in arms {
                    place[arm] = self.regions[arm].parent;
                }
                self[node].children.clear();
            }
        }
        // Every parent precedes its children.
        for r in 1..place.len() {
            place[r] = place[place[r]];
        }
    }
}

impl Facts {
    /// A local single-use arm with the same shape as its parent can
    /// produce the result directly. Projections and borrowed inputs alias
    /// someone else's value. Only body regions branch, always on Pixel.
    fn destinations(&mut self, graph: &Graph, nodes: &[Node]) {
        use donder_language::ir::Unary;
        for &value in nodes {
            let [parent] = *self[value].users.as_slice() else {
                continue;
            };
            if !matches!(graph.op(parent), Op::Select(..) | Op::Switch { .. })
                || !self[value]
                    .region
                    .is_some_and(|r| self[parent].children.contains(&r))
                // A field is defined in the earlier table producer. Only its
                // lookup is local to this arm and that has a separate result.
                || self[value].lookup
                || is_leaf(graph, value)
                || matches!(
                    graph.op(value),
                    Op::Reduce(_)
                        | Op::LoopIndex(_)
                        | Op::Context(_)
                        | Op::Unary(Unary::Red | Unary::Green | Unary::Blue, _)
                )
                || graph.domain(value).per_pixel() != graph.domain(parent).per_pixel()
            {
                continue;
            }
            self[value].destination = Some(parent);
        }
    }

    fn indexing(&mut self, graph: &Graph, nodes: &[Node]) {
        use donder_language::values::Type;
        // Enum ordinals are local to a lexical program, including options
        // carried only by its signature. Fix them before tabulating a case.
        for mut ty in graph
            .params()
            .iter()
            .map(|p| &p.ty)
            .chain(nodes.iter().map(|&n| graph.ty(n)))
        {
            while let Type::Array(item) = ty {
                ty = item;
            }
            if let Type::Enum(names) = ty {
                for name in names {
                    if !self.enums.contains(name) {
                        self.enums.push(name.clone());
                    }
                }
            }
        }
        for &node in nodes {
            let (arms, index) = match graph.op(node) {
                Op::Switch { index, arms } if !self[node].children.is_empty() => {
                    let options = self.option_indices(graph, *index);
                    let base = options.iter().copied().min().unwrap_or_default();
                    let last = options.iter().copied().max().unwrap_or(base);
                    let first = options
                        .iter()
                        .position(|&x| x == base)
                        .unwrap_or_else(|| unreachable!("nonempty switch"));
                    let mut by_key = vec![arms[first]; usize::from(last - base) + 1];
                    for (&arm, option) in arms.iter().zip(options) {
                        by_key[usize::from(option - base)] = arm;
                    }
                    // Regions were bound in declaration order. Execute a shared arm
                    // exactly once, in order of the first numeric case using it.
                    let declared = distinct(arms);
                    let mut scheduled = Vec::new();
                    let cases = by_key
                        .into_iter()
                        .map(|arm| {
                            if let Some(i) = scheduled.iter().position(|&(a, _)| a == arm) {
                                return i;
                            }
                            let i = declared
                                .iter()
                                .position(|&a| a == arm)
                                .unwrap_or_else(|| unreachable!("declared arm"));
                            scheduled.push((arm, self[node].children[i]));
                            scheduled.len() - 1
                        })
                        .collect();
                    self.indexing.insert(
                        node,
                        Indexing::Branch {
                            base,
                            arms: scheduled,
                            cases,
                        },
                    );
                    continue;
                }
                Op::Switch { index, arms } => (arms, Some(*index)),
                Op::Pick { items, .. } => (items, None),
                _ => continue,
            };
            let values: Option<Vec<_>> = arms
                .iter()
                .map(|&arm| graph.constant_value(arm).cloned())
                .collect();
            let rule = if let Some(mut values) = values {
                if let Some(index) = index {
                    let options = self.option_indices(graph, index);
                    let last = options.iter().copied().max().unwrap_or(0);
                    let mut table = vec![values[0].clone(); usize::from(last) + 1];
                    for (value, option) in values.into_iter().zip(options) {
                        table[usize::from(option)] = value;
                    }
                    values = table;
                }
                Indexing::Table(Value::Array(values.into()))
            } else if let Some(index) = index {
                let mut cases = distinct(arms);
                let fallback = *cases
                    .iter()
                    .max_by_key(|&&arm| arms.iter().filter(|&&other| other == arm).count())
                    .unwrap_or_else(|| unreachable!("a switch has arms"));
                cases.retain(|&arm| arm != fallback);
                let options = self.option_indices(graph, index);
                let cases = cases
                    .into_iter()
                    .map(|arm| {
                        let tests = arms
                            .iter()
                            .zip(&options)
                            .filter_map(|(&other, &option)| (other == arm).then_some(option))
                            .collect();
                        (arm, tests)
                    })
                    .collect();
                Indexing::Tests { fallback, cases }
            } else {
                Indexing::Clamped
            };
            self.indexing.insert(node, rule);
        }
    }

    pub(crate) fn enum_index(&self, name: &donder_language::values::Identifier) -> u16 {
        self.enums
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| unreachable!("undeclared option")) as u16
    }
    fn option_indices(&self, graph: &Graph, index: Node) -> Vec<u16> {
        let donder_language::values::Type::Enum(options) = graph.ty(index) else {
            unreachable!("switches choose by an enum")
        };
        options
            .iter()
            .map(|option| self.enum_index(option))
            .collect()
    }
}

/// Fix one placement before accounting. Keep a single producer for shared
/// fields and batch compatible fields. A disk index owns its iteration space,
/// so only try key projection when no disk was indexed.
pub(crate) fn schedule(graph: &Graph, root: Node, literals: &[Node]) -> Facts {
    let mut facts = Facts::derive(
        graph,
        root,
        crate::vm::Execution {
            store: true,
            product: true,
            search: true,
            ..Default::default()
        },
        literals,
    )
    .group(true, true);
    if !facts.index_disks(graph) {
        facts.tile(graph);
    }
    facts
}

/// A single index can traverse the union of nearby per-pixel ranges.
pub(crate) fn share_loop_index(graph: &Graph, start: Node, end: Node, span: f64) -> bool {
    span <= donder_language::vm::STRIP as f64
        && graph
            .domain(start)
            .union(graph.domain(end))
            .contains(Domain::PIXEL)
}

#[cfg(any(test, feature = "tooling"))]
pub(crate) fn baseline(graph: &Graph, root: Node, literals: &[Node]) -> Facts {
    Facts::derive(
        graph,
        root,
        crate::vm::Execution {
            baseline: true,
            ..Default::default()
        },
        literals,
    )
    .group(false, false)
}
