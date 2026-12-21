use super::*;
use artnet_protocol::{ArtCommand, Output as ArtDmx};
use sacn::packet::{
    self, AcnRootLayerProtocol, DataPacketDmpLayer, DataPacketFramingLayer, E131RootLayer,
    E131RootLayerData,
};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    net::{SocketAddr, SocketAddrV4, UdpSocket},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Debug)]
pub struct Failure {
    pub output: Output,
    pub error: io::Error,
}

enum Kind {
    Acn {
        cid: Uuid,
        name: String,
        priority: u8,
        dest: Option<SocketAddr>,
    },
    Art {
        dest: SocketAddr,
        broadcast: bool,
    },
}
struct Endpoint {
    kind: Kind,
    first: u16,
    width: usize,
    sequence: u8,
    packet: Vec<u8>,
}
fn wire(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}
impl Endpoint {
    fn open<S>(
        protocol: &Protocol,
        artnet: &mut BTreeMap<SocketAddrV4, Arc<S>>,
        bind: impl FnOnce(SocketAddrV4) -> io::Result<S>,
    ) -> io::Result<(Self, Arc<S>)> {
        let (first, width, kind, socket) = match protocol {
            Protocol::E131 {
                sender_name,
                priority,
                mode,
                bind_address,
                start_universe,
                channels,
                ..
            } => {
                let dest = match mode {
                    E131Mode::Multicast => None,
                    E131Mode::Unicast { destination } => Some(SocketAddr::V4(SocketAddrV4::new(
                        destination.parse().map_err(wire)?,
                        packet::ACN_SDT_MULTICAST_PORT,
                    ))),
                };
                let socket = Arc::new(bind(SocketAddrV4::new(
                    bind_address.parse().map_err(wire)?,
                    0,
                ))?);
                (
                    *start_universe,
                    *channels,
                    Kind::Acn {
                        cid: Uuid::new_v4(),
                        name: sender_name.clone(),
                        priority: *priority as u8,
                        dest,
                    },
                    socket,
                )
            }
            Protocol::ArtNet {
                mode,
                bind_address,
                destination,
                start_universe,
                channels,
                ..
            } => {
                // Several destinations normally share the local Art-Net
                // port. Keep sequence numbers and packet buffers per sender.
                let local = bind_address.parse().map_err(wire)?;
                let socket = match artnet.entry(local) {
                    Entry::Occupied(e) => e.get().clone(),
                    Entry::Vacant(e) => e.insert(Arc::new(bind(local)?)).clone(),
                };
                (
                    *start_universe,
                    *channels,
                    Kind::Art {
                        dest: destination.parse().map_err(wire)?,
                        broadcast: matches!(mode, ArtNetMode::Broadcast),
                    },
                    socket,
                )
            }
            Protocol::Donder { .. } => return Err(invalid("Not a network controller")),
        };
        Ok((
            Self {
                kind,
                first: first as u16,
                width: width as usize,
                sequence: 0,
                packet: Vec::with_capacity(640),
            },
            socket,
        ))
    }
    // Address each universe explicitly. In particular a unicast E1.31
    // stream must also terminate at its configured unicast destination.
    fn transmit(
        &mut self,
        data: &[u8],
        terminate: bool,
        mut send: impl FnMut(&[u8], SocketAddr) -> io::Result<()>,
    ) -> io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        if self.sequence == 0 && matches!(self.kind, Kind::Art { .. }) {
            self.sequence = 1;
        }
        let mut values = [0; 513];
        let mut error = None;
        for (i, chunk) in data.chunks(self.width).enumerate() {
            let universe = self.first + i as u16;
            let destination = match &self.kind {
                Kind::Acn {
                    cid,
                    name,
                    priority,
                    dest,
                } => {
                    values[1..=chunk.len()].copy_from_slice(chunk);
                    let packet = AcnRootLayerProtocol {
                        pdu: E131RootLayer {
                            cid: *cid,
                            data: E131RootLayerData::DataPacket(DataPacketFramingLayer {
                                source_name: name.as_str().into(),
                                priority: *priority,
                                synchronization_address: 0,
                                sequence_number: self.sequence,
                                preview_data: false,
                                stream_terminated: terminate,
                                force_synchronization: false,
                                universe,
                                data: DataPacketDmpLayer {
                                    property_values: (&values[..=chunk.len()]).into(),
                                },
                            }),
                        },
                    };
                    packet.pack_vec(&mut self.packet).map_err(wire)?;
                    if let Some(address) = dest {
                        *address
                    } else {
                        packet::universe_to_ipv4_multicast_addr(universe)
                            .map_err(wire)?
                            .as_socket()
                            .ok_or_else(|| invalid("Invalid multicast address"))?
                    }
                }
                Kind::Art { dest, .. } => {
                    self.packet = ArtCommand::Output(ArtDmx {
                        sequence: self.sequence,
                        port_address: universe.try_into().map_err(wire)?,
                        data: chunk.to_vec().into(),
                        ..Default::default()
                    })
                    .write_to_buffer()
                    .map_err(wire)?;
                    *dest
                }
            };
            if let Err(e) = send(&self.packet, destination) {
                error.get_or_insert(e);
            }
        }
        error.map_or(Ok(()), Err)
    }
}

