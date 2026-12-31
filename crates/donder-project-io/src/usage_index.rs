//! Lightweight, disk-cacheable schema usage index for deferred `.data.donder`
//! documents.
//!
//! Streams each deferred file into a deduplicated [`DocumentUsageSummary`] (~1
//! KB per sequence), skipping `Curve`/`Gradient`/`Timed`/`layers` payloads in
//! O(1), verifies disk metadata stamps on warm opens without reading untouched
//! files, and evaluates every deferred sequence against the current session in
//! sub-millisecond time.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use camino::{Utf8Path, Utf8PathBuf};
use donder_language::surface::DeclarationKind;
use donder_model::{ObjectId, ScriptDefinition};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::address::DocumentId;
use crate::param_schema::{
    ParamValueShape, check_binding_against_def, check_params_against_def, param_is_automatable,
};
use crate::{ProjectSession, SharedSources, SourceDocumentFormat};

/// Bump whenever [`DocumentUsageSummary`] changes shape so stale caches rebuild.
pub const USAGE_CACHE_VERSION: u32 = 3;

/// Disk-cacheable collection of deduplicated usage summaries for a project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectUsageCache {
    pub version: u32,
    pub documents: BTreeMap<Utf8PathBuf, DocumentUsageSummary>,
}

impl Default for ProjectUsageCache {
    fn default() -> Self {
        Self {
            version: USAGE_CACHE_VERSION,
            documents: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DiskStamp {
    byte_len: u64,
    mtime_secs: Option<u64>,
    mtime_nanos: Option<u32>,
}

fn disk_stamp(path: &Utf8Path) -> Option<DiskStamp> {
    let meta = fs_err::metadata(path).ok()?;
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((None, None), |d| {
            (Some(d.as_secs()), Some(d.subsec_nanos()))
        });
    Some(DiskStamp {
        byte_len: meta.len(),
        mtime_secs,
        mtime_nanos,
    })
}

enum ScanTarget<'a> {
    Memory {
        path: &'a Utf8PathBuf,
        text: &'a Arc<String>,
        fingerprint: u64,
    },
    Disk {
        path: &'a Utf8PathBuf,
        absolute: Utf8PathBuf,
        stamp: DiskStamp,
    },
}

impl ProjectUsageCache {
    /// Update cached summaries for `deferred_paths` in parallel, verifying
    /// clean on-disk files via `(byte_len, mtime)` before reading any bytes.
    pub fn update_from_disk_parallel(
        &mut self,
        root: &Utf8Path,
        deferred_paths: &[Utf8PathBuf],
        open_overrides: &SharedSources,
    ) -> bool {
        if self.version != USAGE_CACHE_VERSION {
            self.documents.clear();
            self.version = USAGE_CACHE_VERSION;
        }
        let live: HashSet<&Utf8Path> = deferred_paths.iter().map(Utf8PathBuf::as_path).collect();
        let before_len = self.documents.len();
        self.documents
            .retain(|path, _| live.contains(path.as_path()));
        let mut changed = self.documents.len() != before_len;

        let mut stale = Vec::new();
        for path in deferred_paths {
            if let Some(text) = open_overrides.get(path) {
                let fp = content_fingerprint(text);
                if self
                    .documents
                    .get(path)
                    .is_none_or(|cached| cached.fingerprint != fp)
                {
                    stale.push(ScanTarget::Memory {
                        path,
                        text,
                        fingerprint: fp,
                    });
                }
                continue;
            }
            let absolute = root.join(path);
            let Some(stamp) = disk_stamp(&absolute) else {
                continue;
            };
            if self.documents.get(path).is_none_or(|c| !c.matches(stamp)) {
                stale.push(ScanTarget::Disk {
                    path,
                    absolute,
                    stamp,
                });
            }
        }
        if stale.is_empty() {
            return changed;
        }

        let extracted: Vec<(Utf8PathBuf, DocumentUsageSummary)> = stale
            .par_iter()
            .filter_map(|target| match target {
                ScanTarget::Memory {
                    path,
                    text,
                    fingerprint,
                } => Some((
                    (*path).clone(),
                    extract_document_usage(text, *fingerprint, text.len() as u64, None, None),
                )),
                ScanTarget::Disk {
                    path,
                    absolute,
                    stamp,
                } => {
                    let text = fs_err::read_to_string(absolute).ok()?;
                    let fp = content_fingerprint(&text);
                    Some((
                        (*path).clone(),
                        extract_document_usage(
                            &text,
                            fp,
                            stamp.byte_len,
                            stamp.mtime_secs,
                            stamp.mtime_nanos,
                        ),
                    ))
                }
            })
            .collect();

        for (path, summary) in extracted {
            self.documents.insert(path, summary);
            changed = true;
        }
        changed
    }

    /// Fast metadata-only check for external edits on deferred sequences.
    pub fn has_disk_changes(&self, root: &Utf8Path, deferred_paths: &[Utf8PathBuf]) -> bool {
        if self.version != USAGE_CACHE_VERSION {
            return !deferred_paths.is_empty();
        }
        deferred_paths.iter().any(|path| {
            let Some(cached) = self.documents.get(path) else {
                return true;
            };
            let Some(stamp) = disk_stamp(&root.join(path)) else {
                return true;
            };
            !cached.matches(stamp)
        })
    }

    /// Update one document's summary from in-memory text if its fingerprint changed.
    pub fn update_one(&mut self, path: &Utf8Path, text: &str) -> bool {
        if self.version != USAGE_CACHE_VERSION {
            self.documents.clear();
            self.version = USAGE_CACHE_VERSION;
        }
        let fp = content_fingerprint(text);
        if self
            .documents
            .get(path)
            .is_some_and(|cached| cached.fingerprint == fp)
        {
            return false;
        }
        self.documents.insert(
            path.to_owned(),
            extract_document_usage(text, fp, text.len() as u64, None, None),
        );
        true
    }
}

/// Deduplicated, schema-relevant summary of one `.data.donder` document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocumentUsageSummary {
    pub fingerprint: u64,
    pub byte_len: u64,
    pub mtime_secs: Option<u64>,
    pub mtime_nanos: Option<u32>,
    pub parse_error: Option<String>,
    pub object_name: Option<String>,
    pub imports: Vec<(String, Vec<Utf8PathBuf>)>,
    pub marks: BTreeSet<String>,
    pub audio: Option<Utf8PathBuf>,
    pub assets: BTreeSet<Utf8PathBuf>,
    pub clip_shapes: Vec<ClipShapeSummary>,
    pub operator_shapes: Vec<OperatorShapeSummary>,
    pub operator_edges: Vec<OperatorEdgeSummary>,
    pub bindings: Vec<BindingShapeSummary>,
}

impl DocumentUsageSummary {
    fn matches(&self, stamp: DiskStamp) -> bool {
        self.byte_len == stamp.byte_len
            && self.mtime_secs == stamp.mtime_secs
            && self.mtime_nanos == stamp.mtime_nanos
    }
}

/// One unique effect-call parameter signature inside a sequence/console.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClipShapeSummary {
    pub effect: String,
    pub params: Vec<(String, ParamValueShape)>,
    pub played: Vec<String>,
    pub count: u32,
}

