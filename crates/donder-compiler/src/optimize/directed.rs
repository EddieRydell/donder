//! Directed egglog programs operate on local facts and return values of
//! the Action sort. An action is closed over formal operands. Its cache
//! key has no node, literal payload or pointer into a user's program.
//!
//! Workers share the compiled programs. Release the program lock before
//! instantiating an action, since construction can nest queries.
use crate::equations::checked;
use crate::optimize::Scope;
use crate::semantics::Graph;
use donder_language::ir::{Binary, Context, Node, Op, Reducer, Ternary, Unary};
use donder_language::values::{Color, Type, Value};
use egglog::RawValues;
use egglog::ast::{Command, Expr, Fact as Atom, Literal};
use egglog::constraint::{SimpleTypeConstraint, TypeConstraint};
use egglog::prelude::*;
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};

// Tags travel as integers, including the operation names shared with IR.
// Operators use a lossless encoding in both rule programs.
pub(super) trait FromCode {
    fn from_code(code: i64) -> Self;
}
macro_rules! kinds {
    ($($ty:ident [$($op:ident),+])+
     ; $($name:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum Kind { $($($op,)+)+ $($name),* }
        impl Kind {
            fn named(name: &str) -> Option<Self> {
                match name {
                    $($(concat!("$", stringify!($op)) => Some(Self::$op),)+)+
                    $(concat!("$", stringify!($name)) => Some(Self::$name),)*
                    _ => None,
                }
            }
        }

        $(impl From<$ty> for Kind {
            fn from(op: $ty) -> Self {
                match op { $($ty::$op => Self::$op,)+ }
            }
        }
        impl FromCode for $ty {
            fn from_code(code: i64) -> Self {
                $(if code == Kind::$op as i64 { return Self::$op; })+
                unreachable!("wrong operator type")
            }
        })+
    };
}

kinds! {
    Unary [IntToFloat, Floor, Ceil, Round, Abs, Sin, Cos, GroupMin, GroupMax, Live,
           Log, Len, Negate, Not, Sqrt, Red, Green, Blue, Tan, Exp, FloatToInt, Smoothstep,
           Rand, Hue, Saturation, Intensity, Invert, FontHeight, ImageWidth, ImageHeight,
           ImageRate, ImageFrames]
    Binary [GradientSample, CurveSample, Atan2, Remainder, Add, Subtract, Multiply,
            Divide, Min, Max, Power, ValueOr, Less, LessEqual, Greater, GreaterEqual,
            Equal, NotEqual, Index, CurveIntegral, Entry, GlyphAdvance, MarkAt,
            MarkDuration, MarkLastIndex]
    Ternary [Clamp, Rgb, Hsv, Mix, CurveFirstCrossing, CurveLastCrossing, TrackAt, MarkText,
             Partition];
    Coordinate, Joint, Full, Param, Pick, Enum,
    FirstCrossing, LastCrossing, Duration, TargetCount, Other, Int, Float, Color,
    True, False, Black, Zero, One, IntZero, IntOne, Select, Switch, PixelIndex,
    Items, Table, RunningSum, Sum, Any, All, First, Last, Bool, Unused, Inline,
    Shared, Preserve,
}

impl From<Context> for Kind {
    fn from(context: Context) -> Self {
        match context {
            Context::PixelIndex => Self::PixelIndex,
            Context::PixelX
            | Context::PixelY
            | Context::PixelZ
            | Context::PixelMember
            | Context::PixelStrand
            | Context::PixelAlong => Self::Coordinate,
            Context::Duration => Self::Duration,
            Context::TargetCount => Self::TargetCount,
            _ => Self::Other,
        }
    }
}

impl From<Reducer> for Kind {
    fn from(reducer: Reducer) -> Self {
        match reducer {
            Reducer::Min => Self::Min,
            Reducer::Max => Self::Max,
            Reducer::Sum => Self::Sum,
            Reducer::Any => Self::Any,
            Reducer::All => Self::All,
            Reducer::First => Self::First,
            Reducer::Last => Self::Last,
            Reducer::Table => Self::Table,
            Reducer::RunningSum => Self::RunningSum,
        }
    }
}

impl From<&Type> for Kind {
    fn from(ty: &Type) -> Self {
        match ty {
            Type::Bool => Self::Bool,
            Type::Int => Self::Int,
            Type::Float => Self::Float,
            Type::Color => Self::Color,
            _ => Self::Other,
        }
    }
}

impl Kind {
    pub(crate) fn literal(value: Option<&Value>) -> Self {
        match value {
            Some(Value::Bool(true)) => Self::True,
            Some(Value::Bool(false)) => Self::False,
            Some(Value::Float(0.0)) => Self::Zero,
            Some(Value::Float(1.0)) => Self::One,
            Some(Value::Int(0)) => Self::IntZero,
            Some(Value::Int(1)) => Self::IntOne,
            Some(Value::Color(c)) if *c == Color::BLACK => Self::Black,
            _ => Self::Other,
        }
    }

    pub(crate) fn of(g: &Graph, n: Node) -> Self {
        match *g.op(n) {
            Op::Constant(_) => Self::literal(g.constant_value(n)),
            Op::Context(context) => context.into(),
            Op::Param(_) => Self::Param,
            Op::Pick { .. } => Self::Pick,
            Op::Unary(op, _) => op.into(),
            Op::Binary(op, ..) => op.into(),
            Op::Ternary(op, ..) => op.into(),
            Op::Select(..) => Self::Select,
            Op::Switch { .. } => Self::Switch,
            Op::Items(_) => Self::Items,
            Op::Reduce(id) if g.loop_(id).reducer.tabulates() => g.loop_(id).reducer.into(),
            _ => Self::Other,
        }
    }
}

// The bindings below declare both sides of the egglog interface. That keeps
// the column order and types of each input relation in one place.
macro_rules! facts {
    ($($family:ident $file:literal { $($name:ident { $($field:ident: $ty:ident),+ }),* $(,)? })*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum Fact { $($( $name { $($field: $ty),+ }, )*)* }

        $(static $family: LazyLock<Program> = LazyLock::new(|| Program::new(concat!(
            $("(ruleset on-", stringify!($name), ")\n",)*
            $("(relation ", stringify!($name), " (i64", $(" ", facts!(@sort $ty),)+ "))\n",)*
            include_str!("directed.egg"), include_str!($file),
        )));)*

        /// Initialize independent rule files before a parallel batch needs them.
        /// Each initializer owns its engine. No lock spans a parallel join.
        pub(crate) fn prepare() {
            let programs = [$(&$family),*];
            if programs.iter().any(|p| LazyLock::get(p).is_none()) {
                programs.into_par_iter().for_each(|p| { LazyLock::force(p); });
            }
        }

        impl Fact {
            fn program(self) -> &'static Program {
                match self {
                    $($(Self::$name { .. })|* => &$family,)*
                }
            }

            fn insert(self, eg: &mut EGraph, id: i64) -> &'static str {
                match self {
                    $($( Self::$name { $($field),+ } => {
                        let row = RawValues(vec![eg.base_to_value(id), $(eg.base_to_value(facts!(@value $field $ty))),+]);
                        checked(eg.update(|mut db| db.add(stringify!($name), row)));
                        concat!("on-", stringify!($name))
                    }, )*)*
                }
            }
        }
    };
    (@sort Kind) => { "i64" };
    (@sort bool) => { "bool" };
    (@value $v:ident Kind) => { $v as i64 };
    (@value $v:ident bool) => { $v };
}