struct Stream {
    output: Output,
    index: usize,
    endpoint: Endpoint,
    socket: Arc<UdpSocket>,
    slots: Vec<u8>,
}
impl Stream {
    fn send(&mut self, terminate: bool) -> io::Result<()> {
        // Streams sends controllers serially. Set the shared socket's mode
        // for this endpoint, including when sending the final blackout.
        if let Kind::Art { broadcast, .. } = self.endpoint.kind {
            self.socket.set_broadcast(broadcast)?;
        }
        self.endpoint.transmit(&self.slots, terminate, |data, to| {
            self.socket.send_to(data, to).map(|_| ())
        })
    }
}
/// Network streams are explicitly opened. Local Donder ports remain the
/// responsibility of the device connection owner.
pub struct Streams {
    active: Vec<Stream>,
    errors: Vec<Failure>,
}
impl Streams {
    pub fn open(project: &Project, outputs: &[Output]) -> io::Result<Self> {
        Self::selected(project, outputs, |_| true)
    }
    pub(crate) fn selected(
        project: &Project,
        outputs: &[Output],
        include: impl Fn(Output) -> bool,
    ) -> io::Result<Self> {
        let mut active = Vec::new();
        let mut errors = Vec::new();
        let mut artnet = BTreeMap::new();
        for (index, &output) in outputs.iter().enumerate() {
            if !include(output) {
                continue;
            }
            let protocol = controller(project, output)?;
            let (Protocol::ArtNet {
                universes,
                channels,
                ..
            }
            | Protocol::E131 {
                universes,
                channels,
                ..
            }) = protocol
            else {
                continue;
            };
            let len = universes
                .checked_mul(*channels)
                .and_then(|v| usize::try_from(v).ok())
                .filter(|_| (1..=512).contains(channels) && (1..=63999).contains(universes))
                .ok_or_else(|| invalid("Invalid channel capacity"))?;
            match Endpoint::open(protocol, &mut artnet, |address| {
                let socket = UdpSocket::bind(address)?;
                socket.set_nonblocking(true)?;
                Ok(socket)
            }) {
                Ok((endpoint, socket)) => active.push(Stream {
                    index,
                    output,
                    endpoint,
                    socket,
                    slots: vec![0; len],
                }),
                Err(error) => errors.push(Failure { output, error }),
            }
        }
        Ok(Self { active, errors })
    }
    pub fn failures(&mut self) -> Vec<Failure> {
        std::mem::take(&mut self.errors)
    }
    pub fn outputs(&self) -> impl Iterator<Item = Output> + '_ {
        self.active.iter().map(|s| s.output)
    }
    pub fn send(&mut self, frame: &Frame<'_>) -> Vec<Failure> {
        self.modified(frame, |_, _| {})
    }
    pub(crate) fn modified(
        &mut self,
        frame: &Frame<'_>,
        mut process: impl FnMut(Output, &mut [u8]),
    ) -> Vec<Failure> {
        for stream in &mut self.active {
            let output = stream.output;
            let Some(values) = frame
                .ports()
                .nth(stream.index)
                .filter(|v| v.len() == stream.slots.len())
            else {
                self.errors.push(Failure {
                    output,
                    error: invalid("Player and output selection disagree"),
                });
                continue;
            };
            for (v, n) in stream.slots.iter_mut().zip(values) {
                *v = n
            }
            process(output, &mut stream.slots);
            if let Err(error) = stream.send(false) {
                self.errors.push(Failure { output, error });
            }
        }
        self.failures()
    }
    pub fn stop(&mut self) -> Vec<Failure> {
        for mut stream in self.active.drain(..) {
            stream.slots.fill(0);
            let mut result = stream.send(false);
            if matches!(stream.endpoint.kind, Kind::Acn { .. }) {
                for _ in 0..3 {
                    result = result.and(stream.send(true));
                }
            }
            if let Err(error) = result {
                self.errors.push(Failure {
                    output: stream.output,
                    error,
                });
            }
        }
        self.failures()
    }
}
impl Drop for Streams {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(kind: Kind) -> Endpoint {
        Endpoint {
            first: 17,
            width: 3,
            sequence: 255,
            packet: vec![],
            kind,
        }
    }
    #[test]
    fn shared_artnet_bind_keeps_destinations_and_sequences_independent() {
        let protocol = |local: &str, destination: &str, mode| Protocol::ArtNet {
            bind_address: local.into(),
            destination: destination.into(),
            mode,
            start_universe: 0,
            universes: 1,
            channels: 2,
            fseq_channel: None,
            ports: vec![],
        };
        let local = "0.0.0.0:6454";
        let broadcast = protocol(local, "255.255.255.255:6454", ArtNetMode::Broadcast);
        let unicast = protocol(local, "192.0.2.5:6454", ArtNetMode::Unicast);
        let other = protocol("0.0.0.0:6455", "192.0.2.6:6454", ArtNetMode::Unicast);
        let mut sockets = BTreeMap::new();
        let mut bound = Vec::new();
        let mut bind = |addr| {
            assert!(!bound.contains(&addr), "duplicate bind");
            bound.push(addr);
            Ok(addr)
        };
        let (mut a, sa) = Endpoint::open(&broadcast, &mut sockets, &mut bind).unwrap();
        let (mut b, sb) = Endpoint::open(&unicast, &mut sockets, &mut bind).unwrap();
        let (_, sc) = Endpoint::open(&other, &mut sockets, &mut bind).unwrap();
        assert_eq!(bound.len(), 2);
        assert!(Arc::ptr_eq(&sa, &sb));
        assert!(!Arc::ptr_eq(&sa, &sc));
        assert!(matches!(
            a.kind,
            Kind::Art {
                broadcast: true,
                ..
            }
        ));
        assert!(matches!(
            b.kind,
            Kind::Art {
                broadcast: false,
                ..
            }
        ));
        let mut sent = Vec::new();
        let mut send = |data: &[u8], to: SocketAddr| {
            let ArtCommand::Output(packet) = ArtCommand::from_buffer(data).unwrap() else {
                panic!()
            };
            sent.push((to.to_string(), packet.sequence));
            Ok(())
        };
        for endpoint in [&mut a, &mut b] {
            endpoint.transmit(&[1, 2], false, &mut send).unwrap();
        }
        a.transmit(&[0, 0], false, &mut send).unwrap();
        assert_eq!(
            sent,
            [
                ("255.255.255.255:6454".to_owned(), 1),
                ("192.0.2.5:6454".to_owned(), 1),
                ("255.255.255.255:6454".to_owned(), 2),
            ]
        );
    }

