mod shape;
use donder_ir::{
    Clock, Definitions, Domain, ExprId, Literal, Observation, Op, Program, Term, Type,
};
use donder_machine::{Kernel, Width};
use donder_values::{Primitive, Scalar};
use egg::{EGraph, Id, Language};
pub(super) use shape::Shape;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Rule {
    Immediate,
    Text,
    TextLength,
    QueryTime,
    Lookup,
    Current,
    Inspect,
    Resource,
    SelectAsset,
    Voices,
    MaskedVoices,
    RangeFold,
    BuildRow,
    RowRead,
    PreviousRead,
    SpatialFold,
    Membership,
    Point,
    Pixel,
    BoundSample,
    Bind,
    Optional,
    Case,
    Variant,
    Payload,
    Procedure,
    Invoke,
    Stage,
    Prefix,
    Table,
    ArrayRead,
    Product,
    Project,
    Argument,
    Branch,
    Primitive,
    Reuse,
    Fused,
    Broadcast(Width),
    Coordinate,
    ReadColumn,
    ConstantCoordinate,
    SharedCoordinate,
    MaskedClip,
    Map(Width),
    Sample,
    Timed,
    Layer,
    LayerTable,
    ReadLayer,
    BatchLayer,
    Deposit,
    MaskedDeposit,
    Mix,
}

fn covers(defs: &Definitions, id: donder_ir::TargetId) -> bool {
    defs.target(id)
        .expect("admitted target")
        .iter()
        .map(Vec::len)
        .sum::<usize>()
        == defs.pixels().len()
}

pub(super) fn concrete(t: &Type) -> bool {
    match t {
        Type::Scalar(_)
        | Type::Unit
        | Type::Text
        | Type::Resource(_)
        | Type::Query
        | Type::Pixel => true,
        Type::Opt(t) => concrete(t),
        Type::Product(items) => items.iter().all(concrete),
        _ => false,
    }
}

