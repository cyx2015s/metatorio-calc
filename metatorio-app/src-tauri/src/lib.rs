//! Product assembly. Only installed editors contribute commands or MCP tools.
pub mod launch;

#[cfg(all(test, feature = "workspace"))]
mod bindings;

#[cfg(not(feature = "workspace"))]
pub fn run(cli: launch::Cli) -> Result<(), String> {
    let games = metatorio_bundle::configured_games()?;
    let initial = cli
        .game
        .map(|id| {
            metatorio_game_tauri::StartupDocument::new(&games, id, cli.files.into_iter().next())
        })
        .transpose()?;
    let mut builder = metatorio_game_tauri::desktop(games);
    if let Some(initial) = initial {
        builder = builder.manage(initial);
    }
    builder
        .run(tauri::generate_context!("documents/tauri.conf.json"))
        .map_err(|e| e.to_string())
}

#[cfg(feature = "workspace")]
pub fn run(cli: launch::Cli) -> Result<(), String> {
    use metatorio_factorio_host::{FactorioHost, app::FactorioEditor};
    use metatorio_factorio_tauri::{TauriHost, project_files};
    use metatorio_game_mcp::{self as mcp, GameServer};
    use metatorio_game_tauri::StartupDocument;
    use std::sync::Arc;
    use tauri::{Emitter, Manager};

    let state = Arc::new(
        FactorioEditor::configured(metatorio_bundle::BUNDLED)?
            .with_solve_timeout(cli.solve_timeout_ms),
    );
    let project_window = !cli.headless;
    let single_instance = !cli.document_window();
    let server = (!cli.no_mcp && !cfg!(mobile)).then(|| cli.server_config());
    let mut context = tauri::generate_context!();
    if cli.headless {
        context.config_mut().app.windows.clear();
    }
    let mut files = cli.files;
    let startup = match cli.game {
        Some(game) if !state.documents().mounted(&game) => {
            Some(StartupDocument::new(&state.games()?, game, files.pop())?)
        }
        _ if cli.games => Some(StartupDocument::chooser()),
        _ => None,
    };
    let requests = project_files::OpenRequests::default();
    let cwd = std::env::current_dir().unwrap_or_default();
    requests.push(files.into_iter().map(|path| {
        if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        }
    }));
    let ipc = metatorio_factorio_tauri::with_games_and_activities();
    let setup_ipc = ipc.clone();
    let mut builder = tauri::Builder::default()
        .manage(requests)
        .manage(metatorio_factorio_host::network_png::NetworkPngExports::default());
    if let Some(startup) = startup {
        builder = builder.manage(startup);
    }
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    if project_window && single_instance {
        // 首要注册单实例插件：再次启动 GUI 时只把文件路径转交给已有窗口。
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            match launch::requested_paths(args, std::path::Path::new(&cwd)) {
                Ok(files) => project_files::request(app, files),
                Err(error) => {
                    let _ = app.emit("command-error", vec![error]);
                }
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(move |window, event| {
            if project_window
                && let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                    event
            {
                project_files::request(window.app_handle(), paths.clone());
            }
        })
        .setup(move |app| {
            setup_ipc.mount_events(app);
            let host: Arc<dyn FactorioHost> =
                Arc::new(TauriHost::new(app.handle().clone(), state.clone()));
            metatorio_game_tauri::mount(app, state.documents().clone());
            app.manage(state.activities().clone());
            app.manage(host.clone());
            metatorio_factorio_host::app::restore_contexts(&host);
            if let Some(config) = server {
                let router = GameServer::with_host(state.documents().clone())
                    .with_activities(state.activities().clone())?;
                let router = metatorio_factorio_host::mcp::mount(router, host)?;
                mcp::spawn_server(router, config)?;
            }
            Ok(())
        })
        .invoke_handler(ipc.invoke_handler())
        .run(context)
        .map_err(|e| e.to_string())
}

#[cfg(all(
    test,
    windows,
    not(dev),
    feature = "factorio-lua",
    feature = "workspace",
    feature = "highs"
))]
mod workspace_smoke;
