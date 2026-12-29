//! Use a child test process to isolate host settings from other tests.
#![cfg(feature = "lua")]

use metatorio_bundle::LUA_PROCESSES;
use metatorio_bundle::{BUNDLED, configured_games};
use metatorio_games::Games;
use std::{path::Path, process::Command};

fn active(games: &Games) -> Vec<String> {
    games
        .descriptors()
        .into_iter()
        .find(|g| g.id == "factorio")
        .unwrap()
        .capabilities
        .into_iter()
        .find(|c| c.id == "processes")
        .unwrap()
        .contributors
        .unwrap()
}

#[test]
fn workspace_and_detached_hosts_load_the_same_provider_before_selection() {
    const CHILD: &str = "METATORIO_TEST_SORTER_HOST";
    if std::env::var_os(CHILD).is_some() {
        let workspace = (BUNDLED.configured_games)().unwrap();
        let detached = configured_games().unwrap();
        assert_eq!(active(&workspace), ["sorter"]);
        assert_eq!(active(&detached), ["sorter"]);
        // Explicitly embedded hosts do not opt in to environment paths.
        assert_eq!(active(BUNDLED.install().unwrap().games()), ["offshore"]);
        return;
    }
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/sorter/manifest.json");
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace_and_detached_hosts_load_the_same_provider_before_selection",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env(LUA_PROCESSES, manifest)
        .env("METATORIO_PROVIDERS", "factorio/processes=sorter")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
