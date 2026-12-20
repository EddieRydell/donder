//! Checked, ordered signal composition. References are local to this show.
use crate::{
    FixtureGeometry, OutputEncoding, SampleDuration, SampleTime, SequenceTiming, TargetGeometry,
    routing::ConsoleRouting, surface::Invocation,
};

pub struct Route {
    pub target: TargetGeometry,
    pub encoding: OutputEncoding,
    pub lookup: Option<[u16; 256]>,
    pub dither: bool,
    pub reverse: bool,
    pub start: usize,
}
pub struct Output {
    pub controller: u32,
    pub port: u32,
    pub width: usize,
    pub routes: Vec<Route>,
}
pub struct Live {
    pub routing: ConsoleRouting,
    pub rest: Vec<f32>,
}
#[derive(Clone, Copy)]
pub enum Driver {
    Marks,
    Scalar { automation: u16, snapshot: bool },
}
pub struct Clip<'a> {
    pub invocation: &'a Invocation,
    pub live: Vec<Driver>,
    pub id: Option<u32>,
    pub start: SampleTime,
    pub duration: SampleDuration,
    pub fixed: Option<SampleDuration>,
    pub target: usize,
    pub count: Option<i32>,
}
pub enum Signal<'a> {
    Black,
    Layer(usize, bool, Vec<usize>),
    Mix(Vec<usize>),
    Operator(&'a Invocation, Vec<Driver>, Vec<usize>),
}
#[derive(Default)]
pub struct ShowBuilder<'a> {
    pub fixtures: Vec<(u32, FixtureGeometry)>,
    pub targets: Vec<TargetGeometry>,
    pub outputs: Vec<Output>,
    pub clips: Vec<Clip<'a>>,
    pub signals: Vec<Signal<'a>>,
    pub live: Option<Live>,
}
pub struct CheckedShow<'a>(ShowBuilder<'a>, SequenceTiming, usize);
#[derive(Debug)]
pub struct InvalidShow;
impl<'a> ShowBuilder<'a> {
    pub fn finish(
        self,
        timing: SequenceTiming,
        root: usize,
    ) -> Result<CheckedShow<'a>, InvalidShow> {
        let live = self.live.as_ref().map_or(0, |l| l.rest.len());
        let target_valid = |target: &TargetGeometry| {
            target.pixels().iter().all(|p| {
                self.fixtures
                    .get(p.fixture())
                    .is_some_and(|(_, f)| (p.source_cell() as usize) < f.positions().len())
            })
        };
        if !self.targets.iter().all(target_valid) {
            return Err(InvalidShow);
        }
        for out in &self.outputs {
            let mut cursor = 0;
            for route in &out.routes {
                if route.start < cursor
                    || !target_valid(&route.target)
                    || route.target.pixels().iter().any(|p| {
                        self.fixtures[p.fixture()]
                            .1
                            .cells()
                            .binary_search(&p.source_cell())
                            .is_err()
                    })
                {
                    return Err(InvalidShow);
                }
                cursor = route
                    .target
                    .pixels()
                    .len()
                    .checked_mul(route.encoding.channel_count())
                    .and_then(|width| route.start.checked_add(width))
                    .ok_or(InvalidShow)?;
                if cursor > out.width {
                    return Err(InvalidShow);
                }
            }
        }
        let valid = |call: &Invocation, drivers: &[Driver]| {
            call.automation().iter().all(|a| match a.source {
                crate::AutomationSource::Live(i) => drivers.get(usize::from(i)).is_some_and(|d| {
                    matches!(d, Driver::Marks) == (a.mapping == crate::AutomationMapping::LiveMarks)
                }),
                _ => true,
            }) && drivers.iter().all(|d| match d {
                Driver::Marks => true,
                Driver::Scalar { automation, .. } => usize::from(*automation) < live,
            })
        };
        if root >= self.signals.len()
            || self.clips.iter().any(|c| {
                c.target >= self.targets.len()
                    || !c.invocation.definition().inputs().is_empty()
                    || !valid(c.invocation, &c.live)
                    || c.duration.as_ticks() == 0
            })
        {
            return Err(InvalidShow);
        }
        for (i, s) in self.signals.iter().enumerate() {
            let ok = match s {
                Signal::Black => true,
                Signal::Layer(_, _, clips) => clips.iter().all(|&c| c < self.clips.len()),
                Signal::Mix(inputs) => inputs.len() >= 2 && inputs.iter().all(|&n| n < i),
                Signal::Operator(call, drivers, inputs) => {
                    valid(call, drivers)
                        && inputs.len() == call.definition().inputs().len()
                        && inputs.iter().all(|&n| n < i)
                }
            };
            if !ok {
                return Err(InvalidShow);
            }
        }
        Ok(CheckedShow(self, timing, root))
    }
}
impl<'a> CheckedShow<'a> {
    pub fn into_parts(self) -> (ShowBuilder<'a>, SequenceTiming, usize) {
        (self.0, self.1, self.2)
    }
}
