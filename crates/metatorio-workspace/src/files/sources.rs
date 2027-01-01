//! Origins for editors with undoable imports, collections and closes.
//! A hidden member may return through history, but an old workspace never
//! regains authority over files in a replacement workspace.
use super::{Binding, DocumentFile};
use std::path::Path;

pub struct Sources<W, K> {
    workspace: Option<W>,
    entries: Vec<Source<K>>,
}

impl<W, K> Default for Sources<W, K> {
    fn default() -> Self {
        Self {
            workspace: None,
            entries: Vec::new(),
        }
    }
}

struct Source<K> {
    owners: Vec<K>,
    file: Binding,
    // Retain the origin to recognize a repeated open after Undo, but
    // require an explicit Save As before it becomes a save point again.
    closed: bool,
    saved_revision: Option<u64>,
}

impl<K: Copy> Source<K> {
    fn writer(&self) -> Option<K> {
        match self.owners.as_slice() {
            [owner] if !self.closed && self.file.linked() => Some(*owner),
            _ => None,
        }
    }
}

impl<W: Eq, K: Copy + Eq> Sources<W, K> {
    pub fn on_workspace(&mut self, id: W) {
        if self.workspace.as_ref() != Some(&id) {
            self.entries.clear();
            self.workspace = Some(id);
        }
    }

    fn source(&self, path: &Path) -> Option<&Source<K>> {
        self.entries.iter().find(|s| s.file.path() == path)
    }

    pub fn binding(&self, path: &Path) -> Option<&Binding> {
        Some(&self.source(path)?.file)
    }

    pub fn info(&self, owner: K) -> Option<DocumentFile> {
        let source = self.entries.iter().find(|s| s.owners.contains(&owner))?;
        let mut info = source.file.info();
        info.protected |= source.closed;
        Some(info)
    }

    pub fn writable(&self) -> impl Iterator<Item = (K, &Binding)> {
        self.entries
            .iter()
            .filter_map(|s| Some((s.writer()?, &s.file)))
    }

    pub fn destination(&self, owner: K) -> Option<&Binding> {
        self.writable()
            .find(|(id, _)| *id == owner)
            .map(|(_, file)| file)
    }

    pub fn live(&self, path: &Path, mut present: impl FnMut(K) -> bool) -> Vec<K> {
        self.source(path)
            .into_iter()
            .flat_map(|s| &s.owners)
            .copied()
            .filter(|id| present(*id))
            .collect()
    }

    pub fn conflicts(&self, path: &Path, writer: K, mut present: impl FnMut(K) -> bool) -> bool {
        self.source(path).is_some_and(|s| {
            s.owners
                .iter()
                .any(|&id| (!s.file.linked() || id != writer) && present(id))
        })
    }

    /// Only a completed write proves the original bytes match this
    /// revision. An import may have remapped identities or migrated data.
    pub fn saved_revision(&self, owner: K) -> Option<u64> {
        self.entries
            .iter()
            .find(|s| s.writer() == Some(owner))?
            .saved_revision
    }

    pub fn failed(&mut self, owner: K, error: String) {
        if let Some(source) = self.entries.iter_mut().find(|s| s.writer() == Some(owner)) {
            source.saved_revision = None;
            source.file.failed(error);
        }
    }

    pub fn close(&mut self, owner: K) {
        if let Some(source) = self.entries.iter_mut().find(|s| s.writer() == Some(owner)) {
            source.closed = true;
        }
    }

    /// A collection never becomes writable when only one member remains.
    /// Return displaced owners so the editor can invalidate their save points.
    #[must_use]
    pub fn bind(
        &mut self,
        mut file: Binding,
        owners: &[K],
        protected: bool,
        saved_revision: Option<u64>,
    ) -> Vec<K> {
        let mut displaced = Vec::new();
        self.entries.retain_mut(|source| {
            source.owners.retain(|id| !owners.contains(id));
            if source.file.path() == file.path() {
                displaced.append(&mut source.owners);
                return false;
            }
            !source.owners.is_empty()
        });
        file.protect(protected || owners.len() != 1);
        self.entries.push(Source {
            owners: owners.to_vec(),
            file,
            closed: false,
            saved_revision,
        });
        displaced
    }
}
