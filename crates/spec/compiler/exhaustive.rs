//! Independent, deliberately expensive oracle for the final show graph.
//! Only the test emits the losing implementations.
use crate::{
    Compiler, PreparedShow, ShowCost,
    ir::{Binding, Module, Show, Site, View},
};
use donder_language::{ir::Head, script::check_script};
use donder_runtime_types::{SampleDuration, SampleTime, Value, bytecode::STRIP};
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
    .unwrap();
    playback::build(PIXELS, playback::timing(TICKS), |builder, target| {
        let mut m = Module::default();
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
        });
        assert!(
            m.graph
                .analysis
                .functions
                .values()
                .all(|f| f.encoded.get().is_none())
        );
        m.place(root, &selected, builder)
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
                && matches!(m.node(e.children[0]).head, Head::Execute(_)))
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

fn work(show: &Show<'_, '_>, selected: &Picks) -> u128 {
    let m = show.module;
    let v = View {
        module: m,
        selected,
    };
    let declarations = &m.node(show.root).children;
    let mut total = 0;
    for &id in &declarations[1..] {
        if let Head::Clip(..) = m.node(id).head {
            let app = v.chosen(m.node(id).children[0]);
            let f = &m.graph.analysis.functions[&m.node(app).children[0]];
            let price = f.price_at(&show.domain, m.target(app)).primary();
            total += u128::from(price) * u128::from(m.timing(id).1.as_ticks());
        }
    }
    for (id, _) in v.uses(v.chosen(declarations[0])) {
        let e = m.node(id);
        if e.head == Head::Apply {
            let f = &m.graph.analysis.functions[&e.children[0]];
            let strips = (0..PIXELS.div_ceil(STRIP)).map(|i| crate::work::Strip {
                lanes: (PIXELS - i * STRIP).min(STRIP),
                new_target: i == 0,
                ..Default::default()
            });
            total += u128::from(f.cost().estimate(strips).loss().primary()) * u128::from(TICKS);
        }
    }
    total
}

#[test]
fn every_generated_show_competes_before_emission() {
    let mut data = None;
    example(|show| {
        let costs = show.costs().unwrap();
        let all = product(show);
        let first = all[0].clone();
        let mut predicted = vec![];
        show.for_each_cost(|cost, picks| predicted.push((picks.clone(), cost)))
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
            cost.work = work(show, &picks);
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
