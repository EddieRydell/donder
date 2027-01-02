//! Shared project repair analyzer and canonical applier.
//!
//! Used by both the GUI Recovery Wizard and Language Server code actions so
//! script schema-drift migrations, missing-import repairs, unreferenced file
//! inclusions, and compiler quick-fixes follow one canonical path.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use camino::{Utf8Path, Utf8PathBuf};
use donder_frontend::data::{
    Data, DataImport, DataValue, NO_SPAN, Name, Params, Reference, Spanned, spanned,
};
use donder_language::surface::{DeclarationKind, ParamDecl};
use donder_language::values::{Color, Identifier};
use donder_model::{CurveValue, GradientValue, ObjectId, ParamValue, ScriptDefinition, ShowId};
use indexmap::IndexMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use specta::Type as SpectaType;

use crate::address::DocumentId;
use crate::document::{Declaration, ParsedDocument, types};
use crate::param_schema::{
    ParamMatchStatus, ParamValueShape, check_binding_against_def, check_param_shape,
    data_value_shape, param_is_automatable,
};
use crate::usage_index::{
    DocumentUsageSummary, ProjectUsageCache, SummaryScript, content_fingerprint,
    extract_document_usage, resolve_summary_script, script_catalog,
};
use crate::{
    Inclusion, IoDiagnostic, IoDiagnosticSeverity, IoFix, PROJECT_ROOT_FILE, ProjectSession,
    SharedSources, TextRange, include_document,
};

/// A grouped set of repair proposals for the current project.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, SpectaType)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRepairPlan {
    pub issues: Vec<RepairIssue>,
    /// Unopened deferred sequences inspected because they import an affected script.
    pub scanned_deferred: Vec<Utf8PathBuf>,
}

/// One root-cause problem affecting one or more files/instances.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, SpectaType)]
#[serde(rename_all = "camelCase")]
pub struct RepairIssue {
    pub id: String,
    pub category: RepairCategory,
    pub title: String,
    pub summary: String,
    pub affected_files: Vec<Utf8PathBuf>,
    pub affected_count: u32,
    /// Ordered choices; index 0 is the recommended default.
    pub options: Vec<RepairOption>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, SpectaType)]
#[serde(rename_all = "camelCase")]
pub enum RepairCategory {
    ScriptSchema,
    MissingImport,
    UnreferencedDocument,
    SyntaxFix,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, SpectaType)]
#[serde(rename_all = "camelCase")]
pub struct RepairOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub destructive: bool,
    /// When true, the caller supplies a project-relative `file_path` in [`RepairChoice`].
    pub needs_file_path: bool,
    /// Optional asset/file filter hint: `"audio"`, `"font"`, `"image"`, or `"donder"`.
    pub file_filter: Option<String>,
}

/// The user's selected option for one [`RepairIssue`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, SpectaType)]
#[serde(rename_all = "camelCase")]
pub struct RepairChoice {
    pub issue_id: String,
    pub option_id: String,
    pub file_path: Option<String>,
}

/// Resulting updated file texts after applying selected repairs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairApplyResult {
    pub updated_texts: BTreeMap<Utf8PathBuf, String>,
    pub applied_count: usize,
    pub summary: String,
}

/// One single-file script-drift quick-fix produced by the shared repair engine
/// for LSP / Text-mode lightbulb actions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SingleFileRepair {
    pub title: String,
    pub preferred: bool,
    pub updated_text: String,
}

/// Return all unopened deferred sequences whose header imports `script_path`.
pub fn deferred_importers_of(session: &ProjectSession, script_path: &Utf8Path) -> Vec<Utf8PathBuf> {
    let target = DocumentId::new(script_path.to_path_buf());
    let mut matches: Vec<_> = session
        .source
        .documents
        .iter()
        .filter(|(doc, source)| {
            session.is_deferred(doc.path())
                && source
                    .imports()
                    .iter()
                    .any(|edge| edge.targets().contains(&target))
        })
        .map(|(doc, _)| doc.path().to_owned())
        .collect();
    matches.sort();
    matches
}

/// Remove `missing_path` from `importer_text`'s import statements, returning the
/// canonical printed data document text.
pub fn remove_import_target(
    importer_text: &str,
    missing_path: &Utf8Path,
) -> Result<String, String> {
    let (mut document, diagnostics) = donder_frontend::data::parse(importer_text);
    if !diagnostics.is_empty() {
        return Err("Fix syntax errors in this document before editing its imports.".into());
    }
    let before: usize = document.imports.iter().map(|imp| imp.paths.len()).sum();
    for import in &mut document.imports {
        import
            .paths
            .retain(|path| Utf8Path::new(&path.value) != missing_path);
    }
    document.imports.retain(|import| !import.paths.is_empty());
    let after: usize = document.imports.iter().map(|imp| imp.paths.len()).sum();
    if before == after {
        return Err(format!("Document does not import `{missing_path}`."));
    }
    Ok(donder_frontend::data::print(&document))
}

/// Compute single-file script-drift quick-fixes for one `.data.donder`
/// document, filtered to issues matching `diagnostic_message` when possible.
pub fn single_file_script_repairs(
    session: &ProjectSession,
    doc_path: &Utf8Path,
    doc_text: &str,
    diagnostic_message: &str,
) -> Vec<SingleFileRepair> {
    let summary = extract_document_usage(doc_text, 0, doc_text.len() as u64, None, None);
    if summary.parse_error.is_some() {
        return Vec::new();
    }
    let catalog = script_catalog(session);
    let mut drift = DriftCollector::default();
    inspect_summary(session, doc_path, &summary, &catalog, &mut drift);
    let mut issues = Vec::new();
    emit_script_drift_issues(&catalog, &drift, &mut issues);
    if issues.is_empty() {
        return Vec::new();
    }

    let mut quoted = Vec::new();
    let mut rest = diagnostic_message;
    while let Some((_, after)) = rest.split_once('`') {
        let Some((token, tail)) = after.split_once('`') else {
            break;
        };
        if !token.is_empty() {
            quoted.push(token);
        }
        rest = tail;
    }
    let matching: Vec<&AnalyzedIssue> = if quoted.is_empty() {
        issues.iter().collect()
    } else {
        let filtered: Vec<_> = issues
            .iter()
            .filter(|a| {
                quoted.iter().any(|tok| {
                    a.issue.title.contains(&format!("`{tok}`"))
                        || a.issue.id.ends_with(&format!(":{tok}"))
                })
            })
            .collect();
        if filtered.is_empty() {
            issues.iter().collect()
        } else {
            filtered
        }
    };

    let (parsed, diags) = crate::document::read(doc_text);
    if !diags.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for analyzed in matching {
        for (idx, option) in analyzed.issue.options.iter().take(4).enumerate() {
            if option.needs_file_path {
                continue;
            }
            let Some(PlannedAction::Script(action)) = analyzed.actions.get(&option.id) else {
                continue;
            };
            let mut candidate = parsed.clone();
            if apply_script_action(Some(session), &mut candidate, action).is_err() {
                continue;
            }
            let updated_text = print_parsed(candidate);
            if updated_text != doc_text {
                out.push(SingleFileRepair {
                    title: format!("{} (in this file)", option.label),
                    preferred: idx == 0,
                    updated_text,
                });
            }
        }
    }
    out
}

/// Analyze all repairable problems across the project using cached or streamed
/// [`DocumentUsageSummary`] records without allocating data-document ASTs.
pub fn analyze_repairs(
    root: Option<&Utf8Path>,
    session: Option<&ProjectSession>,
    usage_cache: Option<&ProjectUsageCache>,
    texts: &SharedSources,
    diagnostics: &[IoDiagnostic],
    extra_script_paths: &[Utf8PathBuf],
    extra_data_paths: &[Utf8PathBuf],
) -> ProjectRepairPlan {
    let analysis = build_analysis(
        root,
        session,
        usage_cache,
        texts,
        diagnostics,
        extra_script_paths,
        extra_data_paths,
    );
    ProjectRepairPlan {
        issues: analysis.issues.into_iter().map(|item| item.issue).collect(),
        scanned_deferred: analysis.scanned_deferred,
    }
}

