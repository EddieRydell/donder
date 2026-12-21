use super::super::network::Request;
use super::*;
use donder_device_protocol::{Control, Mode, Transport, clock, delta};
use donder_values::Tick;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Stop,
    Full,
    Delta,
    Control(Control),
}

#[derive(Default)]
struct Mock {
    held: Option<Image>,
    fail_delta: bool,
    calls: Mutex<Vec<(SocketAddrV4, Action)>>,
}

impl Remote for Mock {
    fn measure(&self, address: SocketAddrV4) -> Result<clock::Sample> {
        let boot = u32::from(address.ip().octets()[3]);
        let host = now();
        let offset = host + u64::from(boot) * 10_000;
        let reply = clock::reply(&clock::request(70), boot, offset + 100, offset + 150).unwrap();
        Ok(clock::Sample::read(&reply, 70, host, host + 250).unwrap())
    }
    fn request(&self, address: SocketAddrV4, request: Request<'_>) -> Result<Vec<u8>> {
        let mut calls = self.calls.lock().unwrap();
        let action = match request {
            Request::Transport => {
                return Ok(serde_json::to_vec(&Transport {
                    show: self.held,
                    mode: Mode::Stopped,
                    position: 0,
                })
                .unwrap());
            }
            Request::Full(bytes) => {
                assert_eq!(bytes.len(), 256);
                Action::Full
            }
            Request::Delta(bytes) => {
                assert!(bytes.len() < 128);
                delta::Patch::parse(self.held.unwrap(), bytes).unwrap();
                if self.fail_delta {
                    calls.push((address, Action::Delta));
                    return Err("Conflict".into());
                }
                Action::Delta
            }
            Request::Stop => Action::Stop,
            Request::Control(control) => Action::Control(control),
        };
        calls.push((address, action));
        Ok(vec![])
    }
}

fn address(n: u8) -> SocketAddrV4 {
    SocketAddrV4::new([192, 0, 2, n].into(), 80)
}
fn image(id: u32) -> Show {
    let mut bytes = vec![0; 256];
    bytes[0] = id as u8;
    Show {
        identity: Image { id, bytes: 256 },
        bytes: bytes.into(),
    }
}

#[test]
fn paused_scrub_after_range_is_legal_without_moving_the_held_position() {
    use crate::audio::{AudioTransport, AudioTransportState, PlaybackRange};
    let remote = Mock::default();
    let mut peer = Peer::connect(&remote, address(1)).unwrap();
    let held = Anchor::sequence(AudioTransport {
        state: AudioTransportState::Paused,
        position_seconds: 3.,
        duration_seconds: 5.,
        range: Some(PlaybackRange {
            start_seconds: 0.,
            end_seconds: 1.,
        }),
        ..Default::default()
    });
    peer.schedule(&remote, held.at(100_000), image(1).identity)
        .unwrap();
    let calls = remote.calls.into_inner().unwrap();
    let Action::Control(Control::Schedule(command)) = calls.last().unwrap().1 else {
        panic!()
    };
    assert_eq!(command.mode, Mode::Paused);
    assert_eq!(command.position, 3_000_000);
    assert!(command.end >= command.position);
}

#[test]
fn only_the_confirmed_base_allows_a_delta_and_conflict_requires_a_whole_upload() {
    let from = image(4);
    let to = image(8);
    for (held, fail_delta, expected) in [
        (Some(to.identity), false, vec![]),
        (None, false, vec![Action::Full]),
        (Some(from.identity), false, vec![Action::Delta]),
        (Some(from.identity), true, vec![Action::Delta, Action::Full]),
    ] {
        let remote = Mock {
            held,
            fail_delta,
            ..Default::default()
        };
        let peer = Peer::connect(&remote, address(1)).unwrap();
        remote.calls.lock().unwrap().clear();
        peer.upload(&remote, Some(&from), &to).unwrap();
        let actions = remote
            .calls
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|(_, action)| action)
            .collect::<Vec<_>>();
        assert_eq!(actions, expected);
    }
}

#[test]
fn per_peer_clocks_map_a_shared_deadline_and_a_failed_peer_alone_is_stopped() {
    let remote = Mock::default();
    let peers = [1, 2, 3].map(|n| Destination {
        address: address(n),
        ports: Selection::All,
        joined: false,
    });
    let mut jobs = peers
        .iter()
        .map(|destination| Job {
            destination,
            id: "mock",
            member: Some(Member {
                project: "test".into(),
                id: donder_model::data::Id(1),
                peer: Peer::connect(&remote, destination.address).unwrap(),
                loaded: None,
                resync: false,
            }),
            error: None,
            rejoin: false,
            feed: None,
        })
        .collect::<Vec<_>>();
    let mut cursor = Anchor::console(Tick(700));
    cursor.at = 0;
    let anchor = deadline(Work::Join, cursor, 1000, 1500);
    assert_eq!(anchor.at, 22500);
    let show = image(42).identity;
    parallel(&mut jobs, &remote, |job| {
        if job.destination.address == address(2) {
            return Err("Rejected 422".to_owned());
        }
        let peer = &mut job.member.as_mut().unwrap().peer;
        peer.schedule(&remote, anchor, show)?;
        peer.schedule(&remote, anchor.at(80000), show)
    });
    assert!(jobs[1].member.is_none());
    assert_eq!(jobs[1].error.as_deref(), Some("Rejected 422"));
    let calls = remote.calls.into_inner().unwrap();
    for n in 1..=3 {
        let actions = calls
            .iter()
            .filter(|(a, _)| *a == address(n))
            .map(|(_, action)| action)
            .collect::<Vec<_>>();
        assert_eq!(actions[0], &Action::Stop);
        let Action::Control(Control::SyncClock(clock)) = actions[1] else {
            panic!()
        };
        assert_eq!(clock.boot, u32::from(n));
        if n == 2 {
            assert_eq!(actions[2], &Action::Stop);
            continue;
        }
        assert_eq!(actions.len(), 4);
        for (serial, deadline) in [(1, anchor.at), (2, 80000)] {
            let Action::Control(Control::Schedule(s)) = actions[serial + 1] else {
                panic!()
            };
            assert_eq!(s.at, deadline + u64::from(n) * 10000);
            assert_eq!(s.position, 700 + deadline as u32);
            assert_eq!(
                (s.master, s.boot, s.serial, s.show),
                (clock.master, clock.boot, serial as u32, show)
            );
        }
    }
}