facts! {
    STRIP "strip.egg" {
        PairFactors { looped: bool, pixel: bool, op: Kind },
        PackFilter { reducer: Kind, free: bool, default: bool },
        PackArms { yes: Kind, no: Kind },
        PackDomain { small: bool, pixel: bool, local: bool, early: bool, ordered: bool },
        MaskSource { reducer: Kind, op: Kind, left: Kind, right: Kind, looped: bool },
        MaskCost { ordered: bool, expensive: bool, large: bool },
        CullFold { pixel: bool, mask: bool, reducer: Kind, tail: bool },
        CullProof { reducer: Kind, mask: bool, compact: bool },
        CheckInput { magnitude: bool, pixel: bool },
        ApplyMask { always: bool, filtered: bool },
        StripGuard { pixel: bool },
        Width { exponential: bool },
        Extend { prior: bool, same: bool },
        Cutoff { filtered: bool },
        May { pixel: bool, op: Kind, yes: Kind, no: Kind },
        MayBoth { left: bool, right: bool },
        StripBounds { pixel: bool, op: Kind, ty: Kind, same: bool, varying_rhs: bool, pixel_test: bool },
        Endpoints { op: Kind, uniform: bool },
    }
    SPECIALIZE "specialize.egg" {
        Assignment { parameter: bool, ty: Kind, finite: bool, value: Kind },
        Support { several: bool, reused: bool },
        Candidate { class: Kind, empty: bool, joint: bool, shared: bool, room: bool },
        Rebind { assigned: bool, live: bool },
        Family { clip: bool },
        ProjectCall { specialized: bool },
    }
    SIGNALS "signals.egg" {
        Layer { enabled: bool, empty: bool },
        SignalMix { empty: bool, black: bool },
        SignalPort { black: bool },
        CallResult { direct: bool, black: bool },
        Fusion { budget: bool, producer: bool, exclusive: bool },
        ReadSites { single: bool, current: bool },
        Connect { same: bool, black: bool },
        Tighten { fixed: bool, ty: Kind },
        PortMap { live: bool, seen: bool },
    }
    BINDING "binding.egg" {
        Resource { curve: bool, gradient: bool, playback: bool, driven: bool },
        CoefficientValue { zero: bool, one: bool, negative_one: bool },
        CurveShape { constant: bool, pair: bool, ordered: bool },
        GradientShape { constant: bool, pair: bool, ordered: bool, linear: bool },
        ShapeQuery { constant: bool, query: Kind },
        CurveRoute { op: Kind, driven: bool },
        CurveTraversal { reaches: bool },

        Parameter { automated: bool, curve: bool },
        ContextSlot { context: Kind, duration: bool, count: bool },
        Position { own: bool },
        Amount { live: bool },
        Mapping { ty: Kind },
        Integral { driven: bool, live: bool, snapshot: bool },
        WindowQuery { live: bool, query: Kind },
    }
    REBUILD "rebuild.egg" {
        Prune { enabled: bool, value: Kind },
        PruneSwitch { enabled: bool, known: bool },
        Inactive { shared: bool, binder: bool },
        Control { defer: bool, fixed: bool, closed: bool },
        LoopGuard { op: Kind, index: bool, cast: bool, exact: bool, independent: bool, known: bool },
        ShareIndex { shared: bool, small: bool, pixels: bool },
        BindIndex { singleton: bool, table: bool, tap: bool },
        ScanInput { black: bool },
        TapInput { black: bool },
        BlackTap { weight: bool, scale: bool, pixel: bool },
        BlackMask { skip: bool, black: bool },

        Automated { time: bool, input: bool },
        Partial { fixed: bool, closed: bool, constant: bool, table: bool },
        Frontier { op: Kind, rhs: bool, fixed: bool, reciprocal: bool },
        UseReciprocal { op: Kind },
        TapSource { reducer: Kind, op: Kind, rhs: Kind },
        Neighborhood { own: bool, pixel: bool, narrow: bool, skip: bool, reachable: bool, filtered: bool },
        EdgeMask { present: bool, filtered: bool, always: bool },
        TapFactor { reads: bool, source: bool, local: bool, varies: bool },
    }
    AFFINE "affine.egg" {
        Linear { op: Kind, float: bool, pixel: bool, floats: bool, left_pixel: bool, right_pixel: bool },
        UseOf { op: Kind, rhs: bool, link: bool, parent: Kind, previous: Kind },
        Region { usage: Kind, root: bool, link: bool, pixel: bool },
        Distribution { links: bool, offsets: bool, repeated: bool, factors: bool, negative: bool },
        Distributed { different: bool, source_finite: bool, result_finite: bool },
        Coefficient { single: bool, scaled: bool },
        Accumulate { sum: bool, negative: bool },
    }
    NORMALIZE "normalize.egg" {
        Order { commutative: bool, same_type: bool, left_const: bool, right_const: bool, reversed: bool },
        LocalRead { op: Kind, left: Kind, right: Kind },
        Observe { op: Kind, source: Kind, local: bool },

        UnaryForm { op: Kind, input: Kind, known: bool },
        BinaryForm { op: Kind, ty: Kind, result: Kind, a: Kind, b: Kind, same: bool, finite_a: bool, finite_b: bool, known: bool },
        TernaryForm { op: Kind, same: bool, last: Kind, finite_a: bool, finite_b: bool, finite_c: bool, known: bool },
        Indexed { known: bool, uniform: bool },
        PointRange { ty: Kind },
        CheckCenter { reducer: Kind, ty: Kind, filtered: bool },
        Bounds { op: Kind, finite: bool, lt: bool, le: bool, gt: bool, ge: bool, equal: bool },

        Divisor { literal: bool, normal_inverse: bool, ty: Kind, playback: bool, away_from_zero: bool, earlier: bool },
        ClampIndex { op: Kind, upper: bool, lower: bool },
        DefaultValue { matches: bool },
        RootComparison { op: Kind, left: Kind, right: Kind },
        Radicand { bound: Kind, nonnegative: bool },
        Square { op: Kind, finite: bool, nonnegative: bool, earlier: bool },

        Branch { test: Kind, same: bool, yes: Kind, no: Kind },
        Nested { test: Kind, varying: bool, then_value: Kind, else_value: Kind, same_yes: bool, same_no: bool },

        Loop { reducer: Kind, filter: Kind },
        FoldLoop { reducer: Kind, empty: bool, identity: bool, invariant: bool, ty: Kind },
        Contribution { filtered: bool },
    }
}

