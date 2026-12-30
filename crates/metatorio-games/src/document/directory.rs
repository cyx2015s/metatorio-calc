//! Import trusted, explicitly selected local game data. A reader may also
//! retain local resources. There is no filename field in Source,
//! the document, an MCP request, or the provider configuration.
use std::{
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};

/// A native installer can opt in to building its companion from local files.
/// The function cannot depend on document content, selection or tool input.
#[derive(Clone, Copy)]
pub struct DirectoryImport {
    label: &'static str,
    read: fn(&DataRoot) -> Result<Vec<u8>, String>,
}

impl DirectoryImport {
    pub const fn new(label: &'static str, read: fn(&DataRoot) -> Result<Vec<u8>, String>) -> Self {
        Self { label, read }
    }

    pub fn label(self) -> &'static str {
        self.label
    }

    /// Hosts call this only for a path explicitly supplied by a local user.
    pub fn import(self, path: &Path) -> Result<Vec<u8>, String> {
        let root = DataRoot::new(path).map_err(|e| format!("{}无法打开，{e}", self.label))?;
        self.read(&root)
    }

    pub(super) fn read(self, root: &DataRoot) -> Result<Vec<u8>, String> {
        (self.read)(root)
    }
}

/// Read-only convenience for trusted Rust loaders, not a sandbox for native
/// code. Files are fixed relative names. A path parsed from an asset must
/// never select another host file.
pub struct DataRoot(PathBuf);

impl DataRoot {
    /// Local hosts construct this only from an explicitly chosen installation.
    pub fn new(path: &Path) -> Result<Self, String> {
        let root = path.canonicalize().map_err(|e| e.to_string())?;
        if !root.is_dir() {
            return Err("请选择目录".into());
        }
        Ok(Self(root))
    }

    pub fn open(&self, name: &'static str) -> io::Result<File> {
        let path = Path::new(name);
        if !path.components().all(|p| matches!(p, Component::Normal(_))) || name.contains(':') {
            return Err(io::Error::other("只允许相对数据文件名"));
        }
        let path = self.0.join(path).canonicalize()?;
        if !path.starts_with(&self.0) || !path.is_file() {
            return Err(io::Error::other("数据文件必须位于所选目录内"));
        }
        File::open(path)
    }
}
