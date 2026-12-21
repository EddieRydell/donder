use crate::{Playback, REGION_WORDS, Rejection};
use alloc::vec::Vec;
use donder_device_protocol::{
    Control, Image, Mode, Schedule, SyncClock,
    console::{Edge, Input, Message},
    delta,
};
use donder_machine::{
    CONTROL_WORDS, Channels, Command, DeviceLimit, Encoder, Executable, Instruction as I, Kernel,
    LayoutBuilder, Patch, Sense, Setup, Width,
};
use donder_values::{Kind, Number, Primitive, Scalar};

fn image(blue: f32, pixels: u32, channels: u32, rate: u32) -> (Image, Vec<u8>) {
    let bind = |edge| {
        I::Setup(Setup::On {
            source: 0,
            edge,
            target: CONTROL_WORDS,
            command: Command::Set(Number::ZERO, Number::new(1.)),
        })
    };
    let code = [
        I::Setup(Setup::Control { slot: 0, id: 17 }),
        I::Setup(Setup::Control {
            slot: CONTROL_WORDS,
            id: 18,
        }),
        bind(donder_machine::Edge::Press),
        bind(donder_machine::Edge::Release),
        I::Strip(Width::One),
        I::Sense(CONTROL_WORDS, Sense::Axis),
        I::Load(Scalar::Float(Number::ZERO)),
        I::Load(Scalar::Float(Number::new(blue))),
        I::Apply(Kernel::new(Primitive::Rgb, &[Kind::Float; 3]).unwrap()),
        I::Store,
    ];
    let patch = Patch {
        output: 0,
        offset: 0,
        count: 1,
        channels: Channels::Rgb([0, 1, 2]),
        dither: None,
        corrected: false,
    };
    let mut layout = LayoutBuilder::new(pixels, rate.try_into().unwrap());
    for inst in code {
        layout.push(inst).unwrap();
    }
    layout.port(channels).unwrap();
    layout.patch(patch).unwrap();
    let mut encoder = Encoder::new(layout.finish().unwrap());
    for inst in code {
        encoder.push(inst);
    }
    encoder.port(channels);
    encoder
        .patch(patch, None, core::iter::once((0, 0)))
        .unwrap();
    let program = encoder.finish().unwrap();
    (
        Image {
            id: program.identity(),
            bytes: program.layout().image_bytes(),
        },
        program.bytes().to_vec(),
    )
}

fn send(p: &mut Playback<'_>, bytes: &[u8]) -> Result<(), Rejection> {
    let mut upload = p.begin_upload(bytes.len())?;
    upload.buffer().copy_from_slice(bytes);
    upload.finish()
}
fn start(p: &mut Playback<'_>, show: Image) -> Schedule {
    p.control(Control::SyncClock(SyncClock { boot: 7, master: 9 }), 0)
        .unwrap();
    let s = Schedule {
        serial: 1,
        master: 9,
        boot: 7,
        at: 20_000,
        show,
        position: 0,
        mode: Mode::Playing,
        speed: 500_000,
        constant: false,
        end: 60_000_000,
    };
    p.control(Control::Schedule(s), 0).unwrap();
    s
}
fn pixels(p: &mut Playback<'_>, now: u64) -> Vec<u8> {
    p.frame(now).unwrap().ports().flatten().collect()
}

#[test]
fn interruption_corruption_and_capacity_never_leave_an_executable() {
    let mut ram = [0; REGION_WORDS];
    let (id, mut data) = image(1., 1, 3, 60);
    for n in 0..data.len() {
        let mut p = Playback::new(&mut ram, 7);
        send(&mut p, &data).unwrap();
        start(&mut p, id);
        assert!(p.frame(20_000).is_some());
        p.begin_upload(data.len()).unwrap().buffer()[..n].copy_from_slice(&data[..n]);
        assert!(p.transport(25_000).show.is_none());
        assert!(p.frame(25_000).is_none());
    }
    let mut p = Playback::new(&mut ram, 7);
    data[0] ^= 1;
    assert!(matches!(send(&mut p, &data), Err(Rejection::Image(_))));
    assert!(matches!(
        send(&mut p, &image(0., 6000, 3, 60).1),
        Err(Rejection::Limit(DeviceLimit::Memory { .. }))
    ));
    assert!(matches!(
        send(&mut p, &image(0., 1, 603, 60).1),
        Err(Rejection::Limit(DeviceLimit::Port { .. }))
    ));
    assert!(matches!(
        send(&mut p, &image(0., 1, 600, 159).1),
        Err(Rejection::Limit(DeviceLimit::Rate { maximum: 158, .. }))
    ));
    assert!(p.frame(30_000).is_none());
    assert_eq!(p.cadence(), (1_000_000, 30));
}

