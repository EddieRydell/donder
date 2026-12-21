//! Ordered keyboard trace from docs/spec/acceptance.md.
use donder_model::Built;
use donder_runtime::{Edge, Event};
use donder_values::{Number, Tick};

pub(super) fn keyboard(b: &Built) -> Vec<Event> {
    use Edge::{Press, Release};
    [
        (100_000, "kick", Press),
        (120_000, "kick", Release),
        (170_000, "swell", Press),
        (200_000, "boost", Press),
        (200_000, "tap", Press),
        (330_000, "swell", Release),
        (390_000, "tap", Release),
        (400_000, "boost", Release),
        (480_000, "kick", Press),
        (510_000, "kick", Release),
    ]
    .into_iter()
    .map(|(t, key, edge)| {
        let control = b
            .controls
            .iter()
            .find(|(link, _)| link.name() == Some(key))
            .unwrap()
            .1
            .0;
        Event {
            tick: Tick(t),
            edge,
            control,
            note: None,
            value: if edge == Press {
                Number::new(1.)
            } else {
                Number::ZERO
            },
        }
    })
    .collect()
}
