//! Close one validated sequence or console over its authored applications.
pub(crate) mod audio;
mod live;
mod output;
mod param;
use crate::{Definition, Parameter, Problem, Project, data as d};
use d::{Declaration as D, Duration, Id, MemberRef as M, Value as V};
use donder_ir::{
    self as ir, Builder, Clock, Control, Driver, ExprId as E, Literal, Observation as O, Op,
    Resource, ResourceKind as R, Type,
};
use donder_values::{Color, Kind as K, Number as N, Primitive as P, Scalar as S, Tick};
pub use output::{Output, Selection};
use std::{collections::BTreeMap, sync::Arc};
pub trait Assets {
    fn font(&mut self, file: &d::Font) -> Result<ir::Font, String>;
    fn image(&mut self, file: &d::Image) -> Result<ir::Image, String>;
    fn audio(&mut self, analysis: ir::Analysis) -> Result<ir::Audio, String>;
    fn follow(
        &mut self,
        curve: &d::InlineCurve,
        start: Duration,
        duration: Duration,
    ) -> Result<Vec<(f32, f32)>, String>;
}
pub struct Built {
    pub program: ir::Program,
    pub outputs: Vec<Output>,
    pub controls: BTreeMap<d::Link, Control>,
    pub clips: BTreeMap<String, ir::ClipId>,
}
#[derive(Debug)]
struct Failure(String);
impl From<ir::Error> for Failure {
    fn from(e: ir::Error) -> Self {
        Self(format!("Invalid show expression: {e:?}"))
    }
}
impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self(e)
    }
}
impl From<Problem> for Failure {
    fn from(e: Problem) -> Self {
        Self(e.message)
    }
}
type Build<T> = Result<T, Failure>;
fn invalid() -> Failure {
    Failure("Invalid application binding".into())
}
fn tick(d: Duration) -> Build<Tick> {
    Ok(Tick(
        d.micros().try_into().map_err(|_| ir::Error::InvalidClock)?,
    ))
}
// Round shared time boundaries once so adjacent windows remain adjacent.
fn span(start: Duration, length: Duration) -> Build<Tick> {
    let end = Duration(
        start
            .0
            .checked_add(length.0)
            .ok_or(ir::Error::InvalidClock)?,
    );
    Ok(Tick(tick(end)?.0 - tick(start)?.0))
}
fn color(c: d::Color) -> Color {
    Color(c.map(|x| N::new(f32::from(x) / 255.)))
}
fn name(link: &d::Link) -> Build<&str> {
    link.name().ok_or_else(invalid)
}
#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
enum Site<'a> {
    Clip(&'a str),
    Node(&'a str),
}
type Key<'a> = (Site<'a>, &'a str);
fn key(b: &d::Binding) -> Build<Key<'_>> {
    Ok(match b {
        d::Binding::ClipParam { clip, param } => (Site::Clip(name(clip)?), &param.0),
        d::Binding::NodeParam { node, param } => (Site::Node(name(node)?), &param.0),
    })
}
#[derive(Clone, Copy)]
struct Period {
    start: Duration,
    duration: Duration,
}
type Stops = (ir::Space, Vec<(N, Color)>);
struct Assembly<'a, 'b> {
    project: &'a Project,
    assets: &'b mut dyn Assets,
    builder: Builder,
    constants: param::Constants,
    graph: &'a d::Graph,
    period: Period,
    targets: BTreeMap<String, ir::TargetId>,
    libraries: BTreeMap<*const crate::Library, Vec<E>>,
    marks: BTreeMap<&'a str, ir::ResourceId>,
    clips: BTreeMap<String, ir::ClipId>,
    signals: BTreeMap<M, E>,
    windows: BTreeMap<Key<'a>, Vec<ir::Window>>,
    axes: BTreeMap<Key<'a>, Control>,
    played: BTreeMap<Key<'a>, &'a d::PlayedValue>,
    controls: BTreeMap<d::Link, Control>,
    curves: BTreeMap<Vec<(N, N)>, E>,
    gradients: BTreeMap<Stops, E>,
    fonts: BTreeMap<(d::Path, i64), E>,
    images: BTreeMap<(d::Path, i64), E>,
}
impl Project {
    /// Full logical layout and authored patch without a sequence. Test
    /// colors are supplied to the same raster and packer during playback.
    pub fn test_program(&self) -> Result<Built, Problem> {
        self.validate_object(self.root)?;
        let (outputs, sizes): (Vec<_>, Vec<_>) = self.outputs(&Selection::All)?.into_iter().unzip();
        let show = ir::Show {
            rate: std::num::NonZeroU32::new(40).unwrap(),
            duration: Tick(u32::MAX),
            routes: self.patch(&outputs)?,
            outputs: sizes,
            always: vec![],
            transitions: vec![],
        };
        let issue = |e: ir::Error| Problem::new(self.root, Failure::from(e).0);
        let mut builder = Builder::new(self.geometry()?.pixels).map_err(issue)?;
        let off = builder.add(Op::Mix, []).map_err(issue)?;
        let expr = builder.add(Op::Show(show), [off]).map_err(issue)?;
        Ok(Built {
            program: builder.finish(expr).map_err(issue)?,
            outputs,
            controls: BTreeMap::new(),
            clips: BTreeMap::new(),
        })
    }
    pub fn program(
        &self,
        id: Id,
        selection: &Selection,
        assets: &mut dyn Assets,
    ) -> Result<Built, Problem> {
        self.validate_object(id)?;
        self.assemble(id, selection, assets)
            .map_err(|e| Problem::new(id, e.0))
    }
    fn assemble(&self, id: Id, selection: &Selection, assets: &mut dyn Assets) -> Build<Built> {
        let (duration, rate, graph, marks, layers, clips, console) = match self.get(id)? {
            D::Sequence(s) => (
                s.duration,
                s.frame_rate,
                &s.graph,
                &s.marks,
                &s.layers,
                &s.clips,
                None,
            ),
            D::Console(s) => (
                Duration(u64::from(u32::MAX) * 1000),
                s.frame_rate,
                &s.graph,
                &s.marks,
                &s.layers,
                &s.clips,
                Some(s),
            ),
            _ => return Err(Failure("Expected sequence or console".into())),
        };
        let geometry = self.geometry()?;
        let mut builder = Builder::new(geometry.pixels)?;
        if !matches!(selection, Selection::All) {
            builder.select_outputs();
        }
        let targets = geometry
            .targets
            .into_iter()
            .map(|(n, g)| Ok((n, builder.target(g)?)))
            .collect::<Build<_>>()?;
        for analysis in audio::requests(self, id)? {
            builder.asset(Resource::Audio(assets.audio(analysis)?))?;
        }
        let (outputs, sizes): (Vec<_>, Vec<_>) = self.outputs(selection)?.into_iter().unzip();
        let mut show = ir::Show {
            duration: tick(duration)?,
            rate: u32::try_from(rate)
                .ok()
                .and_then(|n| n.try_into().ok())
                .ok_or(ir::Error::InvalidClock)?,
            outputs: sizes,
            routes: self.patch(&outputs)?,
            always: vec![],
            transitions: vec![],
        };
        let period = Period {
            start: Duration(0),
            duration,
        };
        let mut a = Assembly {
            project: self,
            assets,
            builder,
            constants: param::Constants::default(),
            graph,
            period,
            targets,
            libraries: BTreeMap::new(),
            marks: BTreeMap::new(),
            clips: BTreeMap::new(),
            signals: BTreeMap::new(),
            windows: BTreeMap::new(),
            axes: BTreeMap::new(),
            played: BTreeMap::new(),
            controls: BTreeMap::new(),
            curves: BTreeMap::new(),
            gradients: BTreeMap::new(),
            fonts: BTreeMap::new(),
            images: BTreeMap::new(),
        };
        for m in marks {
            let data = if console.is_some() {
                Resource::LiveMarks
            } else {
                let mut times = m.times.iter().collect::<Vec<_>>();
                times.sort_by_key(|t| t.0);
                Resource::Marks(
                    times
                        .into_iter()
                        .map(|t| {
                            Ok(ir::Mark {
                                time: tick(t.0)?,
                                duration: span(t.0, t.1)?,
                                // The full author label stays on MarkTime. The observable text has the language limit.
                                text: t
                                    .2
                                    .as_deref()
                                    .unwrap_or_default()
                                    .chars()
                                    .take(donder_values::TEXT_LIMIT)
                                    .collect(),
                            })
                        })
                        .collect::<Build<_>>()?,
                )
            };
            a.marks.insert(&m.name.0, a.builder.asset(data)?);
        }
        for c in clips {
            if let d::ClipContent::Automation { curve, bindings } = &c.content {
                let d::Placement::Timed { start, duration } = c.placement else {
                    return Err(invalid());
                };
                let points = a.points(curve, Period { start, duration })?;
                for bound in bindings {
                    let (low, high) = bound.window;
                    a.windows
                        .entry(key(&bound.binding)?)
                        .or_default()
                        .push(ir::Window {
                            start: tick(start)?,
                            duration: span(start, duration)?,
                            low: N::new(low),
                            high: N::new(high),
                            points: points.clone(),
                        });
                }
            } else {
                a.clips.insert(c.name.0.clone(), a.builder.clip_id());
                if let d::Placement::Played { values } = &c.placement {
                    for v in values {
                        a.played.insert((Site::Clip(&c.name.0), &v.param.0), v);
                    }
                }
            }
        }
        if let Some(c) = console {
            a.live(c, &mut show)?
        }
        let mut retained = vec![];
        let mut rows: BTreeMap<&str, Vec<E>> = BTreeMap::new();
        for c in clips {
            let d::ClipContent::Effect {
                layer,
                scope,
                effect,
                params,
            } = &c.content
            else {
                continue;
            };
            let (clock, period) = match c.placement {
                d::Placement::Timed { start, duration } => (
                    Clock::Timed {
                        start: tick(start)?,
                        duration: span(start, duration)?,
                    },
                    Period { start, duration },
                ),
                d::Placement::Played { .. } => (Clock::Played, period),
            };
            let scope = match scope {
                d::Scope::PerFixture => ir::Scope::PerFixture,
                d::Scope::WholeTarget => ir::Scope::WholeTarget,
            };
            let target = *a.targets.get(name(&c.target)?).ok_or_else(invalid)?;
            let signal = a.apply(
                Site::Clip(&c.name.0),
                self.definition(effect, false)?,
                params,
                vec![],
                period,
            )?;
            let clip = a
                .builder
                .add(Op::Clip(a.clips[&c.name.0], target, scope, clock), [signal])?;
            retained.push(clip);
            rows.entry(name(layer)?).or_default().push(clip);
        }
        for layer in layers {
            let mut args = vec![a.scalar(S::Bool(layer.enabled))?];
            args.extend(rows.remove(layer.name.0.as_str()).unwrap_or_default());
            let output = a.builder.add(Op::Layer, args)?;
            a.signals.insert(M::Layer(layer.name.0.clone()), output);
        }
        let root = a.mix(&M::Root)?;
        retained.insert(0, root);
        let expr = a.builder.add(Op::Show(show), retained)?;
        Ok(Built {
            program: a.builder.finish(expr)?,
            outputs,
            controls: a.controls,
            clips: a.clips,
        })
    }
}
impl<'a> Assembly<'a, '_> {
    fn scalar(&mut self, v: S) -> Build<E> {
        self.constants.scalar(&mut self.builder, v)
    }
    fn float(&mut self, v: f32) -> Build<E> {
        self.scalar(S::Float(N::new(v)))
    }
    fn mix(&mut self, dest: &M) -> Build<E> {
        let mut inputs = vec![];
        for wire in &self.graph.edges {
            if wire.to.member.as_ref() != Some(dest) {
                continue;
            }
            let source = wire.from.member.as_ref().ok_or_else(invalid)?;
            let output = if let Some(&s) = self.signals.get(source) {
                s
            } else {
                let M::Name(n) = source else {
                    return Err(invalid());
                };
                let (operator, params) = self
                    .graph
                    .nodes
                    .iter()
                    .find_map(|node| match node {
                        d::Node::OperatorNode {
                            name,
                            operator,
                            params,
                            ..
                        } if &name.0 == n => Some((operator, params)),
                        _ => None,
                    })
                    .ok_or_else(invalid)?;
                let def = self.project.definition(operator, true)?;
                let args = def
                    .inputs
                    .iter()
                    .map(|p| self.mix(&M::Port(n.clone(), p.0.clone())))
                    .collect::<Build<_>>()?;
                let s = self.apply(Site::Node(n), def, params, args, self.period)?;
                self.signals.insert(source.clone(), s);
                s
            };
            inputs.push(output)
        }
        Ok(self.builder.add(Op::Mix, inputs)?)
    }
}
