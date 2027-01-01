//! Factorio project commands, events and native dialogs. The embedding
//! application owns the window, lifecycle, installation and optional services.
//!
//! Manage the host as `Arc<dyn FactorioHost>` alongside [`project_files::OpenRequests`]
//! and [`metatorio_factorio_host::network_png::NetworkPngExports`]. Use
//! [`with_games`] for a shared window, then mount its events during setup.
//! Enabling the activities feature only makes the additional builder available.
use metatorio_factorio_host::{FactorioHost, app::FactorioEditor};
use std::{path::PathBuf, sync::Arc};
use tauri::{AppHandle, Emitter, Manager, State};

mod analysis;
mod bindings;
mod catalog;
mod context;
mod editor;
mod network_png;
pub mod project_files;

#[cfg(feature = "activities")]
pub use bindings::with_games_and_activities;
pub use bindings::{ipc, with_games};

/// App-owned Factorio state shared between the desktop and any background jobs.
pub struct TauriHost {
    app: AppHandle,
    state: Arc<FactorioEditor>,
}

impl TauriHost {
    pub fn new(app: AppHandle, state: Arc<FactorioEditor>) -> Self {
        Self { app, state }
    }
}

impl FactorioHost for TauriHost {
    fn state(&self) -> &FactorioEditor {
        &self.state
    }

    fn app_data_dir(&self) -> PathBuf {
        self.app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
    }

    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }
}

type HostState<'a> = State<'a, Arc<dyn FactorioHost>>;
