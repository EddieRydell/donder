use super::*;
use donder_model::data::{CurvePoints, Normalization};
use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};

pub(crate) fn recording(path: &Path) {
    // Two seconds at 8 kHz. A steady 500 Hz sine rises by 6 dB at 1 s.
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(32036u32.to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    for v in [1u16, 1] {
        bytes.extend(v.to_le_bytes())
    }
    for v in [8000u32, 16000] {
        bytes.extend(v.to_le_bytes())
    }
    for v in [2u16, 16] {
        bytes.extend(v.to_le_bytes())
    }
    bytes.extend(b"data");
    bytes.extend(32000u32.to_le_bytes());
    for i in 0..16_000 {
        let gain = if i < 8000 { 8192. } else { 16384. };
        let sample = (std::f32::consts::TAU * i as f32 / 16.).sin() * gain;
        bytes.extend((sample as i16).to_le_bytes());
    }
    fs_err::write(path, bytes).unwrap();
}

#[test]
fn analysis_is_shared_by_content_and_settings() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.wav");
    let b = dir.path().join("copy");
    recording(&a);
    fs_err::copy(&a, &b).unwrap();
    let mut cache = Cache::default();
    let wave = cache.audio(&a, Analysis::Wave).unwrap();
    assert_eq!(wave.samples.len(), 4000);
    assert!(wave.samples.iter().any(|v| v.get().unwrap() < -0.9));
    assert!(Arc::ptr_eq(
        &wave,
        &cache.audio(&b, Analysis::Wave).unwrap()
    ));
    let setting = Analysis::Level {
        low: Number::new(400.),
        high: Number::new(650.),
        attack: Number::ZERO,
        decay: Number::ZERO,
    };
    let level = cache.audio(&a, setting).unwrap();
    assert_eq!(level.samples.len(), 100);
    assert!((level.samples[20].get().unwrap() - 0.5).abs() < 0.01);
    assert!((level.samples[70].get().unwrap() - 1.).abs() < 0.01);
    let bands = cache
        .audio(
            &a,
            Analysis::Bands {
                count: 8,
                attack: Number::ZERO,
                decay: Number::ZERO,
            },
        )
        .unwrap();
    let band = |i: usize| bands.samples[70 * 8 + i].get().unwrap();
    assert!(band(3) > 0.99 && band(7) < 0.01);
    fs_err::write(&a, b"corrupt file").unwrap();
    assert!(matches!(
        cache.audio(&a, Analysis::Wave),
        Err(Error::Conversion(_))
    ));
    assert!(matches!(
        cache.song(&dir.path().join("absent")),
        Err(Error::Missing(_))
    ));
}

#[test]
fn following_normalizes_over_song_or_clip_after_smoothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.wav");
    recording(&path);
    let mut cache = Cache::default();
    let mut at = |normalization, offset, invert| {
        let curve = InlineCurve::AudioCurve {
            low: 400.,
            high: 650.,
            attack: Duration(0),
            release: Duration(0),
            normalization,
            gain: 1.,
            floor: 0.,
            invert,
            offset,
            response: CurvePoints {
                points: vec![(0., 0.), (1., 1.)],
            },
        };
        let points = cache
            .follow(&path, &curve, Duration(300_000_000), Duration(300_000_000))
            .unwrap();
        assert_eq!(points[0].0, 0.);
        assert_eq!(points.last().unwrap().0, 1.);
        points[0].1
    };
    assert!((at(Normalization::Song, 0., false) - 0.5).abs() < 0.01);
    assert!((at(Normalization::None, 0., false) - 0.25 / 2f32.sqrt()).abs() < 0.01);
    assert!((at(Normalization::Clip, 0., false) - 1.).abs() < 0.01);
    assert_eq!(at(Normalization::Song, 1., true), 1.);
    assert_eq!(cache.files.values().next().unwrap().rms.len(), 1);
}

#[test]
fn images_are_bottom_up_composited_and_timed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("picture.png");
    let mut input = RgbaImage::new(1, 2);
    input.put_pixel(0, 0, Rgba([255, 0, 0, 128]));
    input.put_pixel(0, 1, Rgba([0, 255, 0, 255]));
    input.save(&file).unwrap();
    let mut cache = Cache::default();
    let image = cache.image(&file, 32).unwrap();
    assert_eq!(image.frames, [vec![[0, 255, 0], [128, 0, 0]]]);
    assert_eq!(image.rate, Number::ZERO);
    assert_eq!(cache.image(&file, 1).unwrap().height, 1);
    let gif = dir.path().join("anim.gif");
    {
        let mut encoder = GifEncoder::new(fs_err::File::create(&gif).unwrap());
        for (red, ms) in [(0, 40), (255, 80)] {
            let frame = RgbaImage::from_pixel(2, 1, Rgba([red, 0, 0, 255]));
            encoder
                .encode_frame(Frame::from_parts(
                    frame,
                    0,
                    0,
                    Delay::from_numer_denom_ms(ms, 1),
                ))
                .unwrap();
        }
    }
    let image = cache.image(&gif, 32).unwrap();
    assert_eq!(image.rate, Number::new(25.));
    assert_eq!(image.frames.len(), 3);
    assert_ne!(image.frames[0], image.frames[1]);
    assert_eq!(image.frames[1], image.frames[2]);
}

#[test]
fn font_cache_uses_the_set_of_characters() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/rydell_house/fonts/LiberationSans-Bold.ttf");
    let mut cache = Cache::default();
    let font = cache.font(&path, 24, "a\u{00e9}").unwrap();
    let same = cache.font(&path, 24, "\u{00e9}b").unwrap();
    assert!(Arc::ptr_eq(&font, &same));
    assert!(font.glyphs[&' '].advance.get().unwrap() > 0.);
    assert!(
        font.glyphs[&'\u{00e9}']
            .coverage
            .iter()
            .any(|v| *v > 0 && *v < 255)
    );
}

#[test]
fn missing_recording_uses_silence_before_the_response() {
    let curve = InlineCurve::AudioCurve {
        low: 30.,
        high: 120.,
        attack: Duration(0),
        release: Duration(0),
        normalization: Normalization::Song,
        gain: 2.,
        floor: 0.1,
        invert: true,
        offset: 0.,
        response: CurvePoints {
            points: vec![(0., 0.25), (1., 1.)],
        },
    };
    let points = silent_curve(&curve, Duration(0), Duration(1_000_000_000)).unwrap();
    assert_eq!(points, [(0., 0.75), (1., 0.75)]);
}
