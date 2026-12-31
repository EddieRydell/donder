use super::DesktopState;
use donder_editor::dto::{
    FixtureTarget, GuiDocument, GuiDocumentChange, GuiDocumentRequest, GuiEdit, GuiEditUpdate,
    GuiField, GuiMember, GuiSite, GuiValue, LayoutGuiEdit, SequenceAutomationResize,
    SequenceAutomationTarget, SequenceEffectReference, SequenceGuiEdit, SequencePasteAnchor,
    SequenceResizeEdge, SequenceSelection,
};
use donder_model::{AutomationTarget, Sequence, SequenceId};
use std::sync::Arc;

struct Timeline {
    state: DesktopState,
    id: SequenceId,
    effect: u32,
    automation: u32,
    root: camino::Utf8PathBuf,
    /// The system clipboard's text, as the commands would leave it.
    clipboard: std::cell::RefCell<String>,
    _temporary: tempfile::TempDir,
}

#[test]
fn moving_and_resizing_a_mixed_selection_is_atomic_and_never_rebinds_automation() {
    let timeline = Timeline::new();
    let before = timeline.sequence();
    timeline.selection_edit(SequenceGuiEdit::MoveClips {
        ids: clip_refs(vec![timeline.effect], vec![timeline.automation]),
        time_delta_seconds: 1.0,
        anchor_lane: 0,
        lane_delta: 1,
    });
    let moved = timeline.sequence();
    let clip = moved
        .composition
        .clips
        .iter()
        .find(|clip| clip.id.0 == timeline.effect)
        .unwrap();
    let moved_automation = automation(&moved, timeline.automation);
    assert_eq!(clip.target.0, timeline.targets()[1].fixture);
    assert_eq!(moved_automation.target, clip.target);
    assert_eq!(
        moved_automation.automation(),
        automation(&before, timeline.automation).automation()
    );
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), before);
    timeline.state.redo_active_edit();
    assert_eq!(timeline.sequence(), moved);
    timeline.selection_edit(SequenceGuiEdit::ResizeClips {
        ids: clip_refs(vec![timeline.effect], vec![timeline.automation]),
        edge: SequenceResizeEdge::Right,
        automation: SequenceAutomationResize::Crop,
        time_delta_seconds: 1.0,
    });
    let resized = timeline.sequence();
    assert_eq!(
        resized
            .composition
            .clips
            .iter()
            .find(|clip| clip.id.0 == timeline.effect)
            .unwrap()
            .timing()
            .unwrap()
            .1
            .as_seconds_f64(),
        clip.timing().unwrap().1.as_seconds_f64() + 1.0
    );
    assert_eq!(
        automation(&resized, timeline.automation)
            .timing()
            .unwrap()
            .1
            .as_seconds_f64(),
        moved_automation.timing().unwrap().1.as_seconds_f64() + 1.0
    );
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), moved);
}

impl Timeline {
    fn new() -> Self {
        let (temporary, root) = crate::desktop_foundation_tests::tests::starter_copy();
        let path = root.join("effects/standard.donder");
        let mut source = fs_err::read_to_string(&path).unwrap();
        source.push_str("\neffect RowTest { param level: float in 0.0..1.0 = 0.5; sample { rgb(level, level, level) } }\n");
        fs_err::write(path, source).unwrap();
        let state = DesktopState::new(|_| {});
        state.open_project_path(root.as_str());
        let mut settings = state.snapshot().settings;
        settings.autosave_project_edits = false;
        state.update_app_settings(settings);
        let session = state.project_session().unwrap();
        let (id, sequence) = session
            .project()
            .objects::<donder_model::Sequence>()
            .find(|(_, sequence)| !sequence.composition.clips.is_empty())
            .unwrap();
        let mut timeline = Self {
            state,
            id,
            effect: sequence.composition.clips[0].id.0,
            automation: 0,
            root,
            clipboard: std::cell::RefCell::default(),
            _temporary: temporary,
        };
        timeline.put(
            GuiSite::of(
                Some(GuiMember::Clip {
                    id: timeline.effect,
                }),
                Some(GuiField::Definition),
            ),
            GuiValue::Effect {
                effect: SequenceEffectReference {
                    path: "effects/standard.donder".into(),
                    effect_name: "RowTest".into(),
                },
                initial_color: sequence.composition.layers[0].color.to_hex(),
            },
        );
        timeline.edit(SequenceGuiEdit::AddAutomationFor {
            target: SequenceAutomationTarget::ClipParam {
                clip_id: timeline.effect,
                param: "level".into(),
            },
        });
        timeline.automation = timeline.sequence().composition.clips.iter().find(|clip| clip.automation().is_some_and(|automation| automation.bindings.iter().any(|binding|
            matches!(&binding.target, AutomationTarget::ClipParam { clip_id, .. } if clip_id.0 == timeline.effect)
        ))).unwrap().id.0;
        timeline
    }

