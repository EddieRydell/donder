//! Demand-driven mathematical interpretation. A query replays its own history.
#![forbid(unsafe_code)]

mod curves;
mod field;
mod live;
mod media;
use donder_ir::{
    Binder, Definitions, Event, ExprId, Literal, Observation, Op, Program, ResourceId, Scope, Term,
};
use donder_values::{Color, Number, Scalar, Tick};
use live::Live;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidPixel,
    FrameOverflow,
    InvalidEvent,
    InvalidRoot,
}

pub fn observe(
    program: &Program,
    history: &[Event],
    time: Tick,
    pixel: usize,
) -> Result<Color, Error> {
    observe_entry(program, history, time, pixel, 0)
}

pub fn retained(
    program: &Program,
    history: &[Event],
    time: Tick,
    pixel: usize,
    index: usize,
) -> Result<Color, Error> {
    observe_entry(
        program,
        history,
        time,
        pixel,
        index.checked_add(1).ok_or(Error::InvalidRoot)?,
    )
}

fn observe_entry(
    program: &Program,
    history: &[Event],
    time: Tick,
    pixel: usize,
    entry: usize,
) -> Result<Color, Error> {
    let defs = program.definitions();
    if pixel >= defs.pixels().len() {
        return Err(Error::InvalidPixel);
    }
    let root = defs.term(program.root()).unwrap();
    let Op::Show(show) = &root.op else {
        unreachable!("program roots are shows")
    };
    check_frame(time, show.rate)?;
    let interpreter = Interpreter {
        defs,
        live: Live::replay(show, history, time)?,
        time,
        rate: show.rate,
    };
    let q = Query {
        pixel,
        age: time,
        duration: show.duration,
        target: None,
        velocity: 0.,
        note: None,
    };
    let id = *root.children.get(entry).ok_or(Error::InvalidRoot)?;
    let field = interpreter.eval(id, &Env::new(), q);
    Ok(if defs.ty(id) == Some(&donder_ir::Type::Clip) {
        interpreter.clip(field, q)
    } else {
        interpreter.sample(field, q)
    })
}

/// Observe a closed scalar definition in the supplied time and geometry.
/// The root must be among the explicitly admitted definitions.
pub fn scalar(
    defs: &Definitions,
    root: ExprId,
    time: Tick,
    duration: Tick,
    rate: NonZeroU32,
    pixel: usize,
) -> Result<Scalar, Error> {
    if !defs.roots().contains(&root)
        || !matches!(defs.ty(root), Some(donder_ir::Type::Scalar(_)))
        || duration.0 == 0
    {
        return Err(Error::InvalidRoot);
    }
    if pixel >= defs.pixels().len() {
        return Err(Error::InvalidPixel);
    }
    check_frame(time, rate)?;
    let interpreter = Interpreter {
        defs,
        time,
        rate,
        live: Live::default(),
    };
    let q = Query {
        pixel,
        age: time,
        duration,
        target: None,
        velocity: 0.,
        note: None,
    };
    Ok(interpreter.eval(root, &Env::new(), q).scalar())
}

fn check_frame(time: Tick, rate: NonZeroU32) -> Result<(), Error> {
    if time.frame(rate).is_none_or(|frame| frame > i32::MAX as u32) {
        Err(Error::FrameOverflow)
    } else {
        Ok(())
    }
}

struct Interpreter<'a> {
    defs: &'a Definitions,
    live: Live,
    time: Tick,
    rate: NonZeroU32,
}

#[derive(Clone, Copy)]
struct Query {
    pixel: usize,
    age: Tick,
    duration: Tick,
    target: Option<(donder_ir::TargetId, Scope)>,
    velocity: f32,
    note: Option<u8>,
}
impl Query {
    fn pitch_class(self) -> f32 {
        self.note.map_or(0., |n| (n % 12) as f32 / 12.)
    }
}

type Env = BTreeMap<Binder, Value>;

#[derive(Clone)]
enum Value {
    Unit,
    Scalar(Scalar),
    Text(String),
    Resource(ResourceId),
    Tuple(Vec<Value>),
    Variant(usize, Vec<Value>),
    Optional(Option<Box<Value>>),
    Query,
    Pixel(usize),
    Delayed(ExprId, Rc<Env>),
}