/// Apply the user's selected [`RepairChoice`]s, returning updated canonical file texts.
#[allow(clippy::too_many_arguments)]
pub fn apply_repairs(
    root: Option<&Utf8Path>,
    session: Option<&ProjectSession>,
    usage_cache: Option<&ProjectUsageCache>,
    texts: &SharedSources,
    diagnostics: &[IoDiagnostic],
    extra_script_paths: &[Utf8PathBuf],
    extra_data_paths: &[Utf8PathBuf],
    choices: &[RepairChoice],
) -> Result<RepairApplyResult, String> {
    let analysis = build_analysis(
        root,
        session,
        usage_cache,
        texts,
        diagnostics,
        extra_script_paths,
        extra_data_paths,
    );
    let choice_map: HashMap<&str, &RepairChoice> = choices
        .iter()
        .filter(|c| c.option_id != "skip")
        .map(|c| (c.issue_id.as_str(), c))
        .collect();

    let mut parsed_docs = BTreeMap::new();
    let mut dirty_parsed: BTreeSet<Utf8PathBuf> = BTreeSet::new();
    let mut text_edits: BTreeMap<Utf8PathBuf, Vec<(TextRange, String)>> = BTreeMap::new();
    let mut raw_overrides: BTreeMap<Utf8PathBuf, String> = BTreeMap::new();
    let mut applied_count = 0usize;
    let mut descriptions = Vec::new();

    for analyzed in &analysis.issues {
        let Some(choice) = choice_map.get(analyzed.issue.id.as_str()) else {
            continue;
        };
        let Some(action) = analyzed.actions.get(&choice.option_id) else {
            continue;
        };
        match action {
            PlannedAction::Script(script_action) => {
                for path in &analyzed.issue.affected_files {
                    let parsed = ensure_parsed(&mut parsed_docs, root, texts, path)?;
                    apply_script_action(session, parsed, script_action)?;
                    dirty_parsed.insert(path.clone());
                }
                applied_count += 1;
                descriptions.push(analyzed.issue.title.clone());
            }
            PlannedAction::RemoveMissingImport { missing_path } => {
                for importer in &analyzed.issue.affected_files {
                    let current =
                        current_text(&raw_overrides, &parsed_docs, root, texts, importer)?;
                    raw_overrides.insert(
                        importer.clone(),
                        remove_import_target(&current, missing_path)?,
                    );
                    parsed_docs.remove(importer);
                    dirty_parsed.remove(importer);
                }
                applied_count += 1;
                descriptions.push(format!("Removed broken import {missing_path}"));
            }
            PlannedAction::RepointMissingImport { missing_path } => {
                let target = choice
                    .file_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("Choose a replacement file path.")?;
                crate::validate_document_path(target)?;
                for importer in &analyzed.issue.affected_files {
                    let parsed = ensure_parsed(&mut parsed_docs, root, texts, importer)?;
                    for import in &mut parsed.imports {
                        for path in &mut import.paths {
                            if Utf8Path::new(&path.value) == missing_path.as_path() {
                                path.value = target.to_string();
                            }
                        }
                    }
                    dirty_parsed.insert(importer.clone());
                }
                applied_count += 1;
                descriptions.push(format!("Repointed {missing_path} to {target}"));
            }
            PlannedAction::IncludeDocument { inclusion } => {
                let root_path = Utf8PathBuf::from(PROJECT_ROOT_FILE);
                let current = current_text(&raw_overrides, &parsed_docs, root, texts, &root_path)?;
                raw_overrides.insert(root_path.clone(), include_document(&current, inclusion)?);
                parsed_docs.remove(&root_path);
                dirty_parsed.remove(&root_path);
                applied_count += 1;
                descriptions.push(format!("Included {}", analyzed.issue.title));
            }
            PlannedAction::TextReplace {
                path,
                range,
                replacement,
            } => {
                text_edits
                    .entry(path.clone())
                    .or_default()
                    .push((range.clone(), replacement.clone()));
                applied_count += 1;
                descriptions.push(analyzed.issue.title.clone());
            }
        }
    }

    let mut updated_texts = raw_overrides;
    for path in dirty_parsed {
        if let Some(parsed) = parsed_docs.remove(&path) {
            updated_texts.insert(path, print_parsed(parsed));
        }
    }
    for (path, mut edits) in text_edits {
        let mut text = updated_texts
            .get(&path)
            .cloned()
            .or_else(|| read_source_text(root, texts, &path))
            .ok_or_else(|| format!("Document `{path}` is not available."))?;
        edits.sort_by(|l, r| {
            r.0.start
                .line
                .cmp(&l.0.start.line)
                .then_with(|| r.0.start.character.cmp(&l.0.start.character))
        });
        let mut last_start: Option<(u32, u32)> = None;
        for (range, replacement) in edits {
            if last_start.is_some_and(|prev| (range.end.line, range.end.character) > prev) {
                continue;
            }
            last_start = Some((range.start.line, range.start.character));
            text = apply_utf16_range(&text, &range, &replacement)?;
        }
        updated_texts.insert(path, text);
    }

    let summary = match applied_count {
        0 => "No repairs selected.".into(),
        1 => descriptions
            .into_iter()
            .next()
            .unwrap_or_else(|| "Applied 1 repair.".into()),
        _ => format!(
            "Applied {applied_count} repairs across {} files.",
            updated_texts.len()
        ),
    };
    Ok(RepairApplyResult {
        updated_texts,
        applied_count,
        summary,
    })
}

fn print_parsed(parsed: ParsedDocument) -> String {
    let declarations: Vec<_> = parsed
        .declarations
        .into_iter()
        .map(|(name, _, decl)| (name.value, decl))
        .collect();
    crate::document::write(parsed.imports, &declarations, &[])
}

fn read_source_text(
    root: Option<&Utf8Path>,
    texts: &SharedSources,
    path: &Utf8Path,
) -> Option<String> {
    if let Some(text) = texts.get(path) {
        return Some(text.as_ref().clone());
    }
    fs_err::read_to_string(root?.join(path)).ok()
}

fn current_text(
    raw_overrides: &BTreeMap<Utf8PathBuf, String>,
    parsed_docs: &BTreeMap<Utf8PathBuf, ParsedDocument>,
    root: Option<&Utf8Path>,
    texts: &SharedSources,
    path: &Utf8PathBuf,
) -> Result<String, String> {
    if let Some(text) = raw_overrides.get(path) {
        return Ok(text.clone());
    }
    if let Some(parsed) = parsed_docs.get(path) {
        return Ok(print_parsed(parsed.clone()));
    }
    read_source_text(root, texts, path)
        .ok_or_else(|| format!("Document `{path}` is not available."))
}

fn ensure_parsed<'a>(
    parsed_docs: &'a mut BTreeMap<Utf8PathBuf, ParsedDocument>,
    root: Option<&Utf8Path>,
    texts: &SharedSources,
    path: &Utf8PathBuf,
) -> Result<&'a mut ParsedDocument, String> {
    if !parsed_docs.contains_key(path) {
        let source = read_source_text(root, texts, path)
            .ok_or_else(|| format!("Document `{path}` is not available."))?;
        let (parsed, diagnostics) = crate::document::read(&source);
        if !diagnostics.is_empty() {
            return Err(format!("Fix syntax errors in `{path}` first."));
        }
        parsed_docs.insert(path.clone(), parsed);
    }
    parsed_docs
        .get_mut(path)
        .ok_or_else(|| format!("Document `{path}` could not be parsed."))
}

fn opt(
    id: impl Into<String>,
    label: impl Into<String>,
    description: Option<String>,
    destructive: bool,
) -> RepairOption {
    RepairOption {
        id: id.into(),
        label: label.into(),
        description,
        destructive,
        needs_file_path: false,
        file_filter: None,
    }
}

struct AnalyzedIssue {
    issue: RepairIssue,
    actions: HashMap<String, PlannedAction>,
}

struct Analysis {
    issues: Vec<AnalyzedIssue>,
    scanned_deferred: Vec<Utf8PathBuf>,
}

#[derive(Clone)]
enum PlannedAction {
    Script(ScriptAction),
    RemoveMissingImport {
        missing_path: Utf8PathBuf,
    },
    RepointMissingImport {
        missing_path: Utf8PathBuf,
    },
    IncludeDocument {
        inclusion: Inclusion,
    },
    TextReplace {
        path: Utf8PathBuf,
        range: TextRange,
        replacement: String,
    },
}

