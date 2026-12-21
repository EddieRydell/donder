use super::*;
use donder_project_io::{ROOT, load_documents};

const SCENE: &str = r#"
Project show { format: 10, description: none, layout: plan, routes: [] }
Layout plan { description: none, root: [row], items: [
  Group { name: row, description: none, members: [Slice { fixture: lamp, start: 0, count: 2 }] },
  Fixture { name: lamp, description: "porch", definition: line, transform: Transform { position: (2m, 3m, 1m), rotation: (0,0,90), scale: (1,1,1) } }
] }
FixtureDefinition line { description: none, shapes: [
  Shape { name: wire, diameter: 0.02m, reverse: true, transform: Transform { position: (1m, 0m, 0m), rotation: (0,0,90), scale: (2,1,1) }, geometry: Line { length: 1, count: 3 } }
] }
"#;
fn scene() -> (Workspace, Id, Id) {
    let s = load_documents(&BTreeMap::from([(ROOT.into(), SCENE.into())])).unwrap();
    let layout = s.find(Target::Layout, "plan").unwrap();
    let fixture = s.find(Target::FixtureDefinition, "line").unwrap();
    (Workspace::new(s), layout, fixture)
}
fn close(point: &Point3Meters, p: [f64; 3]) {
    assert!(
        (point.vec() - DVec3::from(p)).length() < 1e-5,
        "{point:?} {p:?}"
    )
}

