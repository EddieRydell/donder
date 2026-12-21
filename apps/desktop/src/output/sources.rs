//! One set of listeners serves learning and performance. The MIDI callback
//! never locks the desktop; the host drains messages in arrival order.
use super::input::{Message, Midi, Performance, matches_port};
use super::*;
use midir::{MidiInput, MidiInputConnection};
use rosc::OscPacket;
use std::{
    collections::VecDeque,
    net::{Ipv4Addr, UdpSocket},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
};

type Arrival = (Instant, Arc<str>, Midi);
struct Port {
    name: String,
    _connection: MidiInputConnection<()>,
}
struct Learn {
    token: u32,
    driver: Driver,
    since: Instant,
    reply: SyncSender<Result<LearnedInput>>,
}
#[derive(Default)]
pub(super) struct Sources {
    queue: Arc<Mutex<VecDeque<Arrival>>>,
    midi: BTreeMap<String, Port>,
    osc: BTreeMap<u16, UdpSocket>,
    bytes: Vec<u8>,
    refresh: Option<Instant>,
    learn: Option<Learn>,
    pub(super) midi_status: Option<MidiStatus>,
    pub(super) osc_status: Option<OscStatus>,
}

fn hear(
    perform: &mut Option<Performance>,
    learn: &mut Option<Learn>,
    now: Instant,
    message: Message<'_>,
) {
    if let Some(session) = perform {
        session.input(now, &message)
    }
    if let Some(request) = learn
        && now >= request.since
        && let Some(value) = message.learn(&request.driver)
    {
        let _ = request.reply.try_send(Ok(value));
        *learn = None;
    }
}
fn osc_messages(packet: &OscPacket, emit: &mut impl FnMut(&rosc::OscMessage)) {
    match packet {
        OscPacket::Message(m) => emit(m),
        OscPacket::Bundle(b) => {
            for p in &b.content {
                osc_messages(p, emit)
            }
        }
    }
}
impl Sources {
    pub(super) fn changed(&mut self) {
        self.refresh = None
    }
    pub(super) fn learn(&mut self, token: u32, driver: Driver) -> Receiver<Result<LearnedInput>> {
        let (reply, result) = mpsc::sync_channel(1);
        self.learn = Some(Learn {
            token,
            driver,
            since: Instant::now(),
            reply,
        });
        self.changed();
        result
    }
    pub(super) fn cancel(&mut self, token: u32) {
        if self.learn.as_ref().is_some_and(|l| l.token == token) {
            self.end_learning();
        }
    }
    pub(super) fn end_learning(&mut self) {
        self.learn = None;
        self.changed();
    }
    fn update(&mut self, session: Option<&Performance>, now: Instant) {
        if self
            .refresh
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return;
        }
        self.refresh = Some(now);
        let mut filters = Vec::new();
        let mut ports = BTreeSet::new();
        for driver in session
            .into_iter()
            .flat_map(Performance::drivers)
            .chain(self.learn.iter().map(|l| &l.driver))
        {
            match driver {
                Driver::Keyboard => {}
                Driver::Midi { port } => {
                    if !filters.contains(port) {
                        filters.push(port.clone())
                    }
                }
                Driver::Osc { port } => {
                    ports.insert(*port);
                }
            }
        }
        if filters.is_empty() {
            self.midi.clear();
            self.midi_status = None;
        } else {
            let error = self.scan(&filters).err();
            self.midi_status = Some(MidiStatus {
                ports: self.midi.values().map(|p| p.name.clone()).collect(),
                error,
            });
        }
        self.osc.retain(|port, _| ports.contains(port));
        let mut errors = Vec::new();
        for &port in &ports {
            let std::collections::btree_map::Entry::Vacant(e) = self.osc.entry(port) else {
                continue;
            };
            let result = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).and_then(|s| {
                s.set_nonblocking(true)?;
                Ok(s)
            });
            match result {
                Ok(s) => {
                    e.insert(s);
                    self.bytes.resize(65535, 0);
                }
                Err(e) => errors.push(format!("OSC port {port}: {e}")),
            }
        }
        self.osc_status = (!ports.is_empty()).then(|| OscStatus {
            ports: self.osc.keys().copied().collect(),
            error: (!errors.is_empty()).then(|| errors.join(", ")),
        });
        self.check_learning();
    }
    fn check_learning(&mut self) {
        let Some(learn) = &self.learn else { return };
        let error = match &learn.driver {
            Driver::Osc { port } if !self.osc.contains_key(port) => {
                self.osc_status.as_ref().and_then(|s| s.error.clone())
            }
            Driver::Midi { port } => self
                .midi_status
                .as_ref()
                .filter(|s| {
                    !s.ports
                        .iter()
                        .any(|name| matches_port(port, &name.to_lowercase()))
                })
                .and_then(|s| s.error.clone()),
            _ => None,
        };
        if let Some(error) = error {
            let _ = learn.reply.try_send(Err(error));
            self.end_learning();
        }
    }
    fn scan(&mut self, filters: &[Option<String>]) -> Result<()> {
        let input = MidiInput::new("Donder").map_err(|e| e.to_string())?;
        let mut keep = BTreeSet::new();
        let mut errors = Vec::new();
        for port in input.ports() {
            let name = match input.port_name(&port) {
                Ok(n) => n,
                Err(e) => {
                    errors.push(e.to_string());
                    continue;
                }
            };
            let lower: Arc<str> = name.to_lowercase().into();
            if !filters.iter().any(|f| matches_port(f, &lower)) {
                continue;
            }
            let id = port.id();
            keep.insert(id.clone());
            if self.midi.get(&id).is_some_and(|p| p.name == name) {
                continue;
            }
            self.midi.remove(&id);
            let queue = self.queue.clone();
            let listener = MidiInput::new("Donder").map_err(|e| e.to_string())?;
            match listener.connect(
                &port,
                "Donder",
                move |_, bytes, _| {
                    if let Some(m) = Midi::read(bytes)
                        && let Ok(mut queue) = queue.lock()
                    {
                        queue.push_back((Instant::now(), lower.clone(), m));
                    }
                },
                (),
            ) {
                Ok(_connection) => {
                    self.midi.insert(id, Port { name, _connection });
                }
                Err(e) => errors.push(format!("MIDI {name}: {e}")),
            }
        }
        self.midi.retain(|id, _| keep.contains(id));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(", "))
        }
    }
    pub(super) fn poll(&mut self, session: &mut Option<Performance>) {
        if self.learn.is_none() && session.is_none() && self.midi.is_empty() && self.osc.is_empty()
        {
            self.midi_status = None;
            self.osc_status = None;
            return;
        }
        self.update(session.as_ref(), Instant::now());
        let learning = self.learn.is_some();
        if let Ok(mut queue) = self.queue.lock() {
            for (at, port, m) in queue.drain(..) {
                hear(session, &mut self.learn, at, Message::Midi(&port, m))
            }
        }
        for (&port, socket) in &self.osc {
            // A continuously busy port must leave time for other inputs.
            for _ in 0..128 {
                match socket.recv(&mut self.bytes) {
                    Ok(len) => {
                        let at = Instant::now();
                        if let Ok((_, packet)) = rosc::decoder::decode_udp(&self.bytes[..len]) {
                            osc_messages(&packet, &mut |m| {
                                hear(session, &mut self.learn, at, Message::Osc(port, m))
                            });
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        let error = format!("OSC port {port}: {e}");
                        if let Some(request) = &self.learn
                            && request.driver == (Driver::Osc { port })
                        {
                            let _ = request.reply.try_send(Err(error.clone()));
                            self.learn = None;
                        }
                        if let Some(s) = &mut self.osc_status {
                            s.error = Some(error);
                        }
                        break;
                    }
                }
            }
        }
        if learning && self.learn.is_none() {
            self.changed()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_ports_do_not_hide_learning_errors() {
        let mut sources = Sources::default();
        let driver = |name: &str| Driver::Midi {
            port: Some(name.into()),
        };
        sources.midi_status = Some(MidiStatus {
            ports: vec!["USB Keyboard".into()],
            error: Some("MIDI Pads: unavailable".into()),
        });
        let good = sources.learn(1, driver("keyboard"));
        sources.check_learning();
        assert!(matches!(good.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let bad = sources.learn(2, driver("Pads"));
        sources.check_learning();
        assert_eq!(
            bad.try_recv().unwrap().unwrap_err(),
            "MIDI Pads: unavailable"
        );
        let osc = sources.learn(3, Driver::Osc { port: 9000 });
        sources.osc_status = Some(OscStatus {
            ports: vec![8000],
            error: Some("OSC port 9000: busy".into()),
        });
        sources.check_learning();
        assert_eq!(osc.try_recv().unwrap().unwrap_err(), "OSC port 9000: busy");
    }
}
