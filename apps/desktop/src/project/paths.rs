//! A filesystem plan carries its editor revision and the affected typed
//! documents. Validate paths and dependencies before any file changes.
use super::*;
use donder_model::edit::{Edit, Site};

#[derive(Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspacePathChange {
    source: String,
    destination: String,
    project_revision: String,
}
#[derive(Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
struct PathImpact {
    documents: Vec<String>,
    imports: Vec<String>,
    assets: Vec<String>,
    open_files: Vec<String>,
    persisted_state: Vec<String>,
}
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspacePathChangePlan {
    request: WorkspacePathChange,
    structural: bool,
    impact: PathImpact,
}
fn under(path: &str, source: &str) -> bool {
    path == source
        || path
            .strip_prefix(source)
            .is_some_and(|s| s.starts_with('/'))
}
fn mapped(path: &str, from: &str, to: &str) -> String {
    if under(path, from) {
        format!("{to}{}", &path[from.len()..])
    } else {
        path.to_owned()
    }
}
fn update_keys<V>(values: &mut BTreeMap<String, V>, from: &str, to: Option<&str>) {
    *values = std::mem::take(values)
        .into_iter()
        .filter_map(|(key, v)| {
            let (path, object) = key
                .split_once("::")
                .map_or((key.as_str(), None), |(p, o)| (p, Some(o)));
            if !under(path, from) {
                return Some((key, v));
            }
            let mut next = mapped(path, from, to?);
            if let Some(obj) = object {
                next.push_str("::");
                next.push_str(obj)
            }
            Some((next, v))
        })
        .collect();
}
fn update_list(paths: &mut Vec<String>, from: &str, to: Option<&str>) {
    paths.retain_mut(|p| {
        if !under(p, from) {
            return true;
        }
        if let Some(to) = to {
            *p = mapped(p, from, to);
            true
        } else {
            false
        }
    });
}

#[derive(PartialEq)]
pub(super) struct Reviewed {
    path: String,
    revision: String,
    files: Vec<(String, u64, std::time::SystemTime)>,
}

impl ProjectUi {
    fn preflight_path(&self, path: &str) -> Result<PathBuf> {
        let root = self.directory()?;
        if path == ROOT {
            return Err("The project entry point cannot be moved or deleted".into());
        }
        if self.saving {
            return Err("A save is in progress".into());
        }
        if self
            .loose
            .iter()
            .any(|(p, b)| under(p, path) && (b.dirty() || b.external.is_some()))
            || self
                .workspace
                .as_ref()
                .is_some_and(|w| !w.buffers().is_empty())
            || !self.conflicts.is_empty()
        {
            return Err("Resolve pending text or external changes first".into());
        }
        let source = files::checked(root, path)?;
        if !source.try_exists().map_err(msg)? {
            return Err("The source no longer exists".into());
        }
        Ok(source)
    }
    fn finish_path(
        &mut self,
        session: Option<ProjectSession>,
        from: &str,
        to: Option<&str>,
        mode: EditorViewMode,
    ) -> Result<()> {
        if let Some(s) = session {
            self.workspace = Some(Workspace::new(s))
        }
        self.files = files::inventory(self.directory()?)?;
        update_list(&mut self.view.tabs, from, to);
        update_list(&mut self.view.explorer.expanded_paths, from, to);
        update_keys(&mut self.view.selected, from, to);
        update_keys(&mut self.loose, from, to);
        let r = &mut self.view.restore;
        update_keys(&mut r.editor_states, from, to);
        update_keys(&mut r.sequence_viewports, from, to);
        update_keys(&mut r.graph_views, from, to);
        update_keys(&mut r.spatial_views, from, to);
        update_keys(&mut r.project_sections, from, to);
        if let Some(path) = &self.view.active
            && under(path, from)
        {
            self.view.active = to
                .map(|t| mapped(path, from, t))
                .or_else(|| self.view.tabs.first().cloned());
        }
        self.invalidate();
        self.focus_active(mode)
    }