/// One unique operator-node parameter signature inside a sequence/console.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OperatorShapeSummary {
    pub operator: String,
    pub params: Vec<(String, ParamValueShape)>,
    pub count: u32,
}

/// One unique operator input edge `(operator_ref, input_name)` inside a graph.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OperatorEdgeSummary {
    pub operator: String,
    pub input: String,
    pub count: u32,
}

/// One unique automation/event parameter binding target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BindingShapeSummary {
    pub script_ref: String,
    pub is_operator: bool,
    pub param: String,
    pub has_own_curve: bool,
    pub count: u32,
}

/// One deferred sequence currently failing schema/script checks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferredShowIssue {
    pub path: Utf8PathBuf,
    pub object_key: String,
    pub error_count: u32,
    pub first_message: String,
    pub affected_scripts: Vec<Utf8PathBuf>,
}

/// One missing-asset warning on an unopened sequence (never blocks or triggers repair).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeferredAssetWarning {
    pub path: Utf8PathBuf,
    pub message: String,
}

/// Live result of evaluating all deferred sequences against the current session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeferredUsageReport {
    pub issues: Vec<DeferredShowIssue>,
    pub warnings: Vec<DeferredAssetWarning>,
}

impl DeferredUsageReport {
    pub fn affected_paths(&self) -> Vec<Utf8PathBuf> {
        self.issues.iter().map(|issue| issue.path.clone()).collect()
    }

    pub fn shows_affected_by_script<'a>(
        &'a self,
        script_path: &Utf8Path,
    ) -> Vec<&'a DeferredShowIssue> {
        self.issues
            .iter()
            .filter(|issue| {
                issue
                    .affected_scripts
                    .iter()
                    .any(|p| p.as_path() == script_path)
            })
            .collect()
    }

    pub fn diagnostics(&self) -> Vec<crate::IoDiagnostic> {
        let mut out = Vec::with_capacity(self.issues.len() + self.warnings.len());
        for issue in &self.issues {
            let mut diag = crate::IoDiagnostic::error(
                issue.path.clone(),
                None,
                crate::IoDiagnosticCode::DonderLoad,
                if issue.error_count > 1 {
                    format!(
                        "{} (+{} more in `{}`)",
                        issue.first_message,
                        issue.error_count - 1,
                        issue.object_key
                    )
                } else {
                    issue.first_message.clone()
                },
            );
            diag.fix = Some(crate::IoFix::ScriptRepair);
            out.push(diag);
        }
        for warning in &self.warnings {
            out.push(crate::IoDiagnostic::warning(
                warning.path.clone(),
                None,
                crate::IoDiagnosticCode::IoRead,
                warning.message.clone(),
            ));
        }
        out
    }
}

