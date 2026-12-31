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
fn sample(dir: &str, args: &[&str], input: Option<&str>) -> Result<Value, Value> {
    offline::run(
        dir,
        args,
        input,
        &[(LUA_PROCESSES, Path::new(dir).join("manifest.json"))],
    )
}

fn run(args: &[&str], input: Option<&str>) -> Result<Value, Value> {
    sample(DIR, args, input)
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
            r#"{"scope":2}"#,
        ])
        .unwrap_err();
        assert!(err["message"].as_str().unwrap().contains(reason), "{err}");
    }
}

fn propose(doc: &Value, scope: u64, provider: &str) -> Value {
    run(
        &[
            "game-edit",
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--capability",
            "plan",
            "--provider",
            provider,
            "--selection",
            &json!({"scope":scope}).to_string(),
            "--input",
            "{}",
        ],
        Some(&doc.to_string()),
    )
    .unwrap()
}

fn document(saved: &Value) -> Value {
    serde_json::from_str(saved["document"].as_str().unwrap()).unwrap()
}

// The sample exercises import of both legacy layouts. Start all subsequent
// edits from the game's own writable format, keeping the other table too.
fn sorter_order() -> Value {
    let saved = run(
        &[
            "game-copy",
            "factorio",
            "sample.metatorio",
            "--data",
            "dump.json",
            "--selection",
            r#"{"scope":2}"#,
        ],
        None,
    )
    .unwrap();
    document(&saved)
}

fn table(doc: &mut Value, scope: u64) -> &mut Value {
    doc["projects"][0]["scopes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|s| s["id"] == scope)
        .unwrap()
}

#[test]
fn moving_only_the_quote_to_orbit_eliminates_the_launch_in_the_saved_plan() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/se-logistics"
    );
    let planned = sample(
        dir,
        &[
            "game-edit",
            "factorio",
            "sample.metatorio",
            "--data",
            "dump.json",
            "--capability",
            "plan",
            "--provider",
            "optimize",
            "--input",
            "{}",
        ],
        None,
    )
    .unwrap();
    let plan = &planned["result"]["result"];
    assert!((plan["report"]["plan"]["objective"].as_f64().unwrap() - 22.).abs() < 1e-8);
    let saved = &planned["saved"];
    let mut file = document(saved);
    let quote = &mut table(&mut file, 2)["external_inputs"][0]["flow"];
    assert_eq!(quote["location"]["id"]["id"], "ground");
    quote["location"]["id"]["id"] = json!("orbit");
    let orbit = quote.clone();
    let reopened = sample(
        dir,
        &[
            "game",
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--selection",
            saved["selection"].as_str().unwrap(),
        ],
        Some(&file.to_string()),
    )
    .unwrap();
    let solved = &reopened["result"]["result"];
    assert!((solved["status"]["cost"].as_f64().unwrap() - 21.).abs() < 1e-8);
    let [sale] = solved["report"]["supplies"].as_array().unwrap().as_slice() else {
        panic!("expected a single orbital purchase: {solved}");
    };
    assert_eq!(sale["resource"], orbit);
    assert!((sale["amount"].as_f64().unwrap() - 10.).abs() < 1e-8);
}

#[test]
fn lua_equipment_is_installed_before_pricing_and_can_be_switched_off() {
    let source = sorter_order();
    for scope in [2, 3] {
        let selection = json!({"scope":scope}).to_string();
        let mut doc = source.clone();
        table(&mut doc, scope)["strict_source"] = json!(false);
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
                assert_eq!(row["location"], json!({"kind":"planet","name":"nauvis"}));
            }
            let press = rows
                .iter()
                .find(|r| r["mechanic"]["recipe"]["id"] == "gear")
                .unwrap();
            assert_eq!(press["mechanic"]["modules"]["modules"][0]["id"], "fast");
            // Request the exact reviewed copy with this provider. Reopen the
            // game's full file, including the machine's real module loadout.
            let applied = propose(&doc, scope, provider);
            assert_eq!(applied["changed"], true);
            assert_eq!(applied["provider"], provider);
            let actual = &applied["result"]["result"];
            assert_eq!(actual["report"]["plan"]["method"]["kind"], method);
            let choices = actual["mechanics"].as_array().unwrap();
            assert_eq!(choices.len(), rows.len());
            assert!(rows.iter().all(|column| choices.contains(column)));
            let saved = &applied["saved"];
            let replay = run(
                &[
                    "game",
                    "factorio",
                    "-",
                    "--data",
                    "dump.json",
                    "--selection",
                    saved["selection"].as_str().unwrap(),
                ],
                saved["document"].as_str(),
            )
            .unwrap();
            let cost = replay["result"]["result"]["status"]["cost"]
                .as_f64()
                .unwrap();
            assert!((cost - 10.).abs() < 1e-8);
            let mut adopted = document(saved);
            assert_eq!(table(&mut adopted, scope)["strict_source"], true);
            let repeated = propose(&adopted, scope, provider);
            assert_eq!(repeated["changed"], false);
            assert_eq!(document(&repeated["saved"]), adopted);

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
    let mut doc = sorter_order();
    for scope in [2, 3] {
        table(&mut doc, scope)["targets"][0]["flow"]["flow"]["Item"]["id"] = json!("fine-plate");
    }
    doc
}

#[test]
fn a_complete_choice_replays_without_script_fields_or_invented_combinations() {
    let doc = fine_plate_order();
    let plan = propose(&doc, 2, "optimize");
    let result = &plan["result"]["result"];
    let rows = result["mechanics"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let expected = json!({"type":"process","machine":{"id":"sorter","quality":"normal"},
        "process":{"id":"quiet-fine","provider":"sorter","revision":3}});
    assert_eq!(rows[0]["mechanic"], expected);
    assert!((result["report"]["plan"]["objective"].as_f64().unwrap() - 11.).abs() < 1e-8);
    let args = [
        "game",
        "factorio",
        "-",
        "--data",
        "dump.json",
        "--selection",
        plan["saved"]["selection"].as_str().unwrap(),
    ];
    let mut file = document(&plan["saved"]);
    let raw = file.to_string();
    let mut undeclared = file.clone();
    undeclared["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .retain(|key| key != "process-keys");
    let undeclared = undeclared.to_string();
    let missing_header = run(&args, Some(&undeclared)).unwrap_err();
    assert!(
        missing_header["message"]
            .as_str()
            .unwrap()
            .contains("process-keys")
    );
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
    table(&mut file, 2)["mechanics"][0]["mechanic"]["activity"]["process"]["id"] =
        json!("fast-fine");
    let unknown = run(&args, Some(&file.to_string())).unwrap_err();
    assert!(
        unknown["message"]
            .as_str()
            .unwrap()
            .contains("sorter/fast-fine@3")
    );
}
