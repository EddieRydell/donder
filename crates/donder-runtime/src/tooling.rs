//! Time the same two stages as `Player::render` independently. A benchmark
//! can repeat packing against an already evaluated logical raster.
use super::{Colors, Player, Tick, interpreter, packing};

pub fn evaluate<B: AsRef<[u8]>, S: AsMut<[u32]>>(
    player: &mut Player<B, S>,
    time: Tick,
) -> Colors<'_> {
    let mut w = player
        .program
        .layout()
        .regions(player.storage.as_mut())
        .expect("matched workspace");
    interpreter::execute(player.program.entry(0).expect("show"), &mut w, time);
    w.raster.view()
}

pub fn pack<B: AsRef<[u8]>, S: AsMut<[u32]>>(player: &mut Player<B, S>, time: Tick) -> &[u32] {
    let w = player
        .program
        .layout()
        .regions(player.storage.as_mut())
        .expect("matched workspace");
    packing::pack(&player.program, w.raster.view(), time, w.packed);
    w.packed
}
