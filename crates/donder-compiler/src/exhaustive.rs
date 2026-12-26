//! Independent, deliberately expensive oracle for the final show graph.
//! Losing assignments below are scored independently of native selection.
use crate::show::Head;
use crate::show::Id;
use crate::{
    Compiler, VmTarget,
    show::{Binding, Site},
    vm::pipeline::{Placement, Show},
};
use donder_frontend::check_script;
use donder_language::{time::SampleDuration, time::SampleTime, values::Value};
use donder_runtime::PreparedShow;
use donder_test_support::playback;
use std::collections::{BTreeMap, HashMap};

type Picks = HashMap<Id, Id>;
const TICKS: u32 = 6_000_000;
const PIXELS: usize = 137;

fn example(check: impl FnOnce(&Show<'_, '_>, u128)) -> PreparedShow {
    let functions = check_script(
        "
        effect Wave { param gain: float in 0.0..1.0;
            sample { rgb(gain * sin(pixel.fraction + time), gain, progress) } }
        effect Lamp { param level: float in 0.0..1.0;
            sample { rgb(level, time * level, 0.0) } }
        operator Dim { input source; param amount: float in 0.0..1.0;
            sample { source * amount } }
    ",
    )
    .unwrap()
    .script
    .into_definitions();
    playback::build(PIXELS, playback::timing(TICKS), |builder, target| {
        let mut m = Compiler::default();
        let mut placement = Placement::default();
        let target = placement.targets.insert_full(target).0 as u32;
        let mut clips = vec![];
        let mut tick = 0;
        for (i, (def, gain, seconds)) in [(0, 1.0, 1), (0, 0.25, 1), (0, 1.0, 2), (1, 0.0, 2)]
            .into_iter()
            .enumerate()
        {
            let invocation = functions[def]
                .invoke(vec![Value::Float(gain)], Box::default())
                .unwrap();
            let duration = seconds * 1_000_000;
            clips.push(m.clip(
                Binding {
                    invocation: &invocation,
                    live: vec![],
                    constants: Default::default(),
                },
                Site {
                    id: Some(i as u32 + 1),
                    start: SampleTime::from_ticks(tick),
                    duration: SampleDuration::from_ticks(duration),
                    target,
                    snapshots: vec![],
                    voice: false,
                },
            ));
            tick += duration;
        }
        let layer = m.layer(0, true, clips.iter().copied());
        let mut output = layer;
        for gain in [0.25, 0.75] {
            let invocation = functions[2]
                .invoke(vec![Value::Float(gain)], Box::default())
                .unwrap();
            output = m.apply(
                Binding {
                    invocation: &invocation,
                    constants: Default::default(),
                    live: vec![],
                },
                None,
                vec![output],
            );
        }
        let root = m.root(output, std::iter::once(layer).chain(clips));
        m.saturate(None);
        let price = m.extract(root).unwrap();
        check(
            &Show {
                compiler: &m,
                root,
                domain: builder.domain(),
                placement: &placement,
            },
            u128::try_from(&*price).unwrap(),
        );
        assert!(m.show.functions.values().all(|f| f.encoded.get().is_none()));
        m.place(root, builder, placement)
    })
}

fn winners(m: &Compiler) -> Picks {
    let mut picks = Picks::new();
    for (group, id) in m.show_choices() {
        assert_eq!(m.chosen(id), id);
        picks.insert(group, id);
    }
    picks
}

// Enumerate the full product of class members, then quotient out choices
// made unreachable by fusion. No production assignment or pruning code.
fn product(show: &Show<'_, '_>) -> Vec<Picks> {
    let m = show.compiler;
    let mut groups = BTreeMap::<Id, Vec<Id>>::new();
    for (i, e) in m.nodes().enumerate() {
        let id = Id::from(i);
        if matches!(e.head, Head::Calls | Head::Layer(..))
            || (e.head == Head::Invoke
                && !e.signals().is_empty()
                && matches!(m.node(e.children[0]).head, Head::Execute(_)))
        {
            groups.entry(m.find(id)).or_default().push(id);
        }
    }
    let mut all = vec![Picks::new()];
    for (class, options) in groups {
        let mut next = vec![];
        for p in all {
            for &id in &options {
                let mut q = p.clone();
                q.insert(class, id);
                next.push(q);
            }
        }
        all = next;
    }
    let mut unique = vec![];
    let output = m.node(show.root).children[0];
    for mut p in all {
        let mut live = std::collections::HashSet::new();
        let mut todo = vec![output];
        while let Some(src) = todo.pop() {
            let id = p[&m.find(src)];
            if live.insert(id) {
                todo.extend_from_slice(m.node(id).signals());
            }
        }
        p.retain(|_, id| m.node(*id).head == Head::Calls || live.contains(id));
        if !unique.contains(&p) {
            unique.push(p);
        }
    }
    unique
}

// Independently score complete witnesses from the emitted view. Count
// repeated signal edges as tree edges and each demanded tuple projection once.
fn score(show: &Show<'_, '_>, selected: &Picks) -> u128 {
    let m = show.compiler;
    fn signal(v: &Compiler, selected: &Picks, id: Id) -> u128 {
        let e = v.node(selected[&v.find(id)]);
        let local = if e.head == Head::Invoke {
            v.show.functions[&e.children[0]].simple_score(&v.db.eg) + 1
        } else {
            1
        };
        local
            + e.signals()
                .iter()
                .map(|&child| signal(v, selected, child))
                .sum::<u128>()
    }
    let declarations = &m.node(show.root).children;
    let mut score = signal(m, selected, declarations[0]);
    let mut seen = std::collections::HashSet::new();
    for &id in &declarations[1..] {
        if let Head::Clip(..) = m.node(id).head {
            let call = m.node(id).children[0];
            if seen.insert(m.projection(call).unwrap()) {
                let (class, index) = m.projection(call).unwrap();
                let app = m.node(selected[&class]).children[index];
                score += m.show.functions[&m.node(app).children[0]].simple_score(&m.db.eg);
            }
        }
    }
    score
}

