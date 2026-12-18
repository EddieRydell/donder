use super::{
    Bounds, Work,
    domain::{Fact, Facts, lanes, prefix},
};
use donder_runtime_types::InstructionWord as Word;
use donder_runtime_types::bytecode::{
    Bank, BytecodeProgram, Edges, Instruction as I, MAX_ITERATIONS, Reducer, STRIP, Slot,
    instructions,
};

pub use donder_runtime::ClipStrip as Strip;

/// Sections of a compiler-produced program, in instruction words. Supply
/// known scalar words in VM parameter order. Omitted words remain unknown.
pub struct Schedule<'a> {
    pub query: &'a [Word],
    pub target: &'a [Word],
    pub body: &'a [Word],
}

impl<'a> From<&'a BytecodeProgram> for Schedule<'a> {
    fn from(p: &'a BytecodeProgram) -> Self {
        Self {
            query: p.query(),
            target: p.target(),
            body: p.body(),
        }
    }
}

impl Schedule<'_> {
    /// One complete query in playback order. Empty targets do no work.
    /// For an operator, provide all strips of the frame so scans can
    /// account for the cache shared across those strips.
    pub fn infer(&self, params: &[Option<u32>], strips: impl IntoIterator<Item = Strip>) -> Bounds {
        let decode = |block| instructions(block).collect::<Vec<_>>();
        Sections {
            query: &decode(self.query),
            target: &decode(self.target),
            body: &decode(self.body),
            repetitions: &[],
        }
        .evaluate(params, strips, false)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LoopCost {
    pub extent: u16,
    pub tests: u16,
}

/// The operand and control signatures of a resolved Execute node. Length
/// operands count target words, including nested multi-word headers.
pub(crate) struct Sections<'a> {
    query: &'a [I],
    target: &'a [I],
    body: &'a [I],
    repetitions: &'a [LoopCost],
}

impl<'a> Sections<'a> {
    pub(crate) fn new(
        mut code: &'a [I],
        query_end: u16,
        target_end: u16,
        repetitions: &'a [LoopCost],
    ) -> Self {
        Self {
            query: take(&mut code, query_end),
            target: take(&mut code, target_end - query_end),
            body: code,
            repetitions,
        }
    }

    pub(crate) fn estimate(&self, strips: impl IntoIterator<Item = Strip>) -> Work {
        self.evaluate(&[], strips, true).upper
    }