#[derive(Clone)]
enum ScriptAction {
    RenameParam {
        script_path: Utf8PathBuf,
        script_name: String,
        from: Identifier,
        to: Identifier,
    },
    RemoveParam {
        script_path: Utf8PathBuf,
        script_name: String,
        param: Identifier,
    },
    FillMissingParam {
        script_path: Utf8PathBuf,
        script_name: String,
        param: Identifier,
    },
    ResetParam {
        script_path: Utf8PathBuf,
        script_name: String,
        param: Identifier,
    },
    RemoveInvalidBinding {
        script_path: Utf8PathBuf,
        script_name: String,
        param: Identifier,
    },
    RetargetScript {
        missing_ref: String,
        kind: DeclarationKind,
        to_script_path: Utf8PathBuf,
        to_script_name: Identifier,
    },
    RemapOperatorInput {
        script_path: Utf8PathBuf,
        script_name: String,
        old_input: Identifier,
        new_input: Identifier,
    },
    DisconnectOperatorInput {
        script_path: Utf8PathBuf,
        script_name: String,
        old_input: Identifier,
    },
}

#[derive(Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
struct ScriptKey {
    path: Utf8PathBuf,
    name: String,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum ScriptKindKey {
    Effect,
    Operator,
}

impl ScriptKindKey {
    fn into_decl_kind(self) -> DeclarationKind {
        match self {
            Self::Effect => DeclarationKind::Effect,
            Self::Operator => DeclarationKind::Operator,
        }
    }
}

#[derive(Default)]
struct DriftSites {
    files: BTreeSet<Utf8PathBuf>,
    count: u32,
}

impl DriftSites {
    fn record(&mut self, path: &Utf8Path, count: u32) {
        self.files.insert(path.to_owned());
        self.count = self.count.saturating_add(count);
    }
}

#[derive(Default)]
struct UnknownParamSites {
    sites: DriftSites,
    sample_shape: Option<ParamValueShape>,
    co_present: HashSet<Identifier>,
}

#[derive(Default)]
struct ScriptDriftBucket {
    unknown_params: BTreeMap<Identifier, UnknownParamSites>,
    missing_required: BTreeMap<Identifier, DriftSites>,
    invalid_values: BTreeMap<Identifier, DriftSites>,
    invalid_bindings: BTreeMap<Identifier, DriftSites>,
    unknown_inputs: BTreeMap<Identifier, DriftSites>,
}

impl ScriptDriftBucket {
    fn has_drift(&self) -> bool {
        !self.unknown_params.is_empty()
            || !self.missing_required.is_empty()
            || !self.invalid_values.is_empty()
            || !self.invalid_bindings.is_empty()
            || !self.unknown_inputs.is_empty()
    }
}

#[derive(Default)]
struct MissingScriptSites {
    sites: DriftSites,
    alias_targets: BTreeSet<Utf8PathBuf>,
}

#[derive(Default)]
struct DriftCollector {
    buckets: BTreeMap<ScriptKey, ScriptDriftBucket>,
    missing_scripts: BTreeMap<(ScriptKindKey, String), MissingScriptSites>,
}

fn build_analysis(
    root: Option<&Utf8Path>,
    session: Option<&ProjectSession>,
    usage_cache: Option<&ProjectUsageCache>,
    texts: &SharedSources,
    diagnostics: &[IoDiagnostic],
    extra_script_paths: &[Utf8PathBuf],
    extra_data_paths: &[Utf8PathBuf],
) -> Analysis {
    let mut issues = Vec::new();
    let mut scanned_deferred = Vec::new();

    if let Some(session) = session {
        // Phase A: quarantined `.data.donder` files, loaded shows with broken
        // items, and deferred sequences flagged by the usage index.
        let mut primary_docs: BTreeSet<Utf8PathBuf> = session
            .quarantined()
            .values()
            .filter(|e| !e.missing && e.format == crate::SourceDocumentFormat::Data)
            .map(|e| e.path.clone())
            .collect();
        for path in extra_data_paths {
            if primary_docs.insert(path.clone()) && session.is_deferred(path) {
                scanned_deferred.push(path.clone());
            }
        }
        for (doc_id, source) in session.source.documents() {
            if source.format() != crate::SourceDocumentFormat::Data
                || session.is_deferred(doc_id.path())
            {
                continue;
            }
            let has_broken = source.objects().iter().any(|declared| match declared.id() {
                ObjectId::Sequence(id) => session
                    .project
                    .show_has_broken_scripts(ShowId::Sequence(id)),
                ObjectId::Console(id) => {
                    session.project.show_has_broken_scripts(ShowId::Console(id))
                }
                _ => false,
            });
            if has_broken {
                primary_docs.insert(doc_id.path().to_owned());
            }
        }

        let catalog = script_catalog(session);
        let mut drift = DriftCollector::default();
        let summarize_docs =
            |docs: &BTreeSet<Utf8PathBuf>| -> Vec<(Utf8PathBuf, DocumentUsageSummary)> {
                let paths: Vec<&Utf8PathBuf> = docs.iter().collect();
                paths
                    .par_iter()
                    .filter_map(|doc_path| {
                        if let Some(in_memory) = texts.get(*doc_path) {
                            let fp = content_fingerprint(in_memory);
                            if let Some(cached) = usage_cache
                                .and_then(|cache| cache.documents.get(*doc_path))
                                .filter(|cached| cached.fingerprint == fp)
                            {
                                return Some(((*doc_path).clone(), cached.clone()));
                            }
                            return Some((
                                (*doc_path).clone(),
                                extract_document_usage(
                                    in_memory,
                                    fp,
                                    in_memory.len() as u64,
                                    None,
                                    None,
                                ),
                            ));
                        }
                        if let Some(cached) =
                            usage_cache.and_then(|cache| cache.documents.get(*doc_path))
                        {
                            return Some(((*doc_path).clone(), cached.clone()));
                        }
                        let source = read_source_text(root, texts, doc_path)?;
                        let fp = content_fingerprint(&source);
                        Some((
                            (*doc_path).clone(),
                            extract_document_usage(&source, fp, source.len() as u64, None, None),
                        ))
                    })
                    .collect()
            };

        for (doc_path, summary) in summarize_docs(&primary_docs) {
            inspect_summary(session, &doc_path, &summary, &catalog, &mut drift);
        }

        // Phase B: expand only to deferred sequences importing drifted scripts.
        let mut drifted_scripts: BTreeSet<Utf8PathBuf> =
            extra_script_paths.iter().cloned().collect();
        for (key, bucket) in &drift.buckets {
            if bucket.has_drift() {
                drifted_scripts.insert(key.path.clone());
            }
        }
        for sites in drift.missing_scripts.values() {
            drifted_scripts.extend(sites.alias_targets.iter().cloned());
        }
        let mut deferred_docs = BTreeSet::new();
        for script_path in &drifted_scripts {
            for deferred in deferred_importers_of(session, script_path) {
                if !primary_docs.contains(&deferred) && deferred_docs.insert(deferred.clone()) {
                    scanned_deferred.push(deferred);
                }
            }
        }
        scanned_deferred.sort();

        for (doc_path, summary) in summarize_docs(&deferred_docs) {
            inspect_summary(session, &doc_path, &summary, &catalog, &mut drift);
        }

        emit_script_drift_issues(&catalog, &drift, &mut issues);

        // Missing imported documents.
        for entry in session.quarantined().values().filter(|e| e.missing) {
            let importers = find_importers(session, texts, &entry.path);
            if importers.is_empty() {
                continue;
            }
            let mut actions = HashMap::new();
            actions.insert(
                "remove".into(),
                PlannedAction::RemoveMissingImport {
                    missing_path: entry.path.clone(),
                },
            );
            actions.insert(
                "repoint".into(),
                PlannedAction::RepointMissingImport {
                    missing_path: entry.path.clone(),
                },
            );
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!("missing-import:{}", entry.path),
                    category: RepairCategory::MissingImport,
                    title: format!("Missing imported file `{}`", entry.path),
                    summary: format!(
                        "Imported by {} {} but the file was not found on disk.",
                        importers.len(),
                        plural(importers.len() as u32, "file", "files")
                    ),
                    affected_count: importers.len() as u32,
                    affected_files: importers,
                    options: vec![
                        opt(
                            "remove",
                            "Remove broken import",
                            Some(format!("Removes `{}` from importing files.", entry.path)),
                            true,
                        ),
                        RepairOption {
                            needs_file_path: true,
                            file_filter: Some("donder".into()),
                            ..opt(
                                "repoint",
                                "Locate moved file…",
                                Some("Point imports to the file's new path.".into()),
                                false,
                            )
                        },
                    ],
                },
                actions,
            });
        }
    }

    // Unreferenced documents and compiler quick-fixes.
    for (index, diagnostic) in diagnostics.iter().enumerate() {
        match diagnostic.fix.as_ref() {
            Some(IoFix::Include(inclusion)) => {
                let mut actions = HashMap::new();
                actions.insert(
                    "include".into(),
                    PlannedAction::IncludeDocument {
                        inclusion: inclusion.clone(),
                    },
                );
                issues.push(AnalyzedIssue {
                    issue: RepairIssue {
                        id: format!("include:{}", diagnostic.path),
                        category: RepairCategory::UnreferencedDocument,
                        title: format!("Unreferenced file `{}`", diagnostic.path),
                        summary: diagnostic.message.clone(),
                        affected_files: vec![Utf8PathBuf::from(PROJECT_ROOT_FILE)],
                        affected_count: 1,
                        options: vec![opt(
                            "include",
                            format!("Import in {PROJECT_ROOT_FILE}"),
                            None,
                            false,
                        )],
                    },
                    actions,
                });
            }
            Some(IoFix::Replace(replacement))
                if diagnostic.severity == IoDiagnosticSeverity::Error =>
            {
                let Some(range) = &diagnostic.range else {
                    continue;
                };
                let mut actions = HashMap::new();
                actions.insert(
                    "replace".into(),
                    PlannedAction::TextReplace {
                        path: diagnostic.path.clone(),
                        range: range.clone(),
                        replacement: replacement.clone(),
                    },
                );
                let (label, desc) = if replacement.len() <= 40 && !replacement.contains('\n') {
                    (format!("Replace with `{replacement}`"), None)
                } else {
                    (
                        "Apply suggested replacement".into(),
                        Some(format!("Writes `{replacement}`.")),
                    )
                };
                issues.push(AnalyzedIssue {
                    issue: RepairIssue {
                        id: format!(
                            "replace:{}:{}:{}:{index}",
                            diagnostic.path, range.start.line, range.start.character
                        ),
                        category: RepairCategory::SyntaxFix,
                        title: format!(
                            "Quick fix in `{}` (line {})",
                            diagnostic.path,
                            range.start.line + 1
                        ),
                        summary: diagnostic.message.clone(),
                        affected_files: vec![diagnostic.path.clone()],
                        affected_count: 1,
                        options: vec![opt("replace", label, desc, false)],
                    },
                    actions,
                });
            }
            _ => {}
        }
    }

    Analysis {
        issues,
        scanned_deferred,
    }
}