macro_rules! plans {
    (unary [$($unary:ident),+]
     binary [$($binary:ident),+]
     ternary [$($ternary:ident),+]
     $($name:ident $(($($child:ident),+))?),* $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum Plan {
            Unary(Unary, Box<Self>),
            Binary(Binary, Box<Self>, Box<Self>),
            Ternary(Ternary, Box<Self>, Box<Self>, Box<Self>),
            $($name $(($(plans!(@box $child)),+))?),*
        }
        impl Plan {
            fn register(eg: &mut EGraph) {
                ACTION.register(eg);
                let mut add = |name, arity, build| eg.add_pure_primitive(Constructor{name,arity,build}, None);
                $(add(stringify!($unary), 1, |arg| Self::Unary(Unary::$unary, arg()));)*
                $(add(stringify!($binary), 2, |arg| Self::Binary(Binary::$binary, arg(), arg()));)*
                $(add(stringify!($ternary), 3, |arg| Self::Ternary(Ternary::$ternary, arg(), arg(), arg()));)*
                $(add(stringify!($name), 0 $( $(+ plans!(@unit $child))+ )?, |_arg| Self::$name $(( $(plans!(@next $child _arg)),+ ))?);)*
            }
        }
    };
    (@unit $arg:ident) => { 1 };
    (@next $arg:ident $next:ident) => { $next() };
    (@box $arg:ident) => { Box<Self> };
}