/// Loaded sequences and consoles in `session` that currently have at least one
/// broken clip or operator node whose script lives in `script_path`.
pub fn loaded_shows_affected_by_script(
    session: &ProjectSession,
    script_path: &Utf8Path,
) -> Vec<Utf8PathBuf> {
    let target_doc = DocumentId::new(script_path.to_path_buf());
    let script_ids: HashSet<donder_model::ScriptId> = session
        .source()
        .documents()
        .get(&target_doc)
        .map(|doc| {
            doc.objects()
                .iter()
                .filter_map(|obj| match obj.id() {
                    ObjectId::Script(id) => Some(id),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    if script_ids.is_empty() {
        return Vec::new();
    }
    let scripts = session.project().reusable::<ScriptDefinition>();
    let has_broken_ref = |composition: &donder_model::Composition| {
        composition.clips.iter().any(|clip| {
            clip.effect().is_some_and(|effect| {
                script_ids.contains(&effect.definition)
                    && scripts
                        .get(&effect.definition)
                        .is_some_and(|def| effect.is_broken(def))
            })
        }) || composition.graph.nodes.iter().any(|node| {
            matches!(
                &node.kind,
                donder_model::CompositionGraphNodeKind::Operator(op)
                    if script_ids.contains(&op.operator)
                        && scripts.get(&op.operator).is_some_and(|def| op.is_broken(def))
            )
        })
    };
    let mut paths = BTreeSet::new();
    for (doc_id, doc) in session.source().documents() {
        if doc.format() != SourceDocumentFormat::Data || session.is_deferred(doc_id.path()) {
            continue;
        }
        let broken = doc.objects().iter().any(|obj| match obj.id() {
            ObjectId::Sequence(id) => session
                .project()
                .get::<donder_model::Sequence>(id)
                .is_some_and(|seq| has_broken_ref(&seq.composition)),
            ObjectId::Console(id) => session
                .project()
                .get::<donder_model::Console>(id)
                .is_some_and(|con| has_broken_ref(&con.composition)),
            _ => false,
        });
        if broken {
            paths.insert(doc_id.path().to_owned());
        }
    }
    paths.into_iter().collect()
}

/// Fast, deterministic 64-bit FNV-1a fingerprint mixed with byte length.
pub fn content_fingerprint(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in text.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^ (text.len() as u64).rotate_left(32)
}

/// Stream a `.data.donder` document directly into a deduplicated usage summary
/// without allocating a full AST or lexing inside `Curve`/`Gradient`/`Timed`
/// payloads.
pub fn extract_document_usage(
    source: &str,
    fingerprint: u64,
    byte_len: u64,
    mtime_secs: Option<u64>,
    mtime_nanos: Option<u32>,
) -> DocumentUsageSummary {
    let mut state = ExtractState::default();
    let parse_error = Scanner::new(source)
        .scan_document(&mut state)
        .err()
        .map(str::to_string);

    let mut edge_counts: BTreeMap<(String, String), u32> = BTreeMap::new();
    for (to_node, input) in state.raw_edges {
        if let Some((op_ref, _)) = state.node_meta.get(&to_node) {
            *edge_counts.entry((op_ref.clone(), input)).or_default() += 1;
        }
    }
    let operator_edges = edge_counts
        .into_iter()
        .map(|((operator, input), count)| OperatorEdgeSummary {
            operator,
            input,
            count,
        })
        .collect();

    let mut binding_counts: BTreeMap<(String, bool, String, bool), u32> = BTreeMap::new();
    for (is_operator, target, param) in state.raw_bindings {
        let meta = if is_operator {
            &state.node_meta
        } else {
            &state.clip_meta
        };
        if let Some((script_ref, curves)) = meta.get(&target) {
            let has_own_curve = curves.contains(&param);
            *binding_counts
                .entry((script_ref.clone(), is_operator, param, has_own_curve))
                .or_default() += 1;
        }
    }
    let bindings = binding_counts
        .into_iter()
        .map(
            |((script_ref, is_operator, param, has_own_curve), count)| BindingShapeSummary {
                script_ref,
                is_operator,
                param,
                has_own_curve,
                count,
            },
        )
        .collect();

    DocumentUsageSummary {
        fingerprint,
        byte_len,
        mtime_secs,
        mtime_nanos,
        parse_error,
        object_name: state.object_name,
        imports: state.imports,
        marks: state.marks,
        audio: state.audio,
        assets: state.assets,
        clip_shapes: state
            .clip_shapes
            .into_iter()
            .map(|((effect, params, played), count)| ClipShapeSummary {
                effect,
                params,
                played,
                count,
            })
            .collect(),
        operator_shapes: state
            .operator_shapes
            .into_iter()
            .map(|((operator, params), count)| OperatorShapeSummary {
                operator,
                params,
                count,
            })
            .collect(),
        operator_edges,
        bindings,
    }
}

type ParamShapes = Vec<(String, ParamValueShape)>;
type ClipShapeKey = (String, ParamShapes, Vec<String>);
type OperatorShapeKey = (String, ParamShapes);

#[derive(Default)]
struct ExtractState {
    object_name: Option<String>,
    imports: Vec<(String, Vec<Utf8PathBuf>)>,
    marks: BTreeSet<String>,
    audio: Option<Utf8PathBuf>,
    assets: BTreeSet<Utf8PathBuf>,
    clip_shapes: BTreeMap<ClipShapeKey, u32>,
    operator_shapes: BTreeMap<OperatorShapeKey, u32>,
    clip_meta: HashMap<String, (String, HashSet<String>)>,
    node_meta: HashMap<String, (String, HashSet<String>)>,
    raw_edges: Vec<(String, String)>,
    /// `(is_operator, target_name, param_name)`
    raw_bindings: Vec<(bool, String, String)>,
}

struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&mut self) -> Option<u8> {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
        self.bytes.get(self.pos).copied()
    }

    fn eat(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), &'static str> {
        self.eat(expected)
            .then_some(())
            .ok_or("unexpected syntax in data document")
    }

    fn read_ident(&mut self) -> Result<&'a str, &'static str> {
        let Some(first) = self.peek() else {
            return Err("unexpected end of data document");
        };
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return Err("expected identifier in data document");
        }
        let start = self.pos;
        self.pos += 1;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            self.pos += 1;
        }
        Ok(&self.source[start..self.pos])
    }

    fn read_path(&mut self) -> Result<&'a str, &'static str> {
        self.expect(b'<')?;
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b == b'>' {
                let slice = &self.source[start..self.pos];
                self.pos += 1;
                return Ok(slice);
            }
            if b == b'\n' || b == b'\r' {
                return Err("unterminated path literal");
            }
            self.pos += 1;
        }
        Err("unterminated path literal")
    }

    fn skip_string(&mut self) -> Result<(), &'static str> {
        self.expect(b'"')?;
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            match b {
                b'\\' => self.pos = (self.pos + 1).min(self.bytes.len()),
                b'"' => return Ok(()),
                b'\n' | b'\r' => return Err("unterminated string literal"),
                _ => {}
            }
        }
        Err("unterminated string literal")
    }

    fn skip_color(&mut self) -> Result<(), &'static str> {
        self.expect(b'#')?;
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_hexdigit) {
            self.pos += 1;
        }
        (self.pos - start == 6)
            .then_some(())
            .ok_or("invalid color literal")
    }

    fn skip_delimited(&mut self, open: u8, close: u8) -> Result<(), &'static str> {
        self.expect(open)?;
        let mut depth = 1usize;
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            match b {
                b'"' => {
                    self.pos -= 1;
                    self.skip_string()?;
                }
                b'<' => {
                    self.pos -= 1;
                    let _ = self.read_path()?;
                }
                x if x == open => depth += 1,
                x if x == close => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err("unclosed delimiter in data document")
    }

    fn scan_list(
        &mut self,
        mut on_item: impl FnMut(&mut Self) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.expect(b'[')?;
        while let Some(b) = self.peek() {
            if b == b']' {
                self.pos += 1;
                return Ok(());
            }
            on_item(self)?;
            let _ = self.eat(b',');
        }
        Err("unclosed list")
    }

    fn scan_fields(
        &mut self,
        mut on_field: impl FnMut(&mut Self, &'a str) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.expect(b'{')?;
        while let Some(b) = self.peek() {
            if b == b'}' {
                self.pos += 1;
                return Ok(());
            }
            let field = self.read_ident()?;
            self.expect(b':')?;
            on_field(self, field)?;
            let _ = self.eat(b',');
        }
        Err("unclosed record")
    }

    fn read_reference_after(&mut self, first: &'a str) -> Result<Vec<String>, &'static str> {
        let mut segs = vec![first.to_string()];
        while self.eat(b'.') {
            segs.push(self.read_ident()?.to_string());
        }
        Ok(segs)
    }

    fn read_reference(&mut self) -> Result<Vec<String>, &'static str> {
        let first = self.read_ident()?;
        self.read_reference_after(first)
    }

    fn skip_number(&mut self) -> Result<ParamValueShape, &'static str> {
        let _ = self.peek();
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        let mut has_dot = false;
        if self.bytes.get(self.pos) == Some(&b'.')
            && self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit)
        {
            has_dot = true;
            self.pos += 1;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        let mut has_exp = false;
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            has_exp = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'-' | b'+')) {
                self.pos += 1;
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if self.pos == digits_start {
            return Err("expected number literal");
        }
        let num_end = self.pos;
        let mut has_unit = false;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            has_unit = true;
            self.pos += 1;
        }
        if has_unit {
            return Ok(ParamValueShape::Other);
        }
        if !has_dot && !has_exp {
            return Ok(ParamValueShape::Int);
        }
        let parsed = self.source[start..num_end]
            .parse::<f32>()
            .map_err(|_| "invalid float literal")?;
        Ok(
            if parsed.fract() == 0.0 && parsed >= i32::MIN as f32 && parsed <= i32::MAX as f32 {
                ParamValueShape::WholeFloat
            } else {
                ParamValueShape::FractionalFloat
            },
        )
    }

    fn skip_value(&mut self) -> Result<(), &'static str> {
        match self.peek().ok_or("unexpected end of value")? {
            b'{' => self.skip_delimited(b'{', b'}'),
            b'[' => self.skip_delimited(b'[', b']'),
            b'(' => self.skip_delimited(b'(', b')'),
            b'"' => self.skip_string(),
            b'<' => self.read_path().map(|_| ()),
            b'#' => self.skip_color(),
            b'-' | b'+' | b'0'..=b'9' => self.skip_number().map(|_| ()),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let _ = self.read_reference()?;
                if self.peek() == Some(b'{') {
                    self.skip_delimited(b'{', b'}')?;
                }
                Ok(())
            }
            _ => Err("unexpected token in value"),
        }
    }

    fn scan_document(&mut self, state: &mut ExtractState) -> Result<(), &'static str> {
        while let Some(b) = self.peek() {
            if b == b'-' && self.bytes.get(self.pos + 1) == Some(&b'-') {
                return Err("comments are not allowed in data documents");
            }
            let kw = self.read_ident()?;
            if kw == "import" {
                let alias = self.read_ident()?.to_string();
                if self.read_ident()? != "from" {
                    return Err("expected `from` in import");
                }
                let mut paths = Vec::new();
                loop {
                    paths.push(Utf8PathBuf::from(self.read_path()?));
                    if !self.eat(b',') || self.peek() == Some(b';') {
                        break;
                    }
                }
                self.expect(b';')?;
                state.imports.push((alias, paths));
            } else {
                let name = self.read_ident()?.to_string();
                match kw {
                    "Sequence" | "Console" => {
                        if state.object_name.is_none() {
                            state.object_name = Some(name);
                        }
                        self.scan_show_body(state, kw == "Console")?;
                    }
                    _ => self.skip_delimited(b'{', b'}')?,
                }
            }
        }
        Ok(())
    }

    fn scan_show_body(
        &mut self,
        state: &mut ExtractState,
        is_console: bool,
    ) -> Result<(), &'static str> {
        self.scan_fields(|s, field| match field {
            "audio" if !is_console => {
                if s.peek() == Some(b'<') {
                    state.audio = Some(Utf8PathBuf::from(s.read_path()?));
                } else {
                    s.skip_value()?;
                }
                Ok(())
            }
            "marks" => s.scan_list(|s| {
                let _ = s.read_ident()?;
                s.scan_fields(|s, f| {
                    if f == "name" {
                        state.marks.insert(s.read_ident()?.to_string());
                        Ok(())
                    } else {
                        s.skip_value()
                    }
                })
            }),
            "clips" => s.scan_list(|s| {
                let _ = s.read_ident()?;
                s.scan_clip(state)
            }),
            "graph" => {
                let _ = s.read_ident()?;
                s.scan_graph(state)
            }
            "events" if is_console => s.scan_events(state),
            _ => s.skip_value(),
        })
    }

    fn scan_clip(&mut self, state: &mut ExtractState) -> Result<(), &'static str> {
        let mut clip_name: Option<String> = None;
        let mut played: Vec<String> = Vec::new();
        let mut effect_info: Option<(String, ParamShapes)> = None;

        self.scan_fields(|s, field| match field {
            "name" => {
                clip_name = Some(s.read_ident()?.to_string());
                Ok(())
            }
            "placement" => match s.read_ident()? {
                "Played" => s.scan_fields(|s, f| {
                    if f == "values" {
                        s.scan_list(|s| {
                            let _ = s.read_ident()?;
                            s.scan_fields(|s, inner| {
                                if inner == "param" {
                                    played.push(s.read_ident()?.to_string());
                                    Ok(())
                                } else {
                                    s.skip_value()
                                }
                            })
                        })
                    } else {
                        s.skip_value()
                    }
                }),
                _ if s.peek() == Some(b'{') => s.skip_delimited(b'{', b'}'),
                _ => Ok(()),
            },
            "content" => match s.read_ident()? {
                "Effect" => {
                    let mut effect_ref = None;
                    let mut params = Vec::new();
                    s.scan_fields(|s, f| match f {
                        "effect" => {
                            effect_ref = Some(s.read_reference()?.join("."));
                            Ok(())
                        }
                        "params" => {
                            params = s.scan_params_map(&mut state.assets)?;
                            Ok(())
                        }
                        _ => s.skip_value(),
                    })?;
                    effect_info = effect_ref.map(|e| (e, params));
                    Ok(())
                }
                "Automation" => s.scan_fields(|s, f| {
                    if f == "bindings" {
                        s.scan_list(|s| {
                            let _ = s.read_ident()?;
                            s.scan_fields(|s, inner| {
                                if inner == "binding" {
                                    if let Some(binding) = s.scan_binding()? {
                                        state.raw_bindings.push(binding);
                                    }
                                    Ok(())
                                } else {
                                    s.skip_value()
                                }
                            })
                        })
                    } else {
                        s.skip_value()
                    }
                }),
                _ if s.peek() == Some(b'{') => s.skip_delimited(b'{', b'}'),
                _ => Ok(()),
            },
            _ => s.skip_value(),
        })?;

        if let Some((effect_ref, params)) = effect_info {
            if let Some(name) = clip_name {
                state
                    .clip_meta
                    .insert(name, (effect_ref.clone(), own_curve_names(&params)));
            }
            let count = state
                .clip_shapes
                .entry((effect_ref, params, played))
                .or_insert(0);
            *count = count.saturating_add(1);
        }
        Ok(())
    }

    fn scan_binding(&mut self) -> Result<Option<(bool, String, String)>, &'static str> {
        let variant = self.read_ident()?;
        let (is_operator, target_field) = match variant {
            "ClipParam" => (false, "clip"),
            "NodeParam" => (true, "node"),
            _ => {
                if self.peek() == Some(b'{') {
                    self.skip_delimited(b'{', b'}')?;
                }
                return Ok(None);
            }
        };
        let mut target = None;
        let mut param = None;
        self.scan_fields(|s, f| match f {
            x if x == target_field => {
                target = Some(s.read_ident()?.to_string());
                Ok(())
            }
            "param" => {
                param = Some(s.read_ident()?.to_string());
                Ok(())
            }
            _ => s.skip_value(),
        })?;
        Ok(target.zip(param).map(|(t, p)| (is_operator, t, p)))
    }

    fn scan_graph(&mut self, state: &mut ExtractState) -> Result<(), &'static str> {
        self.scan_fields(|s, field| match field {
            "nodes" => s.scan_list(|s| {
                if s.read_ident()? == "OperatorNode" {
                    let mut node_name: Option<String> = None;
                    let mut op_ref: Option<String> = None;
                    let mut params: ParamShapes = Vec::new();
                    s.scan_fields(|s, f| match f {
                        "name" => {
                            node_name = Some(s.read_ident()?.to_string());
                            Ok(())
                        }
                        "operator" => {
                            op_ref = Some(s.read_reference()?.join("."));
                            Ok(())
                        }
                        "params" => {
                            params = s.scan_params_map(&mut state.assets)?;
                            Ok(())
                        }
                        _ => s.skip_value(),
                    })?;
                    if let Some(op_ref) = op_ref {
                        if let Some(name) = node_name {
                            state
                                .node_meta
                                .insert(name, (op_ref.clone(), own_curve_names(&params)));
                        }
                        let count = state.operator_shapes.entry((op_ref, params)).or_insert(0);
                        *count = count.saturating_add(1);
                    }
                    Ok(())
                } else if s.peek() == Some(b'{') {
                    s.skip_delimited(b'{', b'}')
                } else {
                    Ok(())
                }
            }),
            "edges" => s.scan_list(|s| {
                let _ = s.read_ident()?;
                s.scan_fields(|s, f| {
                    if f == "to" {
                        if let [to_node, input] = s.read_reference()?.as_slice() {
                            state.raw_edges.push((to_node.clone(), input.clone()));
                        }
                        Ok(())
                    } else {
                        s.skip_value()
                    }
                })
            }),
            _ => s.skip_value(),
        })
    }

    fn scan_events(&mut self, state: &mut ExtractState) -> Result<(), &'static str> {
        self.scan_list(|s| {
            let _ = s.read_ident()?;
            s.scan_fields(|s, f| {
                if f == "actions" {
                    s.scan_list(|s| {
                        if s.read_ident()? == "Set" {
                            s.scan_fields(|s, inner| {
                                if inner == "param" {
                                    if let Some(binding) = s.scan_binding()? {
                                        state.raw_bindings.push(binding);
                                    }
                                    Ok(())
                                } else {
                                    s.skip_value()
                                }
                            })
                        } else if s.peek() == Some(b'{') {
                            s.skip_delimited(b'{', b'}')
                        } else {
                            Ok(())
                        }
                    })
                } else {
                    s.skip_value()
                }
            })
        })
    }

    fn scan_params_map(
        &mut self,
        assets: &mut BTreeSet<Utf8PathBuf>,
    ) -> Result<ParamShapes, &'static str> {
        let mut params = Vec::new();
        self.scan_fields(|s, key| {
            let shape = s.scan_param_value(assets)?;
            params.push((key.to_string(), shape));
            Ok(())
        })?;
        Ok(params)
    }

    fn scan_param_value(
        &mut self,
        assets: &mut BTreeSet<Utf8PathBuf>,
    ) -> Result<ParamValueShape, &'static str> {
        match self.peek().ok_or("unexpected end of param value")? {
            b'"' => self.skip_string().map(|()| ParamValueShape::String),
            b'#' => self.skip_color().map(|()| ParamValueShape::Color),
            b'<' => self.read_path().map(|_| ParamValueShape::Other),
            b'(' => self
                .skip_delimited(b'(', b')')
                .map(|()| ParamValueShape::Other),
            b'[' => {
                let mut items = Vec::new();
                self.scan_list(|s| {
                    items.push(s.scan_param_value(assets)?);
                    Ok(())
                })?;
                Ok(ParamValueShape::List(items))
            }
            b'-' | b'+' | b'0'..=b'9' => self.skip_number(),
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let ident = self.read_ident()?;
                if self.peek() == Some(b'.') {
                    return self
                        .read_reference_after(ident)
                        .map(ParamValueShape::Reference);
                }
                if self.peek() == Some(b'{') {
                    return match ident {
                        "Curve" | "AudioCurve" => self
                            .skip_delimited(b'{', b'}')
                            .map(|()| ParamValueShape::Curve),
                        "Gradient" => self
                            .skip_delimited(b'{', b'}')
                            .map(|()| ParamValueShape::Gradient),
                        "Font" | "Image" => {
                            self.scan_fields(|s, f| {
                                if f == "file" && s.peek() == Some(b'<') {
                                    assets.insert(Utf8PathBuf::from(s.read_path()?));
                                    Ok(())
                                } else {
                                    s.skip_value()
                                }
                            })?;
                            Ok(if ident == "Font" {
                                ParamValueShape::Font
                            } else {
                                ParamValueShape::Image
                            })
                        }
                        other => Ok(ParamValueShape::Record {
                            name: other.to_string(),
                            fields: self.scan_params_map(assets)?,
                        }),
                    };
                }
                Ok(match ident {
                    "true" | "false" => ParamValueShape::Bool,
                    "none" => ParamValueShape::None,
                    other if other.as_bytes().first().is_some_and(u8::is_ascii_uppercase) => {
                        ParamValueShape::Variant(other.to_string())
                    }
                    other => ParamValueShape::Reference(vec![other.to_string()]),
                })
            }
            _ => Err("unexpected token in param value"),
        }
    }
}

