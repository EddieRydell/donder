//! Fixed-size ordered TCP messages. A connection starts with Reset followed
//! by its event prefix. ACK is written only once an input is applied.
pub const PORT: u16 = 81;
pub const ACK: u8 = 6;
pub const BYTES: usize = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Edge {
    Press,
    Release,
    Move,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Input {
    pub tick: u32,
    pub control: u16,
    pub edge: Edge,
    pub note: Option<u8>,
    pub value: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Message {
    Replayed(Input),
    Live(Input),
    KeepAlive,
    Reset,
    Ready,
}

impl Message {
    pub fn encode(self) -> Option<[u8; BYTES]> {
        let mut bytes = [0; BYTES];
        bytes[0] = match self {
            Self::Replayed(_) => 0,
            Self::Live(_) => 1,
            Self::KeepAlive => 2,
            Self::Reset => 3,
            Self::Ready => 4,
        };
        if let Self::Replayed(i) | Self::Live(i) = self {
            if i.note.is_some_and(|v| v > 127) || !(0.0..=1.0).contains(&i.value) {
                return None;
            }
            bytes[1..5].copy_from_slice(&i.tick.to_le_bytes());
            bytes[5..7].copy_from_slice(&i.control.to_le_bytes());
            bytes[7] = i.edge as u8;
            bytes[8] = i.note.unwrap_or(255);
            bytes[9..].copy_from_slice(&i.value.to_le_bytes());
        }
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; BYTES] = bytes.try_into().ok()?;
        let result = match bytes[0] {
            kind @ (0 | 1) => {
                let input = Input {
                    tick: u32::from_le_bytes(bytes[1..5].try_into().ok()?),
                    control: u16::from_le_bytes(bytes[5..7].try_into().ok()?),
                    edge: *[Edge::Press, Edge::Release, Edge::Move].get(bytes[7] as usize)?,
                    note: (bytes[8] != 255).then_some(bytes[8]),
                    value: f32::from_le_bytes(bytes[9..].try_into().ok()?),
                };
                if kind == 0 {
                    Self::Replayed(input)
                } else {
                    Self::Live(input)
                }
            }
            2 => Self::KeepAlive,
            3 => Self::Reset,
            4 => Self::Ready,
            _ => return None,
        };
        (result.encode()?.as_slice() == bytes).then_some(result)
    }
}

#[test]
fn ordered_input_round_trip_and_validation() {
    let mut b = Message::Live(Input {
        tick: 17,
        control: 521,
        note: Some(71),
        edge: Edge::Release,
        value: 0.5,
    })
    .encode()
    .unwrap();
    assert_eq!(&b[..9], &[1, 17, 0, 0, 0, 9, 2, 1, 71]);
    for message in [
        Message::KeepAlive,
        Message::Reset,
        Message::decode(&b).unwrap(),
    ] {
        assert_eq!(Message::decode(&message.encode().unwrap()), Some(message));
    }
    assert!(Message::decode(&b[..12]).is_none());
    for (i, value) in [(0, 3), (7, 9), (8, 254), (12, 127)] {
        let original = b[i];
        b[i] = value;
        assert!(Message::decode(&b).is_none());
        b[i] = original;
    }
}
