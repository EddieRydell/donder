pub(crate) mod interval;
pub(crate) type Graph = donder_language::ir::Graph<crate::optimize::Ground>;
use donder_language::ir::{Binary, Context, Node, Op, Quaternary, Reducer, Unary};
use donder_language::scalar::{
    as_bool, as_color, as_float, as_int, binary, combine, numeric, reduce_identity, ternary, unary,
};
use donder_language::{
    Direction, FloatBinary, FloatUnary, SignalPixel, sampling, values::Color, values::Type,
    values::Value,
};
use std::collections::HashMap;

/// Exact identity for literals, including missing values and signed zero.
#[derive(Clone)]
pub(crate) struct Literal(pub(crate) Value);
impl PartialEq for Literal {
    fn eq(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
}
impl Eq for Literal {}
impl std::hash::Hash for Literal {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.hash_same(h);
    }
}

/// Evaluate `node` with the given parameter values; `None` where a value can
/// only come from playback: context, signals, automated parameters (`None`
/// entries) and functions the runtime must compute.
pub(crate) fn evaluate(graph: &Graph, node: Node, params: &[Option<Value>]) -> Option<Value> {
    Evaluator::new(graph, params).value(node)
}

/// External observations for one pixel of a source expression. A signal
/// address is local to the observed fixture. Override integral for automation.
#[cfg_attr(
    not(any(test, feature = "tooling")),
    expect(unreachable_pub, reason = "exported only by compiler tooling")
)]
pub trait Observation {
    /// Value of a live input in this observation, if available.
    fn live(&self, _id: u32) -> Option<f32> {
        None
    }
    fn context(&self, name: Context) -> Option<Value>;
    fn signal(&self, _input: u32, _index: usize) -> Option<Color> {
        None
    }
    fn integral(&self, _index: u32, current: f32, time: f32) -> Option<f32> {
        Some(current * time)
    }
}

/// An evaluator that keeps results across queries of one graph.
pub(crate) struct Evaluator<'a> {
    graph: &'a Graph,
    params: &'a [Option<Value>],
    memo: HashMap<Node, Option<Value>>,
    remaining: usize,
    indices: Vec<Option<i32>>,
    observation: Option<&'a dyn Observation>,
    neighbor: Option<Color>,
}

impl<'a> Evaluator<'a> {
    pub(crate) fn new(graph: &'a Graph, params: &'a [Option<Value>]) -> Self {
        Self {
            graph,
            params,
            memo: HashMap::new(),
            remaining: 32768,
            indices: vec![None; graph.loop_count()],
            observation: None,
            neighbor: None,
        }
    }

    pub(crate) fn observe(mut self, root: Node, observation: &'a dyn Observation) -> Option<Color> {
        self.observation = Some(observation);
        as_color(&self.value(root)?)
    }

    fn position(&self) -> Option<(i32, i32)> {
        let env = self.observation?;
        let index = as_int(&env.context(Context::PixelIndex)?)?;
        let count = as_int(&env.context(Context::TargetCount)?)?;
        (0..count).contains(&index).then_some((index, count))
    }

    fn read(&mut self, input: u32, pixel: SignalPixel<Node>) -> Option<Color> {
        let (index, count) = self.position()?;
        let local = match pixel {
            SignalPixel::Current => Some(index),
            SignalPixel::Local(n) => Some(as_int(&self.value(n)?)?),
            SignalPixel::Shifted(n, edges) => {
                edges.local(index.wrapping_add(as_int(&self.value(n)?)?), count)
            }
        };
        match local {
            Some(i) if (0..count).contains(&i) => self.observation?.signal(input, i as usize),
            _ => Some(Color::BLACK),
        }
    }

    /// Direct prefix recurrence. The reference never builds a weight program
    /// or depends on the order in which the caller requests pixels.
    fn scan(
        &mut self,
        direction: Direction,
        input: u32,
        decay: Node,
        light: Node,
    ) -> Option<Color> {
        let env = self.observation?;
        let (index, count) = self.position()?;
        let decay = as_float(&self.value(decay)?)?;
        let forward = direction == Direction::Forward;
        let steps = if forward { index + 1 } else { count - index };
        let mut result = Color::BLACK;
        for step in 0..steps {
            let at = if forward { step } else { count - 1 - step };
            let sample = env.signal(input, at as usize)?;
            let mut nested = Self::new(self.graph, self.params);
            nested.neighbor = Some(sample);
            let contribution = nested.observe(light, env)?;
            result = sampling::per_channel(result, contribution, |prev, add| {
                sampling::real(prev * decay + add)
            });
        }
        Some(result)
    }

