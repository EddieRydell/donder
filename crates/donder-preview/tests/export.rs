use donder_preview::{Audio, Camera, Pixel, Preview};
use donder_values::{Color, Number, Tick};
use fdk_aac::dec;
use openh264::decoder::Decoder;
use shiguredo_mp4::{
    TrackKind,
    bitstream::h264,
    boxes::SampleEntry,
    demux::{Input, Mp4FileDemuxer},
};
use std::path::Path;

const PIXELS: [Pixel; 2] = [
    Pixel {
        position: [-1., 0., 0.],
        diameter: 0.25,
    },
    Pixel {
        position: [1., 0., 0.],
        diameter: 0.25,
    },
];

#[test]
fn front_camera_places_each_corner_at_the_correct_screen_pixel() {
    let pixels = [
        [-0.5, 0.5, 0.],
        [0.5, 0.5, 0.],
        [-0.5, -0.5, 0.],
        [0.5, -0.5, 0.],
    ]
    .map(|position| Pixel {
        position,
        diameter: 0.125,
    });
    let mut preview = Preview::new(&pixels, 64, 64).unwrap();
    preview.camera.height = 2.;
    let rgb = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    let colors = rgb.map(|c| Color(c.map(|v| Number::new(v as f32 / 255.))));
    let frame = preview.frame(&colors).unwrap();
    for ((x, y), color) in [(16, 16), (48, 16), (16, 48), (48, 48)]
        .into_iter()
        .zip(rgb)
    {
        let start = 4 * (y * 64 + x);
        assert_eq!(frame[start..start + 3], color);
    }
    for (x, y) in [(0, 0), (63, 0), (63, 63), (0, 63)] {
        let start = 4 * (y * 64 + x);
        assert_eq!(frame[start..start + 4], [0, 0, 0, 255]);
    }
}

#[test]
fn front_camera_fits_lamps_and_validates_geometry() {
    let c = Camera::front(&PIXELS, [1920, 1080]).unwrap();
    assert_eq!(c.center, [0.; 3]);
    assert!(c.height * 1920. / 1080. > 2.25);
    assert!(Camera::front(&PIXELS, [0, 10]).is_err());
    assert!(
        Camera::front(
            &[Pixel {
                position: [0., f32::NAN, 0.],
                diameter: 1.
            }],
            [16, 16]
        )
        .is_err()
    );
}