plans! {
    unary [Abs, Sqrt, Ceil, IntToFloat, GroupMin, GroupMax, Live, Floor, FloatToInt, Round,
           Negate, Not, Red, Green, Blue]
    binary [Add, Subtract, Multiply, Divide, Max, Min, Equal, NotEqual, Less, Greater,
            LessEqual, GreaterEqual, CurveSample, CurveIntegral, Entry]
    ternary [Partition, Clamp, Mix]

    Pair(lo,hi), Pack(rest,bit), Prefix(count,index), Descend, WeightTail, BodyTail, Mask(keep,present,color),
    BothBounds(expr), Conjunction, Disjunction(expr), UnaryBounds(expr), SquareBounds(expr), Corners,
    Extremes(corner,merge), RemainderBounds(expr), ClampBounds(expr), ChoiceBounds(expr),
    Pi, MinusPi,
    Identity, Joint, Individual, Project,
    Combine, Port, Close, Drop, Reuse,
    Let(value,body), Time, Duration, Origin, Half,
    Constant, Line, Blend(expr), Sample(expr), Crossing(expr), Literal, Drive, Shape, CurveSlot,
    DurationSlot, CountSlot, Positions(offset,now,start), Enumerate(expr), Area(area,result), Window(shift,result),
    Intersect, OnBlack(previous,neighbor,result), BlackNeighbor(value), Slot, Reciprocal, CheckMask, NeighborWeight(value), Neighbor, Scale, Pixel,
    Preserve, Inline, Shared, Visit(left,right), Flip(x), Scaled(pixel,scale),
    Expand, Atom, Offset, Products(expr), Weighted(one,product), Admit,
    Keep, A, B, C, D, E, F, G, H, First(x), Second(x), Third(x),
    Black, Zero, One, MinusOne, Missing, True, False, IntZero, IntOne,
    And(a,b), Or(a,b), Select(c,a,b),
    Swap, Shift(a), Length, Pick, Distribute, TableLength(len), TableItem(len,entry), DefaultItem(table),
    Evaluate, Chosen, Head, Singleton, Inverse(x), CheckDivisor, CheckClamp,
    CheckDefault, CompareRoot(a,b,op), CheckRoot, CheckSquare(squared), CheckBody(empty), Seed, Invariant(expr),
}