    fn prepare_move(
        &self,
        request: WorkspacePathChange,
    ) -> Result<(WorkspacePathChangePlan, Option<ProjectSession>)> {
        if request.project_revision != self.revision() {
            return Err("Outdated move".into());
        }
        let from = request.source.as_str();
        let to = request.destination.as_str();
        self.preflight_path(from)?;
        let dest = files::checked(self.directory()?, to)?;
        if dest.try_exists().map_err(msg)?
            || under(to, from)
            || !dest.parent().is_some_and(Path::is_dir)
        {
            return Err("Invalid or occupied destination".into());
        }
        let mut impact = PathImpact::default();
        let mut prepared = None;
        if let Some(w) = &self.workspace {
            let mut candidate = w.session().clone();
            let moved = candidate
                .documents()
                .filter(|(_, d)| under(&d.path, from))
                .map(|(id, d)| (id, d.path.clone()))
                .collect::<BTreeMap<_, _>>();
            for (_, doc) in candidate.documents() {
                if doc
                    .imports
                    .iter()
                    .flat_map(|i| &i.documents)
                    .any(|target| moved.contains_key(target))
                {
                    impact.imports.push(doc.path.clone())
                }
            }
            for (id, path) in moved {
                candidate
                    .move_document(id, mapped(&path, from, to))
                    .map_err(msg)?;
                impact.documents.push(path);
            }
            impact.assets = candidate.remap_assets(from, to).map_err(msg)?;
            if !impact.documents.is_empty() || !impact.assets.is_empty() {
                prepared = Some(candidate)
            }
        }
        impact.open_files = self
            .view
            .tabs
            .iter()
            .filter(|p| under(p, from))
            .cloned()
            .collect();
        let r = &self.view.restore;
        impact.persisted_state = self
            .view
            .selected
            .keys()
            .chain(r.editor_states.keys())
            .chain(r.spatial_views.keys())
            .chain(r.sequence_viewports.keys())
            .chain(r.graph_views.keys())
            .filter(|key| under(key.split("::").next().unwrap_or(""), from))
            .cloned()
            .collect();
        Ok((
            WorkspacePathChangePlan {
                request,
                structural: prepared.is_some(),
                impact,
            },
            prepared,
        ))
    }
    pub(super) fn plan_move(
        &self,
        request: WorkspacePathChange,
    ) -> Result<WorkspacePathChangePlan> {
        Ok(self.prepare_move(request)?.0)
    }
    fn commit_files(&self, session: &mut ProjectSession) -> Result<()> {
        let old = self
            .workspace
            .as_ref()
            .ok_or("No admitted project")?
            .session();
        let touched = old
            .documents()
            .filter(|(id, d)| {
                session
                    .document(*id)
                    .is_none_or(|current| current.revision() != d.revision())
            })
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        session.save_subset(&touched).map_err(msg)?;
        Ok(())
    }
    pub(super) fn apply_move(
        &mut self,
        request: WorkspacePathChange,
        mode: EditorViewMode,
    ) -> Result<()> {
        let (plan, mut next) = self.prepare_move(request)?;
        let from = plan.request.source;
        let to = plan.request.destination;
        let root = self.directory()?;
        let src = files::checked(root, &from)?;
        let dest = files::checked(root, &to)?;
        if let Some(s) = &mut next {
            self.commit_files(s)?
        }
        if plan.impact.documents.is_empty() {
            fs_err::rename(src, dest).map_err(msg)?;
        } else if src.is_dir() {
            // The save path moved typed documents and updated all importers.
            // Move remaining payloads without replacing any generated destinations.
            move_remaining(&src, &dest)?;
        }
        self.finish_path(next, &from, Some(&to), mode)
    }

