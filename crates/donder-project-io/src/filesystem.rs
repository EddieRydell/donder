//! A project's host storage. Text overrides remain the working copies, while
//! file identity, containment and binary reads belong to this one mount.
use crate::{ProjectWorkspace, SharedSources, validate_relative_path};
use camino::{Utf8Path, Utf8PathBuf};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct MemoryTree {
    pub documents: BTreeSet<Utf8PathBuf>,
    pub directories: BTreeSet<Utf8PathBuf>,
    pub assets: BTreeMap<Utf8PathBuf, String>,
}
impl MemoryTree {
    pub fn set_documents(&mut self, sources: &SharedSources) {
        self.documents = sources.keys().cloned().collect();
    }
    pub fn paths(&self) -> impl Iterator<Item = &Utf8PathBuf> {
        self.documents
            .iter()
            .chain(self.assets.keys())
            .chain(&self.directories)
    }
    pub fn directory(&self, path: &Utf8Path) -> bool {
        self.directories.contains(path) || self.paths().any(|p| p != path && p.starts_with(path))
    }
    pub fn exists(&self, path: &Utf8Path) -> bool {
        self.documents.contains(path) || self.assets.contains_key(path) || self.directory(path)
    }
    pub fn validate(&self) -> Result<(), String> {
        for path in self.paths() {
            validate_relative_path(path.as_str())?;
            if path
                .ancestors()
                .skip(1)
                .any(|p| self.documents.contains(p) || self.assets.contains_key(p))
                || (self.directories.contains(path)
                    && (self.documents.contains(path) || self.assets.contains_key(path)))
                || (self.assets.contains_key(path) && path.as_str().ends_with(".donder"))
            {
                return Err(format!("Conflicting project path: {path}"));
            }
        }
        Ok(())
    }
    pub fn relocate(&mut self, source: &Utf8Path, destination: Option<&Utf8Path>) {
        let remap = |path: &Utf8PathBuf| match path.strip_prefix(source) {
            Ok(suffix) => destination.map(|dest| {
                if suffix.as_str().is_empty() {
                    dest.to_owned()
                } else {
                    dest.join(suffix)
                }
            }),
            Err(_) => Some(path.clone()),
        };
        self.documents = self.documents.iter().filter_map(remap).collect();
        self.directories = self.directories.iter().filter_map(remap).collect();
        self.assets = self
            .assets
            .iter()
            .filter_map(|(path, key)| Some((remap(path)?, key.clone())))
            .collect();
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectFiles {
    Disk,
    Memory(Arc<MemoryTree>),
}

impl ProjectWorkspace {
    pub fn memory(tree: MemoryTree) -> Result<Self, String> {
        tree.validate()?;
        Ok(Self {
            root: Utf8PathBuf::from("/project"),
            files: ProjectFiles::Memory(Arc::new(tree)),
        })
    }
    pub fn tree(&self) -> Option<&MemoryTree> {
        match &self.files {
            ProjectFiles::Disk => None,
            ProjectFiles::Memory(tree) => Some(tree),
        }
    }
    pub(crate) fn exists(&self, path: &Utf8Path) -> bool {
        match &self.files {
            ProjectFiles::Disk => self.root.join(path).exists(),
            ProjectFiles::Memory(tree) => tree.exists(path),
        }
    }
    pub(crate) fn resolved(&self, path: &Utf8Path) -> io::Result<Option<Utf8PathBuf>> {
        let absolute = self.root.join(path);
        match &self.files {
            ProjectFiles::Memory(tree) => Ok((tree.assets.contains_key(path)
                || tree.documents.contains(path))
            .then_some(absolute)),
            ProjectFiles::Disk => match crate::canonicalize(&absolute) {
                Ok(path) if path.is_file() && path.starts_with(&self.root) => Ok(Some(path)),
                Ok(_) => Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "File is outside the project or is not a regular file.",
                )),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            },
        }
    }
}
impl crate::ProjectSession {
    pub fn workspace(&self) -> &ProjectWorkspace {
        &self.source.workspace
    }
    pub fn mount(&mut self, tree: MemoryTree) -> Result<(), String> {
        if self.workspace().tree().is_none() {
            return Err("This session belongs to the disk.".into());
        }
        self.source.workspace = ProjectWorkspace::memory(tree)?;
        for asset in &mut self.source.referenced_assets {
            asset.resolve(&self.source.workspace)?;
        }
        Ok(())
    }
}

/// A read-only input to an importer. The caller supplies a selected folder or
/// a map of its files. Missing memory entries never fall through to disk.
pub trait FileReader {
    fn is_file(&self, path: &Utf8Path) -> bool;
    fn read(&self, path: &Utf8Path) -> io::Result<Vec<u8>>;
}
pub struct DiskReader;
impl FileReader for DiskReader {
    fn is_file(&self, path: &Utf8Path) -> bool {
        path.is_file()
    }
    fn read(&self, path: &Utf8Path) -> io::Result<Vec<u8>> {
        fs_err::read(path)
    }
}
impl FileReader for SharedSources {
    fn is_file(&self, path: &Utf8Path) -> bool {
        self.contains_key(path)
    }
    fn read(&self, path: &Utf8Path) -> io::Result<Vec<u8>> {
        self.get(path)
            .map(|text| text.as_bytes().to_vec())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, path.to_string()))
    }
}
