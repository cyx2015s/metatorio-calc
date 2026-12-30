//! A native loader and a script can reach the same address through different
//! registration paths. Discovery and both live entry points must agree.
#![cfg(all(feature = "foundry", feature = "lua-adapters"))]

use ecs_app::App;
use metatorio_activity_io::{Mode, game, installation::LUA_ADAPTERS};
use metatorio_bundle::{CATALOG, configured_games};
use metatorio_games::{Games, PROVIDERS, Source};
use std::{env, fs, path::Path, process::Command};

const ORDER: &str = include_str!("../../../example/extensions/twin-mill/order.json");

fn source(document: &str) -> Source<'_> {
    Source {
        document,
        data: None,
    }
}

fn preview(games: &Games, id: &str) -> Result<String, String> {
    let selection = format!(r#"{{"loader":"{id}"}}"#);
    let doc = games.open("catalog", source(ORDER), &selection)?;
    let reply = doc.run(Some("preview"), None, "{}")?;
    Ok(reply.result["revision"].as_str().unwrap().to_owned())
}

#[test]
fn native_loader_collision_quarantines_the_same_group_in_both_hosts() {
    const CHILD: &str = "METATORIO_TEST_READER_HOST";
    let native = metatorio_foundry::LOADER_ID;
    if env::var_os(CHILD).is_some() {
        let games = configured_games().unwrap();
        let installed = CATALOG.configured();
        let workspace = installed.games.unwrap();
        let hosts = [CATALOG.bundled(&games), installed.loaders];
        if env::var_os(PROVIDERS).is_some() {
            // Narrowing the additive service excludes the conflicting reader.
            let revision = preview(&games, "twin-mill").unwrap();
            assert_eq!(revision, preview(&workspace, "twin-mill").unwrap());
            for host in hosts {
                let report = host
                    .unwrap()
                    .evaluate("twin-mill", ORDER.into(), Mode::Preview, false)
                    .unwrap();
                assert_eq!(revision, report.revision());
            }
        } else {
            // The whole script group is invalid. Neither peer may run it.
            assert!(hosts.iter().all(Result::is_err));
            assert!(preview(&games, native).is_err());
            for app in [&games, &workspace] {
                assert!(app.resolve("catalog", "readers", Some(native)).is_err());
                assert!(app.example("catalog", r#"{"loader":"twin-mill"}"#).is_err());
                assert!(preview(app, "twin-mill").is_err());
            }
        }
        let brass = include_str!("../../metatorio-foundry/fixtures/brass.json");
        games
            .open(native, source(brass), "{}")
            .unwrap()
            .save()
            .unwrap();
        let portable = include_str!("../../../example/extensions/ore-washing/washing.json");
        games
            .open("catalog", source(portable), "{}")
            .unwrap()
            .run(Some("preview"), None, "{}")
            .unwrap();
        return;
    }

    let orig = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/twin-mill");
    let dir = env::temp_dir().join(format!("metatorio-readers-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for file in ["order.json", "mill.lua"] {
        fs::copy(orig.join(file), dir.join(file)).unwrap();
    }
    let manifest = orig.join("adapter.json");
    let conflict = dir.join("adapter.json");
    fs::write(
        &conflict,
        fs::read_to_string(&manifest)
            .unwrap()
            .replacen("twin-mill", native, 1),
    )
    .unwrap();

    // The same manifest is valid when the native loader is not installed.
    let mut app = App::new();
    game::install(&mut app, None);
    let scripts = CATALOG
        .extend(&app.try_finish(Games::assemble).unwrap(), [&conflict])
        .unwrap();
    let report = CATALOG
        .bind(&scripts)
        .unwrap()
        .evaluate(native, ORDER.into(), Mode::Preview, false)
        .unwrap();
    assert_eq!(preview(&scripts, native).unwrap(), report.revision());
    let results = [true, false].map(|narrow| {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "native_loader_collision_quarantines_the_same_group_in_both_hosts",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env_remove(PROVIDERS)
        .env_remove("METATORIO_LUA_PROCESSES")
        .env(
            LUA_ADAPTERS,
            env::join_paths([&manifest, &conflict]).unwrap(),
        );
        if narrow {
            cmd.env(PROVIDERS, "catalog/readers=twin-mill");
        }
        cmd.output().unwrap()
    });
    fs::remove_dir_all(&dir).unwrap();
    for result in results {
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
