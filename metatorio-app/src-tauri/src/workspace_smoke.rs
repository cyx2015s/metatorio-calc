//! Actual workspace round trip. See docs/typed-ipc.md for the build command.
//! The sample manifest is the only script allowed by this test. Neither
//! the user's window/profile nor the on-disk context registry are opened.
use super::*;
use metatorio_runtime::{FactoryId, ProjectId, UniverseId, analysis::AnalysisScope};
use std::{
    collections::BTreeMap,
    env, fs,
    path::Path,
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tauri::WebviewWindowBuilder;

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
    let state = AppState::with_extensions(extensions).with_local_dump(
        &dir.join("dump.json"),
        None,
        Some(&dir.join("sample.metatorio")),
    )?;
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
    let result = run(Arc::new(state), profile.clone(), nonce);
    for _ in 0..60 {
        if !profile.exists() || fs::remove_dir_all(&profile).is_ok() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("WebView2 left handles in {profile:?}").into())
}

fn run(state: Arc<AppState>, profile: PathBuf, nonce: u128) -> Result<()> {
    let mut context = tauri::generate_context!();
    context.config_mut().identifier = format!("com.metatorio.workspace-smoke-{nonce}");
    let windows = &mut context.config_mut().app.windows;
    assert_eq!(windows.len(), 1);
    let config = windows.remove(0);
    let ipc = bindings::builder();
    let handler = ipc.invoke_handler();
    let calls = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let observed = calls.clone();
    let outcome = Arc::new(Mutex::new(String::new()));
    let finished = outcome.clone();
    let workspace = state.clone();
    let desktop = tauri::Builder::default()
        .any_thread()
        .manage(project_files::OpenRequests::default())
        .manage(metatorio_shell::network_png::NetworkPngExports::default())
        .manage(state.documents().clone())
        .invoke_handler(move |invoke| {
            let name = invoke.message.command().to_owned();
            let handled = handler(invoke);
            if handled {
                *observed.lock().unwrap().entry(name).or_default() += 1;
            }
            handled
        })
        .setup(move |app| {
            ipc.mount_events(app);
            app.manage(Arc::new(TauriHost::new(app.handle().clone(), workspace)));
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
    let calls = calls.lock().unwrap();
    let outcome = outcome.lock().unwrap();
    eprintln!("Handled IPC: {calls:?}");
    if status != 0 || *outcome != "done" {
        return Err(format!("Workspace test did not finish at {outcome:?}").into());
    }
    assert_eq!(calls.get("prepare_workspace_exit"), Some(&1));
    for (name, min) in [
        ("catalog_index", 1),
        ("sync_document", 1),
        ("solve_scope", 1),
        ("dispatch", 9),
        ("process_preview", 1),
        ("preview_template", 3),
        ("mechanic_options", 1),
        ("editor_facts", 1),
        ("mechanic_preview_batch", 2),
    ] {
        assert!(
            calls.get(name).copied().unwrap_or(0) >= min,
            "Missing {name}"
        );
    }
    // Read the actual components, even if a client were to show a stale card.
    state
        .try_read(|runtime| {
            for (target, id) in [
                (AnalysisScope::Factory(FactoryId(2)), "fast"),
                (AnalysisScope::Universe(UniverseId(3)), "quiet"),
            ] {
                let scope = runtime.state().read_scope(ProjectId(1), target).unwrap();
                assert_eq!(scope.rows().len(), 1);
                let row = scope.row(0);
                assert_eq!(
                    row.location.is_some(),
                    matches!(target, AnalysisScope::Universe(_))
                );
                assert_eq!(row.local().unwrap().process.unwrap().id, id);
            }
        })?
        .ok_or("Could not inspect the edited World")?;
    Ok(())
}