fn inspect_summary(
    session: &ProjectSession,
    doc_path: &Utf8Path,
    summary: &DocumentUsageSummary,
    catalog: &HashMap<(&Utf8Path, &str), &ScriptDefinition>,
    drift: &mut DriftCollector,
) {
    if summary.parse_error.is_some() {
        return;
    }
    let import_map: HashMap<&str, &[Utf8PathBuf]> = summary
        .imports
        .iter()
        .map(|(alias, paths)| (alias.as_str(), paths.as_slice()))
        .collect();
    let marks: HashSet<&str> = summary.marks.iter().map(String::as_str).collect();

    for shape in &summary.clip_shapes {
        match resolve_summary_script(
            session,
            &import_map,
            &shape.effect,
            DeclarationKind::Effect,
            catalog,
        ) {
            SummaryScript::Healthy(script_path, def) => {
                let key = ScriptKey {
                    path: script_path.to_owned(),
                    name: def.name().to_string(),
                };
                let bucket = drift.buckets.entry(key).or_default();
                inspect_param_shapes(
                    doc_path,
                    &shape.params,
                    shape.count,
                    def.params(),
                    &marks,
                    bucket,
                );
                for played in &shape.played {
                    if !param_is_automatable(def, played)
                        && let Ok(id) = Identifier::new(played.clone())
                    {
                        bucket
                            .invalid_bindings
                            .entry(id)
                            .or_default()
                            .record(doc_path, shape.count);
                    }
                }
            }
            SummaryScript::Missing(targets) => {
                record_missing(
                    &mut drift.missing_scripts,
                    ScriptKindKey::Effect,
                    &shape.effect,
                    &targets,
                    doc_path,
                    shape.count,
                );
            }
            SummaryScript::BrokenScript(..) | SummaryScript::WrongKind(..) => {}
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
                let key = ScriptKey {
                    path: script_path.to_owned(),
                    name: def.name().to_string(),
                };
                let bucket = drift.buckets.entry(key).or_default();
                inspect_param_shapes(
                    doc_path,
                    &shape.params,
                    shape.count,
                    def.params(),
                    &marks,
                    bucket,
                );
            }
            SummaryScript::Missing(targets) => {
                record_missing(
                    &mut drift.missing_scripts,
                    ScriptKindKey::Operator,
                    &shape.operator,
                    &targets,
                    doc_path,
                    shape.count,
                );
            }
            SummaryScript::BrokenScript(..) | SummaryScript::WrongKind(..) => {}
        }
    }

    for edge in &summary.operator_edges {
        if let SummaryScript::Healthy(script_path, def) = resolve_summary_script(
            session,
            &import_map,
            &edge.operator,
            DeclarationKind::Operator,
            catalog,
        ) && !def.inputs().any(|d| d.as_str() == edge.input)
            && let Ok(id) = Identifier::new(edge.input.clone())
        {
            drift
                .buckets
                .entry(ScriptKey {
                    path: script_path.to_owned(),
                    name: def.name().to_string(),
                })
                .or_default()
                .unknown_inputs
                .entry(id)
                .or_default()
                .record(doc_path, edge.count);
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
            && check_binding_against_def(def, &binding.param, binding.has_own_curve).is_some()
            && let Ok(id) = Identifier::new(binding.param.clone())
        {
            drift
                .buckets
                .entry(ScriptKey {
                    path: script_path.to_owned(),
                    name: def.name().to_string(),
                })
                .or_default()
                .invalid_bindings
                .entry(id)
                .or_default()
                .record(doc_path, binding.count);
        }
    }
}

fn record_missing(
    missing: &mut BTreeMap<(ScriptKindKey, String), MissingScriptSites>,
    kind: ScriptKindKey,
    reference: &str,
    alias_targets: &[Utf8PathBuf],
    doc_path: &Utf8Path,
    count: u32,
) {
    let entry = missing.entry((kind, reference.to_string())).or_default();
    entry.sites.record(doc_path, count);
    entry.alias_targets.extend(alias_targets.iter().cloned());
}

fn inspect_param_shapes(
    doc_path: &Utf8Path,
    params: &[(String, ParamValueShape)],
    count: u32,
    declarations: &[ParamDecl],
    marks: &HashSet<&str>,
    bucket: &mut ScriptDriftBucket,
) {
    let mut seen: HashSet<&str> = HashSet::new();
    for (param_name, shape) in params {
        let Some(decl) = declarations
            .iter()
            .find(|d| d.name.as_str() == param_name.as_str())
        else {
            let Ok(id) = Identifier::new(param_name.clone()) else {
                continue;
            };
            let entry = bucket.unknown_params.entry(id).or_default();
            entry.sites.record(doc_path, count);
            if entry.sample_shape.is_none() {
                entry.sample_shape = Some(shape.clone());
            }
            for (other, _) in params {
                if let Some(other_decl) = declarations
                    .iter()
                    .find(|d| d.name.as_str() == other.as_str())
                {
                    entry.co_present.insert(other_decl.name.clone());
                }
            }
            continue;
        };
        seen.insert(decl.name.as_str());
        match check_param_shape(shape, decl, marks) {
            ParamMatchStatus::Valid => {}
            ParamMatchStatus::InvalidOwnCurve => {
                bucket
                    .invalid_bindings
                    .entry(decl.name.clone())
                    .or_default()
                    .record(doc_path, count);
            }
            ParamMatchStatus::TypeMismatch | ParamMatchStatus::RemovedEnumOption(_) => {
                bucket
                    .invalid_values
                    .entry(decl.name.clone())
                    .or_default()
                    .record(doc_path, count);
            }
        }
    }
    for decl in declarations {
        if decl.default.is_none() && !seen.contains(decl.name.as_str()) {
            bucket
                .missing_required
                .entry(decl.name.clone())
                .or_default()
                .record(doc_path, count);
        }
    }
}