fn own_curve_names(params: &[(String, ParamValueShape)]) -> HashSet<String> {
    params
        .iter()
        .filter(|(_, shape)| matches!(shape, ParamValueShape::Curve))
        .map(|(k, _)| k.clone())
        .collect()
}

pub(crate) fn script_catalog(
    session: &ProjectSession,
) -> HashMap<(&Utf8Path, &str), &ScriptDefinition> {
    let mut catalog = HashMap::new();
    let scripts = session.project().reusable::<ScriptDefinition>();
    for (doc_id, doc) in session.source().documents() {
        if doc.format() != SourceDocumentFormat::Script {
            continue;
        }
        for declared in doc.objects() {
            if let ObjectId::Script(id) = declared.id()
                && let Some(def) = scripts.get(&id)
            {
                catalog.insert((doc_id.path(), declared.name().as_str()), def);
            }
        }
    }
    catalog
}

/// Evaluate all currently deferred sequences in `session` against the
/// deduplicated summaries in `cache`.
pub fn check_deferred_usage(
    session: &ProjectSession,
    cache: &ProjectUsageCache,
) -> DeferredUsageReport {
    let catalog = script_catalog(session);

    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    for path in session.deferred_sequences() {
        let Some(summary) = cache.documents.get(path) else {
            continue;
        };
        let (issue, doc_warnings) = check_one_summary(session, path, summary, &catalog);
        if let Some(issue) = issue {
            issues.push(issue);
        }
        warnings.extend(doc_warnings);
    }
    issues.sort_by(|a, b| a.path.cmp(&b.path));
    warnings.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.message.cmp(&b.message)));
    DeferredUsageReport { issues, warnings }
}

