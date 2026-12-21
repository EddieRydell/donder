//! Map physical inputs to normalized control events. Both learning and
//! performance use the same MIDI decoder and OSC argument rules.
use super::*;
use donder_editor::setup::{GuiControlInput as Input, GuiInputControlKind as Kind};
use donder_model::data::MemberRef;
use donder_runtime::Edge;
use donder_values::Number;
use rosc::{OscMessage, OscType};

#[derive(Clone, Debug, Serialize, Type, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LearnedInput {
    kind: Kind,
    input: Input,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Midi {
    channel: u8,
    signal: Signal,
}
#[derive(Clone, Copy, Debug)]
enum Signal {
    Note(u8, u8),
    Change(u8, u8),
    Bend(u16),
}
impl Midi {
    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        let &[status, a, b] = bytes else { return None };
        if a > 127 || b > 127 {
            return None;
        }
        let signal = match status & 0xf0 {
            0x80 => Signal::Note(a, 0),
            0x90 => Signal::Note(a, b),
            0xb0 if a < 120 => Signal::Change(a, b),
            0xe0 => Signal::Bend(u16::from(a) | (u16::from(b) << 7)),
            _ => return None,
        };
        Some(Self {
            channel: (status & 15) + 1,
            signal,
        })
    }
}
pub(super) enum Message<'a> {
    Key(&'a str, bool),
    Midi(&'a str, Midi),
    Osc(u16, &'a OscMessage),
}
pub(super) fn matches_port(filter: &Option<String>, lowercase_name: &str) -> bool {
    filter
        .as_ref()
        .is_none_or(|f| lowercase_name.contains(&f.to_lowercase()))
}
fn argument(m: &OscMessage, index: u8) -> Option<f32> {
    let number = match m.args.get(usize::from(index))? {
        OscType::Int(v) => *v as f32,
        OscType::Long(v) => *v as f32,
        OscType::Float(v) => *v,
        OscType::Double(v) => *v as f32,
        OscType::Bool(v) => u8::from(*v).into(),
        _ => return None,
    };
    number.is_finite().then_some(number)
}
impl Message<'_> {
    pub(super) fn learn(&self, driver: &Driver) -> Option<LearnedInput> {
        let (kind, input) = match (self, driver) {
            (Self::Midi(name, m), Driver::Midi { port }) if matches_port(port, name) => {
                let channel = Some(m.channel);
                match m.signal {
                    Signal::Note(_, 0) => return None,
                    Signal::Note(n, _) => (
                        Kind::Button,
                        Input::Notes {
                            low: n,
                            high: n,
                            channel,
                        },
                    ),
                    Signal::Change(number, _) => {
                        (Kind::Axis, Input::ControlChange { number, channel })
                    }
                    Signal::Bend(_) => (Kind::Axis, Input::PitchBend { channel }),
                }
            }
            (Self::Osc(source, m), Driver::Osc { port }) if source == port => {
                let path = m.addr.clone();
                let argument = m
                    .args
                    .iter()
                    .take(256)
                    .enumerate()
                    .find_map(|(i, _)| argument(m, i as u8).map(|n| (i as u8, n)));
                match argument {
                    Some((argument, v)) if v != 0. && v != 1. => (
                        Kind::Axis,
                        Input::AddressRange {
                            path,
                            argument,
                            low: 0.,
                            high: 1.,
                        },
                    ),
                    _ => (
                        Kind::Button,
                        Input::Address {
                            path,
                            argument: argument.map_or(0, |x| x.0),
                        },
                    ),
                }
            }
            _ => return None,
        };
        Some(LearnedInput { kind, input })
    }
}

struct Binding {
    link: Link,
    id: u32,
    device: String,
    name: String,
    driver: Driver,
    kind: Kind,
    input: Input,
}
enum Value {
    Button(Option<u8>, f32),
    Pulse,
    Axis(f32),
}
impl Binding {
    fn sample(&self, message: &Message<'_>) -> Option<Value> {
        match (message, &self.driver, &self.input) {
            (Message::Key(key, down), Driver::Keyboard, Input::Key { code }) if *key == code => {
                Some(Value::Button(None, u8::from(*down).into()))
            }
            (Message::Midi(name, m), Driver::Midi { port }, input) if matches_port(port, name) => {
                let reads = |ch: Option<u8>| ch.is_none_or(|n| n == m.channel);
                match (m.signal, input) {
                    (Signal::Note(n, v), Input::Notes { low, high, channel })
                        if reads(*channel) && (*low..=*high).contains(&n) =>
                    {
                        Some(Value::Button(Some(n), f32::from(v) / 127.))
                    }
                    (Signal::Change(n, v), Input::ControlChange { number, channel })
                        if reads(*channel) && *number == n =>
                    {
                        Some(if self.kind == Kind::Axis {
                            Value::Axis(f32::from(v) / 127.)
                        } else {
                            Value::Button(None, u8::from(v >= 64).into())
                        })
                    }
                    (Signal::Bend(b), Input::PitchBend { channel }) if reads(*channel) => {
                        Some(Value::Axis(f32::from(b) / 16383.))
                    }
                    _ => None,
                }
            }
            (Message::Osc(source, m), Driver::Osc { port }, input) if source == port => match input
            {
                Input::Address {
                    path,
                    argument: index,
                } if *path == m.addr => Some(
                    argument(m, *index)
                        .map_or(Value::Pulse, |v| Value::Button(None, v.clamp(0., 1.))),
                ),
                Input::AddressRange {
                    path,
                    argument: index,
                    low,
                    high,
                } if *path == m.addr => {
                    let raw = f64::from(argument(m, *index)?);
                    let fraction = (raw - f64::from(*low)) / (f64::from(*high) - f64::from(*low));
                    Some(Value::Axis(fraction.clamp(0., 1.) as f32))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Default)]
struct Log {
    events: Vec<Event>,
    held: BTreeSet<(u32, Option<u8>)>,
}
impl Log {
    fn append(&mut self, event: Event) {
        let key = (event.control, event.note);
        match event.edge {
            Edge::Press if !self.held.insert(key) => return,
            Edge::Release if !self.held.remove(&key) => return,
            _ => {}
        }
        self.events.push(event)
    }
    fn write(&mut self, tick: Tick, control: u32, value: Value) {
        let mut event = |edge, note, v| {
            self.append(Event {
                tick,
                control,
                edge,
                note,
                value: Number::new(v),
            })
        };
        match value {
            Value::Axis(v) => event(Edge::Move, None, v),
            Value::Button(note, v) => {
                event(if v > 0. { Edge::Press } else { Edge::Release }, note, v)
            }
            Value::Pulse => {
                event(Edge::Press, None, 1.);
                event(Edge::Release, None, 0.);
            }
        }
    }
}

/// Stable project links, rather than transient compiler ordinals, identify
/// played controls when a console is re-armed against an edited snapshot.
pub(super) struct Performance {
    pub(super) id: Id,
    start: Option<Instant>,
    bindings: Vec<Binding>,
    log: Log,
}
impl Performance {
    pub(super) fn new(id: Id) -> Self {
        Self {
            id,
            start: None,
            bindings: vec![],
            log: Log::default(),
        }
    }
    pub(super) fn events(&self) -> &[Event] {
        &self.log.events
    }
    pub(super) fn drivers(&self) -> impl Iterator<Item = &Driver> {
        self.bindings.iter().map(|b| &b.driver)
    }
    pub(super) fn keys(&self) -> Vec<String> {
        self.bindings
            .iter()
            .filter_map(|b| {
                if let Input::Key { code } = &b.input {
                    Some(code.clone())
                } else {
                    None
                }
            })
            .collect()
    }
    pub(super) fn held(&self) -> Vec<Held> {
        self.log
            .held
            .iter()
            .filter_map(|(id, note)| {
                let b = self.bindings.iter().find(|b| b.id == *id)?;
                Some(Held {
                    device: b.device.clone(),
                    control: note.map_or_else(|| b.name.clone(), |n| format!("{} ({n})", b.name)),
                })
            })
            .collect()
    }
    pub(super) fn elapsed(&self, now: Instant) -> Option<Tick> {
        Some(Tick(
            now.saturating_duration_since(self.start?)
                .as_micros()
                .min(u128::from(u32::MAX)) as u32,
        ))
    }
    pub(super) fn input(&mut self, now: Instant, message: &Message<'_>) {
        let Some(tick) = self.elapsed(now) else {
            return;
        };
        let tick = self.log.events.last().map_or(tick, |e| e.tick.max(tick));
        // A Play in this same OSC message can depend on its companion axis.
        for kind in [Kind::Axis, Kind::Button] {
            for binding in &self.bindings {
                if binding.kind == kind
                    && let Some(value) = binding.sample(message)
                {
                    self.log.write(tick, binding.id, value)
                }
            }
        }
    }
    pub(super) fn release(&mut self, now: Instant) {
        let Some(tick) = self.elapsed(now) else {
            return;
        };
        while let Some(&(id, note)) = self.log.held.first() {
            self.log.write(tick, id, Value::Button(note, 0.));
        }
    }
    pub(super) fn arm(&mut self, prepared: &Prepared) -> Result<()> {
        let s = &prepared.session;
        let used: BTreeSet<_> = s
            .project
            .references(prepared.id)
            .into_iter()
            .filter_map(|r| (r.kind == donder_model::data::Target::Control).then_some(r.link))
            .collect();
        let mut bindings = Vec::new();
        for (&id, d) in &s.project.objects {
            if !matches!(d.as_ref(), Declaration::InputDevice(_)) {
                continue;
            }
            let device = donder_editor::setup::input_device(s, id)
                .map_err(|e| e.to_string())?
                .device;
            for c in device.controls {
                let link = Link {
                    id,
                    member: Some(MemberRef::Name(c.name.clone())),
                };
                if !used.contains(&link) {
                    continue;
                }
                let &ordinal = prepared
                    .controls
                    .get(&link)
                    .ok_or("Missing compiled control")?;
                bindings.push(Binding {
                    link,
                    id: ordinal,
                    device: device.name.clone(),
                    name: c.name,
                    driver: device.driver.clone(),
                    kind: c.kind,
                    input: c.input,
                });
            }
        }
        self.rebind(bindings, Instant::now());
        Ok(())
    }
    fn rebind(&mut self, next: Vec<Binding>, now: Instant) {
        let mut remap = BTreeMap::new();
        for b in &self.bindings {
            let same = |a: &&Binding| a.kind == b.kind && a.link.id == b.link.id;
            if let Some(new) = next
                .iter()
                .filter(same)
                .find(|a| a.link == b.link)
                .or_else(|| {
                    next.iter().filter(same).find(|a| {
                        a.driver == b.driver
                            && a.input == b.input
                            && !self.bindings.iter().any(|old| old.link == a.link)
                    })
                })
            {
                remap.insert(b.id, new.id);
                if (new.input != b.input || new.driver != b.driver)
                    && let Some(tick) = self.elapsed(now)
                {
                    while let Some(&(id, note)) = self.log.held.iter().find(|(id, _)| *id == b.id) {
                        self.log.write(tick, id, Value::Button(note, 0.));
                    }
                }
            }
        }
        self.log.held = self
            .log
            .held
            .iter()
            .filter_map(|(id, note)| Some((*remap.get(id)?, *note)))
            .collect();
        self.log.events.retain_mut(|event| {
            if let Some(&id) = remap.get(&event.control) {
                event.control = id;
                true
            } else {
                false
            }
        });
        self.bindings = next;
        self.start.get_or_insert(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binding(id: u32, driver: Driver, kind: Kind, input: Input) -> Binding {
        let name = format!("control_{id}");
        Binding {
            id,
            driver,
            kind,
            input,
            device: "test".into(),
            link: Link {
                id: Id(2),
                member: Some(MemberRef::Name(name.clone())),
            },
            name,
        }
    }
    #[test]
    fn midi_omni_pedal_pitch_and_channel_filter() {
        let mut p = Performance::new(Id(1));
        let now = Instant::now();
        let midi = Driver::Midi {
            port: Some("PiAnO".into()),
        };
        p.rebind(
            vec![
                binding(
                    1,
                    midi.clone(),
                    Kind::Button,
                    Input::Notes {
                        low: 30,
                        high: 64,
                        channel: Some(2),
                    },
                ),
                binding(
                    2,
                    midi.clone(),
                    Kind::Button,
                    Input::ControlChange {
                        number: 64,
                        channel: None,
                    },
                ),
                binding(
                    3,
                    midi.clone(),
                    Kind::Axis,
                    Input::PitchBend { channel: None },
                ),
            ],
            now,
        );
        for bytes in [
            [0x90, 60, 100],
            [0x91, 62, 100],
            [0x91, 62, 109],
            [0x91, 61, 127],
            [0x91, 62, 0],
            [0x81, 61, 99],
            [0xb0, 64, 63],
            [0xb1, 64, 64],
            [0xb1, 64, 63],
            [0xe0, 127, 127],
        ] {
            p.input(
                now,
                &Message::Midi("digital piano", Midi::read(&bytes).unwrap()),
            );
        }
        assert!(p.held().is_empty());
        assert_eq!(p.events().len(), 7);
        assert_eq!(p.events()[0].note, Some(62));
        assert_eq!(p.events()[0].value.get(), Some(100. / 127.));
        assert_eq!(p.events()[4].value.get(), Some(1.));
        assert_eq!(p.events()[6].edge, Edge::Move);
        assert_eq!(p.events()[6].value.get(), Some(1.));
        assert!(Midi::read(&[0xb0, 120, 127]).is_none());
        assert!(Midi::read(&[0xf8]).is_none());
        let learn = Message::Midi("digital piano", Midi::read(&[0x99, 60, 110]).unwrap());
        assert_eq!(
            learn.learn(&midi).unwrap().input,
            Input::Notes {
                low: 60,
                high: 60,
                channel: Some(10)
            }
        );
        assert!(
            learn
                .learn(&Driver::Midi {
                    port: Some("other".into())
                })
                .is_none()
        );
    }
    #[test]
    fn osc_bundle_controls_put_axes_before_buttons_and_pulse_at_equal_ticks() {
        let mut p = Performance::new(Id(1));
        let now = Instant::now();
        let osc = Driver::Osc { port: 9000 };
        p.rebind(
            vec![
                binding(
                    1,
                    osc.clone(),
                    Kind::Button,
                    Input::Address {
                        path: "/chord".into(),
                        argument: 0,
                    },
                ),
                binding(
                    2,
                    osc.clone(),
                    Kind::Axis,
                    Input::AddressRange {
                        path: "/chord".into(),
                        argument: 1,
                        low: 60.,
                        high: 180.,
                    },
                ),
            ],
            now,
        );
        let packet = OscMessage {
            addr: "/chord".into(),
            args: vec![OscType::Bool(true), OscType::Int(90)],
        };
        let event = Message::Osc(9000, &packet);
        assert_eq!(event.learn(&osc).unwrap().kind, Kind::Button);
        p.input(now, &event);
        assert_eq!(p.events()[0].value.get(), Some(0.25));
        assert_eq!(p.events()[0].edge, Edge::Move);
        assert_eq!(p.events()[1].edge, Edge::Press);
        p.release(now);
        let empty = OscMessage {
            addr: "/chord".into(),
            args: vec![],
        };
        p.input(now, &Message::Osc(9000, &empty));
        assert_eq!(
            p.events().iter().map(|e| e.edge).collect::<Vec<_>>(),
            [
                Edge::Move,
                Edge::Press,
                Edge::Release,
                Edge::Press,
                Edge::Release
            ]
        );
        assert!(p.events().iter().all(|e| e.tick == Tick(0)));
        let message = OscMessage {
            addr: "/chord".into(),
            args: vec![OscType::String("x".into()), OscType::Float(0.7)],
        };
        let learned = Message::Osc(9000, &message).learn(&osc).unwrap();
        assert_eq!(learned.kind, Kind::Axis);
        assert!(matches!(
            learned.input,
            Input::AddressRange { argument: 1, .. }
        ));
    }
    #[test]
    fn rearming_remaps_history_and_pressed_keys_without_restarting_the_clock() {
        let mut p = Performance::new(Id(1));
        let now = Instant::now();
        let key = || {
            binding(
                1,
                Driver::Keyboard,
                Kind::Button,
                Input::Key {
                    code: "KeyA".into(),
                },
            )
        };
        p.rebind(vec![key()], now);
        let changed = now + Duration::from_millis(123);
        p.input(changed, &Message::Key("KeyA", true));
        let mut other = key();
        other.id = 7;
        p.rebind(vec![other], changed);
        assert_eq!(p.held().len(), 1);
        p.release(changed);
        assert!(p.held().is_empty());
        assert_eq!(p.events().len(), 2);
        assert!(
            p.events()
                .iter()
                .all(|e| e.tick == Tick(123_000) && e.control == 7)
        );
        p.rebind(vec![], changed);
        assert!(p.events().is_empty());
    }
}