fn emit_script_drift_issues(
    catalog: &HashMap<(&Utf8Path, &str), &ScriptDefinition>,
    drift: &DriftCollector,
    issues: &mut Vec<AnalyzedIssue>,
) {
    // 1. Missing/renamed script references.
    for ((kind_key, missing_ref), info) in &drift.missing_scripts {
        let kind = kind_key.into_decl_kind();
        let kind_label = match kind {
            DeclarationKind::Effect => "effect",
            DeclarationKind::Operator => "operator",
        };
        let missing_name = missing_ref
            .rsplit_once('.')
            .map_or(missing_ref.as_str(), |(_, n)| n);
        let mut candidates: Vec<ScriptKey> = catalog
            .iter()
            .filter(|(_, def)| !def.is_broken() && def.kind() == kind)
            .map(|((path, name), _)| ScriptKey {
                path: (*path).to_owned(),
                name: (*name).to_string(),
            })
            .collect();
        candidates.sort_by_key(|k| {
            (
                !info.alias_targets.contains(&k.path),
                name_distance(missing_name, &k.name),
                k.path.clone(),
                k.name.clone(),
            )
        });
        let mut options = Vec::new();
        let mut actions = HashMap::new();
        for candidate in candidates.into_iter().take(12) {
            let Ok(to_script_name) = Identifier::new(candidate.name.clone()) else {
                continue;
            };
            let opt_id = format!("retarget:{}:{}", candidate.path, candidate.name);
            let label = if info.alias_targets.contains(&candidate.path) {
                format!("Use `{}` (in `{}`)", candidate.name, candidate.path)
            } else {
                format!("Retarget to `{}` (`{}`)", candidate.name, candidate.path)
            };
            options.push(opt(
                &opt_id,
                label,
                Some("Updates references and adapts parameters.".into()),
                false,
            ));
            actions.insert(
                opt_id,
                PlannedAction::Script(ScriptAction::RetargetScript {
                    missing_ref: missing_ref.clone(),
                    kind,
                    to_script_path: candidate.path.clone(),
                    to_script_name,
                }),
            );
        }
        if options.is_empty() {
            continue;
        }
        let files: Vec<_> = info.sites.files.iter().cloned().collect();
        issues.push(AnalyzedIssue {
            issue: RepairIssue {
                id: format!("missing-script:{kind_label}:{missing_ref}"),
                category: RepairCategory::ScriptSchema,
                title: format!("Missing {kind_label} `{missing_ref}`"),
                summary: format!(
                    "Referenced by {} {} across {} {}.",
                    info.sites.count,
                    plural(info.sites.count, "item", "items"),
                    files.len(),
                    plural(files.len() as u32, "file", "files")
                ),
                affected_files: files,
                affected_count: info.sites.count,
                options,
            },
            actions,
        });
    }

    // 2. Per-script parameter, binding, and operator input drift.
    let empty_marks = HashSet::new();
    for (key, bucket) in &drift.buckets {
        let Some(&def) = catalog
            .get(&(key.path.as_path(), key.name.as_str()))
            .filter(|def| !def.is_broken())
        else {
            continue;
        };

        // Unknown parameters: offer ranked rename candidates + remove.
        for (old_param, info) in &bucket.unknown_params {
            let files: Vec<_> = info.sites.files.iter().cloned().collect();
            let sample_shape = info.sample_shape.as_ref();
            let mut candidates: Vec<(&ParamDecl, bool, bool, usize)> = def
                .params()
                .iter()
                .map(|decl| {
                    let compatible = sample_shape.as_ref().is_none_or(|s| {
                        check_param_shape(s, decl, &empty_marks) == ParamMatchStatus::Valid
                    });
                    let already_present = info.co_present.contains(&decl.name);
                    let dist = name_distance(old_param.as_str(), decl.name.as_str());
                    (decl, compatible, already_present, dist)
                })
                .collect();
            candidates.sort_by_key(|(decl, compat, present, dist)| {
                (*present, !*compat, *dist, decl.name.as_str().to_string())
            });

            let mut options = Vec::new();
            let mut actions = HashMap::new();
            let prefer_rename = candidates
                .first()
                .is_some_and(|(decl, compat, present, dist)| {
                    !*present
                        && *compat
                        && is_close_rename(old_param.as_str(), decl.name.as_str(), *dist)
                });

            let add_remove =
                |options: &mut Vec<RepairOption>, actions: &mut HashMap<String, PlannedAction>| {
                    options.push(opt(
                        "remove",
                        format!("Remove `{}`", old_param.as_str()),
                        Some("Drops the unknown parameter and any bindings to it.".into()),
                        true,
                    ));
                    actions.insert(
                        "remove".into(),
                        PlannedAction::Script(ScriptAction::RemoveParam {
                            script_path: key.path.clone(),
                            script_name: key.name.clone(),
                            param: old_param.clone(),
                        }),
                    );
                };
            let add_renames =
                |options: &mut Vec<RepairOption>, actions: &mut HashMap<String, PlannedAction>| {
                    for (decl, compat, _, _) in candidates.iter().take(6) {
                        let opt_id = format!("rename:{}", decl.name.as_str());
                        options.push(opt(
                            &opt_id,
                            format!("Rename `{}` → `{}`", old_param.as_str(), decl.name.as_str()),
                            if *compat {
                                Some("Preserves existing values and bindings.".into())
                            } else {
                                Some(
                                    "Renames parameter (resets incompatible values to default)."
                                        .into(),
                                )
                            },
                            false,
                        ));
                        actions.insert(
                            opt_id,
                            PlannedAction::Script(ScriptAction::RenameParam {
                                script_path: key.path.clone(),
                                script_name: key.name.clone(),
                                from: old_param.clone(),
                                to: decl.name.clone(),
                            }),
                        );
                    }
                };

            if prefer_rename {
                add_renames(&mut options, &mut actions);
                add_remove(&mut options, &mut actions);
            } else {
                add_remove(&mut options, &mut actions);
                add_renames(&mut options, &mut actions);
            }
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!(
                        "unknown-param:{}:{}:{}",
                        key.path,
                        key.name,
                        old_param.as_str()
                    ),
                    category: RepairCategory::ScriptSchema,
                    title: format!(
                        "Unknown parameter `{}` on `{}`",
                        old_param.as_str(),
                        key.name
                    ),
                    summary: sites_summary(&info.sites, &files),
                    affected_files: files,
                    affected_count: info.sites.count,
                    options,
                },
                actions,
            });
        }

        // Missing required parameters.
        for (missing_param, sites) in &bucket.missing_required {
            let files: Vec<_> = sites.files.iter().cloned().collect();
            let mut actions = HashMap::new();
            actions.insert(
                "fill".into(),
                PlannedAction::Script(ScriptAction::FillMissingParam {
                    script_path: key.path.clone(),
                    script_name: key.name.clone(),
                    param: missing_param.clone(),
                }),
            );
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!(
                        "missing-param:{}:{}:{}",
                        key.path,
                        key.name,
                        missing_param.as_str()
                    ),
                    category: RepairCategory::ScriptSchema,
                    title: format!(
                        "Missing required parameter `{}` on `{}`",
                        missing_param.as_str(),
                        key.name
                    ),
                    summary: sites_summary(sites, &files),
                    affected_files: files,
                    affected_count: sites.count,
                    options: vec![opt(
                        "fill",
                        format!("Fill `{}` with default value", missing_param.as_str()),
                        None,
                        false,
                    )],
                },
                actions,
            });
        }

        // Invalid parameter values (type mismatch or removed enum option).
        for (param, sites) in &bucket.invalid_values {
            let files: Vec<_> = sites.files.iter().cloned().collect();
            let mut actions = HashMap::new();
            actions.insert(
                "reset".into(),
                PlannedAction::Script(ScriptAction::ResetParam {
                    script_path: key.path.clone(),
                    script_name: key.name.clone(),
                    param: param.clone(),
                }),
            );
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!("invalid-value:{}:{}:{}", key.path, key.name, param.as_str()),
                    category: RepairCategory::ScriptSchema,
                    title: format!(
                        "Incompatible value for `{}` on `{}`",
                        param.as_str(),
                        key.name
                    ),
                    summary: sites_summary(sites, &files),
                    affected_files: files,
                    affected_count: sites.count,
                    options: vec![opt(
                        "reset",
                        format!("Reset `{}` to default", param.as_str()),
                        Some("Replaces incompatible values with the parameter's default.".into()),
                        true,
                    )],
                },
                actions,
            });
        }

        // Invalid automation / played / own-curve bindings.
        for (param, sites) in &bucket.invalid_bindings {
            let files: Vec<_> = sites.files.iter().cloned().collect();
            let mut actions = HashMap::new();
            actions.insert(
                "remove".into(),
                PlannedAction::Script(ScriptAction::RemoveInvalidBinding {
                    script_path: key.path.clone(),
                    script_name: key.name.clone(),
                    param: param.clone(),
                }),
            );
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!(
                        "invalid-binding:{}:{}:{}",
                        key.path,
                        key.name,
                        param.as_str()
                    ),
                    category: RepairCategory::ScriptSchema,
                    title: format!(
                        "Invalid automation binding `{}` on `{}`",
                        param.as_str(),
                        key.name
                    ),
                    summary: sites_summary(sites, &files),
                    affected_files: files,
                    affected_count: sites.count,
                    options: vec![opt(
                        "remove",
                        format!("Remove invalid `{}` bindings", param.as_str()),
                        None,
                        true,
                    )],
                },
                actions,
            });
        }

        // Unknown operator inputs.
        for (old_input, sites) in &bucket.unknown_inputs {
            let files: Vec<_> = sites.files.iter().cloned().collect();
            let mut options = Vec::new();
            let mut actions = HashMap::new();
            for declared in def.inputs() {
                let opt_id = format!("remap:{}", declared.as_str());
                options.push(opt(
                    &opt_id,
                    format!(
                        "Reconnect `{}` → `{}`",
                        old_input.as_str(),
                        declared.as_str()
                    ),
                    None,
                    false,
                ));
                actions.insert(
                    opt_id,
                    PlannedAction::Script(ScriptAction::RemapOperatorInput {
                        script_path: key.path.clone(),
                        script_name: key.name.clone(),
                        old_input: old_input.clone(),
                        new_input: declared.clone(),
                    }),
                );
            }
            options.push(opt(
                "disconnect",
                format!("Disconnect `{}` edges", old_input.as_str()),
                None,
                true,
            ));
            actions.insert(
                "disconnect".into(),
                PlannedAction::Script(ScriptAction::DisconnectOperatorInput {
                    script_path: key.path.clone(),
                    script_name: key.name.clone(),
                    old_input: old_input.clone(),
                }),
            );
            issues.push(AnalyzedIssue {
                issue: RepairIssue {
                    id: format!(
                        "unknown-input:{}:{}:{}",
                        key.path,
                        key.name,
                        old_input.as_str()
                    ),
                    category: RepairCategory::ScriptSchema,
                    title: format!("Unknown input `{}` on `{}`", old_input.as_str(), key.name),
                    summary: sites_summary(sites, &files),
                    affected_files: files,
                    affected_count: sites.count,
                    options,
                },
                actions,
            });
        }
    }
}