    #[test]
    fn termination_and_data_have_the_same_unicast_destination() {
        let addr = "127.0.0.1:5568".parse().unwrap();
        let mut e = endpoint(Kind::Acn {
            cid: Uuid::nil(),
            name: "Test".into(),
            priority: 120,
            dest: Some(addr),
        });
        for stop in [false, true] {
            let mut packets = Vec::new();
            e.transmit(&[1, 2, 3, 4, 5, 6], stop, |data, to| {
                assert_eq!(to, addr);
                let packet = AcnRootLayerProtocol::parse(data).unwrap();
                let E131RootLayerData::DataPacket(p) = packet.pdu.data else {
                    panic!()
                };
                assert_eq!(p.stream_terminated, stop);
                assert_eq!(p.priority, 120);
                packets.push((p.universe, p.data.property_values.to_vec()));
                Ok(())
            })
            .unwrap();
            assert_eq!(packets, [(17, vec![0, 1, 2, 3]), (18, vec![0, 4, 5, 6])]);
        }
    }
    #[test]
    fn artnet_odd_slots_are_padded_and_failed_send_does_not_skip_the_next_universe() {
        let mut e = endpoint(Kind::Art {
            dest: "127.0.0.1:6454".parse().unwrap(),
            broadcast: false,
        });
        let mut seen = Vec::new();
        let result = e.transmit(&[4, 5, 6, 7, 8, 9], false, |data, _| {
            let ArtCommand::Output(packet) = ArtCommand::from_buffer(data).unwrap() else {
                panic!()
            };
            assert_eq!(packet.sequence, 1);
            seen.push(packet.data.as_ref().clone());
            if seen.len() == 1 {
                Err(io::Error::other("Mock send failure"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert_eq!(seen, [vec![4, 5, 6, 0], vec![7, 8, 9, 0]]);
    }
}
