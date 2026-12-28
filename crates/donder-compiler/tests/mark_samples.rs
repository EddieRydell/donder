use camino::Utf8PathBuf;
use donder_model::Retain;

use donder_language::TargetScope;
use donder_language::time::SampleTime;
use donder_language::values::Identifier;
use donder_language::{DonderDuration, DonderTime};
use donder_language::{
    values::Color, values::Curve, values::CurvePoint, values::Gradient, values::GradientStop,
};
use donder_model::DonderProject;
use donder_model::SequenceId;
use donder_model::{CurveValue, GradientValue, ParamValue};
use donder_project_io::{ProjectSession, check_project};
use donder_runtime::PreparedShow;
use donder_runtime::ShowPlayback;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
enum MarkEffect {
    Chase,
    Wipe,
    Pulse,
}

impl MarkEffect {
    fn name(self) -> &'static str {
        match self {
            Self::Chase => "MarkChase",
            Self::Wipe => "MarkWipe",
            Self::Pulse => "MarkPulse",
        }
    }

    fn duration_param(self) -> &'static str {
        match self {
            Self::Chase => "chase_seconds",
            Self::Wipe => "wipe_seconds",
            Self::Pulse => "decay_seconds",
        }
    }
}

fn starter() -> ProjectSession {
    let root = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    check_project(&root, &Default::default(), &mut Default::default())
        .into_session()
        .unwrap()
}

fn shape(start: f32, end: f32) -> ParamValue {
    ParamValue::Curve(CurveValue::Literal(Curve {
        points: vec![
            CurvePoint {
                position: 0.0,
                value: start,
            },
            CurvePoint {
                position: 1.0,
                value: end,
            },
        ],
    }))
}

fn prepared(
    project: &ProjectSession,
    effect: MarkEffect,
    marks_ms: &[u64],
    scope: TargetScope,
) -> PreparedShow {
    prepared_with_chase_position(project, effect, marks_ms, scope, shape(0.0, 1.0))
}