impl Rule {
    pub(super) const DIRECT: [Self; 41] = [
        Self::Immediate,
        Self::Text,
        Self::TextLength,
        Self::Lookup,
        Self::Current,
        Self::Inspect,
        Self::Resource,
        Self::SelectAsset,
        Self::Voices,
        Self::MaskedVoices,
        Self::QueryTime,
        Self::RangeFold,
        Self::BuildRow,
        Self::RowRead,
        Self::PreviousRead,
        Self::SpatialFold,
        Self::Membership,
        Self::Point,
        Self::Pixel,
        Self::BoundSample,
        Self::Bind,
        Self::Optional,
        Self::Case,
        Self::Variant,
        Self::Payload,
        Self::Stage,
        Self::Prefix,
        Self::Product,
        Self::Project,
        Self::Argument,
        Self::Branch,
        Self::Primitive,
        Self::Broadcast(Width::One),
        Self::Coordinate,
        Self::ReadColumn,
        Self::MaskedClip,
        Self::Map(Width::One),
        Self::Sample,
        Self::Timed,
        Self::Layer,
        Self::Mix,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Inspect => "read-observation",
            Self::Resource => "resource-handle",
            Self::SelectAsset => "select-asset",
            Self::Voices => "active-copies",
            Self::MaskedVoices => "target-copies",
            Self::Current => "current-fixture-sample",
            Self::Lookup => "inline-fixture-read",
            Self::Text => "unicode-text",
            Self::TextLength => "unicode-length",
            Self::Immediate => "load-literal",
            Self::Argument => "bound-operand",
            Self::Product => "product-components",
            Self::Project => "product-selection",
            Self::Table => "materialized-range",
            Self::ArrayRead => "read-materialized-range",
            Self::Stage => "ordered-prefix-table",
            Self::Prefix => "clamped-prefix-read",
            Self::Procedure => "closed-procedure",
            Self::Invoke => "static-call",
            Self::Optional => "tagged-option",
            Self::Case => "select-contribution",
            Self::Variant => "typed-variant",
            Self::Payload => "select-payload",
            Self::Bind => "lexical-bind",
            Self::Membership => "pixel-membership",
            Self::SpatialFold => "ordered-pixels",
            Self::Point => "signal-point",
            Self::Pixel => "pixel-identity",
            Self::BoundSample => "bind-signal-point",
            Self::RowRead => "index-result-row",
            Self::PreviousRead => "index-previous-row",
            Self::BuildRow => "build-immutable-row",
            Self::RangeFold => "ordered-range",
            Self::Branch => "lazy-branch",
            Self::QueryTime => "query-time",
            Self::Reuse => "bind-repeated-input",
            Self::Fused => "fused-repeated-input",
            Self::Primitive => "strict-primitive",
            Self::ReadColumn => "target-coordinate",
            Self::ConstantCoordinate => "constant-target-coordinate",
            Self::SharedCoordinate => "shared-pixel-coordinate",
            Self::MaskedClip => "masked-clip",
            Self::Coordinate => "fixture-coordinate",
            Self::Map(Width::One) => "map-singleton",
            Self::Map(Width::Sixteen) => "map-strip",
            Self::Broadcast(Width::One) => "broadcast-singleton",
            Self::Broadcast(Width::Sixteen) => "broadcast-strip",
            Self::Sample => "inline-signal",
            Self::Timed => "timed-clip",
            Self::Layer => "enabled-layer",
            Self::LayerTable => "materialize-layer",
            Self::ReadLayer => "read-layer",
            Self::BatchLayer => "timed-layer",
            Self::Deposit => "active-pass",
            Self::MaskedDeposit => "target-pass",
            Self::Mix => "maximum-mix",
        }
    }

    // Equations are by construction: erasing the strategy recovers the
    // exact semantic node, with the same binders and ordered arguments.
    fn applies(
        self,
        term: &Term<Id>,
        ty: &Type,
        storable: bool,
        uniform: &BTreeSet<Id>,
        single_fixture: bool,
        defs: &Definitions,
    ) -> bool {
        match (self, &term.op) {
            // Text stores its scalar count followed by Unicode code points.
            // The length witness projects the count even through a loop.
            (Self::Text, Op::Literal(Literal::Text(_)))
            | (Self::TextLength, Op::Observe(Observation::TextLength)) => true,
            // Loading the literal preserves even missing channels and zero signs.
            (Self::Immediate, Op::Literal(Literal::Scalar(_))) => true,
            (
                Self::QueryTime,
                Op::Observe(
                    Observation::Time
                    | Observation::Duration
                    | Observation::Progress
                    | Observation::Frame
                    | Observation::FrameRate
                    | Observation::Velocity
                    | Observation::PitchClass,
                ),
            ) => true,
            // A two-operand signal read by signed fixture index remaps the
            // producer query, returning black outside this fixture.
            (Self::Current | Self::Lookup, Op::At) => {
                term.children.len() == 2 && matches!(ty, Type::Scalar(donder_values::Kind::Color))
            }
            // A handle keeps a logical resource identity across loops.
            // The observation either has a proved binding or a finite
            // switch among the closed program's possible identities of that exact kind.
            (Self::Resource, Op::Literal(Literal::Resource(_))) => true,
            (Self::Inspect, Op::Observe(Observation::Axis(_))) => true,
            (Self::Inspect | Self::SelectAsset, Op::Observe(o)) => {
                crate::assets::read(*o).is_some()
            }
            // Each played copy has its own clock and captured input. Mix active
            // samples in chronological order, retaining the same clip identity.
            (Self::Voices | Self::MaskedVoices, Op::Clip(_, id, _, Clock::Played)) => {
                covers(defs, *id) == (self == Self::Voices)
            }
            // Materializing the same nonempty domain at each step lets
            // arbitrary reads share one immutable previous row.
            (Self::BuildRow, Op::Tabulate(Domain::Range | Domain::Layout, _)) => {
                matches!(ty,Type::Field(Domain::Range|Domain::Layout,item) if matches!(**item,Type::Scalar(_)))
            }
            (Self::PreviousRead | Self::RowRead, Op::At) => {
                term.children.len() == 3 && matches!(ty, Type::Scalar(_))
            }
            // The field selects true for every member and false otherwise.
            (Self::Membership, Op::At) => {
                term.children.len() == 3 && *ty == Type::Scalar(donder_values::Kind::Bool)
            }
            // Every scan has a seed, even on an empty range.
            (
                Self::Stage,
                Op::Scan(Domain::Range | Domain::Target(_) | Domain::Layout | Domain::Fixture, ..),
            ) => storable,
            // A nonempty fixed range is the ordered recurrence which
            // ignores the previous cell and computes f(i) at each step.
            (Self::Table, Op::Tabulate(Domain::Range, _)) => storable,
            (Self::ArrayRead | Self::Prefix, Op::At) => term.children.len() == 3 && storable,
            // A closed unary helper can live in a single shared block.
            // Its formal is the only free operand admitted in the body.
            (Self::Procedure, Op::Lambda(_)) => {
                matches!(ty, Type::Function(a, b)
                    if matches!(**a, Type::Scalar(_)) && matches!(**b, Type::Scalar(_)))
            }
            (Self::Invoke, Op::Apply) => matches!(ty, Type::Scalar(_)),
            // The current query is implicit. A pixel is its layout identity.
            (Self::Pixel, Op::Observe(Observation::Pixel))
            | (Self::Product, Op::Observe(Observation::Query)) => true,
            (Self::Point, Op::At) => term.children.len() == 2 && storable,
            // Preserve strict callers and selected branches across delayed reads.
            (Self::Bind, Op::Let(_)) | (Self::Branch, Op::If) => {
                storable || *ty == Type::signal() || *ty == Type::Clip
            }
            // Products are ordered concatenations. A step receives a complete
            // previous product and its signed index or logical pixel.
            (Self::Optional, Op::Keep | Op::Skip(_))
            | (Self::Case, Op::CaseOpt(_))
            | (Self::Variant, Op::Variant(..))
            | (Self::Payload, Op::Payload(_))
            | (
                Self::SpatialFold,
                Op::Fold(Domain::Layout | Domain::Fixture | Domain::Target(_), ..),
            )
            | (Self::RangeFold, Op::Fold(Domain::Range, ..))
            | (Self::Argument, Op::Var(_))
            | (Self::Product, Op::Tuple | Op::Literal(Literal::Unit))
            | (Self::Project, Op::Project(_)) => storable,
            // k(x,...,x) = let v=x in k(v,...,v). All operands observe
            // exactly the same query and binding. Reuse copies v into distinct
            // slots, while the fused kernel reads the one slot directly.
            (Self::Reuse | Self::Fused, Op::Prim(_)) => {
                term.children.len() > 1 && term.children.iter().all(|&id| id == term.children[0])
            }
            // Execute exactly the checked overload, in argument order.
            (Self::Primitive, Op::Prim(_)) => true,
            // With one full fixture the layout ordinal is exactly its local
            // coordinate. Never apply that identity to concatenated fixtures.
            (
                Self::Coordinate,
                Op::Observe(Observation::Index | Observation::Count | Observation::Fraction),
            ) => single_fixture,
            // These four observations depend only on physical identity,
            // so the target-free column is equal even at a remapped pixel.
            (
                Self::SharedCoordinate,
                Op::Observe(Observation::X | Observation::Y | Observation::Z | Observation::Along),
            ) => true,
            // Extraction checks that the current pixel is inside the clip
            // and that every nonempty member yields the same aggregate.
            (Self::ConstantCoordinate, Op::Observe(o)) => crate::geometry::Facts::candidate(*o),
            (Self::Sample | Self::BoundSample, Op::Tabulate(d, _)) => *d == Domain::signal(),

            (
                Self::ReadColumn,
                Op::Observe(Observation::Index | Observation::Fraction | Observation::Count),
            ) => !single_fixture,
            (
                Self::ReadColumn,
                Op::Observe(
                    Observation::Member
                    | Observation::Along
                    | Observation::Strand
                    | Observation::Members
                    | Observation::Strands
                    | Observation::StrandLength
                    | Observation::MinX
                    | Observation::MinY
                    | Observation::MinZ
                    | Observation::MaxX
                    | Observation::MaxY
                    | Observation::MaxZ
                    | Observation::X
                    | Observation::Y
                    | Observation::Z,
                ),
            ) => true,
            // A timed clip contributes black off target. Elide the membership
            // guard exactly when every pixel is present, in any member order.
            (
                Self::Timed | Self::MaskedClip | Self::Deposit | Self::MaskedDeposit,
                Op::Clip(_, id, _, Clock::Timed { .. }),
            ) => covers(defs, *id) == matches!(self, Self::Timed | Self::Deposit),
            // A closed layer on the show clock is a pure function of
            // the requested pixel for the duration of one render.
            // Transpose the loops over pixels and active timed clips.
            // The same clip order, invocation clocks and per-channel
            // maximum over black are preserved at every coordinate.
            (Self::BatchLayer | Self::LayerTable | Self::ReadLayer, Op::Layer) => {
                term.children.len() > 1
            }
            (Self::Layer, Op::Layer) | (Self::Mix, Op::Mix) => true,
            // Consume each signal as a coordinate-indexed expression. A broadcast
            // is legal only when the producer is constant across the layout.
            (Self::Map(_) | Self::Broadcast(_), Op::Show(_)) => {
                (matches!(self, Self::Broadcast(_))
                    == term.children.iter().all(|id| uniform.contains(id)))
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Extent {
    Fixed(i32, i32),
    Pixels(i32, i32),
    Fixtures(u32),
}
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct Impl<C> {
    pub previous: Option<(donder_ir::Binder, donder_machine::Row)>,
    pub resources: std::rc::Rc<[donder_ir::ResourceId]>,
    pub membership: Option<Domain>,
    pub scan: Option<Extent>,
    pub rule: Rule,
    pub copies: u8,
    pub elements: usize,
    pub kernel: Option<Kernel>,
    pub sort: Shape,
    pub erasure: Term<C>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Node {
    Semantic(Term<Id>),
    Implementation(Impl<Id>),
}

impl<C> Impl<C> {
    pub(super) fn inputs(&self) -> &[C] {
        match self.rule {
            Rule::BatchLayer => &self.erasure.children[1..],
            Rule::Inspect if !self.resources.is_empty() => &self.erasure.children[1..],
            Rule::RowRead => &self.erasure.children[..2],
            Rule::PreviousRead | Rule::Membership => &self.erasure.children[1..2],
            Rule::Stage => &self.erasure.children[self.erasure.children.len() - 2..],
            Rule::Table | Rule::BuildRow => self.erasure.children.last_chunk::<1>().unwrap(),
            Rule::ArrayRead | Rule::Prefix => &self.erasure.children[..2],
            Rule::Current | Rule::Reuse | Rule::Fused => &self.erasure.children[..1],
            _ => &self.erasure.children,
        }
    }
}

impl Node {
    fn term(&self) -> &Term<Id> {
        match self {
            Self::Semantic(t) => t,
            Self::Implementation(k) => &k.erasure,
        }
    }
}

impl Language for Node {
    type Discriminant = (Option<Rule>, std::mem::Discriminant<Op>);
    fn discriminant(&self) -> Self::Discriminant {
        let strategy = match self {
            Self::Semantic(_) => None,
            Self::Implementation(k) => Some(k.rule),
        };
        (strategy, std::mem::discriminant(&self.term().op))
    }
    fn matches(&self, other: &Self) -> bool {
        self.discriminant() == other.discriminant()
            && self.term().op == other.term().op
            && self.children().len() == other.children().len()
    }
    fn children(&self) -> &[Id] {
        &self.term().children
    }
    fn children_mut(&mut self) -> &mut [Id] {
        match self {
            Self::Semantic(t) => &mut t.children,
            Self::Implementation(k) => &mut k.erasure.children,
        }
    }
}

pub(super) type Graph = EGraph<Node, ()>;

fn insert(
    graph: &mut Graph,
    defs: &Definitions,
    id: ExprId,
    seen: &mut BTreeMap<ExprId, Id>,
    projection: Option<&crate::projection::Projection>,
) -> Id {
    if let Some(&class) = seen.get(&id) {
        return class;
    }
    let source = defs.term(id).expect("local term");
    let term = match projection {
        Some(demand) => projected_term(graph, defs, id, seen, demand),
        None => source.map(|&child| insert(graph, defs, child, seen, None)),
    };
    let class = graph.add(Node::Semantic(term));
    seen.insert(id, class);
    class
}

const SELECTED_OUTPUT: &str = "selected-output-projection";

// Construct the demanded side of the closed Show equation. Only routed
// bytes are observable. A disabled layer is black, and a clip outside the
// closed pixel demand contributes black to a layer already seeded black.
// Never union an individual clip or layer with this scoped replacement.
fn projected_term(
    graph: &mut Graph,
    defs: &Definitions,
    id: ExprId,
    seen: &mut BTreeMap<ExprId, Id>,
    demand: &crate::projection::Projection,
) -> Term<Id> {
    let source = defs.term(id).expect("local term");
    let projection = Some(demand);
    let black = || Term {
        op: Op::Mix,
        children: Box::new([]),
    };
    if matches!(source.op, Op::Show(_)) {
        let main = source.children[0];
        let output = if demand.logical.is_empty() {
            let zero = graph.add(Node::Semantic(black()));
            seen.insert(main, zero);
            zero
        } else {
            insert(graph, defs, main, seen, projection)
        };
        Term {
            op: source.op.clone(),
            children: Box::new([output]),
        }
    } else if source.op == Op::Layer {
        if demand.black(defs, id) {
            black()
        } else {
            let children = source
                .children
                .iter()
                .copied()
                .filter(|&child| !demand.black(defs, child))
                .map(|child| insert(graph, defs, child, seen, projection))
                .collect();
            Term {
                op: Op::Layer,
                children,
            }
        }
    } else {
        source.map(|&child| insert(graph, defs, child, seen, projection))
    }
}

pub(super) struct Saturated {
    pub projection: crate::projection::Projection,
    pub graph: Graph,
    pub root: Id,
    pub origins: BTreeMap<Id, ExprId>,
    #[cfg(any(test, feature = "tooling"))]
    pub stats: Statistics,
}

fn literal(graph: &Graph, id: Id) -> Option<Scalar> {
    graph[id].nodes.iter().find_map(|node| match node {
        Node::Semantic(Term {
            op: Op::Literal(Literal::Scalar(v)),
            ..
        }) => Some(*v),
        _ => None,
    })
}

// These operations preserve exact literal representations. A rounded
// real result is not an equality proof, even for two literal operands.
pub(super) fn exact(p: Primitive, args: &[Scalar]) -> Option<Scalar> {
    let discrete = args
        .iter()
        .all(|v| matches!(v, Scalar::Bool(_) | Scalar::Int(_)));
    let bit_exact = matches!(
        p,
        Primitive::Rgb
            | Primitive::Red
            | Primitive::Green
            | Primitive::Blue
            | Primitive::ValueOr
            | Primitive::Present
            | Primitive::Neg
            | Primitive::Abs
            | Primitive::Sign
            | Primitive::Int
            | Primitive::Rand
    );
    if !bit_exact && (!discrete || p == Primitive::Float) {
        return None;
    }
    p.apply(args)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Equality {
    Constant(Scalar),
    Select(Id),
    NeutralInt(Id),
    CancelScale(Id),
    Dormant,
}

impl Equality {
    fn apply(self, graph: &mut Graph, class: Id, stats: &mut Statistics) -> bool {
        let (rhs, reason) = match self {
            Self::Constant(value) => (
                graph.add(Node::Semantic(Term {
                    op: Op::Literal(Literal::Scalar(value)),
                    children: Box::new([]),
                })),
                "exact-literal",
            ),
            Self::Dormant => (
                graph.add(Node::Semantic(Term {
                    op: Op::Mix,
                    children: Box::new([]),
                })),
                "disabled-layer",
            ),
            Self::Select(id) => (id, "selected-arm"),
            Self::CancelScale(id) => (id, "cancel-nonzero-scale"),
            Self::NeutralInt(id) => (id, "integer-identity"),
        };
        stats.union(graph, class, rhs, reason)
    }
}

fn equation(graph: &Graph, term: &Term<Id>) -> Option<Equality> {
    let args = &term.children;
    match term.op {
        Op::Prim(p) => {
            if let [a, b] = args[..]
                && matches!(
                    (p, literal(graph, b)),
                    (Primitive::Add | Primitive::Sub, Some(Scalar::Int(0)))
                        | (Primitive::Mul, Some(Scalar::Int(1)))
                )
            {
                return Some(Equality::NeutralInt(a));
            }
            let inputs: Option<Vec<_>> = args.iter().map(|&i| literal(graph, i)).collect();
            exact(p, &inputs?).map(Equality::Constant)
        }
        // The empty mix is exactly black. Only this contribution is
        // unreachable. Other roots and transition identities stay intact.
        Op::Layer if args.len() == 1 || literal(graph, args[0]) == Some(Scalar::Bool(false)) => {
            Some(Equality::Dormant)
        }
        Op::If if args[1] == args[2] => Some(Equality::Select(args[1])),
        Op::If => match literal(graph, args[0]) {
            Some(Scalar::Bool(b)) => Some(Equality::Select(if b { args[1] } else { args[2] })),
            _ => None,
        },

        _ => None,
    }
}

#[derive(Default, Debug)]
pub(super) struct Statistics {
    #[cfg(any(test, feature = "tooling"))]
    pub(super) equalities: Vec<(usize, &'static str)>,
    pub(super) original: usize,
    pub(super) optional: usize,
    pub(super) essential: usize,
    pub(super) rounds: usize,
    pub(super) limited: bool,
}

impl Statistics {
    pub(super) fn union(
        &mut self,
        graph: &mut Graph,
        left: Id,
        right: Id,
        reason: &'static str,
    ) -> bool {
        let changed = graph.union_trusted(left, right, reason);
        #[cfg(any(test, feature = "tooling"))]
        if changed {
            self.equalities.push((usize::from(left), reason));
        }
        changed
    }
}

// Propagate sensitivity on the exact graph before admitting any
// real-only equations. Protect actuals independently of which static
// helper is chosen. A carried value can feed a sensitive use on a later
// iteration, so follow both the initial and the update edge of its binder.
fn sensitive(graph: &Graph) -> BTreeSet<Id> {
    use Primitive::*;
    let mut bindings = BTreeMap::<_, Vec<Id>>::new();
    let mut pending = Vec::new();
    for class in graph.classes() {
        for n in &class.nodes {
            let c = n.children();
            match n.term().op {
                Op::Prim(
                    Rand | Int | Present | ValueOr | Equal | Less | LessEqual | Sign | Floor | Ceil
                    | Round | Fract | FloorDiv | Rem | Step | Smoothstep | Sqrt | Log | Pow | Hsv
                    | Hue | Saturation | Atan2 | Tan,
                )
                | Op::Observe(_) => pending.extend_from_slice(c),
                Op::Prim(Div) => pending.push(c[1]),
                Op::If | Op::Layer => pending.push(c[0]),
                Op::Apply | Op::At => pending.push(c[1]),
                Op::Fold(ref d, a, _) | Op::Scan(ref d, a, _) => {
                    pending.extend_from_slice(&c[..d.bounds()]);
                    bindings
                        .entry(a)
                        .or_default()
                        .extend_from_slice(&c[d.bounds()..]);
                }
                Op::Tabulate(ref d, _) => pending.extend_from_slice(&c[..d.bounds()]),
                Op::Let(x) | Op::CaseOpt(x) => bindings.entry(x).or_default().push(c[0]),
                _ => {}
            }
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if seen.insert(id) {
            for n in &graph[id].nodes {
                if let Op::Var(x) = n.term().op
                    && let Some(values) = bindings.get(&x)
                {
                    pending.extend_from_slice(values);
                }
                pending.extend_from_slice(n.children());
            }
        }
    }
    seen
}

// (x*k)/k = x, pointwise including missing components. The common
// literal is a finite nonzero real. Neither side may join a protected
// class: congruence could otherwise change a shared binary32 operand.
fn real_equations(graph: &Graph, pending: &mut BTreeSet<(Id, Equality)>) {
    let protected = sensitive(graph);
    for class in graph.classes() {
        if protected.contains(&class.id) {
            continue;
        }
        for node in &class.nodes {
            if !matches!(node.term().op, Op::Prim(Primitive::Div)) {
                continue;
            }
            let c = node.children();
            if !matches!(literal(graph,c[1]),Some(Scalar::Float(k)) if k.get().is_some_and(|v|v!=0.))
            {
                continue;
            }
            for product in &graph[c[0]].nodes {
                if let [x, k] = product.children()
                    && matches!(product.term().op, Op::Prim(Primitive::Mul))
                    && *k == c[1]
                    && !protected.contains(x)
                {
                    pending.insert((class.id, Equality::CancelScale(*x)));
                }
            }
        }
    }
}

fn simplify(graph: &mut Graph, stats: &mut Statistics, budget: usize) {
    for _ in 0..8 {
        stats.rounds += 1;
        let mut pending = BTreeSet::new();
        for class in graph.classes() {
            for node in &class.nodes {
                if let Node::Semantic(term) = node
                    && let Some(eq) = equation(graph, term)
                {
                    pending.insert((class.id, eq));
                }
            }
        }
        let mut changed = false;
        for (class, eq) in pending {
            if stats.optional >= budget {
                stats.limited = true;
                break;
            }
            let before = graph.total_size();
            changed |= eq.apply(graph, class, stats);
            stats.optional += graph.total_size().saturating_sub(before);
        }
        graph.rebuild();
        if stats.optional >= budget {
            return;
        }
        if !changed {
            let mut reals = BTreeSet::new();
            real_equations(graph, &mut reals);
            for (class, eq) in reals {
                changed |= eq.apply(graph, class, stats);
            }
            graph.rebuild();
            if !changed {
                return;
            }
        }
    }
    stats.limited = true;
}

pub(super) fn saturate(program: &Program, rules: &[Rule], optional: bool) -> Saturated {
    let mut graph = Graph::default();
    let mut seen = BTreeMap::new();
    let defs = program.definitions();
    let Op::Show(show) = &defs.term(program.root()).unwrap().op else {
        unreachable!("show")
    };
    let mut pools = BTreeMap::new();
    for a in show.transitions.iter().flat_map(|t| &t.actions) {
        if let donder_ir::Action::Play(id, n, _) = *a {
            let copies = pools.entry(id).or_insert(1u8);
            *copies = (*copies).max(n);
        }
    }
    let projection = crate::projection::Projection::new(program);
    let selected = (!defs.logical_preview()).then_some(&projection);
    let root = insert(&mut graph, defs, program.root(), &mut seen, selected);
    graph.rebuild();
    let demanded = graph.total_size();
    let mut stats = Statistics {
        original: projection.original,
        ..Statistics::default()
    };
    let mut sources: BTreeMap<_, _> = seen
        .into_iter()
        .map(|(expr, class)| (class, (expr, defs.ty(expr).expect("admitted node").clone())))
        .collect();
    // Undemanded outputs and duplicate syntax need no search effort.
    let budget = 4096.max(demanded.min(stats.original).saturating_mul(4));
    crate::static_rules::instantiate(
        &mut graph,
        &mut sources,
        root,
        defs.pixels().len(),
        &mut stats,
        if optional { budget } else { 0 },
    );
    stats.essential += graph.total_size().saturating_sub(demanded + stats.optional);
    if optional {
        simplify(&mut graph, &mut stats, budget);
    }
    let mut origins = BTreeMap::new();
    let mut sorts = BTreeMap::new();
    for (class, (expr, ty)) in sources {
        let class = graph.find(class);
        origins.insert(class, expr);
        if let Some(old) = sorts.insert(class, ty.clone()) {
            assert_eq!(old, ty, "ill-typed equality");
        }
    }
    let shapes = shape::infer(&graph, &sorts, defs);
    // Uniformity is relative to this invocation and applied event prefix.
    // Extraction also checks availability of every free binder and coordinate.
    let mut uniform = BTreeSet::new();
    loop {
        let n = uniform.len();
        for class in graph.classes() {
            if class.nodes.iter().any(|node| match &node.term().op {
                Op::Observe(
                    Observation::Time
                    | Observation::Duration
                    | Observation::Progress
                    | Observation::Frame
                    | Observation::FrameRate
                    | Observation::Velocity
                    | Observation::PitchClass,
                )
                | Op::Literal(Literal::Scalar(_) | Literal::Resource(_) | Literal::Text(_))
                | Op::Observe(Observation::Axis(_)) => true,
                Op::Observe(
                    Observation::MarkCount
                    | Observation::MarkLastIndex
                    | Observation::MarkAt
                    | Observation::TextLength,
                ) => node.children().iter().all(|i| uniform.contains(i)),
                Op::Var(_) => {
                    !matches!(sorts[&class.id], Type::Pixel)
                        && sorts[&class.id] != Domain::signal().index_type()
                        && shapes.contains_key(&class.id)
                }
                Op::At
                    if graph[node.children()[0]]
                        .nodes
                        .iter()
                        .any(|n| matches!(n.term().op, Op::Scan(..)))
                        || shapes
                            .get(&node.children()[0])
                            .and_then(Shape::row)
                            .is_some() =>
                {
                    node.children().iter().all(|i| uniform.contains(i))
                }
                Op::Observe(o) if crate::assets::read(*o).is_some() => {
                    node.children().iter().all(|i| uniform.contains(i))
                }
                Op::Literal(Literal::Unit) => true,
                Op::Clip(_, id, ..) => {
                    covers(defs, *id) && node.children().iter().all(|i| uniform.contains(i))
                }
                Op::Prim(_)
                | Op::Let(_)
                | Op::Variant(..)
                | Op::Payload(_)
                | Op::Skip(_)
                | Op::Keep
                | Op::CaseOpt(_)
                | Op::Tuple
                | Op::Project(_)
                | Op::If
                | Op::Fold(Domain::Range, ..)
                | Op::Scan(Domain::Range, ..)
                | Op::Tabulate(..)
                | Op::Layer
                | Op::Mix => node.children().iter().all(|i| uniform.contains(i)),
                _ => false,
            }) {
                uniform.insert(class.id);
            }
        }
        if n == uniform.len() {
            break;
        }
    }

    // Re-evaluating a signal at a fixture-local integer coordinate erases
    // dependence on the caller pixel if that integer is fixture invariant.
    let invariant = |physical_count: bool| {
        let mut fixture = uniform.clone();
        loop {
            let n = fixture.len();
            for class in graph.classes() {
                if class.nodes.iter().any(|node| match node.term().op {
                    Op::Observe(Observation::Query) => true,
                    Op::Observe(Observation::Count) => physical_count,
                    // Only lexical pixels can be invariant. Extraction disallows
                    // access to consumer bindings from a staged step.
                    Op::Var(_) if sorts[&class.id] == Type::Pixel => true,
                    Op::At
                        if node.children().len() == 2
                            && sorts[&node.children()[0]] == Type::signal()
                            && (sorts[&node.children()[1]]
                                == Type::Scalar(donder_values::Kind::Int)
                                || sorts[&node.children()[1]] == Domain::signal().index_type()) =>
                    {
                        fixture.contains(&node.children()[1])
                    }
                    Op::Keep | Op::If | Op::Prim(_) | Op::Tuple | Op::Project(_) => {
                        node.children().iter().all(|i| fixture.contains(i))
                    }
                    _ => false,
                }) {
                    fixture.insert(class.id);
                }
            }
            if n == fixture.len() {
                break;
            }
        }
        fixture
    };
    // A fixture-domain scan visits physical identities even when the
    // clip scopes Count differently. A 0..Count scan checks this at the site.
    let physical = invariant(false);
    let fixture = invariant(true);
    let groups = projection.groups;
    let single_fixture = projection.logical.len() == defs.pixels().len()
        && defs
            .pixels()
            .windows(2)
            .all(|pair| pair[0].fixture == pair[1].fixture)
        && graph.classes().all(|class| {
            class.nodes.iter().all(|node| match node.term().op {
                Op::Clip(_, id, ..) => defs.target(id).is_some_and(|m| {
                    m.len() == 1 && m[0].iter().copied().eq(0..defs.pixels().len())
                }),
                _ => true,
            })
        });
    let used: BTreeSet<_> = graph
        .classes()
        .flat_map(|c| &c.nodes)
        .filter_map(|n| match n.term().op {
            Op::Var(x) => Some(x),
            _ => None,
        })
        .collect();
    let resource_literal = |t: &Term<Id>| match t.op {
        Op::Literal(Literal::Resource(id)) => Some(id),
        _ => None,
    };
    let mut assets: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for class in graph.classes() {
        if let Type::Resource(kind) = sorts[&class.id] {
            assets.entry(kind).or_default().extend(
                class
                    .nodes
                    .iter()
                    .filter_map(|n| resource_literal(n.term())),
            );
        }
    }
    // A selected resource can only have a handle returned by an arm.
    // This is a premise of SelectAsset: arms outside this set cannot be
    // selected. Grow only from literals, never from a cyclic assumption.
    let mut handles = BTreeMap::new();
    for class in graph.classes() {
        if let Some(id) = class.nodes.iter().find_map(|n| resource_literal(n.term())) {
            handles.insert(class.id, std::rc::Rc::<[donder_ir::ResourceId]>::from([id]));
        }
    }
    let mut selectors = graph
        .classes()
        .filter(|c| matches!(sorts[&c.id], Type::Resource(_)))
        .flat_map(|class| {
            class.nodes.iter().filter_map(move |n| {
                let t = n.term();
                let arms = match t.op {
                    Op::If | Op::CaseOpt(_) => &t.children[1..],
                    Op::Let(_) => &t.children[1..],
                    _ => return None,
                };
                Some((class.id, arms))
            })
        })
        .collect::<Vec<_>>();
    while !selectors.is_empty() {
        let n = selectors.len();
        selectors.retain(|&(id, arms)| {
            if handles.contains_key(&id) {
                return false;
            }
            if !arms.iter().all(|a| handles.contains_key(a)) {
                return true;
            }
            let mut choices: Vec<_> = arms
                .iter()
                .flat_map(|a| handles[a].iter().copied())
                .collect();
            choices.sort_unstable();
            choices.dedup();
            handles.insert(id, choices.into());
            false
        });
        if selectors.len() == n {
            break;
        }
    }
    let none: std::rc::Rc<[donder_ir::ResourceId]> = std::rc::Rc::from([]);
    for &rule in rules {
        let mut matches = vec![];
        for class in graph.classes() {
            for node in &class.nodes {
                if let Node::Semantic(term) = node
                    && (rule != Rule::BatchLayer
                        || term.op == Op::Layer
                            && literal(&graph, term.children[0]) == Some(Scalar::Bool(true)))
                    && (!matches!(rule, Rule::Sample | Rule::BoundSample)
                        || matches!(term.op,Op::Tabulate(_,x) if (rule==Rule::BoundSample)==used.contains(&x)))
                    && (rule != Rule::Point
                        || (term.children.len() == 2
                            && matches!(&sorts[&term.children[0]],Type::Field(d,_) if *d==Domain::signal())
                            && sorts[&term.children[1]] == Domain::signal().index_type()))
                    && (rule != Rule::Bind
                        || (matches!(term.op, Op::Let(_))
                            && shapes.contains_key(&term.children[0])))
                    && (rule != Rule::ArrayRead
                        || (term.children.len() == 3
                            && graph[term.children[0]]
                                .nodes
                                .iter()
                                .any(|n| matches!(n.term().op, Op::Tabulate(Domain::Range, _)))))
                    && (rule != Rule::Prefix
                        || (term.children.len() == 3
                            && graph[term.children[0]]
                                .nodes
                                .iter()
                                .any(|n| matches!(n.term().op, Op::Scan(..)))))
                    && (!matches!(rule, Rule::Lookup | Rule::Current)
                        || (term.children.len() == 2
                            && sorts[&term.children[0]] == Type::signal()
                            && sorts[&term.children[1]] == Type::Scalar(donder_values::Kind::Int)
                            && if rule == Rule::Current {
                                graph[term.children[1]]
                                    .nodes
                                    .iter()
                                    .any(|n| n.term().op == Op::Observe(Observation::Index))
                            } else {
                                !projection.partial
                            }))
                    && rule.applies(
                        term,
                        &sorts[&class.id],
                        match (rule, &term.op) {
                            (Rule::Stage, Op::Scan(..)) => {
                                shapes.contains_key(&term.children[term.children.len() - 2])
                                    && shapes.get(&term.children[term.children.len() - 2])
                                        == shapes.get(term.children.last().unwrap())
                            }
                            (Rule::Table, Op::Tabulate(..)) => {
                                shapes.contains_key(term.children.last().unwrap())
                            }
                            _ => shapes.contains_key(&class.id),
                        },
                        &uniform,
                        single_fixture,
                        defs,
                    )
                {
                    matches.push((class.id, term.clone()));
                }
            }
        }
        matches.sort();
        for (class, erasure) in matches {
            let optional_rule = matches!(
                rule,
                Rule::Broadcast(Width::Sixteen)
                    | Rule::Map(Width::Sixteen)
                    | Rule::Table
                    | Rule::LayerTable
                    | Rule::ReadLayer
                    | Rule::BatchLayer
                    | Rule::Deposit
                    | Rule::MaskedDeposit
                    | Rule::ArrayRead
                    | Rule::ConstantCoordinate
                    | Rule::SharedCoordinate
                    | Rule::Invoke
                    | Rule::Procedure
                    | Rule::Reuse
                    | Rule::Fused
            );
            if optional_rule && stats.optional >= budget {
                stats.limited = true;
                break;
            }
            let kernel = if let Op::Prim(p) = erasure.op {
                let kinds: Vec<_> = erasure
                    .children
                    .iter()
                    .map(|id| match sorts[id] {
                        Type::Scalar(k) => k,
                        _ => unreachable!("checked primitive"),
                    })
                    .collect();
                Some(Kernel::new(p, &kinds).expect("checked primitive"))
            } else {
                None
            };
            let copies = match erasure.op {
                Op::Clip(id, _, _, Clock::Played) => pools.get(&id).copied().unwrap_or(1),
                _ => 1,
            };
            let sites = if matches!(rule, Rule::SelectAsset | Rule::Inspect) {
                match erasure.children.first().map(|id| (*id, &sorts[id])) {
                    Some((subject, Type::Resource(kind))) => match (
                        rule,
                        graph[subject]
                            .nodes
                            .iter()
                            .find_map(|n| resource_literal(n.term())),
                    ) {
                        (Rule::Inspect, Some(id)) => std::rc::Rc::from([id]),
                        (Rule::SelectAsset, None) if !assets[kind].is_empty() => handles
                            .get(&subject)
                            .cloned()
                            .unwrap_or_else(|| assets[kind].iter().copied().collect()),
                        _ => continue,
                    },
                    _ if rule == Rule::SelectAsset => continue,
                    _ => none.clone(),
                }
            } else {
                none.clone()
            };
            let sort = if rule == Rule::Procedure {
                let Type::Function(a, b) = &sorts[&class] else {
                    unreachable!()
                };
                let (Type::Scalar(x), Type::Scalar(y)) = (a.as_ref(), b.as_ref()) else {
                    unreachable!()
                };
                Shape::Procedure(*x, *y)
            } else {
                shapes.get(&class).cloned().unwrap_or(Shape::Deferred)
            };
            if rule == Rule::BuildRow && sort.row().is_none() {
                continue;
            }
            if rule == Rule::BuildRow && erasure.children.len() == 3 {
                let Some(row) = sort.row() else { continue };
                if literal(&graph, erasure.children[0]) != Some(Scalar::Int(row.lo))
                    || literal(&graph, erasure.children[1]) != Some(Scalar::Int(row.hi))
                {
                    continue;
                }
            }
            let previous = if matches!(rule, Rule::RowRead | Rule::PreviousRead) {
                let subject = erasure.children[0];
                let Some(row) = shapes.get(&subject).and_then(Shape::row) else {
                    continue;
                };
                if rule == Rule::PreviousRead {
                    let Some(x) = graph[subject].nodes.iter().find_map(|n| match n.term().op {
                        Op::Var(x) => Some(x),
                        _ => None,
                    }) else {
                        continue;
                    };
                    Some((x, row))
                } else {
                    None
                }
            } else {
                None
            };
            let membership = if rule == Rule::Membership {
                let c = &erasure.children;
                let Type::Field(d @ (Domain::Target(_) | Domain::Fixture), _) = &sorts[&c[0]]
                else {
                    continue;
                };
                if literal(&graph, c[2]) != Some(Scalar::Bool(false))
                    || !graph[c[0]].nodes.iter().any(|n| {
                        matches!(n.term().op, Op::Tabulate(..))
                            && literal(&graph, n.children()[0]) == Some(Scalar::Bool(true))
                    })
                {
                    continue;
                }
                Some(d.clone())
            } else {
                None
            };
            let scan = if rule == Rule::Stage && erasure.children.len() == 2 {
                match erasure.op {
                    Op::Scan(Domain::Layout, ..) => Some(Extent::Fixed(
                        0,
                        defs.pixels().len().try_into().expect("layout index"),
                    )),
                    Op::Scan(Domain::Target(id), ..) => {
                        let len: usize = defs.target(id).unwrap().iter().map(Vec::len).sum();
                        Some(Extent::Fixed(0, len.try_into().expect("target index")))
                    }
                    Op::Scan(Domain::Fixture, ..)
                        if erasure.children.iter().all(|id| physical.contains(id)) =>
                    {
                        Some(Extent::Fixtures(groups))
                    }
                    _ => continue,
                }
            } else if matches!(rule, Rule::Stage | Rule::Table) {
                let c = &erasure.children;
                let Some(Scalar::Int(lo)) = literal(&graph, c[0]) else {
                    continue;
                };
                match literal(&graph, c[1]) {
                    Some(Scalar::Int(hi))
                        if rule == Rule::Table
                            && (hi <= lo || hi.abs_diff(lo) > i32::MAX as u32) =>
                    {
                        continue;
                    }
                    Some(Scalar::Int(hi)) if c[2..].iter().all(|id| uniform.contains(id)) => {
                        Some(Extent::Fixed(lo, hi))
                    }
                    Some(Scalar::Int(hi)) if rule == Rule::Stage => Some(Extent::Pixels(lo, hi)),
                    _ if rule == Rule::Stage
                        && lo == 0
                        && graph[c[1]]
                            .nodes
                            .iter()
                            .any(|n| matches!(n.term().op, Op::Observe(Observation::Count)))
                        && c[2..].iter().all(|id| fixture.contains(id)) =>
                    {
                        Some(Extent::Fixtures(groups))
                    }
                    _ => continue,
                }
            } else {
                None
            };
            let elements = match erasure.op {
                Op::Fold(Domain::Target(id), ..) => {
                    defs.target(id).unwrap().iter().map(Vec::len).sum()
                }
                Op::Fold(Domain::Layout | Domain::Fixture, ..) => defs.pixels().len(),
                _ => 0,
            };
            // A table read erases to a single wire, an identity even
            // on missing channels. Its child has the table demand, so
            // only a materialization of this very layer may satisfy it.
            let erasure = if rule == Rule::ReadLayer {
                Term {
                    op: Op::Mix,
                    children: Box::new([class]),
                }
            } else {
                erasure
            };
            let witness = graph.add(Node::Implementation(Impl {
                elements,
                resources: sites,
                previous,
                membership,
                scan,
                copies,
                sort,
                rule,
                erasure,
                kernel,
            }));
            stats.union(&mut graph, class, witness, rule.name());
            if optional_rule {
                stats.optional += 1
            } else {
                stats.essential += 1
            }
        }
    }
    // All implementation rules match semantic terms. Their witnesses
    // require congruence closure only at the end of this group.
    graph.rebuild();
    // The equality is scoped to the selected observation of this show.
    // A clip is not equal to black in any other context. Install the
    // original root after implementing the demanded side, so no witness
    // can schedule an undemanded consumer against compacted addresses.
    if !defs.logical_preview() {
        let original = insert(&mut graph, defs, program.root(), &mut BTreeMap::new(), None);
        stats.union(&mut graph, root, original, SELECTED_OUTPUT);
        graph.rebuild();
        origins.insert(graph.find(root), program.root());
    }
    #[cfg(any(test, feature = "tooling"))]
    for (id, _) in &mut stats.equalities {
        *id = usize::from(graph.find(Id::from(*id)));
    }
    Saturated {
        projection,
        root: graph.find(root),
        graph,
        origins,
        #[cfg(any(test, feature = "tooling"))]
        stats,
    }
}