    fn evaluate(
        &self,
        params: &[Option<u32>],
        strips: impl IntoIterator<Item = Strip>,
        estimate: bool,
    ) -> Bounds {
        let headers = self
            .query
            .iter()
            .chain(self.target)
            .chain(self.body)
            .filter(|op| matches!(op, I::Reduce { .. } | I::Search { .. } | I::Tabulate { .. }));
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
        let indexed = self.body.iter().cloned().any(|mut op| {
            let mut reads = false;
            op.visit_slots(&mut |_, s, _| {
                reads |= *s == Slot::input(donder_runtime_types::bytecode::Input::PixelIndex)
            });
            reads
        });
        for (i, strip) in strips.into_iter().enumerate() {
            assert!((1..=STRIP).contains(&strip.lanes));
            state.facts.input = strip;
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
    limits: Vec<(&'a I, LoopCost)>,
    scans: Vec<(u8, &'a [I], bool)>,
}

fn take<'a>(code: &mut &'a [I], n: impl Into<usize>) -> &'a [I] {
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

fn arm(mut arms: &[I], start: u16, len: u16) -> &[I] {
    take(&mut arms, start);
    take(&mut arms, len)
}

fn destination(entry: &I) -> (u16, u16) {
    let I::Case { start, len } = *entry else {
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
    fn repetition(&self, header: &I) -> LoopCost {
        // The declaration and binding judgments cap the entire union.
        // Diagnostic input has no individual source interval repetitions.
        self.limits
            .iter()
            .find(|(op, _)| std::ptr::eq(*op, header))
            .map_or(
                LoopCost {
                    extent: MAX_ITERATIONS as u16,
                    tests: 1,
                },
                |&(_, cost)| cost,
            )
    }

    fn range(&self, start: Slot, end: Slot) -> Option<(i32, i32)> {
        let int = |s| self.facts.get(Bank::Int, s).at(0).map(|x| x as i32);
        Some((int(start)?, int(end)?))
    }

    // Writes inside a conditional or repeated region cannot escape as
    // unconditional facts. Allocated temporaries may alias a later result.
    fn forget(&mut self, code: &[I]) {
        for op in code {
            self.facts.clear(op)
        }
    }

    fn block(&mut self, mut code: &'a [I], sel: Selection) -> Bounds {
        let mut cost = Bounds::default();
        if sel.mask == 0 {
            return cost;
        }
        let n = sel.len();
        self.depth += 1;
        while !code.is_empty() {
            let op = &code[0];
            code = &code[1..];
            let mut w = Work::dispatch(op, n, sel.runs());
            let nested = code;
            match *op {
                I::Branch {
                    condition,
                    then_len,
                    else_len,
                } => {
                    let a = take(&mut code, then_len);
                    let b = take(&mut code, else_len);
                    let test = self.facts.get(Bank::Bool, condition).mask(sel.mask);
                    if condition.is_scalar() {
                        cost += match test {
                            Some(0) => self.block(b, sel),
                            Some(_) => self.block(a, sel),
                            None => {
                                let left = self.block(a, sel);
                                self.forget(a);
                                left.either(self.block(b, sel))
                            }
                        };
                    } else {
                        w.filter_lanes = 2 * n;
                        cost += self.block(a, sel.narrow(test));
                        self.forget(a);
                        cost += self.block(b, sel.narrow(test.map(|m| !m)));
                    }
                }
                I::Switch {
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
                I::Reduce {
                    loop_len,
                    contribute_len,
                    ..
                } => {
                    let body = take(&mut code, loop_len);
                    let tail = take(&mut code, contribute_len);
                    cost += self.reduce(op, body, tail, sel)
                }
                I::Tabulate {
                    index,
                    start,
                    end,
                    prefix,
                    len,
                    ..
                } => {
                    let body = take(&mut code, len);
                    let cap = STRIP - usize::from(prefix);
                    let range = self.range(start, end);
                    let size =
                        range.map(|(s, e)| e.saturating_sub(s).clamp(0, cap as i32) as usize);
                    let (min, max) = (
                        size.unwrap_or(0),
                        size.unwrap_or_else(|| cap.min(usize::from(self.repetition(op).extent))),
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
                }
                I::Search {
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
                I::Stencil {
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
                I::Scan {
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
                _ => {
                    if let I::Gradient {
                        scale, position, ..
                    } = *op
                    {
                        let samples = event(|x| x.gradient_samples = w.resource_queries);
                        let f = |slot| match self.facts.get(Bank::Float, slot) {
                            Fact::Word(v) => Some(f32::from_bits(v)),
                            _ => None,
                        };
                        if scale.is_none()
                            || f(scale).is_some_and(|v| v > 0.0 || v.is_nan())
                            || f(position).is_some_and(f32::is_nan)
                        {
                            cost += samples
                        } else if !(f(scale).is_some_and(|v| v <= 0.0) && f(position).is_some()) {
                            cost += samples.repeat(0, 1)
                        }
                    }
                    self.facts.step(op, self.params);
                    cost += Bounds::exact(w);
                    continue;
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
    fn reduce(&mut self, op: &I, mut body: &'a [I], tail: &'a [I], sel: Selection) -> Bounds {
        let I::Reduce {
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
            let count = e.wrapping_sub(s).max(0);
            Some(if shared {
                (s, s.wrapping_add(count))
            } else {
                (0, count)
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
            edges = vec![0, i32::from(self.repetition(op).extent)]
        }
        if edges.len() < 2 {
            return Bounds::default();
        }
        let trips = (i64::from(edges[edges.len() - 1]) - i64::from(edges[0])) as u64;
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
        while let Some(&I::Guard {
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
                    if self.estimate {
                        rate = rate.div_ceil(2);
                    }
                }
            }
        }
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
                .any(|i| matches!(i, I::Reduce { .. }));
        if coarse {
            edges.truncate(1);
            edges.push(edges[0].wrapping_add(trips as i32))
        }
        for segment in edges.windows(2) {
            let times = (i64::from(segment[1]) - i64::from(segment[0])) as u64;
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
            let mut iteration = self.block(body, active);
            let masked = !scalar && !first && !filter.is_none() && tail.is_empty();
            let test = self.facts.get(Bank::Bool, filter).mask(active.mask);
            let taking = if filter.is_none() || masked {
                active
            } else {
                if !scalar {
                    iteration += event(|w| w.filter_lanes = active.len())
                }
                active.narrow(test)
            };
            let times = times.min(rate);
            let accepted = if self.estimate && !filter.is_none() && !masked && test.is_none() {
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
