//! Test hosts shared by the Factorio editor and its public API clients.
//! Each client supplies its own FactorioEditor, including its chosen extensions.

use super::{FactorioEditor, FactorioHost};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Headless work can publish events, but must never consult a desktop directory.
pub struct NoDisk {
    pub state: FactorioEditor,
}

impl FactorioHost for NoDisk {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("in-memory host requested an application directory")
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

pub fn memory(state: FactorioEditor) -> Arc<dyn FactorioHost> {
    Arc::new(NoDisk { state })
}

/// Previews and detached activity tools must also be silent.
pub struct NoEffects(pub FactorioEditor);

impl FactorioHost for NoEffects {
    fn state(&self) -> &FactorioEditor {
        &self.0
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("side-effect-free request accessed an application directory")
    }
    fn emit(&self, event: &str, _: serde_json::Value) {
        panic!("side-effect-free request published {event}")
    }
}

/// Own a fresh directory, or use a path retained by a test across restarts.
pub struct FileHost<D = tempfile::TempDir> {
    pub state: FactorioEditor,
    pub dir: D,
}

impl<D: AsRef<Path> + Send + Sync + 'static> FactorioHost for FileHost<D> {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        self.dir.as_ref().to_owned()
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

pub fn in_dir(state: FactorioEditor, dir: &Path) -> Arc<dyn FactorioHost> {
    Arc::new(FileHost {
        state,
        dir: dir.to_owned(),
    })
}
