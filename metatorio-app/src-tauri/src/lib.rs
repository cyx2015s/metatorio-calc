//! Product assembly. Only installed editors contribute commands or MCP tools.
pub mod launch;

#[cfg(all(test, feature = "factorio-editor"))]
mod bindings;

#[cfg(feature = "factorio-editor")]
fn interfaces() -> [metatorio_game_tauri::Interface; 3] {
    [
        metatorio_game_tauri::ipc(),
        metatorio_game_tauri::activity_ipc(),
        metatorio_factorio_tauri::ipc(),
    ]
}

#[cfg(not(feature = "factorio-editor"))]
pub fn run(cli: launch::Cli) -> Result<(), String> {
    let games = metatorio_bundle::configured_games()?;
    let requests = cli.requests(&std::env::current_dir().map_err(|e| e.to_string())?);
    metatorio_game_tauri::desktop(games, requests)
        .run(tauri::generate_context!("documents/tauri.conf.json"))
        .map_err(|e| e.to_string())
}

#[cfg(feature = "factorio-editor")]
pub fn run(cli: launch::Cli) -> Result<(), String> {
    use metatorio_game_mcp::{self as mcp, GameServer};
    use tauri::Manager;

    let services = metatorio_bundle::Services::configured()?;
    let state = services
        .factorio()?
        .with_solve_timeout(cli.solve_timeout_ms);
    let requests = cli.requests(&std::env::current_dir().map_err(|e| e.to_string())?);
    // A side-by-side preview must not claim the installed application's
    // endpoint. An explicitly selected alternate port still enables MCP.
    let context = tauri::generate_context!();
    let reserved =
        context.config().identifier.ends_with("-preview") && cli.http.port == mcp::DEFAULT_MCP_PORT;
    let server = (!cli.no_mcp && !cfg!(mobile) && !reserved).then_some(cli.http);
    let interfaces = interfaces();
    let invoke = metatorio_game_tauri::handler(&interfaces)?;
    let builder = tauri::Builder::default();
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
        let requests = launch::forward(args, std::path::Path::new(&cwd));
        metatorio_game_tauri::request(app, requests);
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }));
    metatorio_game_tauri::workspace(builder, services.documents.clone(), requests)
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let state = state.start(&app.path().app_data_dir()?);
            for api in &interfaces {
                api.mount_events(app);
            }
            metatorio_factorio_tauri::mount(app, state.clone());
            app.manage(services.activities.clone());
            if let Some(config) = server {
                let router = GameServer::with_host(services.documents)
                    .with_tabs()?
                    .with_activities(services.activities)?;
                let router = metatorio_factorio_mcp::mount(router, state)?;
                mcp::spawn_server(router, config)?;
            }
            Ok(())
        })
        .invoke_handler(invoke)
        .run(context)
        .map_err(|e| e.to_string())
}

#[cfg(all(
    test,
    windows,
    not(dev),
    feature = "factorio-lua",
    feature = "factorio-editor",
    feature = "highs"
))]
mod workspace_smoke;
