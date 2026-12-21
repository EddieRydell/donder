//! Ordered parent/child pipe protocol. The executable travels as raw bytes once
//! per installation. Display refreshes never transfer lighting frames.
use super::*;
use donder_runtime::{Edge, Event};
use donder_values::{Number, Tick};
use std::io::{BufRead, Write};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreviewAppearance {
    pub background_rgb: [u8; 3],
    pub unlit_rgb: [u8; 3],
    pub window_width: u32,
    pub window_height: u32,
    pub window_min_width: u32,
    pub window_min_height: u32,
    pub canvas_fill_ratio: f32,
    pub minimum_radius_pixels: f32,
}
impl PreviewAppearance {
    pub(super) fn validate(&self) -> Result<()> {
        if self.window_min_width == 0
            || self.window_min_height == 0
            || self.window_width < self.window_min_width
            || self.window_height < self.window_min_height
            || !(0. < self.canvas_fill_ratio && self.canvas_fill_ratio <= 1.)
            || !self.minimum_radius_pixels.is_finite()
            || self.minimum_radius_pixels <= 0.
        {
            return Err("Invalid Preview appearance".into());
        }
        Ok(())
    }
    pub(super) fn style(&self) -> donder_preview::Style {
        donder_preview::Style {
            background: self.background_rgb,
            unlit: self.unlit_rgb,
            minimum_radius: self.minimum_radius_pixels,
        }
    }
    pub(super) fn front(&self, pixels: &[Pixel], size: [u32; 2]) -> Result<donder_preview::Camera> {
        donder_preview::Camera::fit(pixels, size, self.canvas_fill_ratio)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub(super) struct Anchor {
    pub at: u32,
    pub rate: f64,
    pub fps: f64,
    pub window: Option<(crate::audio::PlaybackRange, bool)>,
}
impl Anchor {
    pub(super) fn advance(self, elapsed: f64) -> Tick {
        let time = f64::from(self.at) / 1e6 + elapsed * self.rate;
        let position = self
            .window
            .map_or(time, |(range, looping)| range.bound(time, looping));
        Tick((position * 1e6).round() as u32)
    }
}
#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    tick: u32,
    control: u32,
    note: Option<u8>,
    pressed: Option<bool>,
    value: f32,
}
impl From<&Event> for Change {
    fn from(e: &Event) -> Self {
        Self {
            tick: e.tick.0,
            control: e.control,
            note: e.note,
            pressed: match e.edge {
                Edge::Move => None,
                Edge::Press => Some(true),
                Edge::Release => Some(false),
            },
            value: e.value.get().expect("admitted input"),
        }
    }
}
impl From<Change> for Event {
    fn from(c: Change) -> Self {
        Self {
            tick: Tick(c.tick),
            control: c.control,
            note: c.note,
            edge: match c.pressed {
                None => Edge::Move,
                Some(true) => Edge::Press,
                Some(false) => Edge::Release,
            },
            value: Number::new(c.value),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Message {
    Open(PreviewAppearance),
    Clear,
    FocusPreview,
    ReturnIfFocused,
    Install {
        length: usize,
        geometry: Vec<([f32; 3], f32)>,
    },
    Playback {
        anchor: Anchor,
        reset: bool,
        events: Vec<Change>,
    },
}
pub(super) struct Packet {
    pub message: Message,
    pub image: Arc<[u8]>,
}
impl From<Message> for Packet {
    fn from(message: Message) -> Self {
        Self {
            message,
            image: Arc::default(),
        }
    }
}
impl Packet {
    pub(super) fn send(&self, out: &mut impl Write) -> std::io::Result<()> {
        serde_json::to_writer(&mut *out, &self.message)?;
        out.write_all(b"\n")?;
        out.write_all(&self.image)?;
        out.flush()
    }
    pub(super) fn read(input: &mut impl BufRead) -> std::io::Result<Option<Self>> {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 {
            return Ok(None);
        }
        let message = serde_json::from_str(&header)?;
        let mut image = Vec::new();
        if let Message::Install { length, .. } = &message {
            image
                .try_reserve_exact(*length)
                .map_err(std::io::Error::other)?;
            image.resize(*length, 0);
            input.read_exact(&mut image)?;
        }
        Ok(Some(Self {
            message,
            image: image.into(),
        }))
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Reply {
    Key(String, bool),
    FocusEditor,
    Release,
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_images_events_and_anchors_share_one_ordered_pipe() {
        let image: Arc<[u8]> = Arc::from([10, 0, 13, 255, 9]);
        let install = Packet {
            message: Message::Install {
                length: image.len(),
                geometry: vec![([0., 0., 0.], 0.012)],
            },
            image: image.clone(),
        };
        let events = [Edge::Press, Edge::Move, Edge::Release].map(|edge| Event {
            tick: Tick(12),
            control: 5,
            note: Some(9),
            edge,
            value: Number::new(0.487_123_7),
        });
        let anchor = Anchor {
            at: 500_000,
            rate: 1.25,
            fps: 60.,
            window: Some((
                crate::audio::PlaybackRange {
                    start_seconds: 0.5,
                    end_seconds: 1.,
                },
                true,
            )),
        };
        let playback = Packet::from(Message::Playback {
            anchor,
            reset: true,
            events: events.iter().map(Change::from).collect(),
        });
        let mut bytes = vec![];
        install.send(&mut bytes).unwrap();
        playback.send(&mut bytes).unwrap();
        let mut stream = bytes.as_slice();
        assert_eq!(Packet::read(&mut stream).unwrap().unwrap().image, image);
        let Message::Playback {
            anchor: got,
            reset: true,
            events: changes,
        } = Packet::read(&mut stream).unwrap().unwrap().message
        else {
            panic!()
        };
        assert_eq!(got.advance(0.2), Tick(750_000));
        assert_eq!(got.advance(0.6), Tick(750_000));
        assert_eq!(changes.len(), events.len());
        for (change, event) in changes.into_iter().zip(events) {
            let got = Event::from(change);
            assert_eq!(
                (got.edge, got.tick, got.control, got.note, got.value),
                (
                    event.edge,
                    event.tick,
                    event.control,
                    event.note,
                    event.value
                )
            );
        }
        assert!(Packet::read(&mut stream).unwrap().is_none());
        assert!(Packet::read(&mut &bytes[..10]).is_err());
    }
}
