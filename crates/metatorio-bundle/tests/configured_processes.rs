//! Use a child test process to isolate host settings from other tests.
#![cfg(feature = "factorio")]

#[cfg(feature = "factorio-extensions")]
use metatorio_bundle::BUNDLED;
use metatorio_bundle::LUA_PROCESSES;
use metatorio_bundle::configured_games;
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
        let detached = configured_games().unwrap();
        if cfg!(feature = "factorio-lua") {
            assert_eq!(active(&detached), ["sorter"]);
            #[cfg(feature = "factorio-extensions")]
            {
                let workspace = BUNDLED.catalog.configured().games.unwrap();
                assert_eq!(active(&workspace), active(&detached));
            }
        } else {
            // An explicitly requested, unavailable reader is a failed group.
            // Explicit resolution cannot quietly use an installed fallback.
            assert!(
                detached
                    .resolve("factorio", "processes", Some("sorter"))
                    .is_err()
            );
            assert!(
                detached
                    .resolve("factorio", "processes", Some("offshore"))
                    .is_err()
            );
            assert!(active(&detached).is_empty());
        }
        #[cfg(feature = "factorio-extensions")]
        assert_eq!(active(BUNDLED.install().unwrap().games()), ["offshore"]);
        return;
    }
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/sorter/manifest.json");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    if cfg!(feature = "factorio-lua") {
        cmd.env("METATORIO_PROVIDERS", "factorio/processes=sorter");
    } else {
        cmd.env_remove("METATORIO_PROVIDERS");
    }
    let result = cmd
        .env_remove("METATORIO_LUA_ADAPTERS")
        .args([
            "--exact",
            "workspace_and_detached_hosts_load_the_same_provider_before_selection",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env(LUA_PROCESSES, manifest)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