fn sites_summary(sites: &DriftSites, files: &[Utf8PathBuf]) -> String {
    format!(
        "Affects {} {} across {} {}.",
        sites.count,
        plural(sites.count, "instance", "instances"),
        files.len(),
        plural(files.len() as u32, "file", "files")
    )
}

fn find_importers(
    session: &ProjectSession,
    texts: &SharedSources,
    missing_path: &Utf8Path,
) -> Vec<Utf8PathBuf> {
    let target = DocumentId::new(missing_path.to_path_buf());
    let mut importers = BTreeSet::new();
    for (doc_id, doc) in session.source.documents() {
        if doc
            .imports()
            .iter()
            .any(|edge| edge.targets().contains(&target))
        {
            importers.insert(doc_id.path().to_owned());
        }
    }
    for (path, text) in texts {
        if crate::source_document_format(path) != crate::SourceDocumentFormat::Data
            || importers.contains(path)
        {
            continue;
        }
        let (parsed, diags) = donder_frontend::data::parse(text);
        if diags.is_empty()
            && parsed.imports.iter().any(|imp| {
                imp.paths
                    .iter()
                    .any(|p| Utf8Path::new(&p.value) == missing_path)
            })
        {
            importers.insert(path.clone());
        }
    }
    importers.into_iter().collect()
}

fn apply_script_action(
    session: Option<&ProjectSession>,
    parsed: &mut ParsedDocument,
    action: &ScriptAction,
) -> Result<(), String> {
    let session = session.ok_or("No project session is loaded.")?;
    let catalog = script_catalog(session);
    let retarget_ref = if let ScriptAction::RetargetScript {
        to_script_path,
        to_script_name,
        ..
    } = action
    {
        let alias = ensure_parsed_import(&mut parsed.imports, to_script_path)?;
        Some(Reference::new(vec![alias, to_script_name.clone()]))
    } else {
        None
    };

    let import_map: HashMap<String, Vec<Utf8PathBuf>> = parsed
        .imports
        .iter()
        .map(|imp| {
            (
                imp.alias.value.as_str().to_string(),
                imp.paths
                    .iter()
                    .map(|p| Utf8PathBuf::from(&p.value))
                    .collect(),
            )
        })
        .collect();

    for (_, _, declaration) in &mut parsed.declarations {
        match declaration {
            Declaration::Sequence(s) => {
                let marks: HashSet<&str> =
                    s.marks.iter().map(|m| m.name.0.value.as_str()).collect();
                apply_script_action_to_composition(
                    &import_map,
                    &marks,
                    &catalog,
                    &mut s.clips,
                    &mut s.graph,
                    &mut [],
                    action,
                    retarget_ref.as_ref(),
                );
            }
            Declaration::Console(c) => {
                let marks: HashSet<&str> =
                    c.marks.iter().map(|m| m.name.0.value.as_str()).collect();
                apply_script_action_to_composition(
                    &import_map,
                    &marks,
                    &catalog,
                    &mut c.clips,
                    &mut c.graph,
                    &mut c.events,
                    action,
                    retarget_ref.as_ref(),
                );
            }
            _ => {}
        }
    }
    Ok(())
}

fn ensure_parsed_import(
    imports: &mut Vec<DataImport>,
    target: &Utf8Path,
) -> Result<Identifier, String> {
    for import in imports.iter() {
        if import
            .paths
            .iter()
            .any(|p| Utf8Path::new(&p.value) == target)
        {
            return Ok(import.alias.value.clone());
        }
    }
    let stem = target
        .file_stem()
        .map(|s| s.trim_end_matches(".data"))
        .unwrap_or("scripts");
    let base: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let base =
        if base.is_empty() || !base.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            format!("scripts_{base}")
        } else {
            base
        };
    let used: HashSet<&str> = imports.iter().map(|i| i.alias.value.as_str()).collect();
    let mut alias_str = base.clone();
    let mut suffix = 2u32;
    while used.contains(alias_str.as_str()) {
        alias_str = format!("{base}_{suffix}");
        suffix += 1;
    }
    let alias = Identifier::new(alias_str).map_err(|_| "Could not synthesize an import alias.")?;
    imports.push(DataImport {
        alias: Spanned::new(alias.clone(), NO_SPAN),
        paths: vec![Spanned::new(target.to_string(), NO_SPAN)],
    });
    Ok(alias)
}

fn matches_script(
    import_map: &HashMap<String, Vec<Utf8PathBuf>>,
    reference: &Reference,
    script_path: &Utf8Path,
    script_name: &str,
) -> bool {
    let [alias, name] = reference.segments.as_slice() else {
        return false;
    };
    name.value.as_str() == script_name
        && import_map
            .get(alias.value.as_str())
            .is_some_and(|paths| paths.iter().any(|p| p == script_path))
}

