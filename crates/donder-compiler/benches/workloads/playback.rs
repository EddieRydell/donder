use super::{Image, Observation};
use donder_runtime::{Event, Player, tooling};
use donder_values::Tick;
use std::hint::black_box;
type Engine<'a> = Player<&'a [u8], Vec<u32>>;
pub(super) struct Frames<'a>(Vec<(Tick, Engine<'a>)>);

impl<'a> Frames<'a> {
    // One prepared workspace per recorded tick keeps input replay outside
    // both loops. Check each stage against an ordinary render at setup.
    pub(super) fn new(image: &'a Image, observations: &[Observation], inputs: &[Event]) -> Self {
        let mut reference = Player::new(image.borrowed()).unwrap();
        let frames = observations
            .iter()
            .map(|obs| {
                let tick = Tick(obs.tick);
                reference.reset();
                let mut player = Player::new(image.borrowed()).unwrap();
                for &event in inputs.iter().take_while(|e| e.tick <= tick) {
                    reference.apply(event).unwrap();
                    player.apply(event).unwrap();
                }
                let expected = reference.render(tick);
                assert!(
                    tooling::evaluate(&mut player, tick)
                        .iter()
                        .eq(expected.output.iter())
                );
                let packed = tooling::pack(&mut player, tick);
                assert!(
                    expected
                        .ports()
                        .flatten()
                        .enumerate()
                        .all(|(i, byte)| byte == (packed[i / 4] >> ((i % 4) * 8)) as u8)
                );
                (tick, player)
            })
            .collect();
        Self(frames)
    }
    pub(super) fn render(&mut self) {
        for (tick, player) in &mut self.0 {
            black_box(tooling::evaluate(player, *tick));
        }
    }
    pub(super) fn pack(&mut self) {
        for (tick, player) in &mut self.0 {
            black_box(tooling::pack(player, *tick));
        }
    }
}
