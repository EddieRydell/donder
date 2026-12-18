//! Index abstraction for the typed graph. Free variables determine the
//! available shapes. Consumers constrain placement by propagating demand
//! backwards. Each live term has a single record indexed by its graph ID.
use super::{extract::Terms, fields::Field, structural_operands};
use donder_language::ir::{Domain, Graph, Loop, LoopId, LoopSet, Node, Op, distinct};
use donder_runtime_types::{Type, Value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stage {
    #[default]
    Query,
    Neighbor,
    Target,
    Field,
    Body,
}

/// The independent variable carried by a row. A lifted operation broadcasts
/// every operand independent of the current axis.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum Axis {
    #[default]
    Pixel,
    Index(LoopId),
}

impl Axis {
    pub(super) fn varies(self, graph: &Graph, node: Node) -> bool {
        match self {
            Self::Pixel => graph.domain(node).per_pixel(),
            Self::Index(id) => graph.loops_of(node).contains(id),
        }
    }
}

pub(super) type RegionId = usize;

#[derive(Default)]
pub(super) struct Region {
    parent: RegionId,
    depth: usize,
    loops: usize,
    pub(super) nodes: Vec<Node>,
}

#[derive(Default)]
pub(super) struct Term {
    pub(super) fold: Option<Fold>,
    pub(super) stage: Stage,
    pub(super) args: Vec<Node>,
    pub(super) users: Vec<Node>,
    pub(super) region: Option<RegionId>,
    pub(super) children: Vec<RegionId>,
    pub(super) guard: Option<Guard>,
    pub(super) lookup: bool,
    pub(super) consumed: bool,
    pub(super) operand: Option<super::kernel::Operand>,
    pub(super) kernel: super::kernel::Kernel,
}

/// The realization of a source binder. Selection is complete before
/// virtual instructions are produced. Each case has one target rule.
#[derive(Clone, Copy)]
pub(super) enum Fold {
    Table(usize),
    Stencil,
    Interval {
        pixel: Node,
        count: Node,
    },
    Search,
    Ordered {
        combine: donder_runtime_types::bytecode::Reducer,
        default: Option<Node>,
    },
}

type Searches = std::collections::HashMap<Node, super::search::Search>;

/// Derived index for the chosen Execute expression. No alternative
/// or independent program is stored here. All tables can be discarded and
/// recomputed from the root, its lexical scope and execution annotations.
pub(super) struct Facts {
    pub(super) execution: donder_language::ir::Execution,
    pub(super) searches: Searches,
    pub(super) products: std::collections::HashMap<Node, super::kernel::Product>,
    pub(super) nodes: Vec<Node>,
    pub(super) terms: Vec<Term>,
    pub(super) regions: Vec<Region>,
    pub(super) fields: Vec<Field>,
}

impl std::ops::Index<Node> for Facts {
    type Output = Term;
    fn index(&self, node: Node) -> &Term {
        &self.terms[node.index()]
    }
}

impl std::ops::IndexMut<Node> for Facts {
    fn index_mut(&mut self, node: Node) -> &mut Term {
        &mut self.terms[node.index()]
    }
}

pub(super) struct Guard {
    pub(super) conditions: Vec<(Node, bool)>,
    pub(super) rest: Node,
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

/// Constants and resource handles load on first use.
pub(super) fn is_leaf(graph: &Graph, node: Node) -> bool {
    match graph.op(node) {
        Op::Constant(_) => true,
        Op::Param(_) => !matches!(
            graph.ty(node),
            Type::Int | Type::Float | Type::Bool | Type::Color
        ),
        _ => false,
    }
}

impl Facts {
    pub(super) fn derive(
        graph: &Graph,
        root: Node,
        execution: donder_language::ir::Execution,
    ) -> Self {
        use super::kernel::{Kernel, winner};
        let mut facts = Self {
            execution,
            searches: Searches::new(),
            products: Default::default(),
            terms: (0..graph.nodes().len()).map(|_| Term::default()).collect(),
            regions: vec![Region::default()],
            fields: Vec::new(),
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
            if let Op::Reduce(id) = *graph.op(node) {
                facts[node].fold = Some(facts.realize(graph, node, graph.loop_(id)));
            }
        }
        facts.place(graph, root, &nodes);
        if !execution.baseline {
            facts.select(graph, &nodes);
            if execution.product {
                facts.products(graph);
            }
            facts.operands(graph, &nodes);
        }
        facts.nodes = nodes;
        facts
    }

    fn realize(&self, g: &Graph, node: Node, data: &Loop) -> Fold {
        use donder_language::ir::Reducer as Source;
        use donder_runtime_types::bytecode::Reducer;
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
        if matches!(g.op(data.body), Op::Tap { .. }) {
            Fold::Stencil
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
            || domain.contains(Domain::STRIP)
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
        let mut binders = [0; LoopSet::LIMIT];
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
                        && !matches!(self[node].kernel, super::kernel::Kernel::Winner { .. }) =>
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
