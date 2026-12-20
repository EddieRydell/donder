mod tests {
    use donder_model::ControllerPortId;
    use donder_model::{
        ControllerId, ControllerOutput, DonderProject, Retain, SelectedShow, ShowId,
    };
    use indexmap::IndexSet;

    fn starter() -> DonderProject {
        let path = camino::Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
        donder_project_io::check_project(&path, &Default::default(), &mut Default::default())
            .into_session()
            .unwrap()
            .project()
            .clone()
    }

    fn addresses(selection: &SelectedShow<'_>) -> Vec<(u32, ControllerOutput)> {
        selection
            .outputs()
            .map(|(index, _, port)| (index, port))
            .collect()
    }

    #[test]
    fn controller_selection_preserves_requested_order_and_original_indices() {
        let project = starter();
        let sequence = project
            .reusable::<donder_model::Sequence>()
            .get_index(0)
            .unwrap()
            .0;
        let controllers_store = project.reusable::<donder_model::Controller>();
        let mut controllers = controllers_store.keys().rev().copied().collect::<Vec<_>>();
        controllers.push(controllers[0]);
        let selected = project
            .show(
                ShowId::Sequence(*sequence),
                Retain::Controllers(&controllers),
            )
            .unwrap();
        let all = project
            .show(ShowId::Sequence(*sequence), Retain::All)
            .unwrap();
        let expected = (0..controllers_store.len())
            .rev()
            .map(|index| index as u32)
            .flat_map(|index| {
                addresses(&all)
                    .into_iter()
                    .filter(move |(i, _)| *i == index)
            })
            .collect::<Vec<_>>();
        assert_eq!(addresses(&selected), expected);
    }

    #[test]
    fn port_selection_is_a_stable_set_and_unknown_ports_reject_the_whole_selection() {
        let project = starter();
        let sequence = project
            .reusable::<donder_model::Sequence>()
            .get_index(0)
            .unwrap()
            .0;
        let all = project
            .show(ShowId::Sequence(*sequence), Retain::All)
            .unwrap();
        let outputs = all.outputs().collect::<Vec<_>>();
        let first = outputs[0];
        let last = *outputs.last().unwrap();
        let requested = [(*last.1, last.2), (*first.1, first.2), (*last.1, last.2)];
        let selected = project
            .show(ShowId::Sequence(*sequence), Retain::Outputs(&requested))
            .unwrap();
        let expected = [(last.0, last.2), (first.0, first.2)]
            .into_iter()
            .collect::<IndexSet<_>>();
        assert_eq!(
            addresses(&selected),
            expected.into_iter().collect::<Vec<_>>()
        );
        let unknown = [(*first.1, ControllerOutput::Port(ControllerPortId(u32::MAX)))];
        assert!(
            project
                .show(ShowId::Sequence(*sequence), Retain::Outputs(&unknown))
                .is_err()
        );
    }

    #[test]
    fn an_unknown_controller_is_not_silently_omitted() {
        let project = starter();
        let sequence = project
            .reusable::<donder_model::Sequence>()
            .get_index(0)
            .unwrap()
            .0;
        let controllers_store = project.reusable::<donder_model::Controller>();
        let first = controllers_store.get_index(0).unwrap().0;
        let missing = ControllerId(u32::MAX);
        assert!(
            project
                .show(
                    ShowId::Sequence(*sequence),
                    Retain::Controllers(&[*first, missing])
                )
                .is_err()
        );
    }

    #[test]
    fn empty_output_lists_are_valid_but_absent_sequences_are_not_selected() {
        let mut project = starter();
        let sequence = *project
            .reusable::<donder_model::Sequence>()
            .get_index(0)
            .unwrap()
            .0;
        for retain in [Retain::Controllers(&[]), Retain::Outputs(&[])] {
            assert!(
                project
                    .show(ShowId::Sequence(sequence), retain)
                    .unwrap()
                    .outputs()
                    .len()
                    == 0
            );
        }
        let edits = project
            .reusable::<donder_model::Sequence>()
            .keys()
            .cloned()
            .map(|id| donder_model::ProjectEdit::Remove(id.into()))
            .collect::<Vec<_>>();
        project.apply_edits(edits).unwrap();
        assert!(
            project
                .show(ShowId::Sequence(sequence), Retain::All)
                .is_err()
        );
    }
}
