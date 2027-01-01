//! Factorio project commands, events and native dialogs. The embedding
//! application owns the window, lifecycle, installation and optional services.
//!
//! Use the same editor instance for the Tauri commands, workspace tabs
//! and any MCP tools. Only this adapter serializes desktop events.
use metatorio_factorio_host::FactorioEditor;
use std::sync::Arc;
use tauri::{Manager, State};

mod analysis;
mod bindings;
mod catalog;
mod context;
mod editor;
mod network_png;
mod project_files;

pub use metatorio_runtime::factorio::ID as GAME;

pub use bindings::ipc;

type HostState<'a> = State<'a, Arc<FactorioEditor>>;

pub fn mount(app: &tauri::App, editor: Arc<FactorioEditor>) {
    bindings::forward(app, &editor.events);
    app.manage(metatorio_factorio_host::network_png::NetworkPngExports::default());
    app.manage(editor);
}
