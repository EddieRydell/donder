use super::{BUILTINS, CONTEXT, ContextValue, Lowering, Ty, context, lookup, reserved};
use donder_ir::Type;
use donder_values::{Kind, Primitive};
use std::collections::BTreeSet;

#[test]
fn names_and_variadic_arguments_are_unambiguous() {
    let mut names = BTreeSet::new();
    for value in CONTEXT {
        assert!(names.insert(value.name));
        assert_eq!(context(value.name), Some(value));
        assert!(reserved(value.name.split('.').next().unwrap()));
        match value.value {
            ContextValue::Observe(o) => assert_eq!(o.result(&[]), Some(Type::Scalar(value.kind))),
            ContextValue::Constant(_) => assert_eq!(value.kind, Kind::Float),
        }
    }
    for b in BUILTINS {
        assert!(names.insert(b.name));
        assert_eq!(lookup(b.name), Some(b));
        assert!(!b.example.is_empty() && !b.description.is_empty());
        let mut overloads = BTreeSet::new();
        for sig in b.signatures {
            let n = sig.parameters.len();
            assert!(n > 0 && sig.accepts_arity(n));
            assert!(!sig.accepts_arity(n - 1));
            assert_eq!(sig.accepts_arity(n + 1), sig.variadic);
            assert!(overloads.insert(sig.parameters.iter().map(|p| p.ty).collect::<Vec<_>>()));
            if sig.variadic {
                assert_eq!(sig.parameter(n), sig.parameters.last());
                assert_eq!(sig.parameters[0].ty, sig.result);
            } else {
                assert_eq!(sig.parameter(n), None);
            }
        }
    }
    assert_eq!((BUILTINS.len(), CONTEXT.len()), (66, 26));
}

#[test]
fn surface_signatures_match_checked_scalar_and_observation_signatures() {
    let mut found = BTreeSet::new();
    for b in BUILTINS {
        for sig in b.signatures {
            let inputs = || {
                sig.parameters
                    .iter()
                    .map(|p| p.ty.ir().unwrap())
                    .collect::<Vec<_>>()
            };
            let result = sig.result.ir();
            match sig.lowering {
                Lowering::Primitive(op) => {
                    let kinds = inputs()
                        .into_iter()
                        .map(|t| match t {
                            Type::Scalar(k) => k,
                            _ => panic!("non-scalar primitive {}", b.name),
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(op.result(&kinds).map(Type::Scalar), result, "{}", b.name);
                    assert!(found.insert((op, kinds)));
                }
                Lowering::Observe(op) => assert_eq!(op.result(&inputs()), result, "{}", b.name),
                Lowering::ArrayLength => assert_eq!(sig.parameters[0].ty, Ty::Array),
                _ => {}
            }
        }
    }
    // Show composition is internal. Operators have their own surface syntax. Every overload of a named
    // primitive must be reachable via the registry.
    for &(op, kinds) in Primitive::SIGNATURES {
        if op == Primitive::Lighten {
            assert!(!found.contains(&(op, kinds.to_vec())));
        } else if !matches!(
            op,
            Primitive::Add
                | Primitive::Sub
                | Primitive::Mul
                | Primitive::Div
                | Primitive::FloorDiv
                | Primitive::Rem
                | Primitive::Neg
                | Primitive::Not
                | Primitive::Equal
                | Primitive::Less
                | Primitive::LessEqual
        ) {
            assert!(found.contains(&(op, kinds.to_vec())), "{op:?} {kinds:?}");
        }
    }
}
