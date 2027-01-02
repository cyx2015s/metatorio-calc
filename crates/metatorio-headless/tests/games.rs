//! The full host embeds the SDK commands alongside update, MCP and offline
//! modes. Exercise the real binary, including local policy and file handling.
#[path = "support/offline.rs"]
mod offline;
#[path = "../../../tests/support/purchases.rs"]
mod purchases;

use serde_json::Value;

#[test]
fn game_copy_returns_import_warnings_and_the_selection_for_the_saved_file() {
    use serde_json::json;
    let (source, old) = purchases::with_offline_project();
    let copy = |text: &str, selection: &str| {
        offline::run(
            purchases::DIR,
            &[
                "game-copy",
                "factorio",
                "-",
                "--data",
                "dump.json",
                "--selection",
                selection,
            ],
            Some(text),
            &[],
        )
        .unwrap()
    };
    let first = copy(&source.to_string(), &old.to_string());
    let warnings: Vec<String> = serde_json::from_value(first["warnings"].clone()).unwrap();
    assert!(warnings.iter().any(|w| w.contains("remapped-scope")));
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("#50") && w.contains("merged-external-price"))
    );
    let document = first["document"].as_str().unwrap();
    let selection = first["selection"].as_str().unwrap();
    let saved: Value = serde_json::from_str(document).unwrap();
    let new: Value = serde_json::from_str(selection).unwrap();
    let projects = saved["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_ne!(new["project"], old["project"]);
    assert_ne!(new["scope"], old["scope"]);
    assert_eq!(new["project"], projects[0]["id"]);
    assert_eq!(new["scope"], projects[0]["scopes"][0]["id"]);
    assert_eq!(
        projects[1]["inspection_settings"]["example.float@1"],
        "9007199254740993"
    );
    let inputs = projects[1]["scopes"][0]["external_inputs"]
        .as_array()
        .unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0]["id"], 53);
    assert_eq!(inputs[0]["penalty"], 17.);
    let reopened = copy(document, selection);
    assert_eq!(reopened["selection"], selection);
    assert_eq!(reopened["warnings"], json!([]));
}

#[cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]
mod factorio {
    use super::*;
    fn solve(selection: &str, source: Option<&str>) -> Result<Value, Value> {
        offline::run(
            purchases::DIR,
            &[
                "game",
                "factorio",
                if source.is_some() {
                    "-"
                } else {
                    "sample.metatorio"
                },
                "--data",
                "dump.json",
                "--selection",
                selection,
            ],
            source,
            &[],
        )
    }

    #[test]
    fn menu_choices_open_the_original_file_and_reject_ambiguous_addresses() {
        let bundle = metatorio_bundle::BUNDLED.install().unwrap();
        let menu = |text: &str| bundle.games().document_menu("factorio", text);
        let choices = menu(purchases::ORDERS).unwrap();
        assert_eq!(choices.len(), 2);
        for (choice, expected) in choices.iter().zip([14., 117.]) {
            let reply = solve(&choice.selection, None).unwrap();
            let status = &reply["result"]["result"]["status"];
            assert_eq!(status["status"], "solved", "{reply}");
            let cost = status["cost"].as_f64().unwrap();
            assert!((cost - expected).abs() < 1e-6, "{reply}");
        }
        // The old lists can both contain #2. Neither #2 nor a freshly
        // allocated replacement is a unique address in the original file.
        let mut file: Value = serde_json::from_str(purchases::ORDERS).unwrap();
        file["projects"][0]["universes"][0]["id"] = 2.into();
        let duplicate = file.to_string();
        assert!(menu(&duplicate).is_err());
        assert!(solve(purchases::LOCAL, Some(&duplicate)).is_err());
    }

    #[test]
    fn selection_is_forwarded_without_normalizing_duplicate_keys() {
        for bad in ["{}", r#"{"scope":2,"scope":5}"#, "[1,2]"] {
            assert_eq!(solve(bad, None).unwrap_err()["code"], "game-error");
        }
    }