thread_local! {
    static ANSWERS: RefCell<egglog::util::IndexMap<Fact, &'static Plan>> = RefCell::default();
}

impl egglog::BaseValue for Plan {}
const ACTION: crate::equations::Native<Plan> = crate::equations::Native::new("Action");

/// Native, typed constructors for the directed rules' closed results.
/// The first argument to a matching rule selects a row, never an IR id.
#[derive(Clone)]
struct Constructor {
    name: &'static str,
    arity: usize,
    build: fn(&mut dyn FnMut() -> Box<Plan>) -> Plan,
}
impl egglog::Primitive for Constructor {
    fn name(&self) -> &str {
        self.name
    }
    fn get_type_constraints(&self, span: &Span) -> Box<dyn TypeConstraint> {
        SimpleTypeConstraint::new(
            self.name,
            vec![ACTION.to_arcsort(); self.arity + 1],
            span.clone(),
        )
        .into_box()
    }
}
impl egglog::PurePrim for Constructor {
    fn apply(&self, state: PureState<'_, '_>, args: &[egglog::Value]) -> Option<egglog::Value> {
        let mut args = args.iter();
        let value = (self.build)(&mut || {
            Box::new(
                state.value_to_base(*args.next().unwrap_or_else(|| unreachable!("typed operand"))),
            )
        });
        Some(state.base_to_value(value))
    }
}

struct Program {
    rules: Mutex<Rules>,
    // One closed result per clause at most. Its lifetime is that of the
    // compiled rule program. No lexical terms or invocations are retained.
    actions: Vec<OnceLock<Plan>>,
}