#[test]
fn wrong_base_is_atomic_correct_delta_preserves_transport_failed_identity_blacks_out() {
    let mut ram = [0; REGION_WORDS];
    let mut p = Playback::new(&mut ram, 7);
    let (first, a) = image(0., 1, 3, 60);
    let (next, b) = image(1., 1, 3, 60);
    send(&mut p, &a).unwrap();
    start(&mut p, first);
    let patch = delta::build(first, &a, next, &b).unwrap();
    let wrong = delta::build(next, &b, first, &a).unwrap();
    assert_eq!(p.patch(&wrong), Err(Rejection::Conflict));
    for n in 0..patch.len() {
        assert!(p.patch(&patch[..n]).is_err());
        assert_eq!(p.transport(30_000).show, Some(first));
    }
    assert_eq!(pixels(&mut p, 30_000), [0, 0, 0]);
    p.patch(&patch).unwrap();
    assert_eq!(p.transport(40_000).position, 10_000);
    assert_eq!(p.transport(40_000).show, Some(next));
    assert_eq!(pixels(&mut p, 40_000), [0, 0, 255]);
    assert_eq!(p.frame_crc(10_000).unwrap(), crc32fast::hash(&[0, 0, 255]));
    assert_eq!(
        p.patch(&delta::build(next, &b, next, &a).unwrap()),
        Err(Rejection::Delta)
    );
    assert!(p.frame(50_000).is_none());
    send(&mut p, &a).unwrap();
    let mut corrupted = b.clone();
    *corrupted.last_mut().unwrap() ^= 1;
    assert!(Executable::open(&corrupted).is_err());
    let bad = delta::build(first, &a, next, &corrupted).unwrap();
    assert!(matches!(p.patch(&bad), Err(Rejection::Image(_))));
    assert!(p.transport(55_000).show.is_none());
}

#[test]
fn deadline_order_freshness_pause_and_continuation_through_clock_loss() {
    let mut ram = [0; REGION_WORDS];
    let mut p = Playback::new(&mut ram, 7);
    let (show, bytes) = image(1., 1, 3, 60);
    send(&mut p, &bytes).unwrap();
    let s = start(&mut p, show);
    for bad in [
        s,
        Schedule {
            serial: 2,
            boot: 8,
            ..s
        },
        Schedule {
            serial: 2,
            master: 3,
            ..s
        },
        Schedule {
            serial: 2,
            at: 19_999,
            ..s
        },
    ] {
        assert_eq!(p.control(Control::Schedule(bad), 0), Err(Rejection::Clock));
    }
    assert!(p.frame(19_999).is_none());
    assert_eq!(p.frame(22_000).unwrap().time.0, 1000);
    assert_eq!(p.cadence(), (1_000_000_000_000, 30_000_000));
    let paused = Schedule {
        at: 17_000_000,
        serial: 2,
        position: 8000,
        mode: Mode::Paused,
        ..s
    };
    assert_eq!(
        p.control(Control::Schedule(paused), 16_000_000),
        Err(Rejection::Clock)
    );
    assert_eq!(p.frame(16_020_000).unwrap().time.0, 8_000_000);
    p.control(
        Control::SyncClock(SyncClock { boot: 7, master: 9 }),
        16_030_000,
    )
    .unwrap();
    p.control(Control::Schedule(paused), 16_040_000).unwrap();
    p.control(
        Control::Schedule(Schedule {
            serial: 3,
            position: 9000,
            ..paused
        }),
        16_041_000,
    )
    .unwrap();
    assert_eq!(p.frame(17_000_000).unwrap().time.0, 9000);
    assert_eq!(p.frame(17_990_000).unwrap().time.0, 9000);
    p.control(
        Control::Schedule(Schedule {
            at: 19_000_000,
            serial: 4,
            end: 50,
            constant: true,
            ..s
        }),
        18_000_000,
    )
    .unwrap();
    assert_eq!(p.frame(19_000_099).unwrap().time.0, 49);
    assert_eq!(p.cadence(), (1_000_000_000_000, 60_000_000));
    assert!(p.frame(19_000_100).is_none());
    p.stop();
    assert_eq!(p.transport(20_000_000).position, 0);
}