    fn request(&self) -> GuiDocumentRequest {
        let address = self.state.project_session().unwrap().address_of(self.id);
        GuiDocumentRequest {
            project_revision: self.state.snapshot().project_revision,
            path: address.document().to_string(),
            object_key: address.object().into(),
        }
    }

    fn edit(&self, edit: SequenceGuiEdit) {
        let result = self
            .state
            .apply_gui_edit(self.request(), GuiEdit::Sequence { edit });
        assert!(
            matches!(result.document, GuiDocument::Sequence { .. }),
            "{:?}",
            result.document
        );
    }

    fn put(&self, site: GuiSite, value: GuiValue) {
        let result = self
            .state
            .apply_gui_edit(self.request(), GuiEdit::put(site, value));
        assert!(
            matches!(result.document, GuiDocument::Sequence { .. }),
            "{:?}",
            result.document
        );
    }

    fn selection_edit(&self, edit: SequenceGuiEdit) -> GuiEditUpdate {
        let result = self
            .state
            .edit_gui_document(self.request(), GuiEdit::Sequence { edit });
        assert!(
            matches!(
                result.change,
                GuiDocumentChange::SequenceClips { .. }
                    | GuiDocumentChange::Document {
                        document: GuiDocument::Sequence { .. }
                    }
            ),
            "{:?}",
            result.change
        );
        result
    }

    fn copy(&self, selection: SequenceSelection) {
        let (_, text) = self
            .state
            .copy_sequence_selection(self.request(), selection);
        *self.clipboard.borrow_mut() = text.unwrap();
    }

    fn cut(&self, selection: SequenceSelection) {
        let (_, text) = self.state.cut_sequence_selection(self.request(), selection);
        *self.clipboard.borrow_mut() = text.unwrap();
    }

    fn paste_at(&self, lane: u32) -> GuiEditUpdate {
        self.state.paste_sequence(
            self.request(),
            SequencePasteAnchor {
                lane: Some(lane),
                time_seconds: 0.0,
            },
            &self.clipboard.borrow(),
        )
    }

    fn sequence(&self) -> Sequence {
        self.state
            .project_session()
            .unwrap()
            .project()
            .get::<donder_model::Sequence>(self.id)
            .unwrap()
            .clone()
    }

    /// The effect clip and automation ids of a clip selection.
    fn ids(&self, selection: SequenceSelection) -> (Vec<u32>, Vec<u32>) {
        let SequenceSelection::Clips { ids } = selection else {
            panic!("clip selection missing")
        };
        let sequence = self.sequence();
        ids.into_iter()
            .partition(|id| automation_of(&sequence, *id).automation().is_none())
    }

    fn selection(&self) -> SequenceSelection {
        clips(vec![self.effect], vec![self.automation])
    }

    /// The target of every timeline lane, in display order.
    fn targets(&self) -> Vec<FixtureTarget> {
        let GuiDocument::Sequence { document } =
            self.state.get_gui_document(self.request()).document
        else {
            panic!("sequence document missing")
        };
        document
            .targets
            .into_iter()
            .map(|lane| lane.target)
            .collect()
    }

    fn paste(&self, lane: u32) -> SequenceSelection {
        let result = self.paste_at(lane);
        assert!(
            matches!(
                result.change,
                GuiDocumentChange::SequenceClips { .. }
                    | GuiDocumentChange::Document {
                        document: GuiDocument::Sequence { .. }
                    }
            ),
            "{:?}",
            result.change
        );
        result.selection.unwrap()
    }
}

