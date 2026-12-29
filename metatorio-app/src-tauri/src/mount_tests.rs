use super::*;
use metatorio_runtime::{factorio, factorio::network::Network, suggestion::Recommendations};
use metatorio_shell::{
    extensions::Extensions,
    games::{Games, Provider, finish, select_providers},
};
use std::sync::atomic::{AtomicUsize, Ordering};

fn extensions(games: Games) -> Extensions {
    metatorio_bundle::BUNDLED
        .with_games(games, std::iter::empty::<PathBuf>())
        .unwrap()
}

#[test]
fn workspace_adapters_require_a_mounted_editor() {
    let detached = DesktopMount::new(false);
    assert!(!detached.workspace && !detached.blueprint);
    let editor = DesktopMount::new(true);
    assert!(editor.workspace);
    assert_eq!(editor.blueprint, cfg!(feature = "blueprint"));
}

#[test]
fn project_editor_and_mcp_keep_the_same_provider_and_prepare_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = Default::default();
    // The host must accept external providers even in a distribution
    // without the standard recommendation or network algorithms.
    factorio::install(&mut app);
    factorio::network::install_service(&mut app);
    metatorio_runtime::suggestion::install_service(&mut app);
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "catalog",
        "Custom catalog",
        "Disabled in this installation",
        Arc::new(|_, _| Ok(Vec::new())),
    ));
    let prepared = calls.clone();
    app.provide::<Provider>(
        Provider::new::<Network>(
            "mill",
            "Mill layout",
            "Test installation with an empty partition",
            Arc::new(|_| Ok(Default::default())),
        )
        .prepare(move |_| {
            prepared.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }),
    );
    let games = select_providers(
        finish(app, Games::assemble).unwrap(),
        "factorio/network=mill,factorio/recommend=-",
    )
    .unwrap();
    for headless in [false, true] {
        let before = calls.load(Ordering::Relaxed);
        let state = prepare_workspace(extensions(games.clone())).unwrap();
        // A games-only tool list normally skips mounting the workspace in
        // headless mode. It must not replace a caller's explicit installation.
        let options = Options {
            headless,
            mcp_tools: vec!["game_capabilities".into()],
            mcp_port: 9777,
            ..Options::default()
        };
        let (state, server) = prepare_host(options, Some(state)).unwrap();
        assert!(state.activity_providers().is_ok());
        let documents = state.games().unwrap();
        let workspace = state.try_read(|r| r.games().clone()).unwrap().unwrap();
        for installed in [documents, workspace] {
            assert!(installed.same_instance(&games));
            assert_eq!(installed.select::<Network>(None).unwrap().id(), "mill");
            let error = installed
                .select::<Recommendations>(Some("catalog"))
                .err()
                .unwrap();
            assert!(error.contains("已禁用"), "{error}");
        }
        assert_eq!(calls.load(Ordering::Relaxed), before + 1);
        if cfg!(not(mobile)) {
            let config = server.unwrap();
            assert_eq!(config.tools, ["game_capabilities"]);
            assert_eq!(config.port, 9777);
        } else {
            assert!(server.is_none());
        }
    }
}

#[test]
fn mismatched_and_absent_workspace_installations_never_fall_back_to_bundled() {
    let mut mixed = extensions(factorio::bundled());
    mixed.inspections = extensions(factorio::bundled()).inspections;
    assert!(prepare_workspace(mixed).is_err());
    assert!(prepare_workspace(extensions(Games::default())).is_err());

    // The independent entry remains independent even with a Factorio reader.
    let games = factorio::bundled();
    let (state, server) = prepare_host(
        Options {
            mcp: false,
            ..Options::default()
        },
        Some(AppState::games_only(games.clone())),
    )
    .unwrap();
    assert!(server.is_none());
    assert!(!state.has_workspace());
    assert!(state.activity_providers().is_err());
    assert!(state.games().unwrap().same_instance(&games));
}
