//! Compose independently generated Tauri command groups at the application
//! boundary. Each provider supplies one Specta command list and its own
//! constants and events. The TypeScript contract uses that exact list.
use std::collections::HashMap;
use tauri::{Wry, ipc::Invoke};
use tauri_specta::{Builder, Commands, ErrorHandlingMode};

pub struct Interface {
    pub file: &'static str,
    schema: Builder<Wry>,
    commands: Commands<Wry>,
}

impl Interface {
    pub fn new(file: &'static str, schema: Builder<Wry>, commands: Commands<Wry>) -> Self {
        Self {
            file,
            schema: schema
                .error_handling(ErrorHandlingMode::Throw)
                .dangerously_cast_bigints_to_number(),
            commands,
        }
    }

    pub fn bindings(self) -> Builder<Wry> {
        self.schema.commands(self.commands)
    }

    pub(super) fn mount_events(&self, app: &tauri::AppHandle) {
        self.schema.mount_events(app);
    }
}

/// Tauri consumes Invoke even for an unrecognized command. Select the
/// handler before passing it the unmodified request. Use the wire names
/// (including tauri::command renames) already resolved by tauri-specta.
pub(super) fn handler(
    interfaces: &[Interface],
) -> Result<impl Fn(Invoke<Wry>) -> bool + Send + Sync + 'static + use<>, String> {
    let mut routes = HashMap::new();
    for interface in interfaces {
        let Commands(invoke, collect) = &interface.commands;
        for command in collect(&mut Default::default()).functions {
            let name = command.name;
            if routes.insert(name.clone(), invoke.clone()).is_some() {
                return Err(format!("重复注册桌面命令 {name}"));
            }
        }
    }
    Ok(move |request: Invoke<Wry>| {
        let Some(invoke) = routes.get(request.message.command()) else {
            return false;
        };
        invoke(request)
    })
}
