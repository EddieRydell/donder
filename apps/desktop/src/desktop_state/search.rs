use super::lock_unpoisoned;
use fs_err as fs;
use std::collections::BTreeMap;

use ignore::WalkBuilder;

use super::DesktopState;
use donder_editor::ProjectSearch;
use donder_editor::dto::{ProjectSearchRequest, ProjectSearchResponse};
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;

impl DesktopState {
    pub(crate) fn search_project(
        &self,
        request: ProjectSearchRequest,
    ) -> Result<ProjectSearchResponse, String> {
        let root = self
            .project_root_path()
            .ok_or_else(|| "No project is open.".to_string())?;
        let open_buffers = {
            let workspace = lock_unpoisoned(&self.workspace);
            workspace
                .tabs
                .iter()
                .filter_map(|path| workspace.documents.get(path))
                .map(|document| (document.buffer.path.clone(), document.buffer.text.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let mut search = ProjectSearch::new(request.clone());
        if request.query.is_empty() {
            return Ok(search.response);
        }

        for entry in WalkBuilder::new(&root)
            .standard_filters(true)
            .follow_links(false)
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        {
            let Some(path) = camino::Utf8Path::from_path(entry.path()) else {
                continue;
            };
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            let relative = relative.as_str().replace('\\', "/");
            search.filename(&relative);
            if search.response.truncated {
                break;
            }

            let text = if let Some(text) = open_buffers.get(&relative) {
                text.clone()
            } else {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.len() > MAX_SEARCH_FILE_BYTES {
                    search.response.skipped_oversized =
                        search.response.skipped_oversized.saturating_add(1);
                    continue;
                }
                let Ok(bytes) = fs::read(path) else {
                    continue;
                };
                if bytes.contains(&0) {
                    search.response.skipped_binary =
                        search.response.skipped_binary.saturating_add(1);
                    continue;
                }
                let Ok(text) = String::from_utf8(bytes) else {
                    search.response.skipped_binary =
                        search.response.skipped_binary.saturating_add(1);
                    continue;
                };
                std::sync::Arc::new(text)
            };
            search.content(&relative, &text);
            if search.response.truncated {
                break;
            }
        }
        Ok(search.response)
    }
}
