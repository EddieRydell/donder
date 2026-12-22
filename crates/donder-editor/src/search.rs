use crate::dto::{
    ProjectSearchMatch, ProjectSearchMatchKind, ProjectSearchRequest, ProjectSearchResponse,
};
const MAX_SEARCH_RESULTS: usize = 500;
pub struct ProjectSearch {
    pub response: ProjectSearchResponse,
    query: String,
    match_case: bool,
}
impl ProjectSearch {
    pub fn new(request: ProjectSearchRequest) -> Self {
        let query = if request.match_case {
            request.query.clone()
        } else {
            request.query.chars().flat_map(char::to_lowercase).collect()
        };
        let response = ProjectSearchResponse {
            request_id: request.request_id,
            matches: Vec::new(),
            skipped_binary: 0,
            skipped_oversized: 0,
            truncated: false,
        };
        Self {
            response,
            query,
            match_case: request.match_case,
        }
    }
    pub fn filename(&mut self, relative: &str) {
        if self.query.is_empty() {
            return;
        }
        if let Some(column) = match_columns(relative, &self.query, self.match_case)
            .first()
            .copied()
        {
            push_match(
                &mut self.response,
                ProjectSearchMatch {
                    path: relative.to_owned(),
                    line: 0,
                    column,
                    preview: relative.to_owned(),
                    kind: ProjectSearchMatchKind::Filename,
                },
            );
        }
    }
    pub fn content(&mut self, relative: &str, text: &str) {
        if self.query.is_empty() {
            return;
        }
        for (line_index, line) in text.lines().enumerate() {
            for column in match_columns(line, &self.query, self.match_case) {
                push_match(
                    &mut self.response,
                    ProjectSearchMatch {
                        path: relative.to_owned(),
                        line: line_index as u32,
                        column,
                        preview: line.trim().to_string(),
                        kind: ProjectSearchMatchKind::Content,
                    },
                );
                if self.response.truncated {
                    break;
                }
            }
            if self.response.truncated {
                break;
            }
        }
    }
}
/// The character column of each match of `query` in `text`. Lowercasing can
/// change a character's byte length, so a case-insensitive match is located in
/// the lowercased text and mapped back to the character it came from.
fn match_columns(text: &str, query: &str, match_case: bool) -> Vec<u32> {
    let mut folded = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len());
    for (column, character) in text.chars().enumerate() {
        if match_case {
            folded.push(character);
        } else {
            folded.extend(character.to_lowercase());
        }
        origin.resize(folded.len(), column as u32);
    }
    folded
        .match_indices(query)
        .map(|(byte, _)| origin[byte])
        .collect()
}

fn push_match(response: &mut ProjectSearchResponse, item: ProjectSearchMatch) {
    if response.matches.len() == MAX_SEARCH_RESULTS {
        response.truncated = true;
    } else {
        response.matches.push(item);
    }
}
