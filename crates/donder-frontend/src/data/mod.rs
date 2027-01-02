//! Data documents: the project, layouts, controllers, sequences, curves and
//! gradients, written in the Donder project language
//! (`docs/project_language.md`).
//!
//! [`parse`] turns source into a [`tree::DataDocument`] without knowing any
//! schema, recovering from errors so diagnostics stay useful while a document
//! is being typed. [`print`] writes a tree in the one canonical layout. Every
//! literal must already be in its canonical spelling, so printing a parsed
//! document changes only whitespace.
pub(crate) mod literal;
mod parser;
mod printer;
pub(crate) mod schema;
pub(crate) mod tree;

pub use literal::{canonical_duration, parse_duration};
pub use parser::{
    DeclarationHeaderPrefix, declaration_header, declaration_header_prefix, parse, parse_value,
};
pub use printer::{ListSplice, list_item, print, print_spliced, print_value};
pub use schema::{
    Choice, DESCRIPTION_FIELD, Data, Decoder, Definition, FieldReader, Fields, LAYERS_SCOPE,
    Meters, NAME_FIELD, NO_SPAN, Name, Params, Path, ROOT_NODE, Record, Reference, Refers, Schema,
    Shape, declaration, decode_record, field, named, record, spanned, typed_list, variant,
};
pub use tree::{
    DataDeclaration, DataDocument, DataField, DataImport, DataValue, Spanned, is_pascal_case,
};

/// Data documents and scripts share the effect language's file extension;
/// data adds `.data` before it.
pub const DATA_DOCUMENT_SUFFIX: &str = ".data.donder";
pub const SCRIPT_SUFFIX: &str = ".donder";

/// The longest line the printer writes, counting indentation.
pub(crate) const LINE_WIDTH: usize = 100;
