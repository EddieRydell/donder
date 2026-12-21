use super::*;
use crate::{dto::GuiEdit, projection::GuiPlacement};
use donder_project_io::{ROOT, load_documents};
use std::collections::BTreeMap;

const DATA: &str = r##"
import fx from <glow.donder>;
Project stage { format: 10, description: none, layout: plan, routes: [] }
Layout plan { description: none, root: [lamp], items: [
    Fixture { name: lamp, description: none, definition: strip, transform: Transform { position:(0m,0m,0m),rotation:(0,0,0),scale:(1,1,1) } }
] }
FixtureDefinition strip { description: none, shapes: [] }
InputDevice midi {
  description: none, driver: Midi { port: none },
  controls: [
    Axis { name: dial, description: none, input: ControlChange { number: 7, channel: none } },
    Button { name: keyboard, description: none, input: Notes { low: 21, high: 108, channel: none } },
  ],
}
Console show {
  description: none, frame_rate: 100,
  marks: [MarkCollection { name: beat, description: none, color: #00ffff, times: [] }],
  layers: [Layer { name: main, description: none, color: #ffffff, enabled: true }],
  clips: [], always: [], events: [],
  graph: Graph {
    nodes: [LayerNode { layer: main, position: (0,0) }, RootNode { position: (1,1) }],
    edges: [Edge { from: layers.main, to: root }]
  }
}
"##;
fn open() -> (Workspace, Id) {
    let session = load_documents(&BTreeMap::from([
        (ROOT.into(), DATA.into()),
        (
            "glow.donder".into(),
            "effect Glow { param level: float in 0.0..1.0 = 0.5; sample { #ffffff * level } }"
                .into(),
        ),
    ]))
    .unwrap();
    let id = session.find(Target::Console, "show").unwrap();
    let mut w = Workspace::new(session);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    (w, id)
}
fn apply(w: &mut Workspace, edit: GuiEdit) -> Result<()> {
    let proposed = w.gui_edits(w.revision(), &[edit])?;
    w.accept(proposed, true)
}
fn control(n: usize) -> ConsoleControlRef {
    ConsoleControlRef {
        device: Reference {
            path: ROOT.into(),
            object_key: "midi".into(),
        },
        control: n,
    }
}
fn glow() -> Reference {
    Reference {
        path: "glow.donder".into(),
        object_key: "Glow".into(),
    }
}
fn add(mode: ConsolePlayMode) -> GuiEdit {
    GuiEdit::Console {
        edit: ConsoleGuiEdit::AddEffectAction {
            target: SequenceTarget { fixture: 1 },
            effect: glow(),
            control: control(2),
            event: ConsoleEventKind::Press,
            mode,
            initial_color: "#ffffff".into(),
        },
    }
}
fn actions(id: usize, actions: Vec<ConsoleAction>) -> GuiEdit {
    GuiEdit::Put {
        sites: vec![GuiSite {
            object: None,
            member: Some(GuiMember::Event { id }),
            field: GuiField::Whole,
        }],
        value: GuiValue::Actions { actions },
    }
}

#[test]
fn paired_hold_removes_only_the_last_effect_and_preserves_other_actions() {
    let (mut w, id) = open();
    let before = w.console(id).unwrap();
    let device = &before.input_devices[0];
    assert!(device.buttons[0].notes);
    assert_eq!(device.buttons[0].control, 2);
    assert_eq!(device.axes[0].control, 1);
    apply(&mut w, add(ConsolePlayMode::Held)).unwrap();
    let view = w.console(id).unwrap();
    assert_eq!(view.events.len(), 2);
    assert_eq!(
        view.events[0].actions,
        [ConsoleAction::Start {
            clip_id: 1,
            length_seconds: 4.
        }]
    );
    assert_eq!(view.events[1].actions, [ConsoleAction::Stop { clip_id: 1 }]);
    assert_eq!(view.events[0].input.control, control(2));
    apply(
        &mut w,
        GuiEdit::Console {
            edit: ConsoleGuiEdit::AddAction {
                control: control(2),
                event: ConsoleEventKind::Press,
                action: ConsoleAction::Mark { into: 1 },
            },
        },
    )
    .unwrap();
    let both = w.console(id).unwrap();
    assert_eq!(both.events[0].actions.len(), 2);
    apply(&mut w, actions(1, vec![ConsoleAction::Mark { into: 1 }])).unwrap();
    let now = w.console(id).unwrap();
    assert!(now.composition.clips.is_empty());
    assert_eq!(now.events.len(), 1);
    assert_eq!(now.events[0].actions, [ConsoleAction::Mark { into: 1 }]);
    w.undo().unwrap();
    assert_eq!(w.console(id).unwrap(), both);
    w.undo().unwrap();
    w.undo().unwrap();
    assert_eq!(w.console(id).unwrap(), before);
}
#[test]
fn scaled_length_and_live_parameter_sources_round_trip_through_the_inspector() {
    let (mut w, id) = open();
    apply(&mut w, add(ConsolePlayMode::ForTime)).unwrap();
    let before = w.console(id).unwrap();
    assert_eq!(
        before.events[0].actions,
        [ConsoleAction::Play {
            clip_id: 1,
            copies: 1,
            length: ConsolePlayLength::Fixed {
                duration_seconds: 1.
            }
        }]
    );
    let length = ConsolePlayLength::Scaled {
        by: ConsoleLengthSource::Axis {
            control: control(1),
        },
        shortest_seconds: 0.5,
        longest_seconds: 1.75,
    };
    let play = ConsoleAction::Play {
        clip_id: 1,
        copies: 4,
        length: length.clone(),
    };
    apply(&mut w, actions(1, vec![play.clone()])).unwrap();
    assert_eq!(w.console(id).unwrap().events[0].actions, [play]);
    assert!(
        apply(
            &mut w,
            actions(
                1,
                vec![ConsoleAction::Play {
                    clip_id: 1,
                    copies: 17,
                    length
                }]
            )
        )
        .is_err()
    );
    let target = SequenceAutomationTarget::ClipParam {
        clip_id: 1,
        param: "level".into(),
    };
    let window = GuiWindow {
        low: 0.1,
        high: 0.9,
    };
    let select = |source| GuiEdit::Console {
        edit: ConsoleGuiEdit::ControlParam {
            target: target.clone(),
            source,
            window: window.clone(),
        },
    };
    apply(
        &mut w,
        select(Some(ConsoleParamSource::Control {
            control: control(1),
        })),
    )
    .unwrap();
    let linked = w.console(id).unwrap();
    assert_eq!(linked.events[1].event, ConsoleEventKind::Move);
    assert_eq!(
        linked.events[1].actions,
        [ConsoleAction::Set {
            target: target.clone(),
            window: window.clone()
        }]
    );
    apply(
        &mut w,
        select(Some(ConsoleParamSource::Played {
            from: ConsolePlayedQuantity::PitchClass,
        })),
    )
    .unwrap();
    let hit = w.console(id).unwrap();
    assert_eq!(hit.events.len(), 1);
    assert_eq!(
        hit.composition.clips[0].placement,
        GuiPlacement::Played {
            values: vec![ConsolePlayedValue {
                param: "level".into(),
                from: ConsolePlayedQuantity::PitchClass,
                window: window.clone()
            }]
        }
    );
    apply(&mut w, select(None)).unwrap();
    assert_eq!(
        w.console(id).unwrap().composition.clips[0].placement,
        GuiPlacement::Played { values: vec![] }
    );
}
#[test]
fn always_lengths_frame_rate_and_projected_shape() {
    let (mut w, id) = open();
    apply(
        &mut w,
        GuiEdit::Console {
            edit: ConsoleGuiEdit::AddAlwaysEffect {
                effect: glow(),
                initial_color: "#ffffff".into(),
                target: SequenceTarget { fixture: 1 },
            },
        },
    )
    .unwrap();
    let view = w.console(id).unwrap();
    assert_eq!(view.always, [1]);
    assert_eq!(view.composition.clips[0].always_length_seconds, Some(4.));
    let change = |seconds| GuiEdit::Put {
        sites: vec![GuiSite {
            object: None,
            member: Some(GuiMember::Clip { id: 1 }),
            field: GuiField::Always,
        }],
        value: GuiValue::OptionalSeconds { seconds },
    };
    apply(&mut w, change(Some(1.25))).unwrap();
    apply(
        &mut w,
        GuiEdit::Put {
            sites: vec![GuiSite {
                object: None,
                member: None,
                field: GuiField::FrameRate,
            }],
            value: GuiValue::Count { count: 60 },
        },
    )
    .unwrap();
    let view = serde_json::to_value(w.console(id).unwrap()).unwrap();
    assert_eq!(view["clips"][0]["alwaysLengthSeconds"], 1.25);
    assert_eq!(view["frameRate"], 60);
    assert_eq!(
        view["inputDevices"][0]["buttons"][0]["input"]["type"],
        "notes"
    );
    apply(&mut w, change(None)).unwrap();
    assert!(w.console(id).unwrap().always.is_empty());
}

#[test]
fn jam_inspector_keeps_both_button_edges_when_changing_a_parameter_window() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let session = donder_project_io::load(root).unwrap();
    let id = session.find(Target::Console, "jam").unwrap();
    let mut w = Workspace::new(session);
    w.set_focus(Focus {
        object: Some(id),
        ..Default::default()
    })
    .unwrap();
    let view = w.console(id).unwrap();
    assert_eq!(view.perform_index, 0);
    assert_eq!(view.events.len(), 6);
    assert_eq!(view.input_devices[0].buttons.len(), 4);
    assert_eq!(view.always, [1]);
    assert_eq!(view.events[3].actions, [ConsoleAction::Mark { into: 1 }]);
    let input = &view.events[4].input;
    assert_eq!(input.control_name, "boost");
    let target = SequenceAutomationTarget::ClipParam {
        clip_id: 1,
        param: "decay_seconds".into(),
    };
    let window = GuiWindow {
        low: 0.2,
        high: 0.7,
    };
    apply(
        &mut w,
        GuiEdit::Console {
            edit: ConsoleGuiEdit::ControlParam {
                target: target.clone(),
                source: Some(ConsoleParamSource::Control {
                    control: input.control.clone(),
                }),
                window: window.clone(),
            },
        },
    )
    .unwrap();
    let changed = w.console(id).unwrap();
    assert_eq!(changed.events[4].event, ConsoleEventKind::Press);
    assert_eq!(changed.events[5].event, ConsoleEventKind::Release);
    for row in &changed.events[4..6] {
        assert_eq!(
            row.actions,
            [ConsoleAction::Set {
                target: target.clone(),
                window: window.clone()
            }]
        );
    }
    assert_eq!(w.clip_details(id, &[1, 2, 3]).unwrap().len(), 3);
    w.undo().unwrap();
    assert_eq!(w.console(id).unwrap(), view);
}