    pub(crate) fn value(&mut self, node: Node) -> Option<Value> {
        if matches!(self.graph.op(node), Op::Constant(_) | Op::Param(_)) {
            return self.compute(node).map(numeric);
        }
        if let Some(value) = self.memo.get(&node) {
            return value.clone();
        }
        let value = self.compute(node).map(numeric);
        self.memo.insert(node, value.clone());
        value
    }

    fn compute(&mut self, node: Node) -> Option<Value> {
        let graph = self.graph;
        match graph.op(node) {
            Op::Constant(constant) => Some(constant.value.clone()),
            Op::Param(index) => self.params.get(*index as usize)?.clone(),
            Op::ParamIntegral(i) => {
                let env = self.observation?;
                let current = as_float(self.params.get(*i as usize)?.as_ref()?)?;
                let time = as_float(&env.context(Context::Time)?)?;
                env.integral(*i, current, time).map(Value::Float)
            }
            Op::Context(name) => self.observation?.context(*name),
            Op::Read { input, pixel } => self.read(*input, *pixel).map(Value::Color),
            Op::Items(items) => {
                self.observation?;
                let items = items
                    .iter()
                    .map(|&n| self.value(n))
                    .collect::<Option<Vec<_>>>()?;
                Some(Value::Array(items.into()))
            }
            Op::Neighbor => self.neighbor.map(Value::Color),
            Op::Tap { .. } => None,
            Op::Scan {
                direction,
                input,
                decay,
                contribution,
            } => self
                .scan(*direction, *input, *decay, *contribution)
                .map(Value::Color),
            Op::Pick { index, items } => {
                let index = as_int(&self.value(*index)?)?;
                let item = items[sampling::clamp_array_index(index, items.len())];
                self.value(item)
            }
            Op::LoopIndex(id) => self.indices[id.index()].map(Value::Int),
            Op::Unary(op, a) => {
                let a = self.value(*a)?;
                if self.observation.is_some() {
                    let math = match op {
                        Unary::GroupMin | Unary::GroupMax => return Some(a),
                        Unary::Live => {
                            return self.observation?.live(as_int(&a)? as u32).map(Value::Float);
                        }
                        Unary::Sin => FloatUnary::Sin,
                        Unary::Cos => FloatUnary::Cos,
                        Unary::Tan => FloatUnary::Tan,
                        Unary::Exp => FloatUnary::Exp,
                        Unary::Log => FloatUnary::Log,
                        _ => return unary(*op, &a),
                    };
                    return Some(Value::Float(sampling::float_unary(math, as_float(&a)?)));
                }
                unary(*op, &a)
            }
            Op::Binary(op, a, b) => {
                let (a, b) = (self.value(*a)?, self.value(*b)?);
                if self.observation.is_some() && matches!(op, Binary::Atan2 | Binary::Power) {
                    let math = if *op == Binary::Power {
                        FloatBinary::Power
                    } else {
                        FloatBinary::Atan2
                    };
                    return Some(Value::Float(sampling::float_binary(
                        math,
                        as_float(&a)?,
                        as_float(&b)?,
                    )));
                }
                binary(*op, &a, &b, graph.ty(node))
            }
            Op::Quaternary(Quaternary::ImageColor, image, frame, x, y) => {
                let (image, frame) = (self.value(*image)?, self.value(*frame)?);
                let (x, y) = (self.value(*x)?, self.value(*y)?);
                match image {
                    Value::Image(image) => Some(Value::Color(sampling::image_color(
                        &image.view(),
                        as_int(&frame)?,
                        as_float(&x)?,
                        as_float(&y)?,
                    ))),
                    _ => None,
                }
            }
            Op::Quaternary(Quaternary::GlyphCoverage, font, code, x, y) => {
                let (font, code) = (self.value(*font)?, self.value(*code)?);
                let (x, y) = (self.value(*x)?, self.value(*y)?);
                match font {
                    Value::Font(font) => Some(Value::Float(sampling::glyph_coverage(
                        &font.view(),
                        as_int(&code)?,
                        as_float(&x)?,
                        as_float(&y)?,
                    ))),
                    _ => None,
                }
            }
            Op::Ternary(op, a, b, c) => {
                let (a, b, c) = (self.value(*a)?, self.value(*b)?, self.value(*c)?);
                ternary(*op, &a, &b, &c)
            }
            Op::Select(condition, yes, no) => {
                if as_bool(&self.value(*condition)?)? {
                    self.value(*yes)
                } else {
                    self.value(*no)
                }
            }
            Op::Switch { index, arms } => {
                let option = self.value(*index)?;
                self.value(donder_language::ir::chosen(graph, *index, arms, &option))
            }
            Op::Reduce(id) => self.reduce(*id),
        }
    }

