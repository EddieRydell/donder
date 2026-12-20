//! Independent, deliberately expensive oracle for the final show graph.
//! Only the test emits the losing implementations.
use crate::show::Head;
use crate::{
    Compiler, ShowCost,
    show::{Binding, Module, Site, View},
    vm::pipeline::{Placement, Show},
};
use donder_frontend::check_script;
use donder_language::{time::SampleDuration, time::SampleTime, values::Value, vm::STRIP};
use donder_runtime::PreparedShow;
use donder_test_support::playback;
use egg::Id;
use std::collections::{BTreeMap, HashMap};

type Picks = HashMap<Id, Id>;
const TICKS: u32 = 6_000_000;
const PIXELS: usize = 137;

fn example(choose: impl FnOnce(&Show<'_, '_>) -> Picks) -> PreparedShow {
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
        let mut m = Module::default();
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
        let layer = m.add(Head::Layer(0, true), clips.clone());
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
        let root = m.add(
            Head::Show,
            [output, layer].into_iter().chain(clips).collect::<Vec<_>>(),
        );
        m.saturate(root, &mut Compiler::default(), None).unwrap();
        let selected = choose(&Show {
            module: &m,
            root,
            domain: builder.domain(),
            placement: &placement,
        });
        assert!(
            m.graph
                .analysis
                .functions
                .values()
                .all(|f| f.encoded.get().is_none())
        );
        m.place(root, &selected, builder, placement)
    })
}