/// Visit every clip and operator node referencing `(script_path, script_name)`,
/// collecting their identifiers for binding updates.
fn visit_matching_usages(
    import_map: &HashMap<String, Vec<Utf8PathBuf>>,
    clips: &mut [types::Clip],
    graph: &mut types::Graph,
    script_path: &Utf8Path,
    script_name: &str,
    mut on_usage: impl FnMut(&mut Params, Option<&mut Vec<types::PlayedValue>>),
) -> (HashSet<Identifier>, HashSet<Identifier>) {
    let mut affected_clips = HashSet::new();
    let mut affected_nodes = HashSet::new();
    for clip in clips.iter_mut() {
        if let types::Clip::Effect {
            name,
            placement,
            effect,
            params,
            ..
        } = clip
            && matches_script(import_map, effect, script_path, script_name)
        {
            if let Some(name) = name {
                affected_clips.insert(name.0.value.clone());
            }
            let played = match placement {
                types::ClipPlacement::Played { values } => Some(values),
                types::ClipPlacement::Timed { .. } => None,
            };
            on_usage(params, played);
        }
    }
    for node in &mut graph.nodes {
        if let types::Node::OperatorNode {
            name,
            operator,
            params,
            ..
        } = node
            && matches_script(import_map, operator, script_path, script_name)
        {
            affected_nodes.insert(name.0.value.clone());
            on_usage(params, None);
        }
    }
    (affected_clips, affected_nodes)
}

#[allow(clippy::too_many_arguments)]
fn apply_script_action_to_composition(
    import_map: &HashMap<String, Vec<Utf8PathBuf>>,
    marks: &HashSet<&str>,
    catalog: &HashMap<(&Utf8Path, &str), &ScriptDefinition>,
    clips: &mut [types::Clip],
    graph: &mut types::Graph,
    events: &mut [types::On],
    action: &ScriptAction,
    retarget_ref: Option<&Reference>,
) {
    let lookup = |path: &Utf8PathBuf, name: &str| {
        catalog
            .get(&(path.as_path(), name))
            .copied()
            .filter(|def| !def.is_broken())
    };
    let matching_operator_nodes =
        |graph: &types::Graph, script_path: &Utf8Path, script_name: &str| -> HashSet<Identifier> {
            graph
                .nodes
                .iter()
                .filter_map(|n| match n {
                    types::Node::OperatorNode { name, operator, .. }
                        if matches_script(import_map, operator, script_path, script_name) =>
                    {
                        Some(name.0.value.clone())
                    }
                    _ => None,
                })
                .collect()
        };

    match action {
        ScriptAction::RenameParam {
            script_path,
            script_name,
            from,
            to,
        } => {
            let Some(def) = lookup(script_path, script_name) else {
                return;
            };
            let target_decl = def.params().iter().find(|d| &d.name == to);
            let (ac, an) = visit_matching_usages(
                import_map,
                clips,
                graph,
                script_path,
                script_name,
                |params, played| {
                    let already_has_to = params.0.iter().any(|(n, _)| &n.value == to);
                    if already_has_to {
                        params.0.retain(|(n, _)| &n.value != from);
                    } else if let Some((name, val)) =
                        params.0.iter_mut().find(|(n, _)| &n.value == from)
                    {
                        name.value = to.clone();
                        if let Some(decl) = target_decl
                            && check_param_shape(&data_value_shape(&val.value), decl, marks)
                                != ParamMatchStatus::Valid
                        {
                            reset_param_in_list(params, decl);
                        }
                    }
                    reorder_params_list(params, def.params());
                    if let Some(values) = played {
                        for item in values {
                            if &item.param.0.value == from {
                                item.param = Name::new(to.clone());
                            }
                        }
                    }
                },
            );
            rewrite_bindings(clips, events, &ac, &an, from, Some(to));
        }
        ScriptAction::RemoveParam {
            script_path,
            script_name,
            param,
        } => {
            let (ac, an) = visit_matching_usages(
                import_map,
                clips,
                graph,
                script_path,
                script_name,
                |params, played| {
                    params.0.retain(|(n, _)| &n.value != param);
                    if let Some(values) = played {
                        values.retain(|item| &item.param.0.value != param);
                    }
                },
            );
            rewrite_bindings(clips, events, &ac, &an, param, None);
        }
        ScriptAction::FillMissingParam {
            script_path,
            script_name,
            param,
        } => {
            let Some(def) = lookup(script_path, script_name) else {
                return;
            };
            let Some(decl) = def.params().iter().find(|d| &d.name == param) else {
                return;
            };
            let Some(value) = default_data_value(decl) else {
                return;
            };
            visit_matching_usages(
                import_map,
                clips,
                graph,
                script_path,
                script_name,
                |params, _| {
                    if !params.0.iter().any(|(n, _)| &n.value == param) {
                        params
                            .0
                            .push((Spanned::new(param.clone(), NO_SPAN), spanned(value.clone())));
                        reorder_params_list(params, def.params());
                    }
                },
            );
        }
        ScriptAction::ResetParam {
            script_path,
            script_name,
            param,
        } => {
            let Some(def) = lookup(script_path, script_name) else {
                return;
            };
            let Some(decl) = def.params().iter().find(|d| &d.name == param) else {
                return;
            };
            visit_matching_usages(
                import_map,
                clips,
                graph,
                script_path,
                script_name,
                |params, _| {
                    reset_param_in_list(params, decl);
                    reorder_params_list(params, def.params());
                },
            );
        }
        ScriptAction::RemoveInvalidBinding {
            script_path,
            script_name,
            param,
        } => {
            let Some(def) = lookup(script_path, script_name) else {
                return;
            };
            let decl = def.params().iter().find(|d| &d.name == param);
            let (ac, an) = visit_matching_usages(
                import_map,
                clips,
                graph,
                script_path,
                script_name,
                |params, played| {
                    if let Some(decl) = decl
                        && params.0.iter().any(|(n, v)| {
                            &n.value == param
                                && check_param_shape(&data_value_shape(&v.value), decl, marks)
                                    == ParamMatchStatus::InvalidOwnCurve
                        })
                    {
                        reset_param_in_list(params, decl);
                    }
                    if let Some(values) = played {
                        values.retain(|item| &item.param.0.value != param);
                    }
                },
            );
            rewrite_bindings(clips, events, &ac, &an, param, None);
        }
        ScriptAction::RetargetScript {
            missing_ref,
            kind,
            to_script_path,
            to_script_name,
        } => {
            let (Some(new_ref), Some(def)) = (
                retarget_ref,
                lookup(to_script_path, to_script_name.as_str()),
            ) else {
                return;
            };
            let mut ac = HashSet::new();
            let mut an = HashSet::new();
            match kind {
                DeclarationKind::Effect => {
                    for clip in clips.iter_mut() {
                        if let types::Clip::Effect {
                            name,
                            placement,
                            effect,
                            params,
                            ..
                        } = clip
                            && effect.text() == *missing_ref
                        {
                            *effect = new_ref.clone();
                            adapt_params_to_definition(params, def.params(), marks);
                            if let Some(name) = name {
                                ac.insert(name.0.value.clone());
                            }
                            if let types::ClipPlacement::Played { values } = placement {
                                values.retain(|v| {
                                    param_is_automatable(def, v.param.0.value.as_str())
                                });
                            }
                        }
                    }
                }
                DeclarationKind::Operator => {
                    for node in &mut graph.nodes {
                        if let types::Node::OperatorNode {
                            name,
                            operator,
                            params,
                            ..
                        } = node
                            && operator.text() == *missing_ref
                        {
                            *operator = new_ref.clone();
                            adapt_params_to_definition(params, def.params(), marks);
                            an.insert(name.0.value.clone());
                        }
                    }
                    graph
                        .edges
                        .retain(|edge| match edge.to.segments.as_slice() {
                            [to_node, input] if an.contains(&to_node.value) => {
                                def.inputs().any(|d| d == &input.value)
                            }
                            _ => true,
                        });
                }
            }
            prune_bindings_not_in_def(clips, events, &ac, &an, def);
        }
        ScriptAction::RemapOperatorInput {
            script_path,
            script_name,
            old_input,
            new_input,
        } => {
            let nodes = matching_operator_nodes(graph, script_path, script_name);
            for edge in &mut graph.edges {
                if let [to_node, input] = edge.to.segments.as_mut_slice()
                    && nodes.contains(&to_node.value)
                    && &input.value == old_input
                {
                    input.value = new_input.clone();
                }
            }
        }
        ScriptAction::DisconnectOperatorInput {
            script_path,
            script_name,
            old_input,
        } => {
            let nodes = matching_operator_nodes(graph, script_path, script_name);
            graph
                .edges
                .retain(|edge| match edge.to.segments.as_slice() {
                    [to_node, input] => {
                        !(nodes.contains(&to_node.value) && &input.value == old_input)
                    }
                    _ => true,
                });
        }
    }
}

