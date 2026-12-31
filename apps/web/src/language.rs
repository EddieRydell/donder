//! Monaco and desktop use the same language server. Resolve unopened files
//! against the working tree and include invalid drafts in diagnostics.
use super::*;
use donder_language_server::{DocumentSource, ProjectCheck, Server};
use std::sync::RwLock;

#[derive(Default)]
struct Documents {
    files: SharedSources,
    check: Option<Arc<ProjectCheck>>,
}
#[derive(Default)]
struct Source(RwLock<Documents>);
impl DocumentSource for Source {
    fn text(&self, path: &Utf8Path) -> Option<String> {
        self.0.read().ok()?.files.get(path).map(|s| (**s).clone())
    }
    fn exists(&self, path: &Utf8Path) -> bool {
        self.0
            .read()
            .ok()
            .is_some_and(|docs| docs.files.contains_key(path))
    }
    fn check(&self) -> Option<Arc<ProjectCheck>> {
        self.0.read().ok()?.check.clone()
    }
}
#[derive(Default)]
pub(super) struct Language {
    source: Arc<Source>,
    server: Option<Server>,
    revision: Option<u32>,
    cache: ProjectCheckCache,
}
#[wasm_bindgen]
impl Editor {
    pub fn language_message(
        &mut self,
        revision: u32,
        message: &str,
        drafts: &str,
    ) -> Result<String, String> {
        let mut diagnostics = None;
        if self.language.revision != Some(revision) {
            let mut files = self.sources.clone();
            let drafts: BTreeMap<Utf8PathBuf, String> =
                serde_json::from_str(drafts).map_err(|e| e.to_string())?;
            files.extend(
                drafts
                    .into_iter()
                    .map(|(path, text)| (path, Arc::new(text))),
            );
            let workspace = self.session()?.workspace().clone();
            let report = check_workspace(workspace, &files, &mut self.language.cache);
            diagnostics = Some(json!(report.diagnostics));
            let check = ProjectCheck::new(
                Utf8Path::new("/project"),
                Arc::new(files.clone()),
                report.diagnostics,
                report.index,
                report.session.map(Arc::new),
            );
            *self.language.source.0.write().map_err(|e| e.to_string())? = Documents {
                files,
                check: Some(Arc::new(check)),
            };
            self.language.revision = Some(revision);
        }
        let server = self
            .language
            .server
            .get_or_insert_with(|| Server::with_source(self.language.source.clone()));
        let mut output = server.handle(serde_json::from_str(message).map_err(|e| e.to_string())?);
        output.extend(server.idle());
        Ok(json!({"messages":output,"diagnostics":diagnostics}).to_string())
    }
}
