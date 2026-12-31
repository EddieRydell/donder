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

#[cfg(not(target_arch = "wasm32"))]
mod artnet;
#[cfg(not(target_arch = "wasm32"))]
mod e131;
mod fseq;
mod test_pattern;

use donder_model::ControllerId;
#[cfg(not(target_arch = "wasm32"))]
use donder_model::{Controller, ControllerProtocol};

#[cfg(not(target_arch = "wasm32"))]
use artnet::ArtNetSender;
#[cfg(not(target_arch = "wasm32"))]
use e131::E131Sender;
#[cfg(not(target_arch = "wasm32"))]
pub use fseq::{
    EncodedFseq, FseqPackedTail, encode_fseq, encode_fseq_blocks, encode_fseq_packed,
    encode_fseq_packed_detached,
};
pub use fseq::{FseqError, FseqStep, FseqStream, setup_fseq_channel};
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
}

impl std::fmt::Display for OutputError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Socket { message, .. } | Self::Codec { message, .. } => {
                formatter.write_str(message)
            }
        }
    }
}

/// A controller's network failure: what it could not do, naming the address
/// when there is one, and why.
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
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

#[cfg(not(target_arch = "wasm32"))]
enum ControllerSender {
    E131(E131Sender),
    ArtNet(ArtNetSender),
}

#[cfg(not(target_arch = "wasm32"))]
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

    fn send<'a>(
        &mut self,
        frames: impl IntoIterator<Item = &'a OutputFrame>,
    ) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.send(frames),
            Self::ArtNet(sender) => sender.send(frames),
        }
    }

    fn blackout(&mut self) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.blackout(),
            Self::ArtNet(sender) => sender.blackout(),
        }
    }

    fn terminate(&mut self) -> Result<(), OutputError> {
        match self {
            Self::E131(sender) => sender.terminate(),
            Self::ArtNet(_) => Ok(()),
        }
    }
}

/// Senders to controllers, each sending the frames prepared for that very
/// controller: a frame's channels are its controller's.
#[cfg(not(target_arch = "wasm32"))]
pub struct OutputTransports {
    senders: Vec<(ControllerId, ControllerSender)>,
}

#[cfg(not(target_arch = "wasm32"))]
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

    /// Send frames prepared for the controllers the transports opened.
    pub fn send(&mut self, frames: &[OutputFrame]) -> Result<(), OutputError> {
        let mut first_error = None;
        for (id, sender) in &mut self.senders {
            if let Err(error) = sender.send(frames.iter().filter(|frame| &frame.controller == id))
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        first_error.map_or(Ok(()), Err)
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