fn reorder_params_list(params: &mut Params, declarations: &[ParamDecl]) {
    let mut existing: IndexMap<Identifier, (Spanned<Identifier>, Spanned<DataValue>)> =
        IndexMap::new();
    for (name, val) in std::mem::take(&mut params.0) {
        existing.entry(name.value.clone()).or_insert((name, val));
    }
    for decl in declarations {
        if let Some(entry) = existing.shift_remove(&decl.name) {
            params.0.push(entry);
        }
    }
    params.0.extend(existing.into_values());
}

fn reset_param_in_list(params: &mut Params, decl: &ParamDecl) {
    if decl.default.is_some() {
        params.0.retain(|(n, _)| n.value != decl.name);
    } else if let Some(default_val) = default_data_value(decl) {
        if let Some((_, val)) = params.0.iter_mut().find(|(n, _)| n.value == decl.name) {
            *val = spanned(default_val);
        } else {
            params.0.push((
                Spanned::new(decl.name.clone(), NO_SPAN),
                spanned(default_val),
            ));
        }
    }
}

fn adapt_params_to_definition(
    params: &mut Params,
    declarations: &[ParamDecl],
    marks: &HashSet<&str>,
) {
    params.0.retain(|(name, val)| {
        declarations
            .iter()
            .find(|d| d.name == name.value)
            .is_some_and(|decl| {
                check_param_shape(&data_value_shape(&val.value), decl, marks)
                    == ParamMatchStatus::Valid
            })
    });
    for decl in declarations {
        if decl.default.is_none()
            && !params.0.iter().any(|(n, _)| n.value == decl.name)
            && let Some(val) = default_data_value(decl)
        {
            params
                .0
                .push((Spanned::new(decl.name.clone(), NO_SPAN), spanned(val)));
        }
    }
    reorder_params_list(params, declarations);
}

fn rewrite_bindings(
    clips: &mut [types::Clip],
    events: &mut [types::On],
    affected_clips: &HashSet<Identifier>,
    affected_nodes: &HashSet<Identifier>,
    old_param: &Identifier,
    new_param: Option<&Identifier>,
) {
    let matches = |b: &types::Binding| match b {
        types::Binding::ClipParam { clip, param } => {
            affected_clips.contains(&clip.0.value) && &param.0.value == old_param
        }
        types::Binding::NodeParam { node, param } => {
            affected_nodes.contains(&node.0.value) && &param.0.value == old_param
        }
    };
    let set_param = |b: &mut types::Binding, to: &Identifier| match b {
        types::Binding::ClipParam { param, .. } | types::Binding::NodeParam { param, .. } => {
            *param = Name::new(to.clone());
        }
    };
    for clip in clips.iter_mut() {
        if let types::Clip::Automation { bindings, .. } = clip {
            match new_param {
                Some(to) => {
                    for bound in bindings {
                        if matches(&bound.binding) {
                            set_param(&mut bound.binding, to);
                        }
                    }
                }
                None => bindings.retain(|b| !matches(&b.binding)),
            }
        }
    }
    for on in events.iter_mut() {
        match new_param {
            Some(to) => {
                for action in &mut on.actions {
                    if let types::Action::Set { param, .. } = action
                        && matches(param)
                    {
                        set_param(param, to);
                    }
                }
            }
            None => on
                .actions
                .retain(|a| !matches!(a, types::Action::Set { param, .. } if matches(param))),
        }
    }
}

fn prune_bindings_not_in_def(
    clips: &mut [types::Clip],
    events: &mut [types::On],
    affected_clips: &HashSet<Identifier>,
    affected_nodes: &HashSet<Identifier>,
    def: &ScriptDefinition,
) {
    let keep = |b: &types::Binding| match b {
        types::Binding::ClipParam { clip, param } if affected_clips.contains(&clip.0.value) => {
            param_is_automatable(def, param.0.value.as_str())
        }
        types::Binding::NodeParam { node, param } if affected_nodes.contains(&node.0.value) => {
            param_is_automatable(def, param.0.value.as_str())
        }
        _ => true,
    };
    for clip in clips.iter_mut() {
        if let types::Clip::Automation { bindings, .. } = clip {
            bindings.retain(|b| keep(&b.binding));
        }
    }
    for on in events.iter_mut() {
        on.actions
            .retain(|a| !matches!(a, types::Action::Set { param, .. } if !keep(param)));
    }
}

fn default_data_value(decl: &ParamDecl) -> Option<DataValue> {
    let initial = ParamValue::initial_for_param(
        decl,
        Color {
            red: 1.0,
            green: 1.0,
            blue: 1.0,
        },
    )?;
    Some(param_value_to_data(&initial))
}

fn param_value_to_data(value: &ParamValue) -> DataValue {
    match value {
        ParamValue::Int(v) => DataValue::Integer(i64::from(*v)),
        ParamValue::Float(v) => DataValue::Float(*v),
        ParamValue::Bool(v) => DataValue::Bool(*v),
        ParamValue::Color(c) => DataValue::Color(*c),
        ParamValue::Enum { option, fields } if fields.is_empty() => {
            donder_frontend::data::variant(option.as_str())
        }
        ParamValue::Enum { option, fields } => donder_frontend::data::record(
            option.as_str(),
            fields
                .iter()
                .map(|(n, v)| donder_frontend::data::field(n.as_str(), param_value_to_data(v)))
                .collect(),
        ),
        ParamValue::Curve(CurveValue::Literal(c)) => types::CurveValue {
            points: c.points.iter().map(|p| (p.position, p.value)).collect(),
            tensions: c.tensions.clone(),
        }
        .encode(),
        ParamValue::Gradient(GradientValue::Literal(g)) => types::GradientValue {
            space: types::GradientSpace(g.space),
            stops: g.stops.iter().map(|s| (s.position, s.color)).collect(),
        }
        .encode(),
        ParamValue::Array(items) => DataValue::List(
            items
                .iter()
                .map(|v| spanned(param_value_to_data(v)))
                .collect(),
        ),
        ParamValue::Text(t) => DataValue::String(t.clone()),
        ParamValue::Marks(_)
        | ParamValue::Font(_)
        | ParamValue::Image(_)
        | ParamValue::Curve(_)
        | ParamValue::Gradient(_) => DataValue::None,
    }
}

fn apply_utf16_range(text: &str, range: &TextRange, replacement: &str) -> Result<String, String> {
    let start = utf16_offset(text, range.start.line, range.start.character)
        .ok_or("Repair range start is out of bounds.")?;
    let end = utf16_offset(text, range.end.line, range.end.character)
        .ok_or("Repair range end is out of bounds.")?;
    if start > end || end > text.len() {
        return Err("Repair range is invalid.".into());
    }
    let mut out = String::with_capacity(text.len() - (end - start) + replacement.len());
    out.push_str(&text[..start]);
    out.push_str(replacement);
    out.push_str(&text[end..]);
    Ok(out)
}

fn utf16_offset(text: &str, target_line: u32, target_char: u32) -> Option<usize> {
    let mut line = 0u32;
    let mut line_start = 0usize;
    for (idx, ch) in text.char_indices() {
        if line == target_line {
            break;
        }
        if ch == '\n' {
            line += 1;
            line_start = idx + 1;
        }
    }
    if line != target_line {
        return None;
    }
    let mut utf16 = 0u32;
    for (rel, ch) in text[line_start..].char_indices() {
        if utf16 >= target_char || ch == '\n' {
            return Some(line_start + rel);
        }
        utf16 += ch.len_utf16() as u32;
    }
    Some(text.len())
}

fn plural<'a>(count: u32, singular: &'a str, plural: &'a str) -> &'a str {
    if count == 1 { singular } else { plural }
}

fn name_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().flat_map(char::to_lowercase).collect();
    let b: Vec<char> = b.chars().flat_map(char::to_lowercase).collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + usize::from(ca != cb));
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn is_close_rename(from: &str, to: &str, dist: usize) -> bool {
    let max_len = from.len().max(to.len());
    if max_len == 0 {
        return false;
    }
    if dist <= 2 && dist * 2 <= max_len {
        return true;
    }
    let (a, b) = (from.to_ascii_lowercase(), to.to_ascii_lowercase());
    (a.len() >= 3 && (b.starts_with(&a) || b.ends_with(&a)))
        || (b.len() >= 3 && (a.starts_with(&b) || a.ends_with(&b)))
}