impl Value {
    fn scalar(self) -> Scalar {
        let Self::Scalar(v) = self else {
            unreachable!("checked scalar")
        };
        v
    }
    fn int(i: i32) -> Self {
        Self::Scalar(Scalar::Int(i))
    }
    fn float(f: f32) -> Self {
        Self::Scalar(Scalar::Float(Number::new(f)))
    }
    fn boolean(self) -> bool {
        let Scalar::Bool(v) = self.scalar() else {
            unreachable!("checked bool")
        };
        v
    }
}

impl Interpreter<'_> {
    fn term(&self, id: ExprId) -> &Term<ExprId> {
        self.defs.term(id).expect("local child")
    }

    fn eval(&self, id: ExprId, env: &Env, q: Query) -> Value {
        let Term { op, children: c } = self.term(id);
        let arg = |i: usize| self.eval(c[i], env, q);
        let bound = |x, v, i: usize| {
            let mut local = env.clone();
            local.insert(x, v);
            self.eval(c[i], &local, q)
        };
        match op {
            Op::Var(x) => env[x].clone(),
            Op::Literal(l) => match l {
                Literal::Unit => Value::Unit,
                Literal::Scalar(v) => Value::Scalar(*v),
                Literal::Resource(r) => Value::Resource(*r),
                Literal::Text(t) => Value::Text(t.clone()),
            },
            Op::Observe(o) => self.observation(*o, q, arg),
            Op::Prim(p) => {
                let args: Vec<_> = c.iter().map(|&i| self.eval(i, env, q).scalar()).collect();
                Value::Scalar(p.apply(&args).expect("checked signature"))
            }
            Op::Variant(_, tag) => Value::Variant(*tag, (0..c.len()).map(arg).collect()),
            Op::Payload(tag) => {
                let Value::Variant(found, payload) = arg(0) else {
                    unreachable!("checked variant")
                };
                Value::Optional((found == *tag).then(|| Box::new(Value::Tuple(payload))))
            }
            Op::If => {
                if arg(0).boolean() {
                    arg(1)
                } else {
                    arg(2)
                }
            }
            Op::Tuple => Value::Tuple((0..c.len()).map(arg).collect()),
            Op::Project(i) => {
                let Value::Tuple(items) = arg(0) else {
                    unreachable!("checked product")
                };
                items[*i].clone()
            }
            Op::Lambda(_)
            | Op::Tabulate(..)
            | Op::Scan(..)
            | Op::Clip(..)
            | Op::Layer
            | Op::Mix => Value::Delayed(id, Rc::new(env.clone())),
            Op::Apply => {
                let Value::Delayed(f, closed) = arg(0) else {
                    unreachable!("checked function")
                };
                let term = self.term(f);
                let Op::Lambda(x) = term.op else {
                    unreachable!("only lambda introduces functions")
                };
                let mut local = (*closed).clone();
                local.insert(x, arg(1));
                self.eval(term.children[0], &local, q)
            }
            Op::Let(x) => bound(*x, arg(0), 1),
            Op::At => {
                let index = arg(1);
                if c.len() == 2
                    && let Value::Scalar(Scalar::Int(i)) = index
                {
                    let pixels = self.defs.pixels();
                    let pixel = pixels.iter().position(|p| {
                        p.fixture == pixels[q.pixel].fixture && i >= 0 && p.local == i as u32
                    });
                    return Value::Scalar(Scalar::Color(pixel.map_or(Color::BLACK, |pixel| {
                        self.sample(arg(0), Query { pixel, ..q })
                    })));
                }
                self.read(arg(0), index, q).unwrap_or_else(|| arg(2))
            }
            Op::Fold(..) => self.reduce(id, env, q, None),
            Op::Skip(_) => Value::Optional(None),
            Op::Keep => Value::Optional(Some(Box::new(arg(0)))),
            Op::CaseOpt(x) => {
                let Value::Optional(v) = arg(0) else {
                    unreachable!("checked optional")
                };
                if let Some(item) = v {
                    bound(*x, *item, 2)
                } else {
                    arg(1)
                }
            }
            Op::Show(_) => unreachable!("only observed at the root"),
        }
    }

    fn observation(&self, o: Observation, q: Query, arg: impl Fn(usize) -> Value) -> Value {
        let pixels = self.defs.pixels();
        let p = pixels[q.pixel];
        let (index, count, member) = if let Some((id, scope)) = q.target {
            let group = self.defs.target(id).unwrap();
            let (member, local) = group
                .iter()
                .enumerate()
                .find_map(|(i, m)| m.iter().position(|&x| x == q.pixel).map(|j| (i, j)))
                .expect("active target");
            match scope {
                Scope::PerFixture => (local, group[member].len(), member),
                Scope::WholeTarget => (
                    local + group[..member].iter().map(Vec::len).sum::<usize>(),
                    group.iter().map(Vec::len).sum(),
                    member,
                ),
            }
        } else {
            (
                p.local as usize,
                pixels.iter().filter(|x| x.fixture == p.fixture).count(),
                0,
            )
        };
        let int = |i| {
            let Scalar::Int(n) = arg(i).scalar() else {
                unreachable!()
            };
            n
        };
        let number = |i| {
            let Scalar::Float(n) = arg(i).scalar() else {
                unreachable!()
            };
            n
        };
        let float = |i| number(i).get().unwrap_or(f32::NAN);
        let text = |i| {
            let Value::Text(t) = arg(i) else {
                unreachable!()
            };
            t
        };
        let asset = || {
            let Value::Resource(id) = arg(0) else {
                unreachable!()
            };
            self.defs.asset(id).unwrap()
        };
        use Observation as O;
        use donder_ir::{Analysis, Resource};
        match o {
            O::Automation | O::Integral => {
                let Resource::Automation(driver) = asset() else {
                    unreachable!()
                };
                Value::float(self.parameter(driver, q, o == O::Integral))
            }
            O::CurveAt | O::CurveIntegral | O::CurveFirstCrossing | O::CurveLastCrossing => {
                let before = (o == O::CurveLastCrossing).then(|| float(2));
                Value::float(self.curve(asset(), q, o, float(1), before))
            }
            O::GradientAt => {
                let Resource::Gradient(space, p) = asset() else {
                    unreachable!()
                };
                Value::Scalar(Scalar::Color(curves::gradient(p, *space, float(1))))
            }
            O::AudioLevel | O::AudioBand | O::AudioWave => {
                let (analysis, band, t) = match o {
                    O::AudioWave => (Analysis::Wave, 0, float(0)),
                    O::AudioBand => (
                        Analysis::Bands {
                            count: u8::try_from(int(1)).unwrap_or(0),
                            attack: number(3),
                            decay: number(4),
                        },
                        int(0),
                        float(2),
                    ),
                    _ => (
                        Analysis::Level {
                            low: number(1),
                            high: number(2),
                            attack: number(3),
                            decay: number(4),
                        },
                        0,
                        float(0),
                    ),
                };
                Value::float(self.audio(q, analysis, band, t))
            }
            O::ImageColor | O::ImageWidth | O::ImageHeight | O::ImageRate | O::ImageFrames => {
                let Resource::Image(i) = asset() else {
                    unreachable!()
                };
                match o {
                    O::ImageWidth => Value::float(f32::from(i.width)),
                    O::ImageHeight => Value::float(f32::from(i.height)),
                    O::ImageRate => Value::Scalar(Scalar::Float(i.rate)),
                    O::ImageFrames => Value::int(i.frames.len() as i32),
                    _ => Value::Scalar(Scalar::Color(media::image(i, int(1), float(2), float(3)))),
                }
            }
            O::GlyphCoverage | O::TextWidth | O::CharIndex | O::FontHeight => {
                let Resource::Font(font) = asset() else {
                    unreachable!()
                };
                if o == O::FontHeight {
                    return Value::float(f32::from(font.height));
                }
                let x = if o == O::TextWidth { 0. } else { float(2) };
                let y = if o == O::GlyphCoverage { float(3) } else { 0. };
                let (width, index, coverage) = media::line(font, &text(1), x, y);
                match o {
                    O::TextWidth => Value::float(width),
                    O::CharIndex => Value::int(index),
                    _ => Value::float(coverage),
                }
            }
            O::TextAt => {
                let s = text(0);
                let i = int(1).max(0) as usize;
                Value::int(
                    s.chars()
                        .nth(i)
                        .or_else(|| s.chars().next_back())
                        .map_or(0, |c| c as i32),
                )
            }
            O::Concat => Value::Text(
                text(0)
                    .chars()
                    .chain(text(1).chars())
                    .take(donder_values::TEXT_LIMIT)
                    .collect(),
            ),
            O::NumberText => {
                let n = float(0) as i32;
                let width =
                    (int(1).max(0) as usize).min(donder_values::TEXT_LIMIT - usize::from(n < 0));
                Value::Text(format!(
                    "{}{:0width$}",
                    if n < 0 { "-" } else { "" },
                    n.unsigned_abs()
                ))
            }
            Observation::TextLength => {
                let Value::Text(s) = arg(0) else {
                    unreachable!("text length")
                };
                Value::int(s.chars().count() as i32)
            }
            O::MarkAt | O::MarkCount | O::MarkLastIndex | O::MarkText | O::MarkDuration => {
                let Value::Resource(id) = arg(0) else {
                    unreachable!("marks collection")
                };
                let origin = Tick(self.time.0 - q.age.0);
                if let Resource::Marks(m) = asset() {
                    return match o {
                        O::MarkCount => Value::int(m.len() as i32),
                        O::MarkLastIndex => {
                            let t = float(1);
                            Value::int(
                                m.partition_point(|v| v.time.seconds_since(origin) <= t) as i32 - 1,
                            )
                        }
                        O::MarkText => Value::Text(
                            m.get(int(1) as usize)
                                .map(|v| v.text.clone())
                                .unwrap_or_default(),
                        ),
                        _ => Value::float(m.get(int(1) as usize).map_or(f32::NAN, |v| {
                            if o == O::MarkAt {
                                v.time.seconds_since(origin)
                            } else {
                                v.duration.seconds()
                            }
                        })),
                    };
                }
                let marks = self.live.marks.get(&id);
                if o == O::MarkText {
                    return Value::Text(String::new());
                }
                if o == O::MarkDuration {
                    return Value::float(if marks.is_some_and(|m| (int(1) as usize) < m.len()) {
                        0.
                    } else {
                        f32::NAN
                    });
                }
                if o == Observation::MarkCount {
                    Value::int(marks.map_or(0, |v| v.len() as i32))
                } else if o == Observation::MarkAt {
                    let Scalar::Int(i) = arg(1).scalar() else {
                        unreachable!("mark index")
                    };
                    Value::Scalar(Scalar::Float(
                        marks
                            .and_then(|m| m.get(i as usize))
                            .map_or(Number::MISSING, |t| Number::new(t.seconds_since(origin))),
                    ))
                } else {
                    let Scalar::Float(t) = arg(1).scalar() else {
                        unreachable!("mark time")
                    };
                    Value::int(
                        marks.map_or(0, |m| {
                            m.partition_point(|v| {
                                t.get().is_some_and(|s| v.seconds_since(origin) <= s)
                            }) as i32
                        }) - 1,
                    )
                }
            }
            Observation::Query => Value::Query,
            Observation::Pixel => Value::Pixel(q.pixel),
            Observation::Time => Value::float(q.age.seconds()),
            Observation::Duration => Value::float(q.duration.seconds()),
            Observation::Progress => Value::float(q.age.0 as f32 / q.duration.0 as f32),
            Observation::Frame => {
                Value::int(q.age.frame(self.rate).expect("valid frame rate") as i32)
            }
            Observation::FrameRate => Value::float(self.rate.get() as f32),
            Observation::Index => Value::int(index as i32),
            Observation::Count => Value::int(count as i32),
            Observation::Fraction => {
                Value::float(index as f32 / count.saturating_sub(1).max(1) as f32)
            }
            Observation::Member => Value::int(member as i32),
            O::Members => Value::int(
                q.target
                    .map_or(1, |(id, _)| self.defs.target(id).unwrap().len())
                    as i32,
            ),
            O::Strand
            | O::Strands
            | O::StrandLength
            | O::MinX
            | O::MinY
            | O::MinZ
            | O::MaxX
            | O::MaxY
            | O::MaxZ => {
                let scope: Vec<_> = if let Some((id, s)) = q.target {
                    self.defs
                        .target(id)
                        .unwrap()
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| s == Scope::WholeTarget || *j == member)
                        .flat_map(|(j, m)| m.iter().map(move |&i| (j, pixels[i])))
                        .collect()
                } else {
                    pixels
                        .iter()
                        .copied()
                        .filter(|v| v.fixture == p.fixture)
                        .map(|v| (0, v))
                        .collect()
                };
                if matches!(o, O::Strand | O::Strands | O::StrandLength) {
                    let mut lengths = BTreeMap::new();
                    for (j, v) in scope {
                        *lengths.entry((j, v.fixture, v.strand)).or_insert(0) += 1;
                    }
                    return Value::int(match o {
                        O::Strand => lengths
                            .keys()
                            .position(|&k| k == (member, p.fixture, p.strand))
                            .unwrap() as i32,
                        O::Strands => lengths.len() as i32,
                        _ => *lengths.values().max().unwrap(),
                    });
                }
                let k = match o {
                    O::MinX | O::MaxX => 0,
                    O::MinY | O::MaxY => 1,
                    _ => 2,
                };
                let values = scope.iter().map(|(_, v)| v.position[k].get().unwrap());
                Value::float(
                    if matches!(o, O::MinX | O::MinY | O::MinZ) {
                        values.reduce(f32::min)
                    } else {
                        values.reduce(f32::max)
                    }
                    .unwrap(),
                )
            }
            Observation::Along => Value::int(p.along as i32),
            Observation::X | Observation::Y | Observation::Z => {
                let [x, y, z] = p.position;
                Value::Scalar(Scalar::Float(if o == Observation::X {
                    x
                } else if o == Observation::Y {
                    y
                } else {
                    z
                }))
            }
            Observation::Velocity => Value::float(q.velocity),
            Observation::PitchClass => Value::float(q.pitch_class()),
            Observation::Axis(id) => Value::float(self.live.axes.get(&id).copied().unwrap_or(0.)),
        }
    }
}