    fn reviewed(&self, path: &str) -> Result<Reviewed> {
        let selected = self.preflight_path(path)?;
        let mut files = vec![];
        let mut pending = vec![selected];
        while let Some(p) = pending.pop() {
            let meta = fs_err::symlink_metadata(&p).map_err(msg)?;
            if meta.file_type().is_symlink() {
                return Err("Folder contains a symbolic link".into());
            }
            if meta.is_dir() {
                for entry in fs_err::read_dir(&p).map_err(msg)? {
                    pending.push(entry.map_err(msg)?.path());
                }
            }
            let key = p
                .strip_prefix(self.directory()?)
                .map_err(msg)?
                .to_str()
                .ok_or("Non-UTF-8 file name")?
                .replace('\\', "/");
            files.push((key, meta.len(), meta.modified().map_err(msg)?));
        }
        files.sort_unstable();
        Ok(Reviewed {
            path: path.into(),
            revision: self.revision().into(),
            files,
        })
    }

    fn remove_candidate(&self, path: &str) -> Result<(Vec<String>, Option<ProjectSession>)> {
        let mut list = vec![];
        let Some(w) = &self.workspace else {
            return Ok((list, None));
        };
        let mut s = w.session().clone();
        let docs = s
            .documents()
            .filter(|(_, d)| under(&d.path, path))
            .map(|(id, d)| (id, d.path.clone()))
            .collect::<Vec<_>>();
        if docs.is_empty() {
            return Ok((list, None));
        }
        s.check_all().map_err(|ds| format!("{ds:?}"))?;
        let mut batch = vec![];
        for (id, name) in &docs {
            list.push(name.clone());
            let d = s.document(*id).ok_or("Missing document")?;
            if d.state != DocState::Script {
                batch.extend(
                    d.declarations
                        .iter()
                        .map(|key| Edit::Remove(Site::object(*key))),
                )
            }
        }
        if !batch.is_empty() {
            let changes = s.apply(&batch).map_err(msg)?;
            list.extend(changes.repairs.into_iter().map(|r| r.reason));
        }
        for (id, _) in docs {
            if s.document(id).is_some() {
                s.remove_document(id).map_err(msg)?
            }
        }
        Ok((list, Some(s)))
    }
    pub(super) fn plan_delete(&mut self, path: &str) -> Result<Vec<String>> {
        let review = self.reviewed(path)?;
        let (mut details, _) = self.remove_candidate(path)?;
        if review.files.len() > 1 {
            details.push(format!(
                "{} entries including this folder",
                review.files.len()
            ))
        }
        self.deletion = Some(review);
        Ok(details)
    }
    pub(super) fn delete(
        &mut self,
        path: &str,
        revision: &str,
        mode: EditorViewMode,
    ) -> Result<()> {
        let review = self.reviewed(path)?;
        if review.revision != revision || self.deletion.take().as_ref() != Some(&review) {
            return Err("Files changed after delete confirmation".into());
        }
        let (_, mut next) = self.remove_candidate(path)?;
        if let Some(s) = &mut next {
            self.commit_files(s)?
        }
        for (name, _, _) in review.files.into_iter().rev() {
            // Tracked files were removed by the conflict-checked save. A
            // replacement at that path is outside the approved deletion.
            if self
                .workspace
                .as_ref()
                .is_some_and(|w| w.session().document_id(&name).is_some())
            {
                continue;
            }
            let file = files::checked(self.directory()?, &name)?;
            if file.is_dir() {
                fs_err::remove_dir(file).map_err(msg)?
            } else if file.try_exists().map_err(msg)? {
                fs_err::remove_file(file).map_err(msg)?
            }
        }
        self.finish_path(next, path, None, mode)
    }
}

fn move_remaining(source: &Path, dest: &Path) -> Result<()> {
    for entry in fs_err::read_dir(source).map_err(msg)? {
        let entry = entry.map_err(msg)?;
        let target = dest.join(entry.file_name());
        if !target.try_exists().map_err(msg)? {
            fs_err::rename(entry.path(), target).map_err(msg)?
        } else if entry.file_type().map_err(msg)?.is_dir() && target.is_dir() {
            move_remaining(&entry.path(), &target)?
        } else {
            return Err(format!("Occupied destination {}", target.display()));
        }
    }
    fs_err::remove_dir(source).map_err(msg)
}