struct Rules {
    eg: EGraph,
    results: HashMap<Fact, usize>,
    actions: egglog::util::IndexSet<egglog::Value>,
}

pub(super) fn tagged(eg: &mut EGraph, source: &str) -> Vec<Command> {
    checked(eg.parse_program(None, source))
        .into_iter()
        .map(|cmd| {
            cmd.visit_exprs(&mut |expr| {
                if let Expr::Var(span, name) = &expr
                    && let Some(kind) = Kind::named(name)
                {
                    return Expr::Lit(span.clone(), Literal::Int(kind as i64));
                }
                expr
            })
        })
        .collect()
}

impl Program {
    fn new(source: &str) -> Self {
        let mut eg = EGraph::new(1);
        Plan::register(&mut eg);
        let mut actions = vec![OnceLock::new()];
        let mut program = Vec::new();
        for mut cmd in tagged(&mut eg, source) {
            if let Command::Rule { rule } = &mut cmd
                && rule.ruleset.is_empty()
            {
                let [Atom::Fact(Expr::Call(_, name, _)), guards @ ..] = &rule.body[..] else {
                    unreachable!("directed rule without input")
                };
                assert!(
                    guards
                        .iter()
                        .all(|g| matches!(g, Atom::Fact(Expr::Call(_, op, _)) if op == "!="))
                );
                rule.ruleset = format!("on-{name}");
                actions.push(OnceLock::new());
            }
            program.push(cmd);
        }
        checked(eg.run_program(program));
        Self {
            rules: Mutex::new(Rules {
                eg,
                results: HashMap::new(),
                actions: Default::default(),
            }),
            actions,
        }
    }

    fn query(&self, fact: Fact) -> &Plan {
        let mut rules = self
            .rules
            .lock()
            .unwrap_or_else(|_| unreachable!("failed directed query"));
        let Rules {
            eg,
            results,
            actions,
        } = &mut *rules;
        let id = results.len() as i64;
        let index = results.entry(fact).or_insert_with(|| {
            let rules = fact.insert(eg, id);
            checked(eg.step_rules(rules));
            checked(eg.step_rules("prefer"));
            let action = eg.read(|db| {
                let rank = checked(db.lookup("priority", (id,)))?;
                Some(
                    checked(db.lookup("decision", (id, rank)))
                        .unwrap_or_else(|| unreachable!("priority without a decision")),
                )
            });
            let action = action.unwrap_or_else(|| eg.base_to_value(Plan::Keep));
            actions.insert_full(action).0
        });
        self.actions[*index].get_or_init(|| eg.value_to_base(actions[*index]))
    }
}

impl Fact {
    pub(crate) fn admitted(self) -> bool {
        match self.plan() {
            Plan::Admit => true,
            Plan::Keep => false,
            _ => unreachable!("expected a guard"),
        }
    }

    pub(crate) fn plan(self) -> &'static Plan {
        ANSWERS.with_borrow_mut(|cache| {
            *cache
                .entry(self)
                .or_insert_with(|| self.program().query(self))
        })
    }
}

/// Actions can reference a slot or literal before its first use.
/// Unused resource coefficients stay out of the lexical scope.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Arg {
    Node(Node),
    Slot(u32),
    Float(f32),
    Int(i32),
    Context(Context),
}

impl From<Node> for Arg {
    fn from(node: Node) -> Self {
        Self::Node(node)
    }
}

impl Arg {
    pub(crate) fn node(self, g: &mut Scope) -> Node {
        match self {
            Self::Node(node) => node,
            Self::Slot(slot) => g.add(Op::Param(slot)),
            Self::Float(f) => g.float(f),
            Self::Int(i) => g.int(i),
            Self::Context(context) => g.add(Op::Context(context)),
        }
    }
}

impl Plan {
    /// Instantiate a directed result on the local match in operand order.
    pub(crate) fn build(&self, g: &mut Scope, args: &[Node]) -> Node {
        self.apply(g, args)
    }