    #[test]
    fn adjacent_file_ids_above_i64_are_resolved_before_import_remaps_them() {
        let mut file: Value = serde_json::from_str(purchases::ORDERS).unwrap();
        let project = &mut file["projects"][0];
        project["id"] = u64::MAX.into();
        let factories = project["factories"].as_array_mut().unwrap();
        factories[0]["id"] = (u64::MAX - 1).into();
        let mut other = factories[0].clone();
        other["id"] = (u64::MAX - 2).into();
        other["external_inputs"][0]["penalty"] = 9.into();
        factories.push(other);
        let source = file.to_string();
        for (factory, cost) in [(u64::MAX - 1, 14.), (u64::MAX - 2, 18.)] {
            let choice = serde_json::json!({"project": u64::MAX,"scope":factory});
            let reply = solve(&choice.to_string(), Some(&source)).unwrap();
            let game = &reply["result"];
            assert_eq!(game["scope"], game["result"]["scope"]);
            assert_eq!(game["project"], game["result"]["project"]);
            assert!(game["scope"].as_u64().unwrap() < 1 << 53);
            assert!(
                game["import_notices"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["code"] == "remapped-scope")
            );
            assert!((game["result"]["status"]["cost"].as_f64().unwrap() - cost).abs() < 1e-6);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn equipment_review_connects_two_real_lines_without_changing_either_optimum() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/line-exchange"
    );
    let local = r#"{"project":1,"scope":2}"#;
    let orbital = r#"{"project":1,"scope":7}"#;
    let source = include_str!("../../../example/extensions/line-exchange/review.metatorio");
    let run = |command: &str, selection: &str, extra: &[&str], file: &str, disable: bool| {
        let mut args = vec![
            command,
            "factorio",
            "-",
            "--data",
            "dump.json",
            "--selection",
            selection,
        ];
        args.extend_from_slice(extra);
        offline::run_configured(dir, &args, Some(file), |cmd| {
            if disable {
                cmd.env(metatorio_games::PROVIDERS, "factorio/review=-");
            }
        })
        .unwrap()
    };
    let editor = ["--capability", "review"];
    let schema = run("game", local, &editor, source, false);
    let choices = &schema["result"]["properties"];
    let row = &choices["row"]["oneOf"][0]["const"];
    let peer = "project/1/factory/7/row/8";
    assert_eq!(row, "project/1/factory/2/row/3");
    assert!(
        choices["related"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["const"] == peer)
    );
    let change =
        serde_json::json!({"row":row,"status":"reviewed","note":"核对电耗","related":peer});
    let reply = run(
        "game-edit",
        local,
        &["--capability", "review", "--input", &change.to_string()],
        source,
        false,
    );
    assert_eq!(reply["changed"], true);
    let saved = reply["saved"]["document"].as_str().unwrap();
    let open = run(
        "game",
        reply["saved"]["selection"].as_str().unwrap(),
        &editor,
        saved,
        false,
    );
    let title = open["result"]["properties"]["row"]["oneOf"][0]["title"]
        .as_str()
        .unwrap();
    assert!(
        title.contains(peer) && title.contains("核对电耗"),
        "{title}"
    );
    for (address, expected) in [(local, 70.), (orbital, 80.)] {
        let before = run("game", address, &[], source, false);
        for disabled in [false, true] {
            let after = run("game", address, &[], saved, disabled);
            let result = &after["result"]["result"];
            assert_eq!(before["result"]["result"]["status"], result["status"]);
            assert_eq!(
                before["result"]["result"]["report"]["supplies"],
                result["report"]["supplies"]
            );
            assert!((result["status"]["cost"].as_f64().unwrap() - expected).abs() < 1e-8);
        }
    }
}

/// Only ground purchases are available. A faster ground assembler exists,
/// but the end product cannot be fired from a cannon. A plan must ship
/// loose plates and actually assemble at the orbital outpost.
#[cfg(feature = "highs")]
#[test]
fn delivery_survives_planning_save_and_plugin_selection() {
    use metatorio_bundle::plugins::{Change, Manager};
    use metatorio_extensions::selection::CONFIG;
    use serde_json::json;
    const DIR: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/space-exploration"
    );
    let survey: Value = serde_json::from_str(include_str!(
        "../../../plugins/space-exploration/known.json"
    ))
    .unwrap();
    let item = |id: &str| json!({"Item":{"id":id,"quality":"normal"}});
    let orbit =
        json!({"kind":"custom","id":{"namespace":"space-exploration","revision":1,"id":"961"}});
    let document=json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories","inventory-sites","project-processes"]},
        "projects":[{"id":1, "settings":{"all_accessible":true,"solver":"highs","time_scale":"seconds"},
            "process_plans":{"space-exploration":{"revision":1,"input":{
                "survey":survey,"stations":[],"services":[{"id":1,"name":"轨道补给","cost":1,
                    "from":960,"to":961,"vehicle":{"type":"cannon","quality":"normal"}}]
            }}},
            "scopes":[{"id":2,"settings":{"planet":"nauvis"},"discover_sites":true,
                "strict_source":true,"strict_sink":true,
                "external_inputs":[
                    {"id":3,"flow":{"flow":item("iron-plate")},"penalty":1},
                    {"id":4,"flow":{"flow":item("se-delivery-cannon-capsule")},"penalty":1},
                    {"id":5,"flow":{"flow":"Electricity"},"penalty":1e-9}],
                "targets":[{"id":6,"flow":{"location":orbit,"flow":item("station-part")},"amount":1}]
            }]
        }]
    }).to_string();
    let proposed = |method| {
        offline::run(
            DIR,
            &[
                "game-edit",
                "factorio",
                "-",
                "--data",
                "tests/dump.json",
                "--capability",
                "plan",
                "--provider",
                method,
                "--input",
                "{}",
            ],
            Some(&document),
            &[],
        )
        .unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let change = |enabled| {
        let mut manager = Manager::open(dir.path()).unwrap();
        manager
            .change(Change::Builtin {
                id: "space-exploration".into(),
                enabled,
            })
            .unwrap()
            .file
    };
    let mut expected = None;
    for method in ["physical", "optimize"] {
        let planned = proposed(method);
        let saved = planned["saved"]["document"].as_str().unwrap();
        let solve = |enabled| {
            offline::run_configured(
                DIR,
                &["game", "factorio", "-", "--data", "tests/dump.json"],
                Some(saved),
                |cmd| {
                    cmd.env(CONFIG, change(enabled));
                },
            )
        };
        let rejected = solve(false).unwrap_err();
        assert_eq!(rejected["code"], "game-error");
        let result = solve(true).unwrap();
        let replay = &result["result"]["result"];
        let cost = replay["status"]["cost"].as_f64().unwrap();
        let report = &replay["report"];
        assert_eq!(report["boundary"][0]["resource"]["location"], orbit);
        assert_eq!(report["boundary"][0]["amount"], 1.);
        let purchased = |id: &str| {
            report["supplies"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["resource"]["flow"] == item(id))
                .unwrap()["amount"]
                .as_f64()
                .unwrap()
        };
        assert!((purchased("iron-plate") - 5.).abs() < 1e-8);
        assert!((purchased("se-delivery-cannon-capsule") - 0.2).abs() < 1e-8);
        // At normal speed it takes one full orbital assembler per unit/s.
        let machines = &replay["status"]["mechanics"];
        assert!(
            machines
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["location"] == orbit
                    && (row["amount"].as_f64().unwrap() - 1.).abs() < 1e-8)
        );
        let baseline = expected.get_or_insert(cost);
        assert!((*baseline - cost).abs() < 1e-8);
    }
}