fn check_one_summary(
    session: &ProjectSession,
    path: &Utf8Path,
    summary: &DocumentUsageSummary,
    catalog: &HashMap<(&Utf8Path, &str), &ScriptDefinition>,
) -> (Option<DeferredShowIssue>, Vec<DeferredAssetWarning>) {
    let object_key = summary.object_name.clone().unwrap_or_else(|| {
        session
            .source()
            .documents()
            .get(&DocumentId::new(path.to_owned()))
            .and_then(|doc| doc.objects().first())
            .map(|obj| obj.name().as_str().to_string())
            .unwrap_or_else(|| {
                path.file_name()
                    .and_then(|name| name.strip_suffix(".data.donder"))
                    .unwrap_or(path.as_str())
                    .to_string()
            })
    });

    let mut error_count = 0u32;
    let mut first_message: Option<String> = None;
    let mut affected_scripts: BTreeSet<Utf8PathBuf> = BTreeSet::new();

    let mut record = |count: u32, message: String, scripts: &[&Utf8Path]| {
        error_count = error_count.saturating_add(count);
        if first_message.is_none() {
            first_message = Some(message);
        }
        for script in scripts {
            affected_scripts.insert((*script).to_owned());
        }
    };

    if let Some(err) = &summary.parse_error {
        record(1, err.clone(), &[]);
    }

    let import_map: HashMap<&str, &[Utf8PathBuf]> = summary
        .imports
        .iter()
        .map(|(alias, paths)| (alias.as_str(), paths.as_slice()))
        .collect();
    let mark_set: HashSet<&str> = summary.marks.iter().map(String::as_str).collect();

    for shape in &summary.clip_shapes {
        match resolve_summary_script(
            session,
            &import_map,
            &shape.effect,
            DeclarationKind::Effect,
            catalog,
        ) {
            SummaryScript::Healthy(script_path, def) => {
                if let Some(err) = check_params_against_def(def, &shape.params, &mark_set) {
                    record(shape.count, err, &[script_path]);
                } else if let Some(played) =
                    shape.played.iter().find(|p| !param_is_automatable(def, p))
                {
                    record(
                        shape.count,
                        format!("parameter `{played}` on `{}` cannot be played", def.name()),
                        &[script_path],
                    );
                }
            }
            SummaryScript::BrokenScript(script_path, reason) => {
                record(shape.count, reason, &[script_path]);
            }
            SummaryScript::WrongKind(script_path, actual) => {
                record(
                    shape.count,
                    format!("`{}` is an {actual}, not an effect", shape.effect),
                    &[script_path],
                );
            }
            SummaryScript::Missing(targets) => {
                let refs: Vec<&Utf8Path> = targets.iter().map(Utf8PathBuf::as_path).collect();
                record(
                    shape.count,
                    format!("unknown effect `{}`", shape.effect),
                    &refs,
                );
            }
        }
    }

    for shape in &summary.operator_shapes {
        match resolve_summary_script(
            session,
            &import_map,
            &shape.operator,
            DeclarationKind::Operator,
            catalog,
        ) {
            SummaryScript::Healthy(script_path, def) => {
                if let Some(err) = check_params_against_def(def, &shape.params, &mark_set) {
                    record(shape.count, err, &[script_path]);
                }
            }
            SummaryScript::BrokenScript(script_path, reason) => {
                record(shape.count, reason, &[script_path]);
            }
            SummaryScript::WrongKind(script_path, actual) => {
                record(
                    shape.count,
                    format!("`{}` is an {actual}, not an operator", shape.operator),
                    &[script_path],
                );
            }
            SummaryScript::Missing(targets) => {
                let refs: Vec<&Utf8Path> = targets.iter().map(Utf8PathBuf::as_path).collect();
                record(
                    shape.count,
                    format!("unknown operator `{}`", shape.operator),
                    &refs,
                );
            }
        }
    }

    for edge in &summary.operator_edges {
        if let SummaryScript::Healthy(script_path, def) = resolve_summary_script(
            session,
            &import_map,
            &edge.operator,
            DeclarationKind::Operator,
            catalog,
        ) && !def.inputs().any(|declared| declared.as_str() == edge.input)
        {
            record(
                edge.count,
                format!("operator `{}` has no input `{}`", def.name(), edge.input),
                &[script_path],
            );
        }
    }

    for binding in &summary.bindings {
        let kind = if binding.is_operator {
            DeclarationKind::Operator
        } else {
            DeclarationKind::Effect
        };
        if let SummaryScript::Healthy(script_path, def) =
            resolve_summary_script(session, &import_map, &binding.script_ref, kind, catalog)
            && let Some(err) = check_binding_against_def(def, &binding.param, binding.has_own_curve)
        {
            record(binding.count, err, &[script_path]);
        }
    }

    let mut warnings = Vec::new();
    let root = session.source().project_root();
    if let Some(audio) = &summary.audio
        && !root.join(audio).is_file()
    {
        warnings.push(DeferredAssetWarning {
            path: path.to_owned(),
            message: format!("audio asset `{audio}` was not found"),
        });
    }
    for asset in &summary.assets {
        if !root.join(asset).is_file() {
            warnings.push(DeferredAssetWarning {
                path: path.to_owned(),
                message: format!("asset `{asset}` was not found"),
            });
        }
    }

    let issue = first_message.map(|first_message| DeferredShowIssue {
        path: path.to_owned(),
        object_key,
        error_count,
        first_message,
        affected_scripts: affected_scripts.into_iter().collect(),
    });
    (issue, warnings)
}

