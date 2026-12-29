//! Build the frontend with "pnpm games:build" in metatorio-app. Set
//! METATORIO_DSP_CATALOG to a local vanilla catalog JSON, then run
//! "cargo run -p metatorio-dsp-desktop --features custom-protocol --example webview_smoke".
//! Uses the shipped frontend, permissions, IPC and document host. No web server,
//! desktop input, interactive picker, remote debugging port or file download.
use ecs_app::App;
use metatorio_game_tauri::CompanionPicker;
use metatorio_games::Games;
use std::{
    collections::BTreeSet,
    env, fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    thread,
    time::{Duration, SystemTime},
};
use tauri::{Manager, WebviewWindowBuilder};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let catalog =
        PathBuf::from(env::var_os("METATORIO_DSP_CATALOG").ok_or(
            "Set METATORIO_DSP_CATALOG to a vanilla DSP catalog JSON, not a game directory",
        )?);
    if !catalog.is_file() {
        return Err("The configured catalog must be a local file".into());
    }
    if env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        return Err("WebView2 profile override would bypass test isolation".into());
    }
    // A webview-side timeout alone cannot catch a stalled event loop.
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(100));
        eprintln!("WebView smoke test timed out");
        std::process::exit(1);
    });
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let profile = env::temp_dir().join(format!("metatorio-webview-{}-{nonce}", std::process::id()));
    fs::create_dir(&profile)?;
    let outcome = run(catalog, profile.clone());
    // WebView2's child processes may retain handles briefly after window close.
    for _ in 0..40 {
        if !profile.exists() || fs::remove_dir_all(&profile).is_ok() {
            return outcome;
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!("Could not remove temporary WebView profile {profile:?}").into())
}

fn run(catalog: PathBuf, profile: PathBuf) -> Result<()> {
    let app = App::new().add(metatorio_dsp::install);
    #[cfg(feature = "logistics")]
    let app = app.add(metatorio_dsp_logistics::install);
    let games = metatorio_games::finish(app, Games::assemble)?;
    let input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/metatorio-dsp/examples/iron.json");
    let launch = metatorio_game_tauri::StartupDocument::new(
        &games,
        metatorio_dsp::GAME.into(),
        Some(input),
    )?;
    let attempts = AtomicUsize::new(0);
    let picker = CompanionPicker::new(move |game, _, directory| {
        if game != metatorio_dsp::GAME || directory {
            return Err("Unexpected data request".into());
        }
        match attempts.fetch_add(1, SeqCst) {
            0 => Err("Test catalog unavailable".into()),
            1 => Ok(None),
            _ => Ok(Some(catalog.clone())),
        }
    });
    let mut context = tauri::generate_context!();
    let windows = &mut context.config_mut().app.windows;
    if windows.len() != 1 {
        return Err("Expected one desktop window".into());
    }
    // Consume the configured window before Tauri can show it automatically.
    let config = windows.remove(0);
    let commands = Arc::new(Mutex::new(BTreeSet::new()));
    let seen = commands.clone();
    let confirmed = Arc::new(AtomicBool::new(false));
    let ready = confirmed.clone();
    let handler = metatorio_game_tauri::ipc().invoke_handler();
    let app = metatorio_game_tauri::desktop(games)
        .manage(launch)
        .manage(picker)
        .invoke_handler(move |invoke| {
            // Observe only command names and dispatch through the same
            // generated handler. No replacement responses or test commands.
            let name = invoke.message.command().to_owned();
            let handled = handler(invoke);
            if handled {
                seen.lock().unwrap().insert(name);
            }
            handled
        })
        .setup(move |app| {
            WebviewWindowBuilder::from_config(app, &config)?
                .visible(false)
                .focused(false)
                .skip_taskbar(true)
                .data_directory(profile)
                .on_navigation(|url| matches!(
                    (url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
                ))
                .on_download(|webview, _| {
                    eprintln!("Unexpected download");
                    webview.app_handle().exit(1);
                    false
                })
                .initialization_script(include_str!("webview_smoke.js"))
                .on_document_title_changed(move |window, title| {
                    let Some(step) = title.strip_prefix("smoke:") else { return; };
                    eprintln!("WebView: {step}");
                    let requested = match step {
                        "close modified" | "close draft" => window.close(),
                        "confirm exit" => {
                            ready.store(true, SeqCst);
                            window.eval("document.querySelector('dialog.confirm button:last-child').click()")
                        }
                        _ if step.starts_with("failed ") => return window.app_handle().exit(1),
                        _ => return,
                    };
                    if let Err(error) = requested {
                        eprintln!("Native close request failed: {error}");
                        window.app_handle().exit(1);
                    }
                })
                .build()?;
            Ok(())
        })
        .build(context)?;
    let status = app.run_return(|_, _| {});
    let commands = commands.lock().unwrap();
    eprintln!("Handled commands: {commands:?}");
    if status != 0 || !confirmed.load(SeqCst) {
        return Err("WebView closed without completing the document workflow".into());
    }
    for command in [
        "game_capabilities",
        "take_initial_game",
        "open_game_document",
        "query_game_document",
        "edit_game_document",
        "save_game_document",
        "close_game_document",
        "cancel_analysis",
    ] {
        if !commands.contains(command) {
            return Err(format!("Missing native dispatch: {command}").into());
        }
    }
    Ok(())
}
