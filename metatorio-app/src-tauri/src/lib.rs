//! Product assembly. Only installed editors contribute commands or MCP tools.
pub mod launch;

#[cfg(all(test, feature = "factorio-editor"))]
mod bindings;

fn interfaces() -> Vec<metatorio_game_tauri::Interface> {
    vec![
        metatorio_game_tauri::ipc(),
        #[cfg(feature = "catalog")]
        metatorio_game_tauri::activity_ipc(),
        #[cfg(feature = "factorio-editor")]
        metatorio_factorio_tauri::ipc(),
    ]
}

pub fn run(cli: launch::Cli) -> Result<(), String> {
    #[cfg(feature = "mcp")]
    use metatorio_game_mcp::{self as mcp, GameServer};
    #[cfg(feature = "factorio-editor")]
    use tauri::Manager;

    let services = metatorio_bundle::Services::configured()?;
    #[cfg(feature = "factorio-editor")]
    let state = services
        .factorio()?
        .with_solve_timeout(cli.solve_timeout_ms);
    let requests = cli.requests(&std::env::current_dir().map_err(|e| e.to_string())?);
    #[cfg(feature = "factorio-editor")]
    let context = tauri::generate_context!();
    #[cfg(not(feature = "factorio-editor"))]
    let context = tauri::generate_context!("documents/tauri.conf.json");

    // A side-by-side preview must not claim the installed application's
    // endpoint. An explicitly selected alternate port still enables MCP.
    #[cfg(feature = "mcp")]
    let server = {
        let reserved = context.config().identifier.ends_with("-preview")
            && cli.http.port == mcp::DEFAULT_MCP_PORT;
        (!cli.no_mcp && !cfg!(mobile) && !reserved).then_some(cli.http)
    };
    let builder = tauri::Builder::default();
    #[cfg(all(
        feature = "factorio-editor",
        any(target_os = "macos", windows, target_os = "linux")
    ))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
        let requests = launch::forward(args, std::path::Path::new(&cwd));
        metatorio_game_tauri::request(app, requests);
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }));
    #[cfg(feature = "factorio-editor")]
    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build());
    let builder = metatorio_game_tauri::workspace(
        builder,
        services.documents.clone(),
        requests,
        interfaces(),
    )?;
    #[cfg(feature = "catalog")]
    let builder = builder.manage(services.activities.clone());
    builder
        .setup(move |_app| {
            #[cfg(feature = "factorio-editor")]
            let state = state.start(&_app.path().app_data_dir()?);
            #[cfg(feature = "factorio-editor")]
            metatorio_factorio_tauri::mount(_app, state.clone());
            #[cfg(feature = "mcp")]
            if let Some(config) = server {
                let router = GameServer::with_host(services.documents).with_tabs()?;
                #[cfg(feature = "catalog")]
                let router = router.with_activities(services.activities)?;
                #[cfg(feature = "factorio-mcp")]
                let router = metatorio_factorio_mcp::mount(router, state)?;
                mcp::spawn_server(router, config)?;
            }
            Ok(())
        })
        .run(context)
        .map_err(|e| e.to_string())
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
