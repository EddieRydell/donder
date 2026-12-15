#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

mod artnet;
mod capture_code;
mod ddp;
mod e131;
mod fseq;
mod test_pattern;

use std::net::SocketAddr;

use donder_model::{Controller, ControllerId, ControllerProtocol};

use artnet::ArtNetSender;
pub use capture_code::{CAPTURE_SLOT_SECONDS, CaptureCode, CaptureSlot};
use ddp::PlayerSender;
use e131::E131Sender;
pub use fseq::{FseqError, FseqStep, encode_fseq, setup_fseq_channel};
pub use test_pattern::{OutputTest, TestError, TestPattern, TestSelection};

/// An E1.31 or Art-Net controller's channels across all its universes,
/// ready for network transport, which sends each universe's share.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputFrame {
    pub controller: ControllerId,
    pub slots: Vec<u8>,
}

impl AsMut<[u8]> for OutputFrame {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.slots
    }
}

#[derive(Debug)]
pub enum OutputError {
    Socket {
        controller: ControllerId,
        message: String,
    },
    Codec {
        controller: ControllerId,
        message: String,
    },
    /// A controller a player has no place for.
    Unplaced { controller: ControllerId },
}

/// The port an FPP player's Comet plugin takes live output on, unless it is
/// set otherwise there.
pub const PLAYER_PORT: u16 = 6455;

impl std::fmt::Display for OutputError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Socket { message, .. } | Self::Codec { message, .. } => {
                formatter.write_str(message)
            }
            Self::Unplaced { .. } => formatter.write_str(
                "a controller has no FSEQ channel, which is where a player places its light",
            ),
        }
    }
}

/// A controller's network failure: what it could not do, naming the address
/// when there is one, and why.
fn socket_error(
    controller: ControllerId,
    action: impl std::fmt::Display,
    error: impl std::fmt::Display,
) -> OutputError {
    OutputError::Socket {
        controller,
        message: format!("{action}: {error}"),
    }
}

/// A controller's packet that could not be encoded, and why.
fn codec_error(
    controller: ControllerId,
    action: impl std::fmt::Display,
    error: impl std::fmt::Display,
) -> OutputError {
    OutputError::Codec {
        controller,
        message: format!("{action}: {error}"),
    }
}

enum ControllerSender {
    E131(E131Sender),
    ArtNet(ArtNetSender),
    Player(PlayerSender),
}

impl ControllerSender {
    /// A sender to an E1.31 or Art-Net controller; Donder controllers play
    /// uploaded shows and are not streamed.
    fn open(id: ControllerId, controller: &Controller) -> Option<Result<Self, OutputError>> {
        Some(match &controller.protocol {
            ControllerProtocol::E131(config) => E131Sender::open(id, config).map(Self::E131),
            ControllerProtocol::ArtNet(config) => ArtNetSender::open(id, config).map(Self::ArtNet),
            ControllerProtocol::Donder(_) => return None,
        })
    }

    /// A sender of an E1.31 or Art-Net controller's channels to an FPP player
    /// instead of the controller. A controller without an FSEQ channel has no
    /// place on a player.
    fn open_through_player(
        player: SocketAddr,
        id: ControllerId,
        controller: &Controller,
    ) -> Option<Result<Self, OutputError>> {
        let universes = controller.universes()?;
        Some(match controller.fseq_channel() {
            Some(channel) => {
                PlayerSender::open(id, player, channel, universes.channel_count()).map(Self::Player)
            }
            None => Err(OutputError::Unplaced { controller: id }),
        })
    }

    fn send<'a>(
        &mut self,
        frames: impl IntoIterator<Item = &'a OutputFrame>,
    ) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.send(frames),
            Self::ArtNet(sender) => sender.send(frames),
            Self::Player(sender) => sender.send(frames),
        }
    }

    fn blackout(&mut self) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.blackout(),
            Self::ArtNet(sender) => sender.blackout(),
            Self::Player(sender) => sender.blackout(),
        }
    }

    fn terminate(&mut self) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.terminate(),
            Self::ArtNet(_) | Self::Player(_) => Ok(()),
        }
    }
}

/// Senders to controllers, each sending the frames prepared for that very
/// controller: a frame's channels are its controller's.
pub struct OutputTransports {
    senders: Vec<(ControllerId, ControllerSender)>,
}

impl OutputTransports {
    /// Senders to the E1.31 and Art-Net controllers among `controllers`:
    /// the controllers the frames to send are prepared for.
    pub fn open<'a>(
        controllers: impl IntoIterator<Item = (ControllerId, &'a Controller)>,
    ) -> Result<Self, OutputError> {
        let senders = controllers
            .into_iter()
            .filter_map(|(id, controller)| {
                ControllerSender::open(id, controller).map(|sender| Ok((id, sender?)))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { senders })
    }

    /// Senders that carry the E1.31 and Art-Net controllers' frames to the
    /// FPP player at `player` in place of the controllers themselves. The
    /// player's Comet plugin blends them into what the player sends, by the
    /// higher value of each channel, so a sequence it plays is added to and
    /// not replaced.
    pub fn open_through_player<'a>(
        player: SocketAddr,
        controllers: impl IntoIterator<Item = (ControllerId, &'a Controller)>,
    ) -> Result<Self, OutputError> {
        let senders = controllers
            .into_iter()
            .filter_map(|(id, controller)| {
                ControllerSender::open_through_player(player, id, controller)
                    .map(|sender| Ok((id, sender?)))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { senders })
    }

    /// Send frames prepared for the controllers the transports opened.
    pub fn send(&mut self, frames: &[OutputFrame]) -> Result<(), OutputError> {
        for (id, sender) in &mut self.senders {
            sender.send(frames.iter().filter(|frame| &frame.controller == id))?;
        }
        Ok(())
    }

    pub fn blackout_and_terminate(&mut self) -> Result<(), OutputError> {
        let mut first_error = None;
        for (_, sender) in &mut self.senders {
            let blackout = sender.blackout();
            let termination = sender.terminate();
            if let Err(error) = blackout.and(termination)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}
