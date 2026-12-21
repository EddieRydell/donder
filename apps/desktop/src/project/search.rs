use super::*;
use files::WorkspaceEntryKind;
use std::sync::Arc;
const MAX_RESULTS: usize = 500;
const MAX_SIZE: u64 = 8 * 1024 * 1024;

#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectSearchRequest {
    request_id: u32,
    query: String,
    match_case: bool,
}
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
enum MatchKind {
    Filename,
    Content,
}
#[derive(Serialize, Type)]
struct Match {
    kind: MatchKind,
    path: String,
    line: usize,
    column: usize,
    preview: String,
}
#[derive(Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectSearchResponse {
    request_id: u32,
    matches: Vec<Match>,
    truncated: bool,
    skipped_binary: usize,
    skipped_oversized: usize,
}
pub(super) struct SearchInputs {
    root: PathBuf,
    files: Vec<String>,
    session: Option<Arc<ProjectSession>>,
    pending: BTreeMap<String, String>,
}

impl ProjectUi {
    pub(super) fn search_inputs(&self) -> Result<SearchInputs> {
        let mut pending = self
            .loose
            .iter()
            .map(|(path, b)| (path.clone(), b.text.clone()))
            .collect::<BTreeMap<_, _>>();
        if let Some(w) = &self.workspace {
            pending.extend(w.buffers().clone())
        }
        Ok(SearchInputs {
            root: self.directory()?.to_owned(),
            files: self
                .entries()
                .into_iter()
                .filter(|e| e.kind == WorkspaceEntryKind::File)
                .map(|e| e.path)
                .collect(),
            session: self.workspace.as_ref().map(Workspace::snapshot),
            pending,
        })
    }
}
impl SearchInputs {
    fn source(&self, path: &str, out: &mut ProjectSearchResponse) -> Result<Option<String>> {
        if let Some(s) = self.pending.get(path) {
            return Ok(Some(s.clone()));
        }
        if let Some(s) = &self.session
            && let Some(d) = s.document_id(path)
        {
            return s.text(d).map(Some).map_err(msg);
        }
        let file = files::checked(&self.root, path)?;
        if fs_err::metadata(&file).map_err(msg)?.len() > MAX_SIZE {
            out.skipped_oversized += 1;
            return Ok(None);
        }
        let bytes = fs_err::read(file).map_err(msg)?;
        if let Ok(text) = String::from_utf8(bytes)
            && !text.contains('\0')
        {
            return Ok(Some(text));
        }
        out.skipped_binary += 1;
        Ok(None)
    }
    pub(super) fn search(&self, request: ProjectSearchRequest) -> Result<ProjectSearchResponse> {
        let mut out = ProjectSearchResponse {
            request_id: request.request_id,
            ..Default::default()
        };
        let normalize = |text: &str| {
            if request.match_case {
                text.to_owned()
            } else {
                text.to_lowercase()
            }
        };
        let query = normalize(&request.query);
        if query.trim().is_empty() {
            return Ok(out);
        }
        for path in &self.files {
            if normalize(path.rsplit('/').next().unwrap_or(path)).contains(&query) {
                out.matches.push(Match {
                    kind: MatchKind::Filename,
                    path: path.clone(),
                    line: 0,
                    column: 0,
                    preview: path.clone(),
                });
            }
            if out.matches.len() > MAX_RESULTS {
                break;
            }
            let Some(text) = self.source(path, &mut out)? else {
                continue;
            };
            if text.len() as u64 > MAX_SIZE {
                out.skipped_oversized += 1;
                continue;
            }
            for (line, s) in text.lines().enumerate() {
                let normalized = normalize(s);
                // Unicode lowercasing can expand a scalar (for example
                // U+0130). Monaco columns index the original UTF-16 text.
                let mut original = s.chars().peekable();
                let mut offset = 0;
                let mut column = 0;
                let mut count = 0_usize;
                for (at, _) in normalized.match_indices(&query) {
                    while let Some(&c) = original.peek() {
                        let width = if request.match_case {
                            c.len_utf8()
                        } else {
                            c.to_lowercase().map(char::len_utf8).sum()
                        };
                        if offset + width > at {
                            break;
                        }
                        original.next();
                        offset += width;
                        column += c.len_utf16();
                        count += 1;
                    }
                    let preview = s.chars().skip(count.saturating_sub(60)).take(160).collect();
                    out.matches.push(Match {
                        kind: MatchKind::Content,
                        path: path.clone(),
                        line,
                        column,
                        preview,
                    });
                    if out.matches.len() > MAX_RESULTS {
                        break;
                    }
                }
                if out.matches.len() > MAX_RESULTS {
                    break;
                }
            }
            if out.matches.len() > MAX_RESULTS {
                break;
            }
        }
        out.truncated = out.matches.len() > MAX_RESULTS;
        out.matches.truncate(MAX_RESULTS);
        Ok(out)
    }
}
