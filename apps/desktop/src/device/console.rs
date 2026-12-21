//! Console inputs are ordered data, independent of replaceable transport requests.
use super::{Result, schedule::now};
use donder_device_protocol::console::{self, Edge, Input, Message};
use donder_runtime::Event;
use std::{
    io::{Read, Write},
    net::{SocketAddrV4, TcpStream},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::Duration,
};

fn input(event: Event) -> Result<Input> {
    Ok(Input {
        tick: event.tick.0,
        control: event
            .control
            .try_into()
            .map_err(|_| "Console control exceeds the wire format")?,
        note: event.note,
        value: event.value.get().ok_or("Missing console value")?,
        edge: match event.edge {
            donder_runtime::Edge::Move => Edge::Move,
            donder_runtime::Edge::Press => Edge::Press,
            donder_runtime::Edge::Release => Edge::Release,
        },
    })
}

fn send(stream: &mut (impl Read + Write), message: Message) -> Result<()> {
    let packet = message.encode().ok_or("Invalid console message")?;
    stream.write_all(&packet).map_err(|e| e.to_string())?;
    let mut ack = [0];
    stream.read_exact(&mut ack).map_err(|e| e.to_string())?;
    if ack != [console::ACK] {
        return Err("Controller rejected a console message".into());
    }
    Ok(())
}

fn replay(stream: &mut (impl Read + Write), events: &[Event]) -> Result<()> {
    send(stream, Message::Reset)?;
    for &event in events {
        send(stream, Message::Replayed(input(event)?))?;
    }
    send(stream, Message::Ready)
}

pub(super) struct Feed {
    sender: Sender<Event>,
    errors: Receiver<String>,
    cursor: usize,
    socket: TcpStream,
}

impl Drop for Feed {
    fn drop(&mut self) {
        // Interrupt blocked writes and reads, including any queued input.
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

impl Feed {
    pub(super) fn open(endpoint: SocketAddrV4, prefix: Vec<Event>, deadline: u64) -> Result<Self> {
        let address = SocketAddrV4::new(*endpoint.ip(), console::PORT);
        let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_secs(1))
            .map_err(|e| format!("Console input: {e}"))?;
        let timeout = Some(Duration::from_secs(6));
        stream
            .set_nodelay(true)
            .and_then(|()| stream.set_read_timeout(timeout))
            .and_then(|()| stream.set_write_timeout(timeout))
            .map_err(|e| e.to_string())?;
        let cursor = prefix.len();
        let socket = stream.try_clone().map_err(|e| e.to_string())?;
        let (sender, events) = mpsc::channel();
        let (failed, errors) = mpsc::channel();
        std::thread::Builder::new()
            .name("Donder console inputs".into())
            .spawn(move || {
                // A long history must not occupy the replaceable scheduling
                // lane. This connection owns the prefix followed by its queue.
                if let Err(error) = replay(&mut stream, &prefix) {
                    let _ = failed.send(error);
                    return;
                }
                drop(prefix);
                // No Live messages until the scheduled performance starts.
                std::thread::sleep(Duration::from_micros(deadline.saturating_sub(now())));
                loop {
                    let message = match events.recv_timeout(Duration::from_secs(1)) {
                        Ok(event) => input(event).map(Message::Live),
                        Err(RecvTimeoutError::Timeout) => Ok(Message::KeepAlive),
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    if let Err(error) = message.and_then(|m| send(&mut stream, m)) {
                        let _ = failed.send(error);
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            sender,
            errors,
            cursor,
            socket,
        })
    }

    pub(super) fn pump(&mut self, events: &[Event]) -> Result<()> {
        match self.errors.try_recv() {
            Ok(message) => return Err(message),
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err("Console input disconnected".into());
            }
            Err(mpsc::TryRecvError::Empty) => (),
        }
        for &event in events
            .get(self.cursor..)
            .ok_or("Console input history changed")?
        {
            self.sender
                .send(event)
                .map_err(|_| "Console input disconnected")?;
            self.cursor += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use donder_values::{Number, Tick};

    struct Mock(Vec<u8>, u8);
    impl Read for Mock {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            bytes[0] = self.1;
            Ok(1)
        }
    }
    impl Write for Mock {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn acknowledged_rejoin_preserves_edge_order_and_equal_times() {
        let first = Event {
            tick: Tick(73),
            control: 17,
            note: Some(61),
            edge: donder_runtime::Edge::Press,
            value: Number::new(1.),
        };
        let last = Event {
            edge: donder_runtime::Edge::Release,
            ..first
        };
        let mut socket = Mock(vec![], console::ACK);
        replay(&mut socket, &[first, last]).unwrap();
        send(&mut socket, Message::Live(input(first).unwrap())).unwrap();
        send(&mut socket, Message::KeepAlive).unwrap();
        assert_eq!(
            socket
                .0
                .as_chunks::<{ console::BYTES }>()
                .0
                .iter()
                .map(|p| Message::decode(p).unwrap())
                .collect::<Vec<_>>(),
            vec![
                Message::Reset,
                Message::Replayed(input(first).unwrap()),
                Message::Replayed(input(last).unwrap()),
                Message::Ready,
                Message::Live(input(first).unwrap()),
                Message::KeepAlive
            ]
        );
        socket.1 = 0;
        assert!(replay(&mut socket, &[first]).is_err());
        assert_eq!(socket.0.len(), 7 * console::BYTES);
        assert!(
            input(Event {
                control: 65536,
                ..first
            })
            .is_err()
        );
    }
}
