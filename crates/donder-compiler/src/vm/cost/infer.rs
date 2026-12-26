use super::{
    Bounds, Work,
    algebra::{Measure, Term},
    domain::{Fact, Facts, Update, lanes, prefix},
};
#[cfg(any(test, feature = "tooling"))]
use donder_language::vm::InstructionWord as Word;
use donder_language::{Edges, vm::Bank, vm::Reducer, vm::STRIP, vm::Slot};

#[cfg(any(test, feature = "tooling"))]
use donder_language::vm::{BytecodeProgram, instructions};
pub use donder_runtime::builder::ClipStrip as Strip;

/// Sections of a compiler-produced program, in instruction words. Supply
/// known scalar words in VM parameter order. Omitted words remain unknown.
#[cfg(any(test, feature = "tooling"))]
pub struct Schedule<'a> {
    pub query: &'a [Word],
    pub target: &'a [Word],
    pub body: &'a [Word],
}

#[cfg(any(test, feature = "tooling"))]
impl<'a> From<&'a BytecodeProgram> for Schedule<'a> {
    fn from(p: &'a BytecodeProgram) -> Self {
        Self {
            query: p.query(),
            target: p.target(),
            body: p.body(),
        }
    }
}

#[cfg(any(test, feature = "tooling"))]
impl Schedule<'_> {
    /// One complete query in playback order. Empty targets do no work.
    /// For an operator, provide all strips of the frame so scans can
    /// account for the cache shared across those strips.
    pub fn infer(&self, params: &[Option<u32>], strips: impl IntoIterator<Item = Strip>) -> Bounds {
        let [query, target, body] = self.measures();
        Sections::new(&query, &target, &body, &[]).evaluate(params, strips, false, &[])
    }

    pub(crate) fn measures(&self) -> [Measure; 3] {
        [self.query, self.target, self.body].map(|block| {
            let mut result = Measure::default();
            for instruction in instructions(block) {
                result.decoded(instruction);
            }
            result
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LoopCost {
    pub extent: u32,
    pub tests: u16,
    pub counted: bool,
    pub strip_guard: bool,
}

/// The operand and control signatures of a resolved Execute node. Length
/// operands count target words, including nested multi-word headers.
pub(crate) struct Sections<'a> {
    query: &'a [Term],
    target: &'a [Term],
    body: &'a [Term],
    repetitions: &'a [LoopCost],
    indexed: bool,
}

impl<'a> Sections<'a> {
    pub(crate) fn new(
        query: &'a Measure,
        target: &'a Measure,
        body: &'a Measure,
        repetitions: &'a [LoopCost],
    ) -> Self {
        Self {
            query: &query.terms,
            target: &target.terms,
            body: &body.terms,
            repetitions,
            indexed: body.indexed,
        }
    }

    pub(crate) fn estimate(&self, strips: impl IntoIterator<Item = Strip>) -> Work {
        self.estimate_at(strips, &[], &[])
    }
    pub(crate) fn estimate_at(
        &self,
        strips: impl IntoIterator<Item = Strip>,
        positions: &[[f32; 3]],
        params: &[Option<u32>],
    ) -> Work {
        self.evaluate(params, strips, true, positions).upper
    }

    fn evaluate(
        &self,
        params: &[Option<u32>],
        strips: impl IntoIterator<Item = Strip>,
        estimate: bool,
        mut positions: &[[f32; 3]],
    ) -> Bounds {
        let headers = self
            .query
            .iter()
            .chain(self.target)
            .chain(self.body)
            .filter(|op| {
                matches!(
                    op,
                    Term::Reduce { .. } | Term::Search { .. } | Term::Tabulate { .. }
                )
            });
        debug_assert!(!estimate || headers.clone().count() == self.repetitions.len());
        let mut state = State {
            limits: headers.zip(self.repetitions.iter().copied()).collect(),
            facts: Facts::default(),
            params,
            estimate,
            depth: 0,
            scans: Vec::new(),
        };
        let mut total = Bounds::default();
        let mut last = None;
        // Consecutive full strips usually have the same body. Distinguish
        // their origins only if an index can affect the execution domain.
        let indexed = self.indexed;
        for (i, strip) in strips.into_iter().enumerate() {
            assert!((1..=STRIP).contains(&strip.lanes));
            state.facts.input = strip;
            if !positions.is_empty() {
                let (row, next) = positions.split_at(strip.lanes);
                state.facts.positions.clear();
                state.facts.positions.extend_from_slice(row);
                positions = next;
                last = None;
            }
            if i == 0 {
                total += state.block(self.query, Selection::dense(1))
            }
            if i == 0 || strip.new_target {
                total += state.block(self.target, Selection::dense(1));
                last = None;
            }
            let key = (strip.lanes, if indexed { strip.first } else { None });
            let body = match last {
                Some((prev, cost)) if prev == key => cost,
                _ => state.block(self.body, Selection::dense(strip.lanes)),
            };
            last = Some((key, body));
            total += body;
            total += Bounds::exact(Work {
                output: strip.lanes as u64,
                geometry: strip.geometry as u64,
                composed: strip.composed as u64,
                ..Work::default()
            });
        }
        // A scan populates its cache on first demand, independently of
        // the strip or arm that triggered it. Scan weights depend only on
        // samples and uniforms. Conditional caches may never be demanded.
        let pixels = total.lower.output;
        for (_, source, required) in std::mem::take(&mut state.scans) {
            state.facts = Facts::default();
            let full = pixels / STRIP as u64;
            let tail = (pixels % STRIP as u64) as usize;
            let mut fill = event(|w| w.signal_reads = pixels);
            if full != 0 {
                fill += state
                    .block(source, Selection::dense(STRIP))
                    .repeat(full, full)
            }
            if tail != 0 {
                fill += state.block(source, Selection::dense(tail))
            }
            total += fill.repeat(u64::from(required), 1)
        }
        total
    }
}

#[derive(Clone, Copy)]
struct Selection {
    mask: u128,
    // Any subset, including empty. Fragmentation can increase as lanes drop.
    subset: bool,
}
impl Selection {
    fn dense(n: usize) -> Self {
        Self {
            mask: prefix(n),
            subset: false,
        }
    }
    fn narrow(self, m: Option<u128>) -> Self {
        Self {
            mask: self.mask & m.unwrap_or(!0),
            subset: self.subset || m.is_none(),
        }
    }
    fn len(self) -> u64 {
        self.mask.count_ones().into()
    }
    fn runs(self) -> u64 {
        if self.subset {
            self.len().min(64)
        } else {
            (self.mask & !(self.mask << 1)).count_ones().into()
        }
    }
}

struct State<'a> {
    facts: Facts,
    params: &'a [Option<u32>],
    depth: usize,
    estimate: bool,
    limits: Vec<(&'a Term, LoopCost)>,
    scans: Vec<(u8, &'a [Term], bool)>,
}

fn take<'a>(code: &mut &'a [Term], n: impl Into<usize>) -> &'a [Term] {
    let mut remaining = n.into();
    let mut count = 0;
    while remaining > 0 {
        remaining -= code[count].width();
        count += 1;
    }
    let (a, b) = code.split_at(count);
    *code = b;
    a
}

fn arm(mut arms: &[Term], start: u16, len: u16) -> &[Term] {
    take(&mut arms, start);
    take(&mut arms, len)
}

fn destination(entry: &Term) -> (u16, u16) {
    let Term::Case { start, len } = *entry else {
        unreachable!("switch table")
    };
    (start, len)
}

fn event(f: impl FnOnce(&mut Work)) -> Bounds {
    let mut w = Work::default();
    f(&mut w);
    Bounds::exact(w)
}

impl<'a> State<'a> {
    fn repetition(&self, header: &Term) -> LoopCost {
        // The declaration and binding judgments cap the entire union.
        // Diagnostic input has no individual source interval repetitions.
        let mut bound = self
            .limits
            .iter()
            .find(|(op, _)| std::ptr::eq(*op, header))
            .map_or(
                LoopCost {
                    extent: u32::MAX,
                    tests: 1,
                    counted: false,
                    strip_guard: false,
                },
                |&(_, cost)| cost,
            );
        // Never shrink a conservative upper bound. Rank the producer
        // and its consumers with the same unknown-predicate estimate.
        if self.estimate && bound.counted {
            bound.extent = bound.extent.div_ceil(2);
        }
        bound
    }

    fn range(&self, start: Slot, end: Slot) -> Option<(i32, i32)> {
        let int = |s| self.facts.get(Bank::Int, s).at(0).map(|x| x as i32);
        Some((int(start)?, int(end)?))
    }

    // Writes inside a conditional or repeated region cannot escape as
    // unconditional facts. Allocated temporaries may alias a later result.
    fn forget(&mut self, code: &[Term]) {
        for op in code {
            self.facts.clear(op)
        }
    }

    fn block(&mut self, mut code: &'a [Term], sel: Selection) -> Bounds {
        let mut cost = Bounds::default();
        if sel.mask == 0 {
            return cost;
        }
        let n = sel.len();
        self.depth += 1;
        while !code.is_empty() {
            let op = &code[0];
            code = &code[1..];
            let mut w = Work {
                dispatches: 1,
                ..Work::default()
            };
            let nested = code;
            match *op {
                Term::Branch {
                    condition,
                    then_len,
                    else_len,
                } => {
                    let a = take(&mut code, then_len);
                    let b = take(&mut code, else_len);
                    let test = self.facts.get(Bank::Bool, condition).mask(sel.mask);
                    if condition.is_scalar() {
                        // A known arm dominates the continuation. Keep its
                        // facts, including coordinate columns at the join.
                        if let Some(selected) = test {
                            cost += self.block(if selected == 0 { b } else { a }, sel);
                            cost += Bounds::exact(w);
                            continue;
                        }
                        let left = self.block(a, sel);
                        self.forget(a);
                        cost += left.either(self.block(b, sel));
                    } else {
                        w.filter_lanes = 2 * n;
                        cost += self.block(a, sel.narrow(test));
                        self.forget(a);
                        cost += self.block(b, sel.narrow(test.map(|m| !m)));
                    }
                }
                Term::Switch {
                    index,
                    base,
                    cases,
                    len,
                } => {
                    let (table, arms) = take(&mut code, len).split_at(cases.into());
                    let value = self.facts.get(Bank::Int, index);
                    let case = |i| {
                        table
                            .get((value.at(i)? as i32).wrapping_sub(base.into()) as usize)
                            .map(destination)
                    };
                    if index.is_scalar()
                        && let Some((start, len)) = case(0)
                    {
                        cost += self.block(arm(arms, start, len), sel)
                    } else {
                        let mut either: Option<Bounds> = None;
                        let mut next = 0;
                        for word in table {
                            let (start, len) = destination(word);
                            if len == 0 {
                                either = Some(either.unwrap_or_default().either(Bounds::default()));
                                continue;
                            }
                            if start != next {
                                continue;
                            }
                            next = start + len;
                            let arm = arm(arms, start, len);
                            if index.is_scalar() {
                                let child = self.block(arm, sel);
                                either = Some(either.map_or(child, |x| x.either(child)))
                            } else {
                                w.filter_lanes += n;
                                let active = lanes(sel.mask).try_fold(0, |m, i| {
                                    Some(if case(i)? == (start, len) {
                                        m | (1 << i)
                                    } else {
                                        m
                                    })
                                });
                                cost += self.block(arm, sel.narrow(active));
                            }
                            self.forget(arm)
                        }
                        cost += either.unwrap_or_default()
                    }
                }
                Term::Reduce {
                    loop_len,
                    contribute_len,
                    ..
                } => {
                    let body = take(&mut code, loop_len);
                    let tail = take(&mut code, contribute_len);
                    cost += self.reduce(op, body, tail, sel)
                }
                Term::Disk { inputs, .. } => {
                    // The logical predicate covers all selected lanes.
                    w.scalar_reads = 4;
                    w.input_reads = u64::from(inputs) * n;
                    w.row_reads = 3 * n - w.input_reads;
                    w.row_writes = n;
                    w.lane_ops = n;
                    w.runs = sel.runs();
                }
                Term::Distinct {
                    x,
                    y,
                    xs,
                    ys,
                    count,
                    ..
                } => {
                    // Logical reads and writes on the input selection, as in dispatch.
                    w.scalar_writes = 1;
                    w.row_reads = 2 * n;
                    w.row_writes = 3 * n;
                    w.runs = sel.runs();
                    w.lane_ops = n;
                    let keys = if sel.subset {
                        None
                    } else {
                        self.facts.keys(sel.mask, x, y)
                    };
                    let (k, hash, unique) = hash_cost(n, keys, self.estimate);
                    cost += hash;
                    self.facts.clear(op);
                    self.facts.set(Bank::Int, count, k);
                    if self.estimate && !unique.is_empty() {
                        for (j, dst) in [xs, ys].into_iter().enumerate() {
                            self.facts.install(
                                dst,
                                unique.iter().map(|pair| f32::from_bits(pair[j])).collect(),
                            );
                        }
                    }
                    cost += Bounds::exact(w);
                    continue;
                }
                Term::Batch { count, len } => {
                    let body = take(&mut code, len);
                    // One through n distinct keys. In the absence of key values
                    // use the geometric midpoint only in the ranking judgment.
                    let rows = self.facts.get(Bank::Int, count).at(0).map_or(n, u64::from);
                    let mut inner = self.block(body, Selection::dense(rows as usize));
                    if !self.estimate {
                        inner.lower = Work::default();
                    }
                    cost += inner;
                }
                Term::Tabulate {
                    index,
                    start,
                    end,
                    prefix,
                    len,
                    dst,
                    value,
                    bank,
                } => {
                    let body = take(&mut code, len);
                    let cap = STRIP - usize::from(prefix);
                    let range = self.range(start, end);
                    let size =
                        range.map(|(s, e)| e.saturating_sub(s).clamp(0, cap as i32) as usize);
                    let (min, max) = (
                        size.unwrap_or(0),
                        size.unwrap_or_else(|| cap.min(self.repetition(op).extent as usize)),
                    );
                    if index.is_scalar() {
                        self.facts.set(Bank::Int, index, Fact::Unknown);
                        cost += self.block(body, sel).repeat(min as u64, max as u64)
                    } else {
                        self.facts.set(
                            Bank::Int,
                            index,
                            range.map_or(Fact::Unknown, |(s, _)| Fact::index(s)),
                        );
                        cost += self
                            .block(body, Selection::dense(max))
                            .repeat(u64::from(min != 0), 1)
                    }
                    if self.estimate
                        && !prefix
                        && bank == Bank::Float
                        && index.is_scalar()
                        && let Some((start, _)) = range
                        && let [Term::Run(run)] = body
                        && !run.updates.is_empty()
                    {
                        // Abstract a bounded, pure field by its known column.
                        // No table in the target image or new evaluation stage.
                        let values: Option<Vec<_>> = (0..max)
                            .map(|i| {
                                self.facts.set(
                                    Bank::Int,
                                    index,
                                    Fact::Word(start.wrapping_add(i as i32) as u32),
                                );
                                for update in &run.updates {
                                    self.facts.step(update, self.params);
                                }
                                self.facts.coordinate(value, 0)
                            })
                            .collect();
                        if let Some(values) = values {
                            self.facts.clear(op);
                            self.forget(body);
                            self.facts.install(dst, values);
                            cost += Bounds::exact(w);
                            continue;
                        }
                    }
                }
                Term::Search {
                    start,
                    end,
                    producer_len,
                    payload_len,
                    ..
                } => {
                    let producer = take(&mut code, producer_len);
                    let payload = take(&mut code, payload_len);
                    let size = self.range(start, end).map_or_else(
                        || u64::from(self.repetition(op).extent),
                        |(s, e)| (i64::from(e) - i64::from(s)).max(0) as u64,
                    );
                    // Each point visits at most the original active IDs.
                    cost += event(|w| {
                        w.search_probes = size
                            * if self.estimate {
                                n.div_ceil(STRIP as u64)
                            } else {
                                n
                            }
                    })
                    .repeat(0, 1);
                    self.facts.clear(op);
                    cost += self
                        .block(producer, Selection::dense(STRIP))
                        .repeat(0, size.div_ceil(STRIP as u64));
                    cost += self
                        .block(payload, Selection::dense(1))
                        .repeat(0, n.min(size));
                }
                Term::Stencil {
                    start,
                    end,
                    edges,
                    weight_len,
                    tap_len,
                    ..
                } => {
                    let weights = take(&mut code, weight_len);
                    let taps = take(&mut code, tap_len);
                    let span =
                        (128 - sel.mask.leading_zeros() - sel.mask.trailing_zeros()) as usize;
                    let range = if start.is_scalar() && end.is_scalar() {
                        self.range(start, end)
                    } else {
                        None
                    };
                    let offsets = range.map_or(STRIP, |(s, e)| {
                        e.wrapping_sub(s).clamp(0, STRIP as i32) as usize
                    });
                    if offsets != 0 {
                        let extra = if edges == Edges::Skip {
                            offsets - 1
                        } else {
                            range.map_or(STRIP, |(s, e)| {
                                2 * (s.unsigned_abs().max(e.wrapping_sub(1).unsigned_abs())
                                    as usize)
                                    .min(STRIP / 2)
                            })
                        };
                        let len = span + extra;
                        cost += event(|x| x.signal_reads = len as u64)
                            .repeat(u64::from(range.is_some()), 1);
                        self.facts.clear(op);
                        self.forget(weights);
                        for at in (0..len).step_by(STRIP) {
                            cost += self
                                .block(&weights[1..], Selection::dense((len - at).min(STRIP)))
                                .repeat(0, 1)
                        }
                        cost += self.block(taps, sel).repeat(0, offsets as u64)
                    }
                }
                Term::Scan {
                    body_len, cache, ..
                } => {
                    let source = take(&mut code, body_len);
                    if let Some((_, _, required)) =
                        self.scans.iter_mut().find(|(id, _, _)| *id == cache)
                    {
                        *required |= self.depth == 1;
                    } else {
                        self.scans.push((cache, &source[1..], self.depth == 1))
                    }
                }
                Term::Run(ref run) => {
                    w = run.rate.at(n, sel.runs());
                    for op in &run.updates {
                        if let Update::Gradient {
                            dst,
                            scale,
                            position,
                        } = *op
                        {
                            let samples =
                                event(|x| x.gradient_samples = if dst.is_scalar() { 1 } else { n });
                            let f = |slot| match self.facts.get(Bank::Float, slot) {
                                Fact::Word(v) => Some(f32::from_bits(v)),
                                _ => None,
                            };
                            if scale.is_none()
                                || f(scale).is_some_and(|v| v > 0.0 || v.is_nan())
                                || f(position).is_some_and(f32::is_nan)
                            {
                                cost += samples
                            } else if !(f(scale).is_some_and(|v| v <= 0.0) && f(position).is_some())
                            {
                                cost += samples.repeat(0, 1)
                            }
                        }
                        self.facts.step(op, self.params);
                    }
                    cost += Bounds::exact(w);
                    continue;
                }
                Term::Tile { .. } | Term::Case { .. } | Term::Guard { .. } => {
                    unreachable!("control metadata has an enclosing binder")
                }
            }
            self.facts.clear(op);
            self.forget(&nested[..nested.len() - code.len()]);
            cost += Bounds::exact(w)
        }
        self.depth -= 1;
        if sel.subset {
            cost.lower = Work::default()
        }
        cost
    }
}

impl<'a> State<'a> {
    /// Partition the iteration axis only where the participating set
    /// changes. Even a billion identical iterations require one body visit.
    fn reduce(
        &mut self,
        op: &Term,
        mut body: &'a [Term],
        tail: &'a [Term],
        sel: Selection,
    ) -> Bounds {
        let Term::Reduce {
            start,
            end,
            index,
            acc,
            reducer,
            filter,
            ..
        } = *op
        else {
            unreachable!()
        };
        let uniform = start.is_scalar() && end.is_scalar();
        let shared = !uniform && index.is_scalar();
        let scalar = acc.is_scalar();
        let first = matches!(reducer, Reducer::First | Reducer::Last);
        let early = first || matches!(reducer, Reducer::All | Reducer::Any);
        let (a, b) = (
            self.facts.get(Bank::Int, start),
            self.facts.get(Bank::Int, end),
        );
        let interval = |i| {
            let (s, e) = (a.at(i)? as i32, b.at(i)? as i32);
            let (s, e) = (i64::from(s), i64::from(e));
            Some(if shared {
                (s, e.max(s))
            } else {
                (0, (e - s).max(0))
            })
        };
        let mut edges = Vec::new();
        let mut known = true;
        if uniform {
            if let Some((s, e)) = interval(0) {
                edges.extend([s, e])
            } else {
                known = false
            }
        } else {
            for i in lanes(sel.mask) {
                if let Some((s, e)) = interval(i) {
                    if e > s {
                        edges.extend([s, e])
                    }
                } else {
                    known = false;
                    break;
                }
            }
            edges.sort_unstable();
            edges.dedup();
        }
        if !known {
            edges = vec![0, i64::from(self.repetition(op).extent)]
        }
        if edges.len() < 2 {
            return Bounds::default();
        }
        let trips = (edges[edges.len() - 1] - edges[0]) as u64;
        if trips == 0 {
            return Bounds::default();
        }
        let mut cost = event(|w| w.iterations = 1).repeat(
            if !known || sel.subset {
                0
            } else if early {
                1
            } else {
                trips
            },
            trips,
        );
        self.facts.clear(op);
        self.forget(body);
        self.forget(tail);
        let mut guarded = false;
        let mut rate = trips;
        let mut strip_guard = self.repetition(op).strip_guard;
        while let Some(&Term::Guard {
            len,
            condition,
            holds,
        }) = body.first()
        {
            body = &body[1..];
            let guard = take(&mut body, len);
            cost += self.block(guard, sel).repeat(
                if known && !guarded && !early {
                    trips
                } else {
                    0
                },
                rate,
            );
            match self.facts.get(Bank::Bool, condition).at(0) {
                Some(v) if (v != 0) != holds => return cost,
                Some(_) => {}
                None => {
                    guarded = true;
                    // A strip bound only rejects a whole strip if no
                    // lane passes. The following predicate already pays
                    // for its selectivity. Do not discount it twice.
                    if self.estimate && !strip_guard {
                        rate = rate.div_ceil(2);
                    }
                }
            }
            strip_guard = false;
        }
        if let Some(&Term::Tile {
            sources,
            count,
            len,
            ..
        }) = body.first()
        {
            body = &body[1..];
            let producer = take(&mut body, len);
            cost += Bounds::exact(Work::remap(sel.len(), sel.runs()))
                .repeat(if known { trips } else { 0 }, trips);
            let cap = STRIP as u64;
            if self.estimate && trips <= 4096 {
                let k = self
                    .facts
                    .get(Bank::Int, count)
                    .at(0)
                    .map_or(sel.len(), u64::from)
                    .clamp(1, cap);
                let width = cap / k;
                // Aggregate by cardinality so equal-width producer work
                // is inferred once even if many tiles have that width.
                let mut batches = [0u64; STRIP + 1];
                for first in (0..trips).step_by(width as usize) {
                    let size = width.min(trips - first);
                    let pairs = k * size;
                    let rows = if let Some(keys) =
                        self.facts
                            .translated(sources, first as usize, size as usize, k as usize)
                    {
                        let (_, hash, unique) = hash_cost(pairs, Some(keys), true);
                        cost += hash;
                        unique.len()
                    } else {
                        // No evidence of cross-offset collisions.
                        cost += event(|w| {
                            w.hashes = pairs;
                            w.hash_probes = pairs;
                        });
                        pairs as usize
                    };
                    cost += event(|w| w.tile_batch(pairs, rows as u64));
                    batches[rows] += 1;
                }
                for (rows, times) in batches.into_iter().enumerate().filter(|(_, n)| *n != 0) {
                    cost += self
                        .block(producer, Selection::dense(rows))
                        .repeat(times, times);
                }
            } else {
                let mut upper = hash_cost(cap, None, false).1;
                upper.upper.tile_batch(cap, cap);
                upper += self.block(producer, Selection::dense(STRIP));
                cost += upper.repeat(0, trips);
            }
        }
        let indexed = matches!(body.first(), Some(Term::Disk { .. }));
        let filtered = indexed || !filter.is_none();
        let optional = early || guarded || !known;
        if !scalar && (!uniform || first) {
            cost +=
                event(|w| w.filter_lanes = sel.len()).repeat(if optional { 0 } else { trips }, rate)
        }
        // Limit splitting for nested loops so inference cannot expand
        // exponentially with reduction depth.
        let coarse = edges.len() > 2
            && body
                .iter()
                .chain(tail)
                .any(|i| matches!(i, Term::Reduce { .. }));
        if coarse {
            edges.truncate(1);
            edges.push(edges[0] + trips as i64)
        }
        for segment in edges.windows(2) {
            let times = (segment[1] - segment[0]) as u64;
            let active = if uniform {
                sel
            } else if coarse || !known {
                sel.narrow(None)
            } else {
                sel.narrow(Some(
                    lanes(sel.mask)
                        .filter(|&i| {
                            interval(i).is_some_and(|(lo, hi)| lo <= segment[0] && segment[0] < hi)
                        })
                        .fold(0, |m, i| m | (1 << i)),
                ))
            };
            if active.mask == 0 {
                continue;
            }
            let active = if first && !scalar {
                active.narrow(None)
            } else {
                active
            };
            let masked = !indexed && !scalar && !first && !filter.is_none() && tail.is_empty();
            let (mut iteration, test, taking) = if let Some(&Term::Disk { len, .. }) = body.first()
            {
                let mut rest = &body[1..];
                let disk_inputs = take(&mut rest, len);
                let mut it = self.block(disk_inputs, active);
                it += self.block(&body[..1], active);
                let (disk_mask, price) = self.disk(&body[0], active);
                it += price;
                if !scalar {
                    it += event(|w| w.filter_lanes = active.len());
                }
                let after_disk = active.narrow(disk_mask);
                if rest.is_empty() {
                    (it, disk_mask, after_disk)
                } else {
                    it += self.block(rest, after_disk);
                    let tail_mask = self.facts.get(Bank::Bool, filter).mask(after_disk.mask);
                    if !scalar {
                        it += event(|w| w.filter_lanes = after_disk.len());
                    }
                    let combined = match (disk_mask, tail_mask) {
                        (Some(a), Some(b)) => Some(a & b),
                        _ => None,
                    };
                    (it, combined, after_disk.narrow(tail_mask))
                }
            } else {
                let mut it = self.block(body, active);
                let mask = self.facts.get(Bank::Bool, filter).mask(active.mask);
                let taking = if !filtered || masked {
                    active
                } else {
                    if !scalar {
                        it += event(|w| w.filter_lanes = active.len())
                    }
                    active.narrow(mask)
                };
                (it, mask, taking)
            };
            let times = times.min(rate);
            let accepted = if self.estimate && filtered && !masked && test.is_none() {
                times.div_ceil(1 << self.repetition(op).tests.min(32))
            } else {
                times
            };
            let mut contribution = self.block(tail, taking);
            if first && !scalar {
                contribution +=
                    event(|w| w.filter_lanes = taking.len()).repeat(u64::from(!taking.subset), 1)
            } else if !(scalar && early) {
                let count = if scalar {
                    u64::from(taking.mask != 0)
                } else {
                    taking.len()
                };
                contribution += event(|w| w.combines = count).repeat(u64::from(!taking.subset), 1)
            }
            if active.subset {
                contribution.lower = Work::default();
                iteration.lower = Work::default()
            }
            cost += iteration.repeat(if optional { 0 } else { times }, times);
            cost += contribution.repeat(if optional { 0 } else { accepted }, accepted)
        }
        cost
    }
}

impl Facts {
    fn translated(
        &self,
        inputs: [Slot; 4],
        start: usize,
        len: usize,
        k: usize,
    ) -> Option<Vec<[u32; 2]>> {
        use donder_language::sampling::real;
        let [Some(x), Some(y), Some(dx), Some(dy)] = inputs.map(|s| self.vector(s)) else {
            return None;
        };
        let mut keys = Vec::with_capacity(len * k);
        for d in start..start + len {
            let (a, b) = (*dx.get(d)?, *dy.get(d)?);
            for i in 0..k {
                keys.push([
                    real(*x.get(i)? + a).to_bits(),
                    real(*y.get(i)? + b).to_bits(),
                ]);
            }
        }
        Some(keys)
    }
    fn keys(&self, mask: u128, x: Slot, y: Slot) -> Option<Vec<[u32; 2]>> {
        lanes(mask)
            .map(|lane| {
                let i = lane as usize;
                Some([
                    self.coordinate(x, i)?.to_bits(),
                    self.coordinate(y, i)?.to_bits(),
                ])
            })
            .collect()
    }
}

/// Occupied slots and collision probes of one compact key domain. No
/// reverse map, producer values or instructions are created by inference.
fn hash_cost(n: u64, keys: Option<Vec<[u32; 2]>>, estimate: bool) -> (Fact, Bounds, Vec<[u32; 2]>) {
    let mut w = Work {
        hashes: n,
        ..Work::default()
    };
    if let Some(keys) = keys {
        let mut table = [None; 2 * STRIP];
        let mut unique = Vec::with_capacity(keys.len());
        for pair in keys {
            let [x, y] = pair.map(f32::from_bits);
            let mut p = donder_language::vm::key_bucket(x, y);
            loop {
                w.hash_probes += 1;
                match table[p] {
                    None => {
                        table[p] = Some(pair);
                        unique.push(pair);
                        break;
                    }
                    Some(key) => {
                        w.key_tests += 1;
                        if key == pair {
                            break;
                        }
                    }
                }
                p = (p + 1) & (2 * STRIP - 1);
            }
        }
        return (Fact::Word(unique.len() as u32), Bounds::exact(w), unique);
    }
    w.hash_probes = n;
    if estimate {
        let k = n.isqrt();
        w.key_tests = n - k;
        (Fact::Word(k as u32), Bounds::exact(w), vec![])
    } else {
        let lower = w;
        // The ith insertion can inspect at most i earlier entries.
        w.key_tests = n * n.saturating_sub(1) / 2;
        w.hash_probes += w.key_tests;
        (Fact::Unknown, Bounds { lower, upper: w }, vec![])
    }
}

impl State<'_> {
    fn disk(&self, op: &Term, sel: Selection) -> (Option<u128>, Bounds) {
        use donder_language::sampling::{TILE, gap, max_float, min_float, real};
        let Term::Disk {
            x,
            y,
            cx,
            cy,
            enabled,
            inclusive,
            cutoff,
            ..
        } = *op
        else {
            unreachable!()
        };
        let n = sel.len();
        let tiles = |mask: u128| {
            (mask & (!(mask << 1) | (u128::MAX / ((1 << TILE) - 1)))).count_ones() as u64
        };
        let blocks = tiles(sel.mask);
        let exact = || {
            if sel.subset {
                return None;
            }
            let enabled = self.facts.get(Bank::Bool, enabled).at(0)? != 0;
            let mut selected = 0u128;
            let mut visited = 0u64;
            if !enabled {
                visited = n;
                selected = sel.mask;
            } else {
                let [a, b, end] = [cx, cy, cutoff].map(|s| self.facts.coordinate(s, 0));
                let (a, b, end) = (a?, b?, end?);
                for first in (0..STRIP).step_by(TILE) {
                    let indices = sel.mask & (prefix(TILE) << first);
                    if indices == 0 {
                        continue;
                    }
                    let mut lo = [f32::INFINITY; 2];
                    let mut hi = [f32::NEG_INFINITY; 2];
                    for i in lanes(indices) {
                        for (j, s) in [x, y].into_iter().enumerate() {
                            let v = self.facts.coordinate(s, i as usize)?;
                            lo[j] = min_float(lo[j], v);
                            hi[j] = max_float(hi[j], v);
                        }
                    }
                    let dx = gap(lo[0], hi[0], a);
                    let dy = gap(lo[1], hi[1], b);
                    if dx * dx + dy * dy > end {
                        continue;
                    }
                    visited += u64::from(indices.count_ones());
                    for i in lanes(indices) {
                        let dx = self.facts.coordinate(x, i as usize)? - a;
                        let dy = self.facts.coordinate(y, i as usize)? - b;
                        let d = real(dx * dx + dy * dy);
                        if d < end || (inclusive && d == end) {
                            selected |= 1 << i;
                        }
                    }
                }
            }
            let mut work = Work::default();
            let hits = sel.narrow(Some(selected));
            work.disk_visits(blocks, visited, hits.len(), hits.runs());
            Some((Some(selected), Bounds::exact(work)))
        };
        exact().unwrap_or_else(|| {
            let mut upper = Work::default();
            if self.estimate {
                upper.disk_visits(blocks, n.div_ceil(2), n.div_ceil(2), blocks);
                (None, Bounds::exact(upper))
            } else {
                upper.disk_visits(if sel.subset { n } else { blocks }, n, n, n);
                (
                    None,
                    Bounds {
                        lower: Work::default(),
                        upper,
                    },
                )
            }
        })
    }
}