// Enumerate the full product of class members, then quotient out choices
// made unreachable by fusion. No production assignment or pruning code.
fn product(show: &Show<'_, '_>) -> Vec<Picks> {
    let m = show.module;
    let mut groups = BTreeMap::<Id, Vec<Id>>::new();
    for (i, e) in m.graph.nodes().iter().enumerate() {
        let id = Id::from(i);
        if matches!(e.head, Head::Calls | Head::Layer(..))
            || (e.head == Head::Apply
                && !e.signals().is_empty()
                && matches!(m.node(e.children[0]).head, Head::Candidate(_)))
        {
            groups.entry(m.graph.find(id)).or_default().push(id);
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
        let v = View {
            module: m,
            selected: &p,
        };
        let live = v.uses(v.chosen(output));
        p.retain(|_, id| {
            m.node(*id).head == Head::Calls || live.iter().any(|(node, _)| node == id)
        });
        if !unique.contains(&p) {
            unique.push(p);
        }
    }
    unique
}

fn work(show: &Show<'_, '_>, selected: &Picks) -> crate::vm::cost::Totals {
    let m = show.module;
    let v = View {
        module: m,
        selected,
    };
    let declarations = &m.node(show.root).children;
    let mut total = crate::vm::cost::Work {
        clip_checks: 1,
        clip_calls: 1,
        layer_visits: 1,
        fills: PIXELS as u64,
        signal_visits: 1,
        ..Default::default()
    }
    .integrate(TICKS.into());
    for &id in &declarations[1..] {
        if let Head::Clip(..) = m.node(id).head {
            let app = v.chosen(m.node(id).children[0]);
            let f = &m.graph.analysis.functions[&m.node(app).children[0]];
            let price = f.work_at(
                &show.domain,
                show.placement.targets[m.target(app) as usize],
                &[],
            );
            total += price.integrate(m.timing(id).1.as_ticks().into());
        }
    }
    for (id, _) in v.uses(v.chosen(declarations[0])) {
        let e = m.node(id);
        if e.head == Head::Apply {
            let f = &m.graph.analysis.functions[&e.children[0]];
            let strips = (0..PIXELS.div_ceil(STRIP)).map(|i| crate::vm::cost::Strip {
                lanes: (PIXELS - i * STRIP).min(STRIP),
                geometry: (PIXELS - i * STRIP).min(STRIP),
                new_target: i == 0,
                ..Default::default()
            });
            total += f.cost().estimate(strips).integrate(TICKS.into());
            total.operator_calls += u128::from(TICKS);
            total.signal_visits += u128::from(TICKS);
        }
    }
    total
}

#[test]
fn every_generated_show_competes_before_emission() {
    let mut data = None;
    example(|show| {
        let costs = show.costs(&crate::vm::cost::Target::default()).unwrap();
        let all = product(show);
        let first = all[0].clone();
        let mut predicted = vec![];
        show.for_each_cost(&crate::vm::cost::Target::default(), |cost, picks| {
            predicted.push((picks.clone(), cost))
        })
        .unwrap();
        data = Some((costs, all, predicted));
        first
    });
    let (costs, all, mut predicted) = data.unwrap();
    println!(
        "{} derivations, {} frontier points",
        all.len(),
        costs.plans.len()
    );
    assert!(all.len() >= 8);
    assert_eq!(costs.visited, all.len());
    let mut oracle = vec![];
    for picks in all {
        let mut cost = ShowCost::default();
        let image = example(|show| {
            cost.events = work(show, &picks);
            cost.work = cost
                .events
                .weighted(&crate::vm::cost::Target::default().weights);
            picks.clone()
        });
        cost.image = image.image_bytes();
        cost.workspace = image.workspace_bytes();
        let index = predicted.iter().position(|(p, _)| p == &picks).unwrap();
        assert_eq!(cost, predicted.swap_remove(index).1);
        oracle.push(cost);
    }
    assert!(predicted.is_empty());
    let mut expected = oracle.clone();
    expected.retain(|p| {
        !oracle
            .iter()
            .any(|q| p != q && q.work <= p.work && q.image <= p.image && q.workspace <= p.workspace)
    });
    expected.sort_by_key(|p| (p.image, p.workspace, p.work));
    expected.dedup();
    assert_eq!(
        expected,
        costs.plans.iter().map(|p| p.cost).collect::<Vec<_>>()
    );
    for limit in [0, 128, 4096, usize::MAX] {
        let key = |p: &ShowCost| {
            (
                p.image
                    .saturating_sub(costs.reference.saturating_add(limit)),
                p.work,
            )
        };
        let chosen = Compiler::with_specialization_budget(limit).select(&costs, true, None);
        assert_eq!(Some(key(&chosen.cost)), oracle.iter().map(key).min());
    }
    let loss = |p: &ShowCost| p.work + 1_000_000 * (p.image + 3 * p.workspace) as u128;
    let chosen = Compiler::with_policy(loss).select(&costs, true, None);
    assert_eq!(Some(loss(&chosen.cost)), oracle.iter().map(loss).min());
}

#[test]
fn targets_score_complete_witnesses_before_dominance() {
    use crate::vm::cost::{Estimate, MemoryPolicy, Target};
    let target = Target {
        objective: Some(|e| e.events.row_reads.saturating_mul(e.events.dispatches)),
        ..Target::default()
    };
    example(|show| {
        let mut all = vec![];
        show.for_each_cost(&Target::default(), |c, _| all.push(c))
            .unwrap();
        let costs = show.costs(&target).unwrap();
        assert_eq!(costs.visited, all.len());
        assert_eq!(
            costs.plans.iter().map(|p| p.cost.work).min(),
            all.iter()
                .map(|p| p.events.row_reads * p.events.dispatches)
                .min()
        );
        let cap = all.iter().map(|p| p.workspace).min().unwrap();
        let limited = Target {
            workspace: MemoryPolicy {
                limit: Some(cap),
                pressure: 7,
            },
            ..target
        };
        let frontier = show.costs(&limited).unwrap();
        assert!(frontier.plans.iter().all(|p| p.cost.workspace == cap));
        let e = Estimate {
            workspace: cap,
            ..Estimate::default()
        };
        assert_eq!(limited.loss(&e), Some(7 * cap as u128));
        let smaller = Target {
            workspace: MemoryPolicy {
                limit: Some(cap - 1),
                pressure: 0,
            },
            ..target
        };
        assert!(matches!(
            show.costs(&smaller),
            Err(crate::TargetError::Capacity { .. })
        ));
        frontier.plans[0].picks.clone()
    });
}

#[test]
fn translated_keys_preserve_each_lane_and_iteration() {
    use crate::vm::cost::Target;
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
        let mut choices =
            crate::vm::candidates::open(crate::lower::lower(&d).body(), false).unwrap();
        if !tile {
            for choice in &mut choices {
                let choice = donder_language::Shared::get_mut(choice).unwrap();
                for projection in choice.facts.projections.values_mut() {
                    projection.shifts = None;
                }
                choice.facts.execution.tiled = false;
            }
        }
        let p = crate::vm::cost::standalone::minimum_for(&choices, &Target::default())
            .unwrap()
            .encode();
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
