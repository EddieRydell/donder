use super::*;
#[test]
fn pause_holds_seek_moves_home_stop_blacks_out_and_fixed_rate_does_not_step_time() {
    let mut t = Transport {
        frame_rate: 120.,
        ..Default::default()
    };
    t.view.duration_seconds = 10.;
    t.seek(2.).unwrap();
    assert_eq!(t.tick(), Some(Tick(2_000_000)));
    t.view.playback_speed.show_micros_per_second = 500_000;
    assert_eq!(t.fps(), 60.);
    t.view.playback_speed.frame_timing = PlaybackFrameTiming::Constant;
    assert_eq!(t.fps(), 120.);
    t.play().unwrap();
    assert_eq!(t.rate(), 0.5);
    t.pause();
    assert_eq!(t.rate(), 0.);
    let first = t.tick();
    assert!(first.unwrap() >= Tick(2_000_000));
    assert_eq!(t.tick(), first);
    t.stop();
    assert_eq!(t.tick(), None);
    assert_eq!(t.position(), Tick(2_000_000));
    assert!(
        t.set_range(Some(PlaybackRange {
            start_seconds: 3.,
            end_seconds: 3.
        }))
        .is_err()
    );
    t.set_range(Some(PlaybackRange {
        start_seconds: 3.,
        end_seconds: 5.,
    }))
    .unwrap();
    assert_eq!(t.tick(), Some(Tick(3_000_000)));
    t.play().unwrap();
    t.seek(4.).unwrap();
    assert_eq!(t.tick(), Some(Tick(4_000_000)));
    t.unload();
    assert_eq!(t.tick(), None);
    assert!(t.play().is_err());
}
