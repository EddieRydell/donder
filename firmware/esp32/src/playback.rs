//! A single owner alternates between mutable transfer storage and an
//! admitted, read-only image with a disjoint mutable playback workspace.
use crate::transport::Timeline;
use core::{fmt, ptr::NonNull};
use donder_device_protocol::{
    Control, Image, Mode, Transport,
    console::{Edge, Message},
    delta,
};
use donder_machine::{CLASSIC_REGION, DeviceLimit, Executable};
use donder_runtime::{Event, Frame, Player};
use donder_values::{Number, Tick};

pub const REGION_WORDS: usize = CLASSIC_REGION as usize / 4;
type Region = [u32; REGION_WORDS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Conflict,
    Clock,
    Range,
    Input,
    Delta,
    Length,
    Image(donder_machine::Error),
    Limit(DeviceLimit),
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => f.write_str("The loaded show does not match the request"),
            Self::Clock => f.write_str("Stale clock, command order or scheduling deadline"),
            Self::Range => f.write_str("Invalid transport range or speed"),
            Self::Input => f.write_str("Invalid or out-of-order console input"),
            Self::Delta => f.write_str("Invalid show delta or final identity"),
            Self::Length => write!(
                f,
                "Expected a nonempty word-aligned show up to {CLASSIC_REGION} bytes"
            ),
            Self::Image(e) => write!(f, "Incompatible or corrupt show ({e:?})"),
            Self::Limit(DeviceLimit::Memory {
                image,
                workspace,
                available,
                parts,
            }) => write!(
                f,
                "Show requires {} bytes, {available} available. Largest parts {:?}",
                image + workspace,
                parts.largest()
            ),
            Self::Limit(DeviceLimit::Outputs { count }) => write!(
                f,
                "Show uses {count} ports, {} available",
                donder_machine::CLASSIC_PORTS
            ),
            Self::Limit(DeviceLimit::Port { index, bytes }) => write!(
                f,
                "Output {} needs {bytes} bytes. Expected up to {} RGB pixels",
                index + 1,
                donder_machine::CLASSIC_PIXELS_PER_PORT
            ),
            Self::Limit(DeviceLimit::Rate { requested, maximum }) => write!(
                f,
                "Show requests {requested} fps, output allows {maximum} fps"
            ),
        }
    }
}

struct Active<'a> {
    image: Image,
    rate: u32,
    minimum: u32,
    player: Player<&'a [u8], &'a mut [u32]>,
    last: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Closed,
    Replaying,
    Live,
}

pub struct Playback<'a> {
    boot: u32,
    ram: NonNull<Region>,
    active: Option<Active<'a>>,
    timeline: Timeline,
    stream: Stream,
}

// SAFETY: the region is exclusively borrowed by Playback for 'a. Moving
// the owner across cores does not move the underlying memory or alias it.
unsafe impl Send for Playback<'_> {}

pub struct Upload<'p, 'a> {
    owner: &'p mut Playback<'a>,
    length: usize,
}

impl Upload<'_, '_> {
    pub fn buffer(&mut self) -> &mut [u8] {
        &mut self.owner.storage()[..self.length]
    }
    /// Call only after a complete read of the requested buffer. Dropping
    /// an unfinished request cannot activate the partially received bytes.
    pub fn finish(self) -> Result<(), Rejection> {
        self.owner.activate(self.length, None)
    }
}

impl<'a> Playback<'a> {
    pub fn new(region: &'a mut Region, boot: u32) -> Self {
        Self {
            boot,
            ram: NonNull::from(region),
            active: None,
            timeline: Timeline::default(),
            stream: Stream::Closed,
        }
    }

    fn image(&self) -> Option<Image> {
        self.active.as_ref().map(|a| a.image)
    }

    fn storage(&mut self) -> &mut [u8] {
        // All previously admitted references end before the first write.
        self.active = None;
        self.stream = Stream::Closed;
        // SAFETY: the only other accessor is activate, which requires
        // exclusive access to the owner. All u32 bit patterns are valid.
        unsafe {
            core::slice::from_raw_parts_mut(self.ram.as_ptr().cast(), CLASSIC_REGION as usize)
        }
    }

    fn activate(&mut self, length: usize, target: Option<Image>) -> Result<(), Rejection> {
        assert!(self.active.is_none());
        // SAFETY: the previous player was dropped in storage. The upload's
        // mutable view is no longer borrowed. Keep both disjoint slices
        // private and invalidate them together before reusing RAM.
        let (words, workspace) = unsafe { self.ram.as_mut() }.split_at_mut(length / 4);
        // SAFETY: a word-aligned range of initialized u32s can be read as bytes.
        let data = unsafe { core::slice::from_raw_parts(words.as_ptr().cast::<u8>(), length) };
        let program = Executable::open(data).map_err(Rejection::Image)?;
        let layout = program.layout();
        layout.check_classic().map_err(Rejection::Limit)?;
        let image = Image {
            id: program.identity(),
            bytes: layout.image_bytes(),
        };
        if target.is_some_and(|expected| image != expected) {
            return Err(Rejection::Delta);
        }
        let longest = program
            .ports()
            .map(|p| p.len() as u32 / 3)
            .max()
            .unwrap_or_default();
        self.timeline.invalidate();
        self.active = Some(Active {
            minimum: donder_machine::classic_latch_micros(longest),
            image,
            rate: layout.rate().get(),
            last: 0,
            player: Player::in_place(program, workspace).map_err(Rejection::Image)?,
        });
        Ok(())
    }

