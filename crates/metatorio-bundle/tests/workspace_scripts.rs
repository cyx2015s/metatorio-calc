//! A dependency can compile the Lua SDK without enabling local scripts
//! in this executable. Exercise both host settings in an isolated process.
#![cfg(feature = "factorio-extensions")]

use metatorio_bundle::BUNDLED;
use metatorio_extensions::{LUA_INSPECTORS, LUA_PROFILES};
use std::{path::Path, process::Command};

#[test]
fn only_the_distribution_can_enable_workspace_scripts() {
    const CHILD: &str = "METATORIO_TEST_WORKSPACE_SCRIPTS";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions");
    let profile = root.join("recipe-permit/profile.json");
    let inspector = root.join("se-exposure.json");
    if std::env::var_os(CHILD).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "only_the_distribution_can_enable_workspace_scripts",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(LUA_PROFILES, profile)
            .env(LUA_INSPECTORS, inspector)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let embedded = BUNDLED.install().unwrap();
    assert!(embedded.compilers.catalog().is_empty());
    for compilers in [
        BUNDLED.configured_profiles(),
        BUNDLED.scripts.profiles([profile]),
    ] {
        if cfg!(feature = "lua") {
            assert_eq!(compilers.unwrap().catalog()[0].0, "metatorio-permit");
        } else {
            assert!(compilers.err().unwrap().contains(LUA_PROFILES));
        }
    }

    // Strict assembly exposes the failure. The live workspace quarantines
    // this group so its native project loader remains available.
    let strict = BUNDLED.inspectors_for(embedded.games(), [&inspector]);
    if cfg!(feature = "lua") {
        strict.unwrap();
        let duplicate = BUNDLED.inspectors_for(embedded.games(), [&inspector, &inspector]);
        assert!(duplicate.err().unwrap().contains("se:supply-exposure"));
    } else {
        assert!(strict.err().unwrap().contains(LUA_INSPECTORS));
    }
    BUNDLED.configured_inspections(embedded.games()).unwrap();
}