#[test]
fn mixed_clipboard_remaps_bindings_and_is_one_undoable_persisted_edit() {
    let timeline = Timeline::new();
    let before = timeline.sequence();
    timeline.copy(timeline.selection());
    let target = timeline.targets()[1].clone();
    let (clip_ids, automation_ids) = timeline.ids(timeline.paste(1));
    let pasted = timeline.sequence();
    let clip = pasted
        .composition
        .clips
        .iter()
        .find(|clip| clip.id.0 == clip_ids[0])
        .unwrap();
    let automation = automation(&pasted, automation_ids[0]);
    assert_eq!(clip.target.0, target.fixture);
    assert_eq!(automation.target, clip.target);
    assert!(
        matches!(&automation.automation().unwrap().bindings[0].target, AutomationTarget::ClipParam { clip_id, .. } if clip_id == &clip.id)
    );
    assert_ne!(clip.id.0, timeline.effect);
    assert_ne!(automation.id.0, timeline.automation);
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), before);
    timeline.state.redo_active_edit();
    assert_eq!(timeline.sequence(), pasted);
    timeline.state.save_all().unwrap();
    let reopened = donder_project_io::check_project(
        &timeline.root,
        &Default::default(),
        &mut Default::default(),
    )
    .into_session()
    .unwrap();
    assert_eq!(
        reopened
            .project()
            .get::<donder_model::Sequence>(timeline.id)
            .unwrap(),
        &pasted
    );
}

#[test]
fn out_of_bounds_paste_is_atomic_and_does_not_consume_history() {
    let timeline = Timeline::new();
    timeline.copy(timeline.selection());
    let before = timeline.sequence();
    let (clip_ids, _) = timeline.ids(timeline.paste(1));
    timeline.copy(clips(vec![timeline.effect, clip_ids[0]], vec![]));
    let session = timeline.state.project_session().unwrap();
    let rejected = timeline.paste_at(timeline.targets().len() as u32 - 1);
    assert_eq!(
        rejected.snapshot.status,
        "The clips don't fit below this row."
    );
    assert!(Arc::ptr_eq(
        &session,
        &timeline.state.project_session().unwrap()
    ));
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), before);
}

#[test]
fn an_automation_copied_or_cut_without_its_clip_pastes_unbound() {
    let timeline = Timeline::new();
    let selection = || clips(vec![], vec![timeline.automation]);
    timeline.copy(selection());
    let (_, automation_ids) = timeline.ids(timeline.paste(1));
    let sequence = timeline.sequence();
    assert!(
        automation(&sequence, automation_ids[0])
            .automation()
            .unwrap()
            .bindings
            .is_empty()
    );
    let original = automation(&sequence, timeline.automation);
    timeline.cut(selection());
    let (_, automation_ids) = timeline.ids(timeline.paste(2));
    let pasted = timeline.sequence();
    let moved = automation(&pasted, automation_ids[0]);
    assert!(moved.automation().unwrap().bindings.is_empty());
    assert_eq!(
        moved.automation().unwrap().curve,
        original.automation().unwrap().curve
    );
}

#[test]
fn shared_members_have_a_lane_per_group_and_move_from_the_nearest_copy() {
    let timeline = Timeline::new();
    let session = timeline.state.project_session().unwrap();
    let layout = session.address_of(session.project().root().layout);
    let request = GuiDocumentRequest {
        project_revision: timeline.state.snapshot().project_revision,
        path: layout.document().to_string(),
        object_key: layout.object().into(),
    };
    let GuiDocument::Layout { document: layout } =
        timeline.state.get_gui_document(request.clone()).document
    else {
        panic!("layout document missing")
    };
    let lanes = timeline.targets();
    let (first, second) = (lanes[1].fixture, lanes[2].fixture);
    let mut fixtures = layout.fixtures;
    fixtures.push(donder_editor::dto::GuiLayoutFixture {
        id: 100,
        name: "Pair".into(),
        description: None,
        kind: donder_editor::dto::GuiLayoutFixtureKind::Group {
            members: [first, second]
                .map(|id| donder_editor::dto::GuiGroupMember::Item { id })
                .to_vec(),
        },
    });
    let mut root = layout.root;
    root.push(100);
    let result = timeline.state.apply_gui_edit(
        GuiDocumentRequest {
            project_revision: timeline.state.snapshot().project_revision,
            ..request
        },
        GuiEdit::Layout {
            edit: LayoutGuiEdit::SetFixtures { fixtures, root },
        },
    );
    assert!(
        matches!(result.document, GuiDocument::Layout { .. }),
        "{:?}",
        result.document
    );
    // The shared fixtures appear under both groups, as the same targets.
    let GuiDocument::Sequence { document } =
        timeline.state.get_gui_document(timeline.request()).document
    else {
        panic!("sequence document missing")
    };
    let pair = lanes.len();
    let lanes = document.targets;
    assert_eq!(lanes.len(), pair + 3);
    assert_eq!(lanes[pair].target.fixture, 100);
    assert_eq!(lanes[pair + 1].target.fixture, first);
    assert_eq!(lanes[pair + 2].target.fixture, second);
    assert_eq!((lanes[1].occurrences, lanes[pair + 1].occurrences), (2, 2));
    assert_eq!((lanes[0].occurrences, lanes[pair].occurrences), (1, 1));
    assert_eq!(lanes[pair + 1].depth, 1);
    let clip_target = || {
        timeline
            .sequence()
            .composition
            .clips
            .iter()
            .find(|clip| clip.id.0 == timeline.effect)
            .unwrap()
            .target
            .0
    };
    let move_clip = |anchor_lane: usize, lane_delta| {
        timeline.selection_edit(SequenceGuiEdit::MoveClips {
            ids: clip_refs(vec![timeline.effect], vec![]),
            time_delta_seconds: 0.0,
            anchor_lane: anchor_lane as u32,
            lane_delta,
        });
    };
    move_clip(0, 1);
    assert_eq!(clip_target(), first);
    // Moving up from the copy under `Pair` reaches `Pair`, not the lane above
    // the first copy.
    move_clip(pair + 1, -1);
    assert_eq!(clip_target(), 100);
}