    pub(crate) fn apply(&self, g: &mut Scope, args: &[impl Copy + Into<Arg>]) -> Node {
        use Plan::*;
        let build = |g: &mut Scope, p: &Plan| p.apply(g, args);
        match self {
            A => args[0].into().node(g),
            B => args[1].into().node(g),
            C => args[2].into().node(g),
            D => args[3].into().node(g),
            E => args[4].into().node(g),
            F => args[5].into().node(g),
            G => args[6].into().node(g),
            H => args[7].into().node(g),
            Let(value, body) => {
                let mut nested = args.iter().copied().map(Into::into).collect::<Vec<Arg>>();
                nested.push(Arg::Node(build(g, value)));
                body.apply(g, &nested)
            }
            Time => g.add(Op::Context(Context::Time)),
            Duration => g.add(Op::Context(Context::Duration)),
            Origin => g.add(Op::Context(Context::Origin)),
            Half => g.float(0.5),
            Pi => g.float(std::f32::consts::PI),
            MinusPi => g.float(-std::f32::consts::PI),
            First(p) | Second(p) | Third(p) => {
                let n = build(g, p);
                match (self, g.op(n)) {
                    (
                        First(_),
                        Op::Unary(_, a)
                        | Op::Binary(_, a, _)
                        | Op::Ternary(_, a, ..)
                        | Op::Select(a, ..),
                    ) => *a,
                    (
                        Second(_),
                        Op::Binary(_, _, a) | Op::Ternary(_, _, a, _) | Op::Select(_, a, _),
                    ) => *a,
                    (Third(_), Op::Ternary(_, _, _, a) | Op::Select(_, _, a)) => *a,
                    _ => unreachable!("invalid operand projection"),
                }
            }
            Neighbor => g.add(Op::Neighbor),
            Black => g.color(Color::BLACK),
            Zero => g.float(0.0),
            One => g.float(1.0),
            MinusOne => g.float(-1.0),
            Missing => g.float(f32::NAN),
            True => g.bool(true),
            False => g.bool(false),
            IntZero => g.int(0),
            IntOne => g.int(1),
            DefaultItem(table) => {
                let table = build(g, table);
                let Type::Array(item) = g.ty(table) else {
                    unreachable!("table type")
                };
                g.typed_constant(item.default_value(), item.as_ref().clone())
            }
            Inverse(p) => {
                let divisor = build(g, p);
                g.float(
                    super::normalize::reciprocal(g.constant_value(divisor))
                        .unwrap_or_else(|| unreachable!("normal reciprocal")),
                )
            }
            Unary(op, a) => {
                let a = build(g, a);
                g.unary(*op, a)
            }
            Binary(op, a, b) => {
                let (a, b) = (build(g, a), build(g, b));
                g.binary(*op, a, b)
            }
            Ternary(op, a, b, c) => {
                let (a, b, c) = (build(g, a), build(g, b), build(g, c));
                g.ternary(*op, a, b, c)
            }
            And(a, b) | Or(a, b) => {
                let (a, b) = (build(g, a), build(g, b));
                if matches!(self, And(..)) {
                    g.and(a, b)
                } else {
                    g.or(a, b)
                }
            }
            Select(c, a, b) => {
                let (c, a, b) = (build(g, c), build(g, a), build(g, b));
                g.select(c, a, b)
            }
            _ => unreachable!("expected a scalar expression: {self:?}"),
        }
    }

    pub(crate) fn pair(&self, g: &mut Scope, args: &[Node]) -> (Node, Node) {
        match self {
            Self::Pair(a, b) => (a.build(g, args), b.build(g, args)),
            Self::Let(value, body) => {
                let mut nested = args.to_vec();
                nested.push(value.build(g, args));
                body.pair(g, &nested)
            }
            _ => unreachable!("expected a pair"),
        }
    }
}
