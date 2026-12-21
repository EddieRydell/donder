use super::{AP, Net, Network, Settings, wire};
use core::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use edge_dhcp::{
    io::{self, DEFAULT_SERVER_PORT},
    server::{Server, ServerOptions},
};
use edge_mdns::{
    HostAnswersMdnsHandler, MdnsHandler, MdnsRequest, MdnsResponse,
    domain::base::Ttl,
    host::{Host, Service, ServiceAnswers},
    io::{IP_BROADCAST_ADDR, PORT},
};
use edge_nal::UdpBind;
use edge_nal_embassy::{Udp, UdpBuffers};
use embassy_net::{
    IpEndpoint,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Instant, Timer, with_deadline};
use static_cell::StaticCell;

#[embassy_executor::task]
pub(super) async fn dhcp(stack: Net) {
    type Buffers = UdpBuffers<1, 600, 900, 2>;
    #[esp_hal::ram(unstable(rtc_fast))]
    static POOL: StaticCell<Buffers> = StaticCell::new();
    #[esp_hal::ram(unstable(rtc_fast))]
    static PACKET: StaticCell<[u8; 900]> = StaticCell::new();

    let packet = PACKET.init_with(|| [0; 900]);
    let unbound = Udp::new(stack, POOL.init_with(Buffers::new));
    let mut socket = unbound
        .bind(SocketAddr::from((
            Ipv4Addr::UNSPECIFIED,
            DEFAULT_SERVER_PORT,
        )))
        .await
        .unwrap();
    let mut leases = Server::<_, 8>::new(|| Instant::now().as_secs(), AP);
    // This link provides no upstream route.
    let options = ServerOptions::new(AP, None);
    loop {
        let _ = io::server::run(&mut leases, &options, &mut socket, packet).await;
        Timer::after_millis(100).await;
    }
}

struct Buffers {
    incoming: [PacketMetadata; 2],
    outgoing: [PacketMetadata; 2],
    rx: [u8; 1400],
    tx: [u8; 900],
    request: [u8; 1400],
    reply: [u8; 900],
}

#[embassy_executor::task]
pub(super) async fn advertise(stack: Net, mode: Network, settings: Settings) {
    #[esp_hal::ram(unstable(rtc_fast))]
    static BUFFERS: StaticCell<Buffers> = StaticCell::new();
    let buffers = BUFFERS.init_with(|| Buffers {
        incoming: [PacketMetadata::EMPTY; 2],
        outgoing: [PacketMetadata::EMPTY; 2],
        rx: [0; 1400],
        tx: [0; 900],
        request: [0; 1400],
        reply: [0; 900],
    });
    let mut socket = UdpSocket::new(
        stack,
        &mut buffers.incoming,
        &mut buffers.rx,
        &mut buffers.outgoing,
        &mut buffers.tx,
    );
    stack.join_multicast_group(IP_BROADCAST_ADDR).unwrap();
    socket.bind(PORT).unwrap();

    let mut id = heapless::String::<12>::new();
    for byte in esp_hal::efuse::base_mac_address().as_bytes() {
        use core::fmt::Write;
        write!(id, "{byte:02x}").unwrap();
    }
    let hostname = alloc::format!("donder-{id}");
    let format = alloc::format!("{}", donder_machine::FORMAT);
    let mut labels = wire::SERVICE.split('.');
    let service = labels.next().unwrap();
    let protocol = labels.next().unwrap();
    let group = IpEndpoint::from((IP_BROADCAST_ADDR, PORT));
    let mut deadline = Instant::now();
    loop {
        let (request, target) =
            match with_deadline(deadline, socket.recv_from(&mut buffers.request)).await {
                Err(_) => {
                    deadline = Instant::now() + Duration::from_secs(5);
                    (MdnsRequest::None, group)
                }
                Ok(Ok((len, peer))) => {
                    let legacy = peer.endpoint.port != PORT;
                    let multicast = peer.local_address == Some(group.addr);
                    let request = MdnsRequest::Request {
                        legacy,
                        multicast,
                        data: &buffers.request[..len],
                    };
                    (
                        request,
                        if legacy || !multicast {
                            peer.endpoint
                        } else {
                            group
                        },
                    )
                }
                Ok(Err(_)) => continue,
            };
        let Some(address) = stack.config_v4() else {
            continue;
        };
        let host = Host {
            hostname: &hostname,
            ipv4: address.address.address(),
            ipv6: Ipv6Addr::UNSPECIFIED,
            ttl: Ttl::from_secs(15),
        };
        let response = {
            let device = settings.borrow();
            let entry = Service {
                name: &hostname,
                priority: 0,
                weight: 0,
                service,
                protocol,
                port: wire::HTTP_PORT,
                service_subtypes: &[],
                txt_kvs: &[
                    ("id", &id),
                    ("name", &device.settings().name),
                    ("format", &format),
                    ("network", mode.advertisement()),
                ],
            };
            HostAnswersMdnsHandler::new(ServiceAnswers::new(&host, &entry))
                .handle(request, &mut buffers.reply)
        };
        if let Ok(MdnsResponse::Reply { data, delay }) = response {
            if delay {
                Timer::after_millis(20 + u64::from(esp_hal::rng::Rng::new().random() % 101)).await;
            }
            let _ = socket.send_to(data, target).await;
        }
    }
}
