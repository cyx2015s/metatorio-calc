//! Test hosts shared by the shell's unit tests and its public API clients.
//! Each client supplies its own AppState, including its chosen extensions.

use super::{AppState, Host};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Headless work can publish events, but must never consult a desktop directory.
pub struct NoDisk {
    pub state: AppState,
}

impl Host for NoDisk {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        panic!("in-memory host requested an application directory")
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

pub fn memory(state: AppState) -> Arc<dyn Host> {
    Arc::new(NoDisk { state })
}

/// Previews and detached activity tools must also be silent.
pub struct NoEffects(pub AppState);

impl Host for NoEffects {
    fn state(&self) -> &AppState {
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
    pub state: AppState,
    pub dir: D,
}

impl<D: AsRef<Path> + Send + Sync + 'static> Host for FileHost<D> {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        self.dir.as_ref().to_owned()
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

pub fn in_dir(state: AppState, dir: &Path) -> Arc<dyn Host> {
    Arc::new(FileHost {
        state,
        dir: dir.to_owned(),
    })
}
