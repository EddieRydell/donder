use super::*;
use donder_model::{Derivation, Derived};
use donder_project_io::{
    PROJECT_ROOT_FILE, apply_path_change, plan_path_change, remove_documents,
    validate_relative_path,
};

// The worker owns the selected Blobs. Read only the files requested by the
// importer, one at a time, without stringifying an entire show into WASM.
#[wasm_bindgen]
extern "C" {
    pub type SelectedFolder;
    #[wasm_bindgen(method)]
    fn paths(this: &SelectedFolder) -> Vec<String>;
    #[wasm_bindgen(method)]
    fn has(this: &SelectedFolder, path: &str) -> bool;
    #[wasm_bindgen(method, catch)]
    fn bytes(this: &SelectedFolder, path: &str) -> Result<Vec<u8>, JsValue>;
}
impl donder_project_io::FileReader for SelectedFolder {
    fn is_file(&self, path: &Utf8Path) -> bool {
        self.has(path.as_str())
    }
    fn read(&self, path: &Utf8Path) -> std::io::Result<Vec<u8>> {
        self.bytes(path.as_str()).map_err(|_| {
            std::io::Error::other(format!("Cannot read {path} from the selected folder."))
        })
    }
}

impl Editor {
    pub(super) fn tree(&self) -> Result<&MemoryTree, String> {
        self.session()?
            .workspace()
            .tree()
            .ok_or_else(|| "Missing memory workspace.".into())
    }
    pub(super) fn bytes(
        &self,
        session: &ProjectSession,
        path: &Utf8Path,
    ) -> Result<Arc<[u8]>, String> {
        let key = session
            .workspace()
            .tree()
            .and_then(|t| t.assets.get(path))
            .ok_or_else(|| format!("Missing asset {path}."))?;
        self.blobs
            .get(key)
            .cloned()
            .ok_or_else(|| format!("Missing data for {path}."))
    }
    pub(super) fn derive(&self, session: &mut ProjectSession) -> Result<(), String> {
        let mut jobs: BTreeMap<Utf8PathBuf, Vec<Derivation>> = BTreeMap::new();
        let mut ready = Vec::new();
        for d in session.project().pending_derivations() {
            if let Some(asset) = session.asset(d.asset()).filter(|a| a.is_available()) {
                jobs.entry(asset.relative_path.clone()).or_default().push(d);
            } else {
                ready.push((d, Derived::Failed("Missing asset.".into())));
            }
        }
        for (path, items) in jobs {
            let values = donder_project_io::assets::derive_bytes(
                path.as_std_path(),
                self.bytes(session, &path)?,
                &items,
            );
            ready.extend(items.into_iter().zip(values));
        }
        if !ready.is_empty() {
            session.with_derived(ready).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(super) fn persist(
        &mut self,
        mut candidate: ProjectSession,
        mut sources: SharedSources,
    ) -> Result<(), String> {
        let paths = candidate
            .source()
            .documents()
            .keys()
            .map(|id| id.path().to_string())
            .collect();
        for (path, text) in generated_source_texts(&candidate, &paths, &mut self.text_cache)? {
            sources.insert(path.into(), Arc::new(text));
        }
        let mut tree = candidate.workspace().tree().ok_or("No workspace.")?.clone();
        tree.set_documents(&sources);
        candidate.mount(tree)?;
        self.derive(&mut candidate)?;
        self.commit(sources, candidate);
        Ok(())
    }
}

#[wasm_bindgen]
impl Editor {
    /// Prepare a separate session so an invalid profile cannot touch the open project.
    pub fn create_project(
        name: &str,
        color: &str,
        profile: Option<SelectedFolder>,
    ) -> Result<String, String> {
        let mut created = Self::new();
        let mut sources = SharedSources::new();
        let mut extra = BTreeMap::new();
        for file in donder_project_io::templates::new_project_files(name, color)? {
            if file.path.ends_with(".donder") {
                sources.insert(file.path.into(), Arc::new(file.text));
            } else {
                extra.insert(file.path, file.text);
            }
        }
        created.accept_in(sources, MemoryTree::default())?;
        let mut audio = BTreeMap::new();
        if let Some(reader) = profile {
            let mut session = created.session()?.clone();
            let report = donder_import::import_browser_show(
                &mut session,
                &reader,
                reader.paths().into_iter().map(Utf8PathBuf::from).collect(),
            )
            .map_err(|e| e.to_string())?;
            extra.insert("import-report.txt", report.to_string());
            audio = report.audio;
            created.persist(session, created.sources.clone())?;
        }
        Ok(json!({"documents":created.sources,"extra":extra,"audio":audio}).to_string())
    }
    pub fn blob(&mut self, id: String, bytes: Vec<u8>) {
        self.blobs.entry(id).or_insert_with(|| bytes.into());
    }
    pub fn mount(&mut self, documents: &str, assets: &str, dirs: &str) -> Result<String, String> {
        let files: BTreeMap<Utf8PathBuf, String> =
            serde_json::from_str(documents).map_err(|e| e.to_string())?;
        let mut sources = SharedSources::new();
        for (path, text) in files {
            validate_document_path(path.as_str())?;
            sources.insert(path, Arc::new(text));
        }
        let tree = MemoryTree {
            documents: Default::default(),
            assets: serde_json::from_str(assets).map_err(|e| e.to_string())?,
            directories: serde_json::from_str(dirs).map_err(|e| e.to_string())?,
        };
        if tree
            .assets
            .values()
            .any(|key| !self.blobs.contains_key(key))
        {
            return Err("Missing asset content.".into());
        }
        self.accept_in(sources, tree)?;
        self.history.clear();
        self.language = Default::default();
        self.staged.clear();
        self.summary(&[])
    }
    pub fn stage(&mut self, path: &str, key: String) -> Result<(), String> {
        validate_relative_path(path)?;
        if self.tree()?.exists(path.as_ref()) || !self.blobs.contains_key(&key) {
            return Err("Invalid or duplicate asset.".into());
        }
        self.staged.clear();
        self.staged.insert(path.into(), key);
        Ok(())
    }
    pub fn file_operation(
        &mut self,
        expected: &str,
        operation: &str,
        path: &str,
        target: &str,
    ) -> Result<String, String> {
        if expected != revision(&self.sources) {
            return Err("Project changed.".into());
        }
        validate_relative_path(path)?;
        let path = Utf8Path::new(path);
        let mut files = self.sources.clone();
        let mut tree = self.tree()?.clone();
        let mut candidate = self.session()?.clone();
        let mut structural = false;
        match operation {
            "mkdir" | "create" => {
                if tree.exists(path) {
                    return Err("That path already exists.".into());
                }
                if operation == "mkdir" {
                    tree.directories.insert(path.into());
                } else {
                    validate_document_path(path.as_str())?;
                    files.insert(path.to_owned(), Arc::new(String::new()));
                    tree.set_documents(&files);
                }
                candidate.mount(tree)?;
            }
            "plan" | "move" => {
                let dest = Utf8Path::new(target);
                let plan = plan_path_change(&candidate, path, dest)?;
                if operation == "plan" {
                    return Ok(json!({"structural":plan.structural,"documents":plan.impact.documents,"imports":plan.impact.imports,"assets":plan.impact.assets}).to_string());
                }
                structural = plan.structural;
                candidate = apply_path_change(&candidate, &plan)?;
                files = files
                    .into_iter()
                    .map(|(p, text)| {
                        let next = match p.strip_prefix(path) {
                            Ok(rest) if rest.as_str().is_empty() => dest.to_owned(),
                            Ok(rest) => dest.join(rest),
                            Err(_) => p,
                        };
                        validate_document_path(next.as_str())?;
                        Ok((next, text))
                    })
                    .collect::<Result<_, String>>()?;
            }
            "planDelete" | "delete" => {
                if path == Utf8Path::new(PROJECT_ROOT_FILE) || !tree.exists(path) {
                    return Err("Cannot delete this path.".into());
                }
                let docs = candidate
                    .source()
                    .documents()
                    .keys()
                    .filter(|id| id.path().starts_with(path))
                    .cloned()
                    .collect::<Vec<_>>();
                if !docs.is_empty() {
                    structural = true;
                    remove_documents(&mut candidate, &docs).map_err(|e| e.to_string())?;
                }
                if candidate
                    .source()
                    .referenced_assets()
                    .iter()
                    .any(|a| a.relative_path.starts_with(path))
                {
                    return Err("This asset is still in use.".into());
                }
                if operation == "planDelete" {
                    return Ok(json!(donder_editor::repair_changes(
                        self.session()?,
                        &candidate.take_repairs()
                    ))
                    .to_string());
                }
                files.retain(|p, _| !p.starts_with(path));
                tree.relocate(path, None);
                candidate.mount(tree)?;
            }
            "include" => {
                let inclusion = serde_json::from_str(target).map_err(|e| e.to_string())?;
                let text = donder_project_io::include_document(
                    &files[Utf8Path::new(PROJECT_ROOT_FILE)],
                    &inclusion,
                )?;
                files.insert(PROJECT_ROOT_FILE.into(), Arc::new(text));
                return self.accept(files);
            }
            _ => return Err("Unknown filesystem operation.".into()),
        }
        if structural {
            self.persist(candidate, files)?;
        } else {
            // Folder and loose-file operations leave every source byte intact.
            self.commit(files, candidate);
        }
        self.summary(&[])
    }
}
