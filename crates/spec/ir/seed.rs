use donder_runtime_types::{Type, Value};
/// Empty extrema have no scalar identity. Lower the empty state to a
/// private sentinel. The target projects it back to missing on fold exit.
pub(super) fn reduction_seed(reducer: donder_language::ir::Reducer, ty: &Type) -> Value {
    use donder_language::ir::{Reducer, reduce_identity};
    match (reducer, ty) {
        (Reducer::Max, Type::Float) => Value::Float(f32::NEG_INFINITY),
        (Reducer::Min, Type::Float) => Value::Float(f32::INFINITY),
        _ => reduce_identity(reducer, ty).unwrap_or_else(|| unreachable!("checked reduction type")),
    }
}
