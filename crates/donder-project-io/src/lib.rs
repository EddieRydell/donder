#![forbid(unsafe_code)]
pub mod analysis;
pub mod assets;
pub mod codec;
mod create;
mod data;
pub use create::create;
pub use donder_model::PROJECT_FORMAT_VERSION;

mod session;
pub use session::{
    Code, Diagnostic, Diagnostics, Document, DocumentId, ExternalChange, Import, Position,
    ProjectSession, ROOT, Resolution, SaveError, Severity, State, encode, load, load_documents,
    recover,
};
