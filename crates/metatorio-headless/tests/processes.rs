//! This same integration test runs without a shell or the product bundle.
#[path = "support/offline.rs"]
mod offline;
#[cfg(any(feature = "insights", feature = "product"))]
#[path = "processes/startup.rs"]
mod startup;

use metatorio_bundle::LUA_PROCESSES;
use serde_json::{Value, json};
use std::path::Path;

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/sorter"
);
const DOC: &str = include_str!("../../../example/extensions/sorter/sample.metatorio");

fn run(args: &[&str], input: Option<&str>) -> Result<Value, Value> {
    offline::run(
        DIR,
        args,
        input,
        &[(LUA_PROCESSES, Path::new(DIR).join("manifest.json"))],
    )
}

#[test]
fn broken_manifests_do_not_publish_partial_modes_or_abort_discovery() {
    let path = Path::new(DIR).join("manifest.json");
    for (second, reason) in [
        (path.clone(), "factorio/processes/sorter"),
        (
            Path::new(DIR).join("not-installed.json"),
            "not-installed.json",
        ),
    ] {
        let paths = std::env::join_paths([&path, &second]).unwrap();
        let run = |args: &[&str]| {
            offline::run_configured(DIR, args, None, |cmd| {
                cmd.env(LUA_PROCESSES, &paths).env(
                    metatorio_games::PROVIDERS,
                    "factorio/processes=offshore+sorter",
                );
            })
        };
        let games = run(&["games"]).unwrap();
        let factorio = games["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == "factorio")
            .unwrap();
        let group = factorio["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "processes")
            .unwrap();
        assert_eq!(group["contributors"], json!([]));
        assert!(
            group["unavailable"].as_str().unwrap().contains(reason),
            "{group}"
        );
        let err = run(&[
            "game",
            "factorio",
            "sample.metatorio",
            "--data",
            "dump.json",
            "--selection",
            r#"{"scope":{"factory":2}}"#,
        ])
        .unwrap_err();
        assert!(err["message"].as_str().unwrap().contains(reason), "{err}");
    }
}

#[test]
fn lua_equipment_is_installed_before_pricing_and_can_be_switched_off() {
    for scope in [r#"{"factory":2}"#, r#"{"universe":3}"#] {
        let selection = format!(r#"{{"scope":{scope}}}"#);
        for (provider, method) in [
            ("physical", "enumerated"),
            ("optimize", "column-generation"),
        ] {
            let args = [
                "game",
                "factorio",
                "sample.metatorio",
                "--data",
                "dump.json",
                "--capability",
                "plan",
                "--provider",
                provider,
                "--selection",
                &selection,
            ];
            let answer = run(&args, None).unwrap();
            assert_eq!(answer["provider"], provider);
            assert!(answer.get("warnings").is_none(), "{answer}");
            let result = &answer["result"]["result"];
            let plan = &result["report"]["plan"];
            assert_eq!(plan["model"]["solver"], "highs");
            assert_eq!(plan["method"]["kind"], method);
            assert!((plan["objective"].as_f64().unwrap() - 10.).abs() < 1e-8);
            let rows = result["mechanics"].as_array().unwrap();
            assert_eq!(rows.len(), 3);
            for drive in ["fast", "quiet"] {
                let process = json!({"provider":"sorter","revision":3,"id":drive});
                let row = rows
                    .iter()
                    .find(|r| r["mechanic"]["process"] == process)
                    .unwrap();
                assert_eq!(row["mechanic"]["machine"]["id"], "sorter");
                assert!(row["mechanic"].get("facets").is_none());
                if scope.contains("universe") {
                    assert_eq!(row["location"], json!({"kind":"planet","name":"nauvis"}));
                } else {
                    assert!(row.get("location").is_none());
                }
            }
            let press = rows
                .iter()
                .find(|r| r["mechanic"]["recipe"]["id"] == "gear")
                .unwrap();
            assert_eq!(press["mechanic"]["modules"]["modules"][0]["id"], "fast");
            let err = offline::run_configured(DIR, &args, None, |cmd| {
                cmd.env(LUA_PROCESSES, Path::new(DIR).join("manifest.json"))
                    .env(metatorio_games::PROVIDERS, "factorio/processes=offshore");
            })
            .unwrap_err();
            assert_eq!(err["code"], "game-error");
            assert!(
                err["message"].as_str().unwrap().contains("无可行解"),
                "{err}"
            );
        }
    }
}

fn fine_plate_order() -> Value {
    let mut doc: Value = serde_json::from_str(DOC).unwrap();
    let project = &mut doc["projects"][0];
    project["factories"][0]["targets"][0]["flow"]["Item"]["id"] = json!("fine-plate");
    project["universes"][0]["targets"][0]["flow"]["flow"]["Item"]["id"] = json!("fine-plate");
    doc
}

#[test]
fn a_complete_choice_replays_without_script_fields_or_invented_combinations() {
    let doc = fine_plate_order();
    let plan = run(
        &[
            "game",
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--capability",
            "plan",
        ],
        Some(&doc.to_string()),
    )
    .unwrap();
    let result = &plan["result"]["result"];
    let rows = result["mechanics"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let mut expected = json!({"type":"process","machine":{"id":"sorter","quality":"normal"},
        "process":{"id":"quiet-fine","provider":"sorter","revision":3}});
    assert_eq!(rows[0]["mechanic"], expected);
    assert!((result["report"]["plan"]["objective"].as_f64().unwrap() - 11.).abs() < 1e-8);
    let file = |choice: &Value, requires: Value| {
        let mut file = doc.clone();
        file["schema_version"]["requires"] = requires;
        file["projects"][0]["factories"][0]["mechanics"] =
            json!([{"id":10,"enabled":true,"mechanic":choice}]);
        file.to_string()
    };
    let args = ["game", "factorio", "-", "--data", "dump.json"];
    let undeclared = file(&expected, json!([]));
    let missing_header = run(&args, Some(&undeclared)).unwrap_err();
    assert!(
        missing_header["message"]
            .as_str()
            .unwrap()
            .contains("process-keys")
    );
    let raw = file(&expected, json!(["process-keys"]));
    let solve = run(&args, Some(&raw)).unwrap();
    let answer = &solve["result"]["result"];
    assert!((answer["status"]["cost"].as_f64().unwrap() - 11.).abs() < 1e-8);
    assert!((answer["report"]["budgets"][0]["value"].as_f64().unwrap() - 4.).abs() < 1e-8);

    let missing = offline::run(DIR, &args, Some(&raw), &[]).unwrap_err();
    assert!(
        missing["message"]
            .as_str()
            .unwrap()
            .contains("sorter/quiet-fine@3")
    );
    expected["process"]["id"] = json!("fast-fine");
    let unknown = run(&args, Some(&file(&expected, json!(["process-keys"])))).unwrap_err();
    assert!(
        unknown["message"]
            .as_str()
            .unwrap()
            .contains("sorter/fast-fine@3")
    );
}
