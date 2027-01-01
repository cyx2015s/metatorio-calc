//! Actual workspace round trip. See docs/typed-ipc.md for the build command.
//! The sample manifest is the only script allowed by this test. Neither
//! the user's window/profile nor the product cache are opened.
use metatorio_factorio_host::app::{self, FactorioEditor};
use metatorio_factorio_tauri::project_files;
use metatorio_runtime::{FactoryId, ProjectId};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tauri::{Manager, WebviewWindowBuilder};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
#[ignore = "Windows WebView2, built Svelte workspace and explicit sample Lua manifest"]
fn sorter_workspace() -> Result<()> {
    if env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        return Err("WebView2 profile override would bypass test isolation".into());
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/sorter");
    let paths = env::var_os(metatorio_bundle::LUA_PROCESSES).ok_or("Missing sample manifest")?;
    let manifests = env::split_paths(&paths)
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(manifests, [dir.join("manifest.json").canonicalize()?]);
    let games = metatorio_bundle::configured_games()?;
    let extensions = metatorio_bundle::BUNDLED.with_games(games, std::iter::empty::<PathBuf>())?;
    let editor = FactorioEditor::with_extensions(extensions)?;
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/editor-smoke");
    fs::create_dir_all(&root)?;
    let profile = root.canonicalize()?.join(format!(
        "metatorio-workspace-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&profile)?;
    let result = (|| -> Result<()> {
        let state = editor.start_from_dump(&profile, &dir.join("dump.json"), None)?;
        let path = app::project_path_text(&dir.join("sample.metatorio"))?.to_owned();
        tauri::async_runtime::block_on(app::import_project_copy(&state, path, None))?;
        run(state, profile.clone(), nonce)
    })();
    for _ in 0..60 {
        if !profile.exists() || fs::remove_dir_all(&profile).is_ok() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("WebView2 left handles in {profile:?}").into())
}

fn run(state: Arc<FactorioEditor>, profile: PathBuf, nonce: u128) -> Result<()> {
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = format!("com.metatorio.workspace-smoke-{nonce}");
    let windows = &mut context.config_mut().app.windows;
    assert_eq!(windows.len(), 1);
    let config = windows.remove(0);
    let interfaces = super::interfaces();
    let outcome = Arc::new(Mutex::new(String::new()));
    let finished = outcome.clone();
    let workspace = state.clone();
    let desktop = tauri::Builder::default()
        .any_thread()
        .manage(project_files::OpenRequests::default())
        .manage(state.activities().clone())
        .invoke_handler(metatorio_game_tauri::handler(&interfaces)?)
        .setup(move |app| {
            for api in &interfaces {
                api.mount_events(app);
            }
            metatorio_game_tauri::mount(app, workspace.documents().clone());
            metatorio_factorio_tauri::mount(app, workspace);
            WebviewWindowBuilder::from_config(app, &config)?
                .visible(false)
                .focused(false)
                .skip_taskbar(true)
                .data_directory(profile)
                .on_navigation(|url| {
                    matches!(
                        (url.scheme(), url.host_str()),
                        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
                    )
                })
                .on_download(|webview, _| {
                    webview.app_handle().exit(1);
                    false
                })
                .initialization_script(include_str!("workspace_smoke.js"))
                .on_document_title_changed(move |window, title| {
                    if let Some(step) = title.strip_prefix("workspace:") {
                        eprintln!("Editor: {step}");
                        *finished.lock().unwrap() = step.into();
                        let failed = step.starts_with("failed ");
                        if failed || matches!(step, "cancel close" | "confirm close") {
                            // Send the same close request as the system menu. Only
                            // tear the window down unconditionally on a test error.
                            let last = window.clone();
                            std::thread::spawn(move || {
                                let result = if failed { last.destroy() } else { last.close() };
                                if result.is_err() {
                                    last.app_handle().exit(1);
                                }
                            });
                        }
                    }
                })
                .build()?;
            Ok(())
        })
        .build(context)?;
    let handle = desktop.handle().clone();
    let (stop, timeout) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if matches!(
            timeout.recv_timeout(Duration::from_secs(110)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            handle.exit(1);
        }
    });
    let status = desktop.run_return(|_, _| {});
    drop(stop);
    watchdog.join().unwrap();
    let outcome = outcome.lock().unwrap();
    if status != 0 || *outcome != "done" {
        return Err(format!("Workspace test did not finish at {outcome:?}").into());
    }
    // Read the actual components, even if a client were to show a stale card.
    state
        .try_read(|runtime| {
            for (target, site, id) in [
                (FactoryId(2), None, "fast"),
                (FactoryId(3), Some("nauvis"), "quiet"),
            ] {
                let scope = runtime.state().read_scope(ProjectId(1), target).unwrap();
                assert_eq!(scope.len(), 1);
                let row = scope.row(0);
                assert_eq!(row.location.map(|p| p.planet_name().unwrap()), site);
                assert_eq!(row.content.process.unwrap().id, id);
                assert!(row.content.peer.is_none());
            }
        })?
        .ok_or("Could not inspect the edited World")?;
    Ok(())
}
