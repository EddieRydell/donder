use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU32;

use ddp_rs::protocol::{FrameBuilder, ID, MAX_DATA_LENGTH, PixelConfig};
use donder_model::ControllerId;

use crate::{OutputError, OutputFrame, socket_error};

/// Sends a controller's channels to an FPP player as DDP, at the channels
/// FSEQ files place them on. DDP names channels, not universes, so the player
/// needs no map of the project's controllers.
pub(crate) struct PlayerSender {
    id: ControllerId,
    socket: UdpSocket,
    player: SocketAddr,
    /// The controller's first channel on the player, from 0.
    offset: u32,
    channels: usize,
    frames: FrameBuilder,
}

impl PlayerSender {
    pub(crate) fn open(
        id: ControllerId,
        player: SocketAddr,
        fseq_channel: NonZeroU32,
        channels: u32,
    ) -> Result<Self, OutputError> {
        let local = match player {
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
        };
        let socket = UdpSocket::bind(local).map_err(|error| {
            socket_error(
                id,
                format_args!("could not open a socket to reach the player at {player}"),
                error,
            )
        })?;
        Ok(Self {
            id,
            socket,
            player,
            offset: fseq_channel.get() - 1,
            channels: channels as usize,
            frames: FrameBuilder::new(PixelConfig::default(), ID::Default),
        })
    }

    pub(crate) fn send<'a>(
        &mut self,
        frames: impl IntoIterator<Item = &'a OutputFrame>,
    ) -> Result<(), OutputError> {
        for frame in frames {
            self.write(&frame.slots)?;
        }
        Ok(())
    }

    pub(crate) fn blackout(&mut self) -> Result<(), OutputError> {
        self.write(&vec![0; self.channels])
    }

    /// One frame of the controller's channels, as many packets as it takes.
    fn write(&mut self, slots: &[u8]) -> Result<(), OutputError> {
        // A header of up to 14 bytes, then the data of one packet.
        let mut packet = [0u8; 14 + MAX_DATA_LENGTH];
        let (id, socket, player) = (self.id, &self.socket, self.player);
        self.frames
            .for_each_frame(slots, self.offset, &mut packet, |bytes| {
                socket.send_to(bytes, player).map(drop).map_err(|error| {
                    socket_error(
                        id,
                        format_args!("could not send to the player at {player}"),
                        error,
                    )
                })
            })
    }
}