pub(crate) enum SummaryScript<'a> {
    Healthy(&'a Utf8Path, &'a ScriptDefinition),
    BrokenScript(&'a Utf8Path, String),
    WrongKind(&'a Utf8Path, &'static str),
    Missing(Vec<Utf8PathBuf>),
}

pub(crate) fn resolve_summary_script<'a>(
    session: &'a ProjectSession,
    import_map: &HashMap<&str, &'a [Utf8PathBuf]>,
    reference: &str,
    expected_kind: DeclarationKind,
    catalog: &HashMap<(&'a Utf8Path, &'a str), &'a ScriptDefinition>,
) -> SummaryScript<'a> {
    let Some((alias, name)) = reference.split_once('.') else {
        return SummaryScript::Missing(Vec::new());
    };
    if name.contains('.') {
        return SummaryScript::Missing(Vec::new());
    }
    let Some(&paths) = import_map.get(alias) else {
        return SummaryScript::Missing(Vec::new());
    };
    for path in paths {
        if let Some(&def) = catalog.get(&(path.as_path(), name)) {
            if let Some(reason) = def.broken_reason() {
                return SummaryScript::BrokenScript(path.as_path(), reason.to_string());
            }
            if def.kind() == expected_kind {
                return SummaryScript::Healthy(path.as_path(), def);
            }
            return SummaryScript::WrongKind(
                path.as_path(),
                match def.kind() {
                    DeclarationKind::Effect => "effect",
                    DeclarationKind::Operator => "operator",
                },
            );
        }
    }
    for path in paths {
        if let Some(entry) = session
            .quarantined()
            .get(&DocumentId::new(path.clone()))
            .filter(|e| !e.missing && e.format == SourceDocumentFormat::Script)
        {
            let reason = entry
                .diagnostics
                .first()
                .map(|d| d.message.clone())
                .unwrap_or_else(|| "Script failed to compile.".into());
            return SummaryScript::BrokenScript(path.as_path(), reason);
        }
    }
    SummaryScript::Missing(paths.to_vec())
}