#[test]
fn reconnect_replays_the_whole_prefix_and_releases_held_notes() {
    let mut ram = [0; REGION_WORDS];
    let mut p = Playback::new(&mut ram, 7);
    let (id, data) = image(0., 1, 3, 60);
    send(&mut p, &data).unwrap();
    start(&mut p, id);
    let press = Input {
        tick: 5,
        control: 17,
        note: Some(80),
        edge: Edge::Press,
        value: 1.,
    };
    assert_eq!(p.input(Message::Live(press), 20_000), Err(Rejection::Input));
    for now in [21_000, 30_000] {
        p.input(Message::Reset, now).unwrap();
        p.input(Message::Replayed(press), now).unwrap();
        assert!(p.frame(now).is_none());
        assert!(
            p.input(Message::Replayed(Input { tick: 4, ..press }), now)
                .is_err()
        );
        p.input(Message::Ready, now).unwrap();
        assert_eq!(pixels(&mut p, now), [255, 0, 0]);
        p.input(
            Message::Live(Input {
                tick: u32::MAX,
                edge: Edge::Release,
                ..press
            }),
            now + 10,
        )
        .unwrap();
        assert_eq!(pixels(&mut p, now + 10), [0, 0, 0]);
        p.input(Message::Live(press), now + 10).unwrap();
        assert_eq!(pixels(&mut p, now + 10), [255, 0, 0]);
        p.disconnected(now + 20);
        assert_eq!(pixels(&mut p, now + 20), [0, 0, 0]);
    }
}

#[test]
fn embedded_json_accepts_current_host_commands_and_rejects_unknown_fields() {
    let sync = br#"{"syncClock":{"boot":7,"master":9}}"#;
    let (control, used) = serde_json_core::from_slice::<Control>(sync).unwrap();
    assert_eq!(
        control,
        Control::SyncClock(SyncClock { boot: 7, master: 9 })
    );
    assert_eq!(used, sync.len());
    assert!(
        serde_json_core::from_slice::<Control>(br#"{"syncClock":{"boot":7,"master":9,"extra":0}}"#)
            .is_err()
    );
    let message=br#"{"schedule":{"boot":7,"master":9,"serial":1,"show":{"id":121,"bytes":500},"at":7350000001,"position":200,"speed":1000000,"mode":"playing","constant":false,"end":30000}}"#;
    let (request, used) = serde_json_core::from_slice::<Control>(message).unwrap();
    let Control::Schedule(schedule) = request else {
        panic!()
    };
    assert_eq!(schedule.at, 7_350_000_001);
    assert_eq!(used, message.len());
    let mut output = [0u8; 256];
    let written = serde_json_core::to_slice(&request, &mut output).unwrap();
    assert_eq!(&output[..written], message);
}

#[test]
fn fractional_and_accelerated_frame_deadlines_respect_latch_time() {
    let mut ram = [0; REGION_WORDS];
    let mut p = Playback::new(&mut ram, 7);
    let (id, data) = image(0., 1, 600, 59);
    send(&mut p, &data).unwrap();
    let s = start(&mut p, id);
    let original = p.generation();
    assert_eq!(p.deadline(), Some(20_000));
    assert!(p.frame(20_000).is_some());
    assert_ne!(original, p.generation());
    assert_eq!(p.cadence(), (1_000_000_000_000, 29_500_000));
    for (serial, speed, period) in [
        (2, 2_000_000, (1_000_000_000_000, 118_000_000)),
        (3, 3_000_000, (6300, 1)),
    ] {
        let at = u64::from(serial) * 20_000;
        p.control(
            Control::Schedule(Schedule {
                serial,
                at,
                speed,
                ..s
            }),
            at - 20_000,
        )
        .unwrap();
        assert_eq!(p.deadline(), Some(at));
        assert!(p.frame(at).is_some());
        assert_eq!(p.cadence(), period);
    }
}