#[test]
fn centered_camera_and_appearance_apply_to_every_export_frame() {
    let mut preview = Preview::new(
        &[Pixel {
            position: [0.; 3],
            diameter: 0.25,
        }],
        64,
        64,
    )
    .unwrap();
    preview.camera.height = 2.;
    preview.camera.pan(-0.25, 0.);
    preview.style = donder_preview::Style {
        background: [3, 5, 7],
        unlit: [31, 41, 51],
        minimum_radius: 1.,
    };
    let frame = preview.frame(&[Color::BLACK]).unwrap();
    let sample = |x: usize, y: usize| &frame[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    assert_eq!(sample(48, 32), [34, 46, 58, 255]);
    assert_eq!(sample(0, 0), [3, 5, 7, 255]);
}

#[test]
fn shared_gpu_projection_png_and_synchronized_mp4() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/rebuild");
    fs_err::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("preview-{}.png", std::process::id()));
    let movie = path.with_extension("mp4");
    // Deliberately non-aligned row width exercises readback padding.
    let mut preview = Preview::new(&PIXELS, 160, 96).unwrap();
    let red = Color([Number::new(1.), Number::ZERO, Number::MISSING]);
    let blue = Color([Number::ZERO, Number::ZERO, Number::new(1.)]);
    let colors = [red, blue];
    preview.png(&path, &colors).unwrap();
    let image = image::load_from_memory(&fs_err::read(&path).unwrap())
        .unwrap()
        .into_rgba8();
    assert_eq!(image.dimensions(), (160, 96));
    assert_eq!(image.get_pixel(15, 48).0, [255, 0, 0, 255]);
    assert_eq!(image.get_pixel(144, 48).0, [0, 0, 255, 255]);
    assert_eq!(image.get_pixel(80, 48).0, [0, 0, 0, 255]);
    assert_eq!(preview.frame(&colors).unwrap(), image.as_raw());
    preview.camera.yaw = std::f32::consts::PI;
    let turned = preview.frame(&colors).unwrap();
    assert_eq!(&turned[4 * (48 * 160 + 15)..][..4], &[0, 0, 255, 255]);
    // Pulse begins at frame 2 of this cut, 12,800 samples into the song.
    // An incorrect start offset or untrimmed encoder delay moves the attack.
    let audio = (0..48000)
        .map(|i| {
            if i < 12800 {
                0.
            } else {
                ((i - 12800) as f32 * std::f32::consts::TAU / 48.).sin() * 0.65
            }
        })
        .collect::<Vec<_>>();
    let mut seen = vec![];
    let track = Audio {
        sample_rate: 48_000,
        channels: 1,
        samples: &audio,
    };
    preview
        .mp4(
            &movie,
            Tick(200_000),
            Tick(315_000),
            30,
            Some(track),
            |t, out| {
                seen.push(t.0);
                if t.0 < 266_667 {
                    out.fill(Color::BLACK);
                } else {
                    out.copy_from_slice(&colors);
                }
            },
        )
        .unwrap();
    assert_eq!(seen, [200_000, 233_333, 266_667, 300_000]);
    let bytes = fs_err::read(&movie).unwrap();
    let mut demux = Mp4FileDemuxer::new();
    demux.handle_input(Input {
        position: 0,
        data: &bytes,
    });
    assert_eq!(demux.tracks().unwrap().len(), 2);
    let mut frames = vec![];
    let mut samples = 0;
    let mut video = Decoder::new().unwrap();
    let mut sound = dec::Decoder::new(dec::Transport::Raw);
    let mut output = vec![];
    let mut rgba = vec![0; 160 * 96 * 4];
    let mut lit = None;
    while let Some(s) = demux.next_sample().unwrap() {
        assert!(s.data_size > 0);
        let start = s.data_offset as usize;
        let packet = &bytes[start..start + s.data_size];
        match s.track.kind {
            TrackKind::Video => {
                assert_eq!(s.track.timescale.get(), 1_000_000);
                let data =
                    h264::length_prefixed_to_annexb(packet, h264::LengthSize::FourBytes).unwrap();
                let frame = video.decode(&data).unwrap().unwrap();
                frame.write_rgba8(&mut rgba);
                let left = 4 * (48 * 160 + 15);
                let right = 4 * (48 * 160 + 144);
                if rgba[left + 2] > 180 {
                    lit.get_or_insert(s.timestamp);
                    assert!(rgba[left] < 45 && rgba[right] > 180 && rgba[right + 2] < 45);
                } else {
                    assert!(lit.is_none() && rgba[right] < 45);
                }
                frames.push((s.timestamp, s.duration))
            }
            TrackKind::Audio => {
                assert_eq!(s.track.timescale.get(), 48_000);
                if samples == 0 {
                    let Some(SampleEntry::Mp4a(entry)) = s.sample_entry else {
                        panic!()
                    };
                    let config = entry
                        .esds_box
                        .es
                        .dec_config_descr
                        .dec_specific_info
                        .as_ref()
                        .unwrap();
                    sound.config_raw(&config.payload).unwrap();
                }
                assert_eq!(s.timestamp, u64::from(samples));
                assert_eq!(sound.fill(packet).unwrap(), packet.len());
                let mut pcm = [0_i16; 2048];
                sound.decode_frame(&mut pcm).unwrap();
                assert_eq!(sound.stream_info().numChannels, 1);
                output.extend_from_slice(&pcm[..s.duration as usize]);
                samples += s.duration;
            }
            _ => panic!("unexpected track"),
        }
    }
    assert_eq!(
        frames,
        [
            (0, 33_333),
            (33_333, 33_334),
            (66_667, 33_333),
            (100_000, 15_000)
        ]
    );
    assert_eq!(samples, 5520);
    assert_eq!(lit, Some(66_667));
    let attack = output
        .iter()
        .position(|s| s.unsigned_abs() > 4096)
        .expect("AAC tone");
    // FDK reports its own decoder pipeline latency in samples. Only this
    // delay is external to the file. Encoder priming must be trimmed in it.
    let attack = attack
        .checked_sub(sound.stream_info().outputDelay as usize)
        .unwrap();
    let offset = attack as f64 / 48_000. - lit.unwrap() as f64 / 1_000_000.;
    assert!(
        offset.abs() < 0.001,
        "AAC onset {attack}, offset {offset} seconds"
    );
    fs_err::remove_file(path).unwrap();
    fs_err::remove_file(movie).unwrap();
}
