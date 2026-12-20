use donder_frontend::check_script;
use donder_language::surface::expressions::{Op, Product};

#[test]
fn helper_products_and_bindings_survive_checking() {
    let document = check_script(
        "fn pair(x: float) -> (float, float) { (x, x) }
    effect Probe { sample { let values = pair(progress); rgb(values.0, values.1, 0.0) } }",
    )
    .unwrap();
    let script = document.script;
    let helper = &script.helpers()[0];
    assert_eq!(helper.name.as_str(), "pair");
    assert!(matches!(&helper.result,Product::Tuple(items) if items.len()==2));
    let body = script.definitions().next().unwrap().body();
    let (name, value) = &body.graph.locals()[0];
    assert_eq!(name.as_str(), "values");
    for n in value.leaves() {
        assert!(
            matches!(body.graph.op(n),Op::Call {function,arguments,..} if function==&helper.name && arguments.len()==1)
        );
    }
}
