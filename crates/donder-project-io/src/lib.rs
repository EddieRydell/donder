#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

mod address;
pub use address::{DeclaredObject, DocumentId, SourceIdentity, validation_message};
mod analysis;
mod check_cache;
pub use check_cache::{MIN_DEFER_BYTES, ProjectCheckCache};
mod clipboard;
pub use clipboard::{read_sequence_clipboard, write_sequence_clipboard};
mod diagnostics;
mod document;
mod errors;
mod filesystem;
mod imports;
mod inclusion;
mod index;
mod loader;
pub mod templates;
pub use filesystem::{DiskReader, FileReader, MemoryTree, ProjectFiles};
mod project_config;
mod project_loading;
mod repair;
pub(crate) use project_config::canonicalize;
pub use project_config::{
    PROJECT_FORMAT_VERSION, PROJECT_ROOT_FILE, ProjectWorkspace, atomic_write, atomic_write_with,
    validate_document_path, validate_relative_path,
};
mod object_files;
mod param_schema;
mod path_refactor;
mod project_edit;
mod serialization;
mod session_edit;
pub use session_edit::{SessionEdit, SessionEditError, remove_documents};
mod source;
mod source_copy;
mod usage_index;

pub use analysis::{ProjectRecovery, RecoveryDocument, RecoveryObject};
pub use diagnostics::{
    IoDiagnostic, IoDiagnosticCode, IoDiagnosticSeverity, IoFix, IoRelatedLocation,
    ProjectCheckReport, TextPosition, TextRange, dsl_diagnostic,
};
pub use document::{DECLARATION_TYPE_NAMES, document_schema, param_refers, reference_targets};
pub use errors::ExportProjectError;
pub use imports::ensure_document_can_reference_object;
pub use inclusion::{Inclusion, include_document};
pub use index::{Link, LinkTarget, ProjectIndex, ScriptMember};
pub use object_files::object_document_path;
pub use param_schema::ParamValueShape;
pub use path_refactor::{
    PathChangeImpact, PathChangePlan, PathChangeSourceKind, apply_path_change, plan_path_change,
};
pub use project_edit::{
    DocumentTextCache, save_project, source_document_text, source_document_texts,
};
pub use project_loading::{
    SharedSources, SourceOverrides, agent_sources, check_editor_project, check_project,
    check_shared_project, check_source_path, check_workspace, project_editor_source_texts,
    project_source_texts,
};
pub use repair::{
    ProjectRepairPlan, RepairApplyResult, RepairCategory, RepairChoice, RepairIssue, RepairOption,
    SingleFileRepair, analyze_repairs, apply_repairs, deferred_importers_of, remove_import_target,
    single_file_script_repairs,
};
pub use serialization::{SourceTextWrite, write_source_texts};
pub use source::{
    AssetError, ImportEdge, ProjectSession, QuarantinedDocument, ReferencedAsset, SourceDocument,
    SourceDocumentFormat, SourceProject, source_document_format,
};
pub use usage_index::{
    BindingShapeSummary, ClipShapeSummary, DeferredAssetWarning, DeferredShowIssue,
    DeferredUsageReport, DocumentUsageSummary, OperatorEdgeSummary, OperatorShapeSummary,
    ProjectUsageCache, USAGE_CACHE_VERSION, check_deferred_usage, content_fingerprint,
    extract_document_usage, loaded_shows_affected_by_script,
};

#[cfg(feature = "assets")]
pub mod assets;

pub use donder_frontend::data::ROOT_NODE;