fn prepared_with_chase_position(
    project: &ProjectSession,
    effect: MarkEffect,
    marks_ms: &[u64],
    scope: TargetScope,
    chase_position: ParamValue,
) -> PreparedShow {
    let (project, id) = configured_project(project, effect, marks_ms, scope, chase_position);
    donder_compiler::Compiler::default()
        .compile(
            project
                .show(donder_model::ShowId::Sequence(id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap()
}

fn configured_project(
    project: &ProjectSession,
    effect: MarkEffect,
    marks_ms: &[u64],
    scope: TargetScope,
    chase_position: ParamValue,
) -> (DonderProject, SequenceId) {
    let session = project;
    let mut project = session.project().clone();
    let name = effect.name();
    let definition = *project
        .reusable::<donder_model::ScriptDefinition>()
        .iter()
        .find(|(_, definition)| definition.name() == name)
        .unwrap()
        .0;
    let (sequence_id, sequence) = project
        .objects::<donder_model::Sequence>()
        .find(|(sequence_id, _)| {
            session
                .source()
                .declared_name((*sequence_id).into())
                .is_some_and(|name| name.as_str() == "layer_test")
        })
        .unwrap();
    let mut sequence = sequence.clone();
    sequence
        .composition
        .clips
        .retain(|clip| clip.effect().is_some());
    sequence.composition.marks[0].marks = marks_ms
        .iter()
        .map(|&ms| donder_model::Mark::at(DonderTime(Duration::from_millis(ms))))
        .collect();
    let mut instance = (*sequence.composition.clips[0]).clone();
    let authored = instance.effect_mut().unwrap();
    authored.layer = sequence.composition.layers[0].id.clone();
    authored.definition = definition;
    authored.scope = scope;
    authored.params.clear();
    instance.placement = donder_model::Placement::Timed {
        start: DonderTime(Duration::ZERO),
        duration: DonderDuration(Duration::from_secs(4)),
    };
    let mut set = |name: &str, value| {
        instance
            .effect_mut()
            .unwrap()
            .params
            .insert(Identifier::new(name.into()).unwrap(), value);
    };
    set(
        "beats",
        ParamValue::Marks(Some(sequence.composition.marks[0].id)),
    );
    set("offset_seconds", ParamValue::Float(0.125));
    set(effect.duration_param(), ParamValue::Float(1.0));
    let accent = ParamValue::Gradient(GradientValue::Literal(Gradient {
        space: donder_language::values::GradientSpace::LinearRgb,
        stops: vec![GradientStop {
            position: 0.0,
            color: Color::from_bytes([255, 128, 64]),
        }],
    }));
    if matches!(effect, MarkEffect::Pulse) {
        set("accent", accent);
        // 113 pixels per fixture leaves partial clusters at fixture edges.
        set("cluster_width_pixels", ParamValue::Int(7));
        set("clusters_per_mark", ParamValue::Int(3));
        set("seed", ParamValue::Float(0.75));
    } else {
        set("gradients", ParamValue::Array(vec![accent]));
    }
    // A nonzero endpoint distinguishes explicit pulse lifetime from endpoint holding.
    set("pulse_shape", shape(1.0, 0.25));
    match effect {
        MarkEffect::Chase => {
            set("chase_position", chase_position);
        }
        MarkEffect::Wipe => {
            set("wipe_positions", ParamValue::Array(vec![shape(0.0, 1.0)]));
            set("direction_angle", shape(0.125, 0.125));
            set("pulse_width", ParamValue::Float(0.25));
        }
        MarkEffect::Pulse => {}
    }
    sequence.composition.clips = vec![std::sync::Arc::new(instance)];
    let id = sequence_id;
    project.put((id, sequence)).unwrap();
    (project, id)
}

fn colors(playback: &mut ShowPlayback, milliseconds: u32) -> Vec<Color> {
    playback
        .evaluate(SampleTime::from_ticks(milliseconds * 1000))
        .colors()
        .to_vec()
}

fn assert_same_colors(effect: MarkEffect, actual: &[Color], expected: &[Color], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context}: pixel count");
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        // Chase and MarkChase can specialize their normalized positions
        // differently. Preserve every onset and cutoff exactly. Within a
        // lit pulse allow a few 16-bit intensity steps of arithmetic rounding
        // (e.g. from hoisted reciprocal/affine rewrites).
        if matches!(effect, MarkEffect::Chase) {
            for (a, b) in [
                (actual.red, expected.red),
                (actual.green, expected.green),
                (actual.blue, expected.blue),
            ] {
                assert_eq!(a == 0.0, b == 0.0, "{context}: pixel {index}: {a} vs {b}");
                assert!(
                    (a - b).abs() <= 4.0 / 65535.0,
                    "{context}: pixel {index}: {a} vs {b}"
                );
            }
        } else {
            assert_eq!(actual, expected, "{context}: pixel {index}");
        }
    }
}

// Independent reference: one ordinary effect placed at the mark's arrival time.
// No mark query or mark-effect implementation is involved in this playback.
fn single_pass_reference(
    project: &ProjectSession,
    effect: MarkEffect,
    mark_ms: u64,
    scope: TargetScope,
    trajectory: ParamValue,
) -> PreparedShow {
    let (mut project, id) = configured_project(project, effect, &[mark_ms], scope, trajectory);
    let name = match effect {
        MarkEffect::Chase => "Chase",
        MarkEffect::Wipe => "Wipe",
        MarkEffect::Pulse => "Pulse",
    };
    let definition = *project
        .reusable::<donder_model::ScriptDefinition>()
        .iter()
        .find(|(_, definition)| definition.name() == name)
        .unwrap()
        .0;
    let mut sequence = project.get::<donder_model::Sequence>(id).unwrap().clone();
    let instance = std::sync::Arc::make_mut(&mut sequence.composition.clips[0]);
    instance.effect_mut().unwrap().definition = definition;
    instance.placement = donder_model::Placement::Timed {
        start: DonderTime(Duration::from_millis(mark_ms + 125)),
        duration: DonderDuration(Duration::from_secs(1)),
    };
    let params = &mut instance.effect_mut().unwrap().params;
    for name in ["beats", "offset_seconds", effect.duration_param()] {
        params.shift_remove(name).unwrap();
    }
    let gradient = if matches!(effect, MarkEffect::Pulse) {
        for name in ["cluster_width_pixels", "clusters_per_mark", "seed"] {
            params.shift_remove(name).unwrap();
        }
        params.shift_remove("accent").unwrap()
    } else {
        let ParamValue::Array(mut gradients) = params.shift_remove("gradients").unwrap() else {
            panic!("gradient fixture must be an array");
        };
        gradients.remove(0)
    };
    params.insert(Identifier::new("gradient".into()).unwrap(), gradient);
    if matches!(effect, MarkEffect::Wipe) {
        let ParamValue::Array(mut positions) = params.shift_remove("wipe_positions").unwrap()
        else {
            panic!("wipe fixture must be an array");
        };
        params.insert(
            Identifier::new("wipe_position".into()).unwrap(),
            positions.remove(0),
        );
        params.insert(
            Identifier::new("direction_angle".into()).unwrap(),
            // MarkWipe authors turns; the ordinary Wipe parameter uses degrees.
            ParamValue::Float(45.0),
        );
    }
    project.put((id, sequence)).unwrap();
    donder_compiler::Compiler::default()
        .compile(
            project
                .show(donder_model::ShowId::Sequence(id), Retain::All)
                .unwrap()
                .program(),
        )
        .unwrap()
}

// MarkPulse shifts its cluster grid by a random offset per mark and lights each
// cluster by chance. Mask ordinary Pulse output with the same seeded rule.
fn selected_clusters(sequence: &PreparedShow, scope: TargetScope) -> Vec<bool> {
    use donder_language::sampling::deterministic_random_seed;
    const WIDTH: f32 = 7.0;
    let mark_seed = 0.75 + 1000.0;
    let shift = (deterministic_random_seed(mark_seed) * WIDTH).floor();
    let total = sequence
        .fixtures()
        .iter()
        .map(|fixture| fixture.pixel_count as usize)
        .sum::<usize>();
    let mut base = 0;
    sequence
        .fixtures()
        .iter()
        .flat_map(|fixture| {
            let (count, start) = match scope {
                TargetScope::WholeTarget => (total, base),
                TargetScope::PerFixture => (fixture.pixel_count as usize, 0),
            };
            base += fixture.pixel_count as usize;
            let cluster_count = ((count as f32 - 1.0 + shift) / WIDTH).floor() + 1.0;
            (0..fixture.pixel_count as usize).map(move |pixel| {
                let cluster = (((start + pixel) as f32 + shift) / WIDTH).floor();
                deterministic_random_seed(mark_seed * 31.0 + cluster) * cluster_count < 3.0
            })
        })
        .collect()
}

fn check_single_mark_lifetime(effect: MarkEffect) {
    let project = starter();
    for scope in [TargetScope::PerFixture, TargetScope::WholeTarget] {
        let mut playback = prepared(&project, effect, &[1000], scope).into_playback();
        let reference = single_pass_reference(&project, effect, 1000, scope, shape(0.0, 1.0));
        let mask =
            matches!(effect, MarkEffect::Pulse).then(|| selected_clusters(&reference, scope));
        let mut reference = reference.into_playback();
        let mut lit = false;
        for time in [0, 1124, 1125, 1250, 1500, 1750, 2000, 2125, 2500, 1250] {
            let actual = colors(&mut playback, time);
            let mut expected = colors(&mut reference, time);
            if let Some(mask) = &mask {
                for (color, selected) in expected.iter_mut().zip(mask) {
                    if !selected {
                        *color = Color::BLACK;
                    }
                }
            }
            assert_same_colors(
                effect,
                &actual,
                &expected,
                &format!("{effect:?} {scope:?} at {time}ms"),
            );
            if !(1125..2125).contains(&time) {
                assert!(
                    actual.iter().all(|color| *color == Color::BLACK),
                    "{effect:?} must be dark outside its pulse lifetime"
                );
            } else {
                lit |= actual.iter().any(|color| *color != Color::BLACK);
            }
        }
        assert!(lit, "{effect:?} fixture must contain visible output");
    }
}

fn compare_retrigger(effect: MarkEffect) {
    let project = starter();
    let scope = TargetScope::WholeTarget;
    let mut sampled = prepared(&project, effect, &[1000, 1250], scope).into_playback();
    let mut latest_only = prepared(&project, effect, &[1250], scope).into_playback();
    let mut old_only = prepared(&project, effect, &[1000], scope).into_playback();
    let mut discarded_visible_old_pulse = false;
    for time in [1375, 1500, 1625, 1750, 2000, 2375, 2500, 1500] {
        let actual = colors(&mut sampled, time);
        assert_same_colors(
            effect,
            &actual,
            &colors(&mut latest_only, time),
            &format!("{effect:?} latest mark at {time}ms"),
        );
        discarded_visible_old_pulse |= actual != colors(&mut old_only, time);
        if time >= 2375 {
            assert!(
                actual.iter().all(|color| *color == Color::BLACK),
                "{effect:?} remains lit after the last pulse ends"
            );
        }
    }
    assert!(
        discarded_visible_old_pulse,
        "{effect:?} fixture must distinguish the latest mark from the older pulse"
    );
}

#[test]
fn chase_obeys_mark_offset_and_pulse_lifetime() {
    check_single_mark_lifetime(MarkEffect::Chase);
}

#[test]
fn chase_retriggers_each_pixel_only_when_the_next_chase_arrives() {
    let project = starter();
    for scope in [TargetScope::WholeTarget, TargetScope::PerFixture] {
        for trajectory in [shape(0.0, 1.0), shape(1.0, 0.0)] {
            let prepare_chase = |marks| {
                prepared_with_chase_position(
                    &project,
                    MarkEffect::Chase,
                    marks,
                    scope,
                    trajectory.clone(),
                )
                .into_playback()
            };
            let mut sampled = prepare_chase(&[1000, 1250]);
            let mut old =
                single_pass_reference(&project, MarkEffect::Chase, 1000, scope, trajectory.clone())
                    .into_playback();
            let mut new =
                single_pass_reference(&project, MarkEffect::Chase, 1250, scope, trajectory.clone())
                    .into_playback();
            let mut preserved_old_pulse = false;
            for time in [1375, 1500, 1625, 1750, 2000, 2375, 2500, 1500] {
                let old = colors(&mut old, time);
                let new = colors(&mut new, time);
                let expected: Vec<_> = old
                    .iter()
                    .zip(&new)
                    .map(|(&old, &new)| if new != Color::BLACK { new } else { old })
                    .collect();
                preserved_old_pulse |= expected != new;
                assert_same_colors(
                    MarkEffect::Chase,
                    &colors(&mut sampled, time),
                    &expected,
                    &format!("{scope:?} latest arrival at {time}ms"),
                );
            }
            assert!(preserved_old_pulse);
        }
    }
}

#[test]
fn wipe_obeys_lifetime_and_retriggers_without_overlap() {
    check_single_mark_lifetime(MarkEffect::Wipe);
    compare_retrigger(MarkEffect::Wipe);
}

#[test]
fn pulse_obeys_lifetime_and_retriggers_without_overlap() {
    check_single_mark_lifetime(MarkEffect::Pulse);
    compare_retrigger(MarkEffect::Pulse);
}