    pub fn begin_upload(&mut self, length: usize) -> Result<Upload<'_, 'a>, Rejection> {
        self.stop();
        let ram = self.storage();
        if length == 0 || !length.is_multiple_of(4) || length > ram.len() {
            return Err(Rejection::Length);
        }
        ram[..length].fill(0);
        Ok(Upload {
            owner: self,
            length,
        })
    }

    pub fn patch(&mut self, bytes: &[u8]) -> Result<(), Rejection> {
        let current = self.image().ok_or(Rejection::Conflict)?;
        let patch = delta::Patch::parse(current, bytes).map_err(|e| match e {
            delta::Error::Base => Rejection::Conflict,
            _ => Rejection::Delta,
        })?;
        let target = patch.target();
        if target.bytes == 0 || target.bytes > CLASSIC_REGION {
            return Err(Rejection::Length);
        }
        let result = patch
            .apply(self.storage())
            .map_err(|_| Rejection::Delta)
            .and_then(|()| self.activate(target.bytes as usize, Some(target)));
        if result.is_err() {
            self.stop();
        }
        result
    }

    pub fn transport(&mut self, now: u64) -> Transport {
        self.timeline.status(self.image(), now)
    }
    pub fn control(&mut self, request: Control, now: u64) -> Result<(), Rejection> {
        self.timeline.accept(self.boot, self.image(), request, now)
    }
    pub fn stop(&mut self) {
        self.timeline.stop();
        self.stream = Stream::Closed;
        if let Some(active) = self.active.as_mut() {
            active.player.reset();
            active.last = 0;
        }
    }
    /// Rational microseconds per frame. Fractional frame rates keep their phase.
    pub fn cadence(&self) -> (u64, u64) {
        self.active.as_ref().map_or((1_000_000, 30), |a| {
            self.timeline.cadence(a.rate, a.minimum)
        })
    }
    pub fn generation(&self) -> u32 {
        self.timeline.generation
    }
    pub fn deadline(&self) -> Option<u64> {
        self.timeline.deadline()
    }
    pub fn frame(&mut self, now: u64) -> Option<Frame<'_>> {
        let state = self.transport(now);
        let active = self.active.as_mut()?;
        if state.mode == Mode::Stopped
            || self.stream == Stream::Replaying
            || state.position < active.last
        {
            return None;
        }
        Some(active.player.render(Tick(state.position)))
    }
    pub fn frame_crc(&mut self, tick: u32) -> Result<u32, Rejection> {
        let active = self.active.as_mut().ok_or(Rejection::Conflict)?;
        let frame = active.player.render(Tick(tick));
        let mut crc = crc32fast::Hasher::new();
        for port in frame.ports() {
            for byte in port {
                crc.update(&[byte]);
            }
        }
        Ok(crc.finalize())
    }
    pub fn input(&mut self, msg: Message, now: u64) -> Result<(), Rejection> {
        let position = self.transport(now).position;
        let active = self.active.as_mut().ok_or(Rejection::Conflict)?;
        let (i, tick) = match msg {
            Message::Reset => {
                self.stream = Stream::Replaying;
                self.timeline.invalidate();
                active.last = 0;
                active.player.reset();
                return Ok(());
            }
            Message::Ready if self.stream == Stream::Replaying => {
                self.stream = Stream::Live;
                self.timeline.invalidate();
                return Ok(());
            }
            Message::KeepAlive if self.stream != Stream::Closed => return Ok(()),
            Message::Replayed(i) if self.stream == Stream::Replaying => (i, i.tick),
            Message::Live(i) if self.stream == Stream::Live => (i, position.max(active.last)),
            _ => return Err(Rejection::Input),
        };
        let edge = match i.edge {
            Edge::Press => donder_runtime::Edge::Press,
            Edge::Release => donder_runtime::Edge::Release,
            Edge::Move => donder_runtime::Edge::Move,
        };
        active
            .player
            .apply(Event {
                tick: Tick(tick),
                control: i.control.into(),
                note: i.note,
                edge,
                value: Number::new(i.value),
            })
            .map_err(|_| Rejection::Input)?;
        active.last = tick;
        Ok(())
    }
    pub fn disconnected(&mut self, now: u64) {
        let tick = self.transport(now).position;
        if let Some(a) = self.active.as_mut() {
            if self.stream == Stream::Live {
                a.last = a.last.max(tick);
                a.player
                    .release_inputs(Tick(a.last))
                    .expect("monotonic input release");
            } else if self.stream == Stream::Replaying {
                // A prefix cut short is not a usable console state.
                self.stop();
            }
        }
        self.stream = Stream::Closed;
    }
}
