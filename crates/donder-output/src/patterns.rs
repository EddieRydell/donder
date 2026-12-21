//! The test program uses a full layout. Fixture selections reach only
//! their authored channels. Raw spans deliberately bypass route correction.
use super::*;
use donder_values::{Color as Rgb, Number};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::BufRead,
    ops::Range,
    str::FromStr,
    sync::mpsc,
    time::{Duration as Wait, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    Count,
    Order,
    Chase,
    Rise,
    Solid([u8; 3]),
}
impl Pattern {
    pub fn color(self, index: usize, length: usize, t: Tick) -> [u8; 3] {
        let hue = |n: usize| [[255, 0, 0], [0, 255, 0], [0, 0, 255]][n % 3];
        match self {
            Self::Solid(c) => c,
            Self::Order => hue((t.0 / 1_000_000) as usize),
            Self::Rise => {
                let position = t.0 % 4_000_000;
                let level = position.min(4_000_000 - position) as f32 / 2_000_000.;
                [(255. * level).round() as u8; 3]
            }
            Self::Chase => {
                if index == (t.0 / 50_000) as usize % length.max(1) {
                    [255; 3]
                } else {
                    [0; 3]
                }
            }
            Self::Count => match (index + 1) % 10 {
                0 => [255; 3],
                5 => [255, 0, 0],
                _ => hue(index / 10 + 1),
            },
        }
    }
}
impl FromStr for Pattern {
    type Err = io::Error;
    fn from_str(s: &str) -> io::Result<Self> {
        Ok(match s {
            "count" => Self::Count,
            "order" => Self::Order,
            "rise" => Self::Rise,
            "chase" => Self::Chase,
            "red" => Self::Solid([255, 0, 0]),
            "green" => Self::Solid([0, 255, 0]),
            "blue" => Self::Solid([0, 0, 255]),
            "white" => Self::Solid([255; 3]),
            _ if s.len() == 7 && s.starts_with('#') && s.is_ascii() => {
                let n =
                    u32::from_str_radix(&s[1..], 16).map_err(|_| invalid("Expected #rrggbb"))?;
                Self::Solid([(n >> 16) as u8, (n >> 8) as u8, n as u8])
            }
            _ => {
                return Err(invalid(
                    "Expected count, order, chase, rise, red, green, blue, white or #rrggbb",
                ));
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestTarget {
    Named(String),
    Port(String, String),
    Channels(String, Range<usize>),
    /// Unambiguous targets from a revision-bound editor form.
    LayoutItem(String),
    Route(usize),
    ControllerChannels(Id, Range<usize>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Stop,
    Quit,
    Start(Pattern, Vec<(TestTarget, bool)>),
}
impl FromStr for Command {
    type Err = io::Error;
    fn from_str(line: &str) -> io::Result<Self> {
        let mut words = line.split_whitespace();
        let first = words
            .next()
            .ok_or_else(|| invalid("Expected a test command"))?;
        if matches!(first, "stop" | "quit") {
            if words.next().is_some() {
                return Err(invalid("Unexpected target"));
            }
            return Ok(if first == "stop" {
                Self::Stop
            } else {
                Self::Quit
            });
        }
        let mut targets = Vec::new();
        for word in words {
            let reversed = word.starts_with('-');
            let w = word.strip_prefix('-').unwrap_or(word);
            let target = if let Some((name, port)) = w.split_once('@') {
                if name.is_empty() || port.is_empty() {
                    return Err(invalid("Expected CONTROLLER@PORT"));
                }
                TestTarget::Port(name.into(), port.into())
            } else if w.contains(':') {
                let parts = w.split(':').collect::<Vec<_>>();
                let [name, first, count] = parts.as_slice() else {
                    return Err(invalid("Expected CONTROLLER:FIRST:COUNT"));
                };
                let start = first
                    .parse::<usize>()
                    .ok()
                    .and_then(|x| x.checked_sub(1))
                    .ok_or_else(|| invalid("Channels start at 1"))?;
                let end = count
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .and_then(|n| start.checked_add(n))
                    .ok_or_else(|| invalid("Expected a positive channel count"))?;
                TestTarget::Channels((*name).into(), start..end)
            } else {
                if w.is_empty() {
                    return Err(invalid("Expected a target"));
                }
                TestTarget::Named(w.into())
            };
            targets.push((target, reversed));
        }
        if targets.is_empty() {
            return Err(invalid("Test needs at least one target"));
        }
        Ok(Self::Start(first.parse()?, targets))
    }
}

struct Raw {
    range: Range<usize>,
    reversed: bool,
}
#[derive(Default)]
struct Mask {
    patched: Vec<Range<usize>>,
    raw: Vec<Raw>,
}
impl Mask {
    fn paint(&self, slots: &mut [u8], pattern: Pattern, time: Tick) {
        let mut first = 0;
        for range in &self.patched {
            slots[first..range.start].fill(0);
            first = range.end;
        }
        slots[first..].fill(0);
        for raw in &self.raw {
            let n = raw.range.len().div_ceil(3);
            for (i, rgb) in slots[raw.range.clone()].chunks_mut(3).enumerate() {
                let c = pattern.color(if raw.reversed { n - i - 1 } else { i }, n, time);
                rgb.copy_from_slice(&c[..rgb.len()]);
            }
        }
    }
}
/// A resolved test is side-effect free until explicitly started.
pub struct Test {
    pattern: Pattern,
    pixels: Vec<Option<(usize, usize)>>,
    masks: BTreeMap<Output, Mask>,
}
impl Test {
    pub fn new(
        project: &Project,
        pattern: Pattern,
        targets: &[(TestTarget, bool)],
    ) -> io::Result<Self> {
        let geometry = project.geometry().map_err(|p| invalid(p.message))?;
        let routes = project.routes().map_err(|p| invalid(p.message))?;
        let patch = &project.settings().map_err(|p| invalid(p.message))?.routes;
        let streams = project
            .outputs(&donder_model::Selection::All)
            .map_err(|p| invalid(p.message))?;
        let mut pixels = vec![None; geometry.pixels.len()];
        let mut masks = BTreeMap::<Output, Mask>::new();
        for (target, rev) in targets {
            let (name, port, range) = match target {
                TestTarget::Named(n) | TestTarget::LayoutItem(n) => (n.as_str(), None, None),
                TestTarget::Port(n, p) => (n.as_str(), Some(p), None),
                TestTarget::Channels(n, r) => (n.as_str(), None, Some(r)),
                TestTarget::ControllerChannels(_, r) => ("controller", None, Some(r)),
                TestTarget::Route(_) => ("route", None, None),
            };
            let route = if let TestTarget::Route(i) = target {
                Some(
                    patch
                        .get(*i)
                        .ok_or_else(|| invalid("Unknown route"))?
                        .controller
                        .id,
                )
            } else {
                None
            };
            let found = streams
                .iter()
                .filter(|(o, _)| {
                    o.port == 0
                        && match target {
                            TestTarget::LayoutItem(_) => false,
                            TestTarget::Route(_) => route == Some(o.controller),
                            TestTarget::ControllerChannels(id, _) => o.controller == *id,
                            _ => project.names.get(&o.controller).is_some_and(|n| n == name),
                        }
                })
                .collect::<Vec<_>>();
            let members = geometry
                .targets
                .get(name)
                .filter(|_| matches!(target, TestTarget::Named(_) | TestTarget::LayoutItem(_)));
            let selected = match found.as_slice() {
                [] if members.is_some() => None,
                [one]
                    if members.is_none()
                        && !matches!(controller(project, one.0)?, Protocol::Donder { .. }) =>
                {
                    Some(*one)
                }
                _ => {
                    return Err(invalid(format!(
                        "Unknown, unsupported or ambiguous test target '{name}'"
                    )));
                }
            };
            if let (Some((o, n)), Some(r)) = (selected, range) {
                if r.end > *n || r.is_empty() {
                    return Err(invalid("Test span outside controller"));
                }
                masks.entry(*o).or_default().raw.push(Raw {
                    range: r.clone(),
                    reversed: *rev,
                });
                continue;
            }
            let mut wanted = BTreeMap::new();
            if let Some(members) = members {
                for group in members {
                    for (i, &pixel) in group.iter().enumerate() {
                        wanted.insert(pixel, (i, group.len()));
                    }
                }
            }
            let mut matched = false;
            for (row, (route, resolved)) in patch.iter().zip(&routes).enumerate() {
                if matches!(target,TestTarget::Route(i) if *i!=row) {
                    continue;
                }
                let o = Output {
                    controller: route.controller.id,
                    port: 0,
                };
                if selected.is_some_and(|(output, _)| *output != o)
                    || port.is_some_and(|p| p != &route.port)
                    || matches!(controller(project, o)?, Protocol::Donder { .. })
                {
                    continue;
                }
                let width = match &route.encoding {
                    Encoding::Rgb { .. } => 3,
                    Encoding::Rgbw { .. } => 4,
                    Encoding::Channels { colors } => colors.len(),
                };
                for (i, &pixel) in resolved.pixels.iter().enumerate() {
                    let (j, n) = if matches!(target, TestTarget::Route(_)) {
                        let count = resolved.pixels.len();
                        (if route.reverse { count - i - 1 } else { i }, count)
                    } else if let Some(pair) = wanted.get(&pixel) {
                        *pair
                    } else if selected.is_some() {
                        let px = &geometry.pixels[pixel];
                        let f = &geometry.fixtures[px.fixture as usize];
                        (px.local as usize, geometry.targets[f][0].len())
                    } else {
                        continue;
                    };
                    matched = true;
                    let value = (if *rev { n - 1 - j } else { j }, n);
                    if pixels[pixel].replace(value).is_some_and(|v| v != value) {
                        return Err(invalid("Conflicting test directions"));
                    }
                    let start = resolved.channel + i * width;
                    masks
                        .entry(o)
                        .or_default()
                        .patched
                        .push(start..start + width);
                }
            }
            if !matched {
                return Err(invalid(format!("No patched network pixels for '{name}'")));
            }
        }
        if masks.is_empty() {
            return Err(invalid("Expected a network test target"));
        }
        for mask in masks.values_mut() {
            mask.patched.sort_by_key(|s| s.start);
            mask.patched.dedup();
        }
        Ok(Self {
            pattern,
            pixels,
            masks,
        })
    }
    pub fn start(&self, project: &Project, outputs: &[Output]) -> io::Result<Streams> {
        let available = outputs.iter().copied().collect::<BTreeSet<_>>();
        if self.masks.keys().any(|o| !available.contains(o)) {
            return Err(invalid("Missing requested controller"));
        }
        Streams::selected(project, outputs, |o| self.masks.contains_key(&o))
    }
    pub fn send<B: AsRef<[u8]>, S: AsMut<[u32]>>(
        &self,
        streams: &mut Streams,
        player: &mut Player<B, S>,
        time: Tick,
    ) -> Vec<Failure> {
        let frame = player.pattern(time, |pixel| {
            let c = self
                .pixels
                .get(pixel)
                .copied()
                .flatten()
                .map_or([0; 3], |(i, n)| self.pattern.color(i, n, time));
            Rgb(c.map(|n| Number::new(f32::from(n) / 255.)))
        });
        streams.modified(&frame, |o, slots| {
            if let Some(mask) = self.masks.get(&o) {
                mask.paint(slots, self.pattern, time)
            } else {
                slots.fill(0)
            }
        })
    }
}

/// Read one command per line while the active pattern runs at 40 Hz.
/// No socket is opened by parsing or by a rejected request.
pub fn run_tests<B: AsRef<[u8]> + Send, S: AsMut<[u32]> + Send>(
    project: &Project,
    outputs: &[Output],
    player: &mut Player<B, S>,
    lines: impl BufRead,
    mut diagnostic: impl FnMut(String) + Send,
) -> io::Result<()> {
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel::<io::Result<Command>>(1);
        let worker = scope.spawn(move || {
            let mut active: Option<(Test, Streams, Instant)> = None;
            let report = |errors: Vec<Failure>, emit: &mut dyn FnMut(String)| {
                for f in errors {
                    emit(format!("Controller {:?}: {}", f.output.controller, f.error));
                }
            };
            loop {
                let received = rx.recv_timeout(Wait::from_millis(25));
                match received {
                    Ok(Err(e)) => diagnostic(e.to_string()),
                    Ok(Ok(Command::Start(pattern, targets))) => {
                        match Test::new(project, pattern, &targets) {
                            Err(e) => diagnostic(e.to_string()),
                            Ok(test) => {
                                if let Some((_, mut streams, _)) = active.take() {
                                    report(streams.stop(), &mut diagnostic)
                                }
                                match test.start(project, outputs) {
                                    Ok(streams) => active = Some((test, streams, Instant::now())),
                                    Err(e) => diagnostic(e.to_string()),
                                }
                            }
                        }
                    }
                    Ok(Ok(Command::Stop | Command::Quit))
                    | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if let Some((_, mut streams, _)) = active.take() {
                            report(streams.stop(), &mut diagnostic)
                        }
                        if !matches!(received, Ok(Ok(Command::Stop))) {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Some((test, streams, since)) = &mut active {
                    report(
                        test.send(streams, player, Tick(since.elapsed().as_micros() as u32)),
                        &mut diagnostic,
                    );
                }
            }
        });
        let result = (|| {
            for line in lines.lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let command = line.parse();
                let quit = matches!(command, Ok(Command::Quit));
                tx.send(command)
                    .map_err(|_| io::Error::other("Test output stopped"))?;
                if quit {
                    break;
                }
            }
            Ok(())
        })();
        drop(tx);
        worker
            .join()
            .map_err(|_| io::Error::other("Test output worker failed"))?;
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn route_test_uses_its_span_and_masks_the_other_route_on_that_port() {
        let mut project = Project::new(Id(0));
        let link = |index| Link {
            id: Id(index),
            member: None,
        };
        let route = |start, reverse| Route {
            target: Link {
                member: Some(MemberRef::Name("strip".into())),
                ..link(1)
            },
            controller: link(3),
            port: "out".into(),
            start: RouteStart::Next,
            reverse,
            pixels: Some(PixelSpan { start, count: 2 }),
            encoding: Encoding::Rgb { order: (0, 1, 2) },
            gamma: 1.,
            brightness: 1.,
            dither: false,
        };
        let transform = Transform {
            position: (Distance(0), Distance(0), Distance(0)),
            rotation: (0., 0., 0.),
            scale: (1., 1., 1.),
        };
        let name = Name("strip".into());
        let declarations = [
            Declaration::Project(donder_model::data::Project {
                format: donder_model::PROJECT_FORMAT_VERSION,
                description: None,
                layout: link(1),
                routes: vec![route(0, false), route(2, true)],
            }),
            Declaration::Layout(Layout {
                description: None,
                root: vec![name.clone()],
                items: vec![LayoutItem::Fixture {
                    name: name.clone(),
                    description: None,
                    definition: link(2),
                    transform: transform.clone(),
                }],
            }),
            Declaration::FixtureDefinition(FixtureDefinition {
                description: None,
                shapes: vec![Shape {
                    name,
                    transform,
                    diameter: Distance(10000),
                    reverse: false,
                    geometry: Geometry::Line {
                        length: 1.,
                        count: 4,
                    },
                }],
            }),
            Declaration::Controller(Controller {
                description: None,
                protocol: Protocol::ArtNet {
                    bind_address: "0.0.0.0:6454".into(),
                    destination: "192.0.2.1:6454".into(),
                    mode: ArtNetMode::Unicast,
                    start_universe: 1,
                    universes: 1,
                    channels: 12,
                    fseq_channel: None,
                    ports: vec![Port {
                        name: "out".into(),
                        description: None,
                    }],
                },
            }),
        ];
        for (index, declaration) in declarations.into_iter().enumerate() {
            project.names.insert(Id(index), format!("test{index}"));
            project.objects.insert(Id(index), declaration.into());
        }
        for reversed in [false, true] {
            let test = Test::new(
                &project,
                Pattern::Chase,
                &[(TestTarget::Route(1), reversed)],
            )
            .unwrap();
            let index = usize::from(reversed);
            assert_eq!(
                test.pixels,
                [None, None, Some((index, 2)), Some((1 - index, 2))]
            );
            let mut channels = [9; 12];
            let out = Output {
                controller: Id(3),
                port: 0,
            };
            test.masks[&out].paint(&mut channels, test.pattern, Tick(0));
            assert_eq!(channels, [0, 0, 0, 0, 0, 0, 9, 9, 9, 9, 9, 9]);
        }
    }
    #[test]
    fn parsing_is_side_effect_free_and_channels_are_one_based() {
        assert_eq!(
            "#ffa501 -tree side@1A porch:7:6"
                .parse::<Command>()
                .unwrap(),
            Command::Start(
                Pattern::Solid([255, 165, 1]),
                vec![
                    (TestTarget::Named("tree".into()), true),
                    (TestTarget::Port("side".into(), "1A".into()), false),
                    (TestTarget::Channels("porch".into(), 6..12), false),
                ]
            )
        );
        for bad in [
            "green",
            "order x:0:2",
            "red x:1:0",
            "#zzzzzz a",
            "count a@",
            "quit a",
            "rise -",
        ] {
            assert!(bad.parse::<Command>().is_err(), "{bad}")
        }
        assert_eq!("stop".parse::<Command>().unwrap(), Command::Stop);
        assert_eq!("quit".parse::<Command>().unwrap(), Command::Quit);
    }
    #[test]
    fn mask_preserves_patched_bytes_and_reverses_raw_spans() {
        let m = Mask {
            patched: vec![2..4, 6..7],
            raw: vec![Raw {
                range: 8..13,
                reversed: true,
            }],
        };
        let mut row = [9; 14];
        m.paint(&mut row, Pattern::Chase, Tick(0));
        assert_eq!(row, [0, 0, 9, 9, 0, 0, 9, 0, 0, 0, 0, 255, 255, 0]);
        assert_eq!(Pattern::Rise.color(0, 1, Tick(2_000_000)), [255; 3]);
        assert_eq!(Pattern::Order.color(0, 1, Tick(1_000_000)), [0, 255, 0]);
        assert_eq!(Pattern::Count.color(9, 100, Tick(0)), [255; 3]);
    }
}