#[test]
fn rejected_spatial_drafts_identify_the_original_inspector_row() {
    let (mut w, l, f) = scene();
    let mut layout = w.layout(l).unwrap();
    let GuiLayoutKind::Fixture { transform, .. } = &mut layout.fixtures[1].kind else {
        panic!()
    };
    transform.position.x_meters = f64::NAN;
    let mut fixture = w.fixture(f).unwrap();
    fixture.elements[0].name.clear();
    for (object, edit, expected, field) in [
        (
            l,
            GuiEdit::Layout {
                edit: LayoutGuiEdit::SetFixtures {
                    fixtures: layout.fixtures,
                    root: layout.root,
                },
            },
            GuiMember::LayoutItem { id: 2 },
            GuiField::Placement,
        ),
        (
            f,
            GuiEdit::Fixture {
                edit: FixtureGuiEdit::SetElements {
                    elements: fixture.elements,
                },
            },
            GuiMember::Shape { id: 1 },
            GuiField::Name,
        ),
    ] {
        w.set_focus(crate::Focus {
            object: Some(object),
            ..Default::default()
        })
        .unwrap();
        let batch = [edit];
        let error = w.gui_edits(w.revision(), &batch).err().unwrap();
        let site = w.gui_problem(&batch, &error).site.unwrap();
        assert_eq!(site.member, Some(expected));
        assert_eq!(site.field, field);
        assert_eq!(w.history(), (0, 0));
    }
}
fn layout_change(w: &mut Workspace, layout: Id, edit: LayoutGuiEdit) {
    let proposal = w
        .propose(w.revision(), |s, _| layout_edit(s, layout, edit))
        .unwrap();
    w.accept(proposal, true).unwrap();
}
#[test]
fn repeated_and_overlapping_target_pixels_are_counted_once_in_the_tree() {
    let (mut w, id, _) = scene();
    let mut view = w.layout(id).unwrap();
    assert_eq!(view.target_pixel_counts, [2, 3]);
    let GuiLayoutKind::Group { members } = &mut view.fixtures[0].kind else {
        panic!()
    };
    members.push(GuiGroupMember::Slice {
        fixture: 2,
        start: 1,
        count: 2,
    });
    layout_change(
        &mut w,
        id,
        LayoutGuiEdit::SetFixtures {
            fixtures: view.fixtures,
            root: view.root,
        },
    );
    assert_eq!(w.layout(id).unwrap().target_pixel_counts, [3, 3]);
}
fn fixture_change(w: &mut Workspace, fixture: Id, edit: FixtureGuiEdit) {
    let proposal = w
        .propose(w.revision(), |s, _| fixture_edit(s, fixture, edit))
        .unwrap();
    w.accept(proposal, true).unwrap();
}
#[test]
fn transforms_handles_reversal_and_conversion_follow_the_same_physical_order() {
    let (mut w, l, f) = scene();
    let view = w.fixture(f).unwrap();
    assert_eq!(view.render_plan.pixels.len(), 3);
    close(&view.handles[0].position, [1., 0., 0.]);
    close(&view.handles[1].position, [1., 2., 0.]);
    close(&view.render_plan.pixels[0].position, [1., 2., 0.]);
    let layout = w.layout(l).unwrap();
    assert_eq!(layout.render_plan.pixels[0].owner, 2);
    close(&layout.render_plan.pixels[0].position, [0., 4., 1.]);
    let new_end = Point3Meters::read(DVec3::new(4., 0., 0.));
    fixture_change(
        &mut w,
        f,
        FixtureGuiEdit::MoveHandle {
            id: 1,
            index: 1,
            position: new_end,
        },
    );
    let moved = w.fixture(f).unwrap();
    close(&moved.render_plan.pixels[0].position, [4., 0., 0.]);
    close(&moved.render_plan.pixels[1].position, [2.5, 0., 0.]);
    close(&moved.render_plan.pixels[2].position, [1., 0., 0.]);
    fixture_change(&mut w, f, FixtureGuiEdit::ConvertToPixels { id: 1 });
    let discrete = w.fixture(f).unwrap();
    assert_eq!(discrete.elements.len(), 3);
    for (old, new) in moved
        .render_plan
        .pixels
        .iter()
        .zip(discrete.render_plan.pixels)
    {
        close(&new.position, old.position.vec().to_array());
    }
    w.undo().unwrap();
    assert_eq!(w.fixture(f).unwrap(), moved);
    w.undo().unwrap();
    assert_eq!(w.fixture(f).unwrap(), view);
}
#[test]
fn rename_add_remove_and_repeat_preserve_slices_and_typed_history() {
    let (mut w, l, _) = scene();
    let initial = w.layout(l).unwrap();
    let mut fixtures = initial.fixtures.clone();
    fixtures[1].name = "Porch Light".into();
    layout_change(
        &mut w,
        l,
        LayoutGuiEdit::SetFixtures {
            fixtures,
            root: vec![1],
        },
    );
    assert_eq!(w.layout(l).unwrap().fixtures[1].name, "porch_light");
    layout_change(
        &mut w,
        l,
        LayoutGuiEdit::RepeatFixtures {
            ids: vec![1],
            offsets: vec![Point3Meters::read(DVec3::X)],
        },
    );
    let repeated = w.layout(l).unwrap();
    assert_eq!(repeated.root, [1, 3]);
    assert_eq!(repeated.fixtures.len(), 4);
    assert_eq!(repeated.fixtures[3].name, "porch_light_copy");
    let GuiLayoutKind::Fixture { definition, .. } = &repeated.fixtures[3].kind else {
        panic!()
    };
    assert_eq!(definition.path, "fixtures/porch_light_copy.data.donder");
    let copy = w
        .session()
        .find_address(&definition.path, &definition.object_key)
        .unwrap();
    let original = w.session().find(Target::FixtureDefinition, "line").unwrap();
    assert_ne!(copy, original);
    assert_eq!(
        w.fixture(original).unwrap().elements,
        w.fixture(copy).unwrap().elements
    );
    assert_eq!(
        repeated.fixtures[2].kind,
        GuiLayoutKind::Group {
            members: vec![GuiGroupMember::Slice {
                fixture: 4,
                start: 0,
                count: 2
            }]
        }
    );
    close(&repeated.render_plan.pixels[3].position, [1., 4., 1.]);
    layout_change(&mut w, l, LayoutGuiEdit::RemoveItems { ids: vec![3, 4] });
    let removed = w.layout(l).unwrap();
    assert_eq!(removed.fixtures.len(), 2);
    assert_eq!(removed.root, [1]);
    for _ in 0..3 {
        w.undo().unwrap()
    }
    assert_eq!(w.layout(l).unwrap(), initial);
}
#[test]
fn new_definition_and_placement_commit_together_and_cycles_are_rejected() {
    let (mut w, l, _) = scene();
    let base = w.layout(l).unwrap();
    let GuiLayoutKind::Fixture { transform, .. } = base.fixtures[1].kind.clone() else {
        panic!()
    };
    layout_change(
        &mut w,
        l,
        LayoutGuiEdit::AddDefinition {
            name: "New Strip".into(),
            parent: Some(1),
            transform,
        },
    );
    let created = w
        .session()
        .find(Target::FixtureDefinition, "new_strip")
        .unwrap();
    assert!(w.fixture(created).unwrap().elements.is_empty());
    assert_eq!(
        w.fixture(created).unwrap().source_ref.path,
        "fixtures/new_strip.data.donder"
    );
    let bad = LayoutGuiEdit::AddMember {
        id: 1,
        to: Some(1),
        before: None,
    };
    assert!(
        w.propose(w.revision(), |s, _| layout_edit(s, l, bad))
            .is_err()
    );
    assert_eq!(w.history(), (1, 0));
    w.undo().unwrap();
    assert_eq!(w.layout(l).unwrap(), base);
    assert!(
        w.session()
            .find(Target::FixtureDefinition, "new_strip")
            .is_none()
    );
}