    /// A table's entries: the body at each index, or its running sums from
    /// zero.
    fn tabulate(
        &mut self,
        id: donder_language::ir::LoopId,
        data: &donder_language::ir::Loop,
        start: i32,
        end: i32,
    ) -> Option<Value> {
        let ty = self.graph.ty(data.body).clone();
        let mut entries = Vec::new();
        let mut sum = reduce_identity(Reducer::Sum, &ty);
        if data.reducer == Reducer::RunningSum {
            entries.push(sum.clone()?);
        }
        for index in start..end {
            if self.observation.is_none() {
                self.remaining = self.remaining.checked_sub(1)?;
            }
            self.indices[id.index()] = Some(index);
            let graph = self.graph;
            self.memo
                .retain(|node, _| !graph.loops_of(*node).contains(id));
            let value = self.value(data.body)?;
            match data.reducer {
                Reducer::RunningSum => {
                    sum = Some(numeric(combine(Reducer::Sum, &sum?, &value)?));
                    entries.push(sum.clone()?);
                }
                _ => entries.push(value),
            }
        }
        self.indices[id.index()] = None;
        Some(Value::Array(entries.into()))
    }

    fn reduce(&mut self, id: donder_language::ir::LoopId) -> Option<Value> {
        let data = self.graph.loop_(id).clone();
        let start = as_int(&self.value(data.start)?)?;
        let end = as_int(&self.value(data.end)?)?;
        if data.reducer.tabulates() {
            return self.tabulate(id, &data, start, end);
        }
        let mut indices = start..end;
        let ty = self.graph.ty(data.body).clone();
        let empty = reduce_identity(data.reducer, &ty);
        let mut accumulator = match (data.reducer, &ty) {
            (Reducer::Max | Reducer::Min, Type::Float) => None,
            _ => empty.clone(),
        };
        while let Some(index) = if data.reducer == Reducer::Last {
            indices.next_back()
        } else {
            indices.next()
        } {
            if self.observation.is_none() {
                self.remaining = self.remaining.checked_sub(1)?;
            }
            self.indices[id.index()] = Some(index);
            let graph = self.graph;
            self.memo
                .retain(|node, _| !graph.loops_of(*node).contains(id));
            let keep = match data.filter {
                Some(filter) => as_bool(&self.value(filter)?)?,
                None => true,
            };
            match data.reducer {
                Reducer::Max | Reducer::Min | Reducer::Sum => {
                    if keep {
                        let value = self.value(data.body)?;
                        accumulator = Some(match accumulator {
                            None => value,
                            Some(previous) => numeric(combine(data.reducer, &previous, &value)?),
                        });
                    }
                }
                Reducer::Any => {
                    if as_bool(&self.value(data.body)?)? {
                        return Some(Value::Bool(true));
                    }
                }
                Reducer::All => {
                    if !as_bool(&self.value(data.body)?)? {
                        return Some(Value::Bool(false));
                    }
                }
                Reducer::First | Reducer::Last => {
                    if keep {
                        return self.value(data.body);
                    }
                }
                Reducer::Table | Reducer::RunningSum => {
                    unreachable!("tables are tabulated")
                }
            }
        }
        self.indices[id.index()] = None;
        match data.reducer {
            Reducer::First | Reducer::Last => self.value(data.default?),
            _ => accumulator.or(empty),
        }
    }
}

#[cfg(any(test, feature = "tooling"))]
pub struct Reference {
    function: donder_language::Shared<crate::lower::Function>,
    params: Vec<Option<Value>>,
}
#[cfg(any(test, feature = "tooling"))]
pub fn reference(
    d: &donder_language::surface::CheckedDefinition,
    values: Vec<Value>,
) -> Result<Reference, donder_language::BindingError> {
    let invocation = d.invoke(values, Box::default())?;
    Ok(Reference {
        function: crate::lower::lower(d),
        params: invocation
            .params()
            .values()
            .iter()
            .cloned()
            .map(Some)
            .collect(),
    })
}
#[cfg(any(test, feature = "tooling"))]
impl Reference {
    pub fn sample(&self, observation: &dyn Observation) -> Option<Color> {
        let body = self.function.body();
        Evaluator::new(body.graph, &self.params).observe(body.root, observation)
    }
}
