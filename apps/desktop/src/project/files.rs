use super::*;
use donder_model::data::Target;
use std::path::Component;

pub(super) fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}
pub(super) fn validate(path: &str) -> Result<()> {
    if path.is_empty()
        || path.contains(['\\', ':', '\0'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.ends_with([' ', '.']))
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("Invalid project path {path}"));
    }
    Ok(())
}
pub(super) fn child(parent: &str, name: &str) -> Result<String> {
    if name.contains('/') {
        return Err("Enter a single file or directory name".into());
    }
    let path = if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    };
    validate(&path)?;
    Ok(path)
}
pub(super) fn checked(root: &Path, path: &str) -> Result<PathBuf> {
    validate(path)?;
    let mut file = root.to_owned();
    for part in path.split('/') {
        file.push(part);
        match fs_err::symlink_metadata(&file) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("Cannot edit a symbolic link: {path}"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.to_string()),
        }
        if !fs_err::canonicalize(&file).map_err(msg)?.starts_with(root) {
            return Err("A path leaves this project".into());
        }
    }
    Ok(root.join(path))
}
pub(super) fn read(root: &Path, path: &str) -> Result<Option<String>> {
    let p = checked(root, path)?;
    match fs_err::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
pub(super) fn write(root: &Path, path: &str, text: &str, saved: Option<&str>) -> Result<()> {
    let p = checked(root, path)?;
    let mut f =
        tempfile::NamedTempFile::new_in(p.parent().ok_or("Invalid file location")?).map_err(msg)?;
    std::io::Write::write_all(&mut f, text.as_bytes()).map_err(msg)?;
    f.as_file().sync_all().map_err(msg)?;
    if read(root, path)?.as_deref() != saved {
        return Err(format!("{path} changed on disk"));
    }
    if saved.is_some() {
        f.persist(&p)
    } else {
        f.persist_noclobber(&p)
    }
    .map_err(msg)?;
    Ok(())
}
#[derive(Clone, Copy, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceEntryRole {
    Directory,
    Audio,
    File,
    Entrypoint,
    Project,
    Controller,
    InputDevice,
    Layout,
    Fixture,
    Curve,
    Gradient,
    Script,
    Sequence,
    Console,
}
#[derive(Clone, Copy, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceEntryKind {
    File,
    Directory,
}
#[derive(Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceOperation {
    Move,
    Delete,
    Rename,
    Create,
}
#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceEntry {
    pub path: String,
    parent: String,
    name: String,
    pub kind: WorkspaceEntryKind,
    role: WorkspaceEntryRole,
    operations: Vec<WorkspaceOperation>,
    operation_explanation: Option<String>,
}
fn role(path: &str, dir: bool, session: Option<&ProjectSession>) -> WorkspaceEntryRole {
    use WorkspaceEntryRole as R;
    if dir {
        return R::Directory;
    }
    if path == ROOT {
        return R::Entrypoint;
    }
    if let Some(s) = session
        && let Some(doc) = s.document_id(path).and_then(|id| s.document(id))
    {
        if doc.state == donder_project_io::State::Deferred {
            return R::Sequence;
        }
        if let Some(id) = doc.declarations.first()
            && let Some(d) = s.project.objects.get(id)
        {
            return match d.target() {
                Target::Project => R::Project,
                Target::Layout => R::Layout,
                Target::FixtureDefinition => R::Fixture,
                Target::Curve => R::Curve,
                Target::Sequence => R::Sequence,
                Target::Controller => R::Controller,
                Target::InputDevice => R::InputDevice,
                Target::Console => R::Console,
                Target::Gradient => R::Gradient,
                _ => R::File,
            };
        }
    }
    if path.ends_with(".donder") && !path.ends_with(".data.donder") {
        R::Script
    } else if matches!(
        path.rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "ogg" | "flac" | "wav" | "mp3" | "m4a"
    ) {
        R::Audio
    } else {
        R::File
    }
}

pub(super) fn inventory(root: &Path) -> Result<BTreeMap<String, bool>> {
    let mut files = BTreeMap::new();
    let mut walk = ignore::WalkBuilder::new(root);
    walk.follow_links(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .ignore(false);
    for entry in walk.build() {
        let entry = entry.map_err(msg)?;
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if !(kind.is_dir() || kind.is_file()) {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .map_err(msg)?
            .to_str()
            .ok_or("Non-UTF-8 project path")?
            .replace('\\', "/");
        files.insert(rel, kind.is_dir());
    }
    Ok(files)
}

impl ProjectUi {
    pub(super) fn entries(&self) -> Vec<WorkspaceEntry> {
        let mut files = self.files.clone();
        let session = self.workspace.as_ref().map(Workspace::session);
        if let Some(s) = session {
            for path in s.pending_removals() {
                files.remove(path);
            }
            for (_, d) in s.documents() {
                files.insert(d.path.clone(), false);
                let mut path = d.path.as_str();
                while let Some((parent, _)) = path.rsplit_once('/') {
                    files.insert(parent.into(), true);
                    path = parent;
                }
            }
        }
        files
            .into_iter()
            .map(|(path, dir)| {
                use WorkspaceOperation::*;
                let (parent, name) = path.rsplit_once('/').unwrap_or(("", &path));
                let mut operations = Vec::new();
                let operation_explanation = if path == ROOT {
                    Some("The project root has a fixed name.".into())
                } else {
                    operations.extend([Rename, Move, Delete]);
                    None
                };
                if dir {
                    operations.push(Create)
                }
                WorkspaceEntry {
                    parent: parent.into(),
                    name: name.into(),
                    role: role(&path, dir, session),
                    kind: if dir {
                        WorkspaceEntryKind::Directory
                    } else {
                        WorkspaceEntryKind::File
                    },
                    path,
                    operations,
                    operation_explanation,
                }
            })
            .collect()
    }
    pub(super) fn create(
        &mut self,
        parent: &str,
        name: &str,
        dir: bool,
        mode: EditorViewMode,
    ) -> Result<()> {
        let path = child(parent, name)?;
        let root = self.directory()?;
        let dest = checked(root, &path)?;
        if dir {
            fs_err::create_dir(dest).map_err(msg)?
        } else {
            fs_err::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)
                .map_err(msg)?
                .sync_all()
                .map_err(msg)?
        }
        self.files.insert(path.clone(), dir);
        if !dir {
            self.open_file(&path, None, mode)?
        }
        Ok(())
    }
}