/// A selection of effect clips and automations.
fn clips(effects: Vec<u32>, automation: Vec<u32>) -> SequenceSelection {
    SequenceSelection::Clips {
        ids: clip_refs(effects, automation),
    }
}

fn clip_refs(effects: Vec<u32>, automation: Vec<u32>) -> Vec<u32> {
    effects.into_iter().chain(automation).collect()
}

/// Clip `id` of `sequence`.
fn automation_of(sequence: &Sequence, id: u32) -> &donder_model::Clip {
    sequence
        .composition
        .clips
        .iter()
        .find(|clip| clip.id.0 == id)
        .unwrap()
}

/// Automation `id` of `sequence`.
fn automation(sequence: &Sequence, id: u32) -> &donder_model::Clip {
    let clip = automation_of(sequence, id);
    assert!(clip.automation().is_some());
    clip
}

#[test]
fn audio_automation_keeps_its_source_and_bindings_across_a_cut() {
    let timeline = Timeline::new();
    let site = GuiSite::of(
        Some(GuiMember::Clip {
            id: timeline.automation,
        }),
        Some(GuiField::Points),
    );
    let settings = donder_editor::dto::AudioCurveSettings {
        low: 30.,
        high: 120.,
        attack: 0.01,
        release: 0.18,
        normalization: donder_editor::dto::AudioNormalization::None,
        gain: 1.,
        floor: 0.,
        invert: false,
        offset: 0.,
        response: serde_json::from_str(
            r#"{"points":[{"time":0,"value":0},{"time":1,"value":1}],"tensions":[0]}"#,
        )
        .unwrap(),
    };
    timeline.put(
        site.clone(),
        GuiValue::AudioCurve {
            settings: settings.clone(),
        },
    );
    let before = timeline.sequence();
    let clip = automation(&before, timeline.automation);
    let (start, duration) = clip.timing().unwrap();
    let source = clip.automation().unwrap();
    assert!(matches!(
        source.curve,
        donder_model::AutomationCurve::Audio(_)
    ));
    timeline.selection_edit(SequenceGuiEdit::SplitClips {
        ids: vec![timeline.automation],
        time_seconds: start.as_seconds_f64() + duration.as_seconds_f64() / 2.,
    });
    let split = timeline.sequence();
    assert_eq!(
        split
            .composition
            .clips
            .iter()
            .filter(|clip| clip.automation() == Some(source))
            .count(),
        2
    );
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), before);
    timeline.put(
        site,
        GuiValue::Curve {
            curve: settings.response,
        },
    );
    assert!(matches!(
        automation(&timeline.sequence(), timeline.automation)
            .automation()
            .unwrap()
            .curve,
        donder_model::AutomationCurve::Manual(_)
    ));
    timeline.state.undo_active_edit();
    assert_eq!(timeline.sequence(), before);
    timeline.state.save_all().unwrap();
    crate::desktop_foundation_tests::tests::assert_reloads(
        &timeline.root,
        &timeline.state.project_session().unwrap(),
    );
}
