use super::{Net, Shared, micros, wire};
use embassy_net::{
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, with_timeout};
use embedded_io_async::{Read, Write};
use wire::console::{ACK, BYTES, Message, PORT};

#[embassy_executor::task]
pub(super) async fn clock(stack: Net, boot: u32) {
    let mut rx = [0; 96];
    let mut tx = [0; 96];
    let mut incoming = [PacketMetadata::EMPTY; 2];
    let mut outgoing = [PacketMetadata::EMPTY; 2];
    let mut socket = UdpSocket::new(stack, &mut incoming, &mut rx, &mut outgoing, &mut tx);
    socket.bind(wire::HTTP_PORT).unwrap();
    let mut packet = [0; 12];
    loop {
        if let Ok((len, peer)) = socket.recv_from(&mut packet).await {
            let received = micros();
            if let Some(reply) = wire::clock::reply(&packet[..len], boot, received, micros()) {
                let _ = socket.send_to(&reply, peer).await;
            }
        }
    }
}

#[embassy_executor::task]
pub(super) async fn console(stack: Net, playback: &'static Shared) {
    const TIMEOUT: Duration = Duration::from_secs(6);
    let mut rx = [0; 256];
    let mut tx = [0; 64];
    let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
    socket.set_nagle_enabled(false);
    socket.set_timeout(Some(TIMEOUT));
    let mut bytes = [0; BYTES];
    loop {
        if socket.accept(PORT).await.is_ok() {
            while let Ok(Ok(())) = with_timeout(TIMEOUT, socket.read_exact(&mut bytes)).await {
                let Some(message) = Message::decode(&bytes) else {
                    break;
                };
                if playback.lock().await.input(message, micros()).is_err() {
                    break;
                }
                if socket.write_all(&[ACK]).await.is_err() {
                    break;
                }
            }
            playback.lock().await.disconnected(micros());
        }
        socket.abort();
    }
}
