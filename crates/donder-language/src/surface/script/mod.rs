mod audio;
mod words;
pub use words::{BuiltinId, ContextId};
mod declarations;
pub(crate) use declarations::{check_ranges, map_curves};
pub mod keywords;

pub use audio::{AudioSpec, Setting};
pub use declarations::{OperatorInputDecl, ParamDecl, ParamRange, program_params, program_values};
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeclarationKind {
    Effect,
    Operator,
}
pub const ROOT_NODE: &str = "root";