/// Project direct observations in patch order, independently of the machine.
pub fn outputs(program: &Program, history: &[Event], time: Tick) -> Result<Vec<Vec<u8>>, Error> {
    use donder_ir::Encoding;
    let defs = program.definitions();
    let Op::Show(show) = &defs.term(program.root()).unwrap().op else {
        unreachable!("checked show")
    };
    check_frame(time, show.rate)?;
    let frame = time.frame(show.rate).ok_or(Error::FrameOverflow)? as usize;
    let mut ports: Vec<_> = show.outputs.iter().map(|&len| vec![0; len]).collect();
    for route in &show.routes {
        let mut dst = route.offset;
        for &pixel in &route.pixels {
            let rgb = observe(program, history, time, pixel)?
                .0
                .map(|c| c.get().unwrap_or(0.));
            let white = rgb.into_iter().reduce(f32::min).unwrap();
            let peak = rgb.into_iter().reduce(f32::max).unwrap();
            let threshold = if route.dither {
                [16, 144, 80, 208, 48, 176, 112, 240][(frame % 8 + 5 * (pixel % 8)) % 8]
            } else {
                128
            };
            for channel in 0..route.encoding.width() {
                let value = match &route.encoding {
                    Encoding::Rgb(order) => rgb[order[channel] as usize],
                    Encoding::Rgbw(order) => match order[channel] {
                        3 => white,
                        j => rgb[j as usize] - white,
                    },
                    Encoding::Channels(colors) => {
                        let c = colors[channel].0.map(|v| v.get().unwrap());
                        if c[0] == c[1] && c[0] == c[2] {
                            peak * c[0]
                        } else {
                            rgb.iter()
                                .zip(c)
                                .filter(|(_, v)| *v > 0.)
                                .map(|(&x, y)| x / y)
                                .fold(1., f32::min)
                        }
                    }
                };
                let x = value.clamp(0., 1.) * 255.;
                let gamma = route.gamma.get().unwrap();
                let gain = route.brightness.get().unwrap();
                let level = if gamma == 1. && gain == 1. {
                    x * 256.
                } else {
                    let sample = |v: f32| ((v / 255.).powf(gamma) * gain * 255. * 256.).round();
                    let a = sample(x.floor());
                    a + (sample(x.ceil()) - a) * x.fract()
                };
                ports[route.output][dst] = ((level as u32 + threshold) >> 8) as u8;
                dst += 1;
            }
        }
    }
    Ok(ports)
}
