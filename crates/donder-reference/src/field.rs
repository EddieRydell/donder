use crate::{Env, Interpreter, Query, Value, live::Voice};
use donder_ir::{Clock, Domain, ExprId, Op, Term};
use donder_values::{Color, Scalar};

enum Extent {
    Range(i32, i32),
    Pixels(Vec<usize>),
    Product(Box<Self>, Box<Self>),
    Queries,
}

impl Extent {
    fn iter(&self) -> Box<dyn Iterator<Item = Value> + '_> {
        match self {
            Self::Range(lo, hi) => Box::new((*lo..*hi).map(Value::int)),
            Self::Pixels(p) => Box::new(p.iter().copied().map(Value::Pixel)),
            Self::Product(a, b) => Box::new(
                a.iter()
                    .flat_map(|i| b.iter().map(move |j| Value::Tuple(vec![i.clone(), j]))),
            ),
            Self::Queries => unreachable!("iteration requires a finite domain"),
        }
    }

    fn index(&self, j: Value) -> Option<Value> {
        match (self, j) {
            (Self::Range(lo, hi), Value::Scalar(Scalar::Int(i))) => {
                (*lo < *hi).then(|| Value::int(i.clamp(*lo, *hi - 1)))
            }
            (Self::Pixels(p), Value::Pixel(i)) => p.contains(&i).then_some(Value::Pixel(i)),
            (Self::Product(a, b), Value::Tuple(pair)) => Some(Value::Tuple(vec![
                a.index(pair[0].clone())?,
                b.index(pair[1].clone())?,
            ])),
            (Self::Queries, Value::Query) => Some(Value::Query),
            _ => unreachable!("checked domain index"),
        }
    }
}

impl Interpreter<'_> {
    fn extent(&self, d: &Domain, bounds: &[ExprId], env: &Env, q: Query) -> Extent {
        match d {
            Domain::Range => {
                let int = |i| match self.eval(i, env, q).scalar() {
                    Scalar::Int(v) => v,
                    _ => unreachable!("signed bounds"),
                };
                Extent::Range(int(bounds[0]), int(bounds[1]))
            }
            Domain::Target(id) => Extent::Pixels(
                self.defs
                    .target(*id)
                    .unwrap()
                    .iter()
                    .flatten()
                    .copied()
                    .collect(),
            ),
            Domain::Layout => Extent::Pixels((0..self.defs.pixels().len()).collect()),
            Domain::Fixture => {
                let pixels = self.defs.pixels();
                Extent::Pixels(
                    (0..pixels.len())
                        .filter(|&i| pixels[i].fixture == pixels[q.pixel].fixture)
                        .collect(),
                )
            }
            Domain::Product(a, b) => Extent::Product(
                Box::new(self.extent(a, bounds, env, q)),
                Box::new(self.extent(b, &bounds[a.bounds()..], env, q)),
            ),
            Domain::Queries => Extent::Queries,
        }
    }

    pub(super) fn reduce(&self, id: ExprId, env: &Env, q: Query, limit: Option<usize>) -> Value {
        let Term { op, children: c } = self.term(id);
        let (Op::Fold(domain, a, i) | Op::Scan(domain, a, i)) = op else {
            unreachable!("ordered reduction")
        };
        let mut local = env.clone();
        let mut state = self.eval(c[c.len() - 2], env, q);
        let extent = self.extent(domain, c, env, q);
        for index in extent.iter().take(limit.unwrap_or(usize::MAX)) {
            local.insert(*a, state);
            local.insert(*i, index);
            state = self.eval(c[c.len() - 1], &local, q);
        }
        state
    }

    pub(super) fn sample(&self, field: Value, q: Query) -> Color {
        let index = Value::Tuple(vec![Value::Query, Value::Pixel(q.pixel)]);
        let Scalar::Color(c) = self
            .read(field, index, q)
            .expect("layout coordinate")
            .scalar()
        else {
            unreachable!("color signal")
        };
        c
    }

    pub(super) fn read(&self, field: Value, index: Value, mut q: Query) -> Option<Value> {
        let Value::Delayed(id, env) = field else {
            unreachable!("checked field")
        };
        let Term { op, children: c } = self.term(id);
        if (matches!(op, Op::Layer | Op::Mix)
            || matches!(op,Op::Tabulate(d,_) if *d==Domain::signal()))
            && let Value::Tuple(pair) = &index
            && let [Value::Query, Value::Pixel(pixel)] = pair[..]
        {
            q.pixel = pixel;
            if let Some((target, _)) = q.target
                && !self
                    .defs
                    .target(target)
                    .unwrap()
                    .iter()
                    .any(|m| m.contains(&pixel))
            {
                q.target = None;
            }
        }
        let black = Color::BLACK;
        let color = match op {
            Op::Tabulate(d, i) => {
                let mut local = (*env).clone();
                let index = if *d == Domain::signal() {
                    index
                } else {
                    self.extent(d, c, &env, q).index(index)?
                };
                local.insert(*i, index);
                return Some(self.eval(c[c.len() - 1], &local, q));
            }
            Op::Scan(..) => {
                let Scalar::Int(n) = index.scalar() else {
                    unreachable!("scan index")
                };
                return Some(self.reduce(id, &env, q, Some(n.max(0) as usize)));
            }
            Op::Layer => {
                if !self.eval(c[0], &env, q).boolean() {
                    black
                } else {
                    c[1..].iter().fold(black, |acc, &child| {
                        acc.lighten(self.clip(self.eval(child, &env, q), q))
                    })
                }
            }
            Op::Mix => {
                let sample = |&child| self.sample(self.eval(child, &env, q), q);
                if c.len() == 1 {
                    sample(&c[0])
                } else {
                    c.iter().map(sample).fold(black, Color::lighten)
                }
            }
            _ => unreachable!("field producer"),
        };
        Some(Value::Scalar(Scalar::Color(color)))
    }

    pub(super) fn clip(&self, value: Value, q: Query) -> Color {
        let Value::Delayed(expr, env) = value else {
            unreachable!("clip")
        };
        let term = self.term(expr);
        let Op::Clip(id, target, scope, clock) = term.op else {
            unreachable!("clip producer")
        };
        if !self
            .defs
            .target(target)
            .unwrap()
            .iter()
            .any(|m| m.contains(&q.pixel))
        {
            return Color::BLACK;
        }
        let render = |voice: Voice| {
            let Some(age) = voice.local(self.time) else {
                return Color::BLACK;
            };
            let q = Query {
                age,
                duration: voice.length,
                target: Some((target, scope)),
                velocity: voice.velocity,
                note: voice.note,
                ..q
            };
            self.sample(self.eval(term.children[0], &env, q), q)
        };
        match clock {
            Clock::Timed { start, duration } => render(Voice {
                start,
                length: duration,
                repeating: false,
                velocity: 0.,
                note: None,
            }),
            Clock::Played => self
                .live
                .voices
                .get(&id)
                .into_iter()
                .flatten()
                .copied()
                .map(render)
                .fold(Color::BLACK, Color::lighten),
        }
    }
}