#[test]
fn dragging_in_world_space_edits_local_control_points_and_preserves_wiring() {
    let (mut w, _, fixture) = scene();
    let mut element = w.fixture(fixture).unwrap().elements.remove(0);
    element.reverse = false;
    for (shape, index, world, expected) in [
        (
            GuiFixtureShape::Polyline {
                points: [DVec3::ZERO, DVec3::X, DVec3::Y]
                    .map(Point3Meters::read)
                    .to_vec(),
                count: 4,
            },
            1,
            [0., 4., 0.],
            [1., 0., 0.],
        ),
        (
            GuiFixtureShape::Grid {
                columns: 2,
                rows: 3,
                width: 1.,
                height: 2.,
                axis: GuiGridAxis::Columns,
                corner: GuiGridCorner::TopRight,
                serpentine: true,
            },
            1,
            [-2., 4., 0.],
            [-2., 4., 0.],
        ),
        (
            GuiFixtureShape::Arc {
                radius: 1.,
                start_degrees: 0.,
                sweep_degrees: -180.,
                count: 3,
                closed: false,
            },
            2,
            [2., 0., 0.],
            [1., 2., 0.],
        ),
    ] {
        element.shape = shape;
        fixture_change(
            &mut w,
            fixture,
            FixtureGuiEdit::SetElements {
                elements: vec![element.clone()],
            },
        );
        let before = w.fixture(fixture).unwrap();
        fixture_change(
            &mut w,
            fixture,
            FixtureGuiEdit::MoveHandle {
                id: 1,
                index,
                position: Point3Meters::read(world.into()),
            },
        );
        let updated = w.fixture(fixture).unwrap();
        close(&updated.handles[index].position, world);
        close(&updated.render_plan.pixels[0].position, expected);
        w.undo().unwrap();
        assert_eq!(w.fixture(fixture).unwrap(), before);
    }
}

#[test]
fn membership_edits_keep_shared_children_and_an_ordered_root() {
    let (mut w, layout, _) = scene();
    layout_change(
        &mut w,
        layout,
        LayoutGuiEdit::AddMember {
            id: 2,
            to: None,
            before: Some(1),
        },
    );
    assert_eq!(w.layout(layout).unwrap().root, [2, 1]);
    layout_change(
        &mut w,
        layout,
        LayoutGuiEdit::MoveMember {
            id: 2,
            from: None,
            to: Some(1),
            before: None,
        },
    );
    let grouped = w.layout(layout).unwrap();
    assert_eq!(grouped.root, [1]);
    let GuiLayoutKind::Group { members } = &grouped.fixtures[0].kind else {
        panic!()
    };
    assert_eq!(members.len(), 2);
    layout_change(
        &mut w,
        layout,
        LayoutGuiEdit::RemoveMember {
            id: 2,
            from: Some(1),
        },
    );
    assert_eq!(w.layout(layout).unwrap().root, [1]);
    layout_change(&mut w, layout, LayoutGuiEdit::RemoveItems { ids: vec![1] });
    let flattened = w.layout(layout).unwrap();
    assert_eq!(flattened.root, [1]);
    assert_eq!(flattened.fixtures[0].name, "lamp");
    assert_eq!(flattened.render_plan.pixels.len(), 3);
}