#[test]
fn additive_selection_matches_independent_product() {
    let mut data = None;
    let emitted = example(|show, price| {
        let memory = show.admit(&VmTarget::default()).unwrap();
        let all = product(show);
        assert!(all.len() > 1);
        let best = all.iter().map(|p| score(show, p)).min().unwrap();
        assert_eq!(price, best);
        let actual = winners(show.compiler);
        assert_eq!(score(show, &actual), best);
        for (&class, &choice) in &actual {
            assert_eq!(show.compiler.chosen(class), choice);
        }
        data = Some(memory);
    });
    let expected = data.unwrap();
    assert_eq!(expected.image, emitted.image_bytes());
    assert_eq!(expected.workspace, emitted.workspace_bytes());
}

#[test]
fn shared_signal_price_can_exceed_machine_capacity() {
    let definitions = check_script("effect Lamp { sample { #ffffff } }")
        .unwrap()
        .script
        .into_definitions();
    let call = definitions[0].invoke(vec![], Box::default()).unwrap();
    let mut compiler = Compiler::default();
    let clip = compiler.clip(
        Binding {
            invocation: &call,
            live: vec![],
            constants: Default::default(),
        },
        Site {
            id: Some(1),
            start: SampleTime::from_ticks(0),
            duration: SampleDuration::from_ticks(TICKS),
            target: 0,
            snapshots: vec![],
            voice: false,
        },
    );
    let layer = compiler.layer(0, true, [clip]);
    let mut signal = layer;
    for _ in 0..128 {
        // One more VM mixer, but two edges priced at the entire previous cost.
        let inputs = compiler.pack([signal, signal]);
        signal = compiler.add(crate::show::Table::Mix, (inputs,));
    }
    let root = compiler.root(signal, [layer, clip]);
    compiler.saturate(None);
    let score = compiler.extract(root).unwrap();
    assert!(u128::try_from(&*score).is_err());
    assert_eq!(compiler.uses(compiler.chosen(signal)).len(), 129);
}

#[test]
fn selected_plan_checks_exact_capacity() {
    example(|show, _| {
        let memory = show.admit(&VmTarget::default()).unwrap();
        let picks = winners(show.compiler);
        let exact = VmTarget {
            image_limit: Some(memory.image),
            workspace_limit: Some(memory.workspace),
        };
        let admitted = show.admit(&exact).unwrap();
        assert_eq!(admitted.image, memory.image);
        assert_eq!(admitted.workspace, memory.workspace);
        assert_eq!(winners(show.compiler), picks);
        for limited in [
            VmTarget {
                image_limit: Some(memory.image - 1),
                ..exact
            },
            VmTarget {
                workspace_limit: Some(memory.workspace - 1),
                ..exact
            },
        ] {
            assert!(matches!(
                show.admit(&limited),
                Err(crate::TargetError::Capacity { .. })
            ));
        }
    });
}

#[test]
fn translated_keys_preserve_each_lane_and_iteration() {
    use crate::VmTarget;
    use donder_language::vm::Instruction;
    let d = check_script(
        "
        effect Cells { sample {
            let v=sum for k in 2..27 {
                let x=floor(pixel.fraction*21.0)+(k % 5-2);
                let y=round(pixel.fraction*7.0)+(k // 5-2);
                let a=rand(x*1.3+y*3.0);
                let b=rand(x*2.7+y*5.0);
                let c=rand(x*4.1+y*7.0);
                let d=rand(x*8.5+y*9.0);
                (a+b+c+d)*pixel.fraction
            };
            rgb(v*0.01,0.0,0.0)
        } }
    ",
    )
    .unwrap()
    .script
    .into_definitions()
    .remove(0);
    let mut expected = None;
    // Build the untiled control directly. Extraction only sees the deterministic
    // schedule, so changing a price cannot request a second lowering.
    for tile in [false, true] {
        let mut db = crate::lower::Database::default();
        let mut choices = crate::vm::candidates::open(&mut db, &d, false);
        if !tile {
            for choice in &mut choices {
                let choice = donder_language::Shared::get_mut(choice).unwrap();
                for projection in choice.facts.projections.values_mut() {
                    projection.shifts = None;
                }
            }
        }
        let p =
            crate::vm::cost::standalone::minimum_for(&mut db.eg, &choices, &VmTarget::default())
                .unwrap()
                .encode(&db.eg);
        assert!(
            p.bytecode()
                .instructions()
                .any(|op| matches!(op, Instruction::Distinct { .. }))
        );
        assert_eq!(
            p.bytecode()
                .instructions()
                .any(|op| matches!(op, Instruction::Tile { .. })),
            tile
        );
        let mut player = playback::show(PIXELS, &p.bind(vec![]).unwrap(), 1, &[]).into_playback();
        let colors = player.evaluate(playback::time(0)).colors().to_vec();
        assert_ne!(colors[0], colors[PIXELS - 1]);
        assert_eq!(expected.get_or_insert_with(|| colors.clone()), &colors);
    }
}
