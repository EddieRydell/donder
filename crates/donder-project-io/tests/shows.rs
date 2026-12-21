use donder_model::{
    Selection,
    data::{Declaration as D, Target},
};
use donder_project_io::{State, assets::Cache, load};

#[test]
fn retained_projects() {
    let mut failures = Vec::new();
    for name in ["starter", "stanford_room", "rydell_house"] {
        let mut session = load(format!("../../examples/{name}")).unwrap();
        let mut shows = Vec::new();
        for (_, doc) in session.documents() {
            for &id in &doc.declarations {
                if doc.state == State::Deferred
                    || matches!(
                        session.project.target(id),
                        Some(Target::Sequence | Target::Console)
                    )
                {
                    shows.push(id);
                }
            }
        }
        assert!(!shows.is_empty());
        for id in shows {
            let title = session.project.names[&id].clone();
            eprintln!("{name}/{title}");
            if let Err(d) = session.demand(id) {
                failures.push((title, d));
                continue;
            }
            assert!(matches!(
                session.project.get(id),
                Ok(D::Sequence(_) | D::Console(_))
            ));
            if let Err(d) = session.program(id, &Selection::All, &mut Cache::default()) {
                eprintln!("Error {title}: {d:?}");
                failures.push((title, d));
            }
        }
        if failures.is_empty() {
            session.check_all().unwrap();
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
