//! The full host embeds the SDK commands alongside update, MCP and offline
//! modes. Exercise the real binary, including local policy and file handling.
#[path = "support/offline.rs"]
mod offline;

use serde_json::Value;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../metatorio-foundry/fixtures");
const ORDER: &str = "brass-oriented.json";
const ACCEPT: &str = r#"{"allow_approximate":true}"#;

fn configured(args: &[&str], policy: &str) -> Result<Value, Value> {
    offline::run_configured(DIR, args, None, |command| {
        command.env(metatorio_games::PROVIDERS, policy);
    })
}

#[test]
fn discovery_and_explicit_call_obey_the_same_local_policy() {
    let off = "foundry/export=-";
    let list = configured(&["games"], off).unwrap();
    let games = list["games"].as_array().unwrap();
    assert!(games.iter().any(|g| g["id"] == "factorio"));
    let foundry = games.iter().find(|g| g["id"] == "foundry").unwrap();
    let export = foundry["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "export")
        .unwrap();
    assert!(export["default_provider"].is_null());
    let reason = export["unavailable"].as_str().unwrap();
    let call = [
        "game",
        "foundry",
        ORDER,
        "--capability",
        "export",
        "--provider",
        "equipment",
        "--input",
        ACCEPT,
    ];
    let error = configured(&call, off).unwrap_err();
    assert_eq!(error["code"], "game-error");
    assert!(
        error["message"].as_str().unwrap().contains(reason),
        "{error}"
    );
}

#[test]
fn selected_starters_survive_both_document_and_activity_entry_points() {
    let install = |command: &mut std::process::Command| {
        command.env(
            "METATORIO_LUA_ADAPTERS",
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../example/extensions/twin-mill/adapter.json"),
        );
    };
    let configured = |args: &[&str], source: &str| {
        offline::run_configured(DIR, args, Some(source), install).unwrap()
    };
    let starter =
        |args: &[&str]| String::from_utf8(offline::raw(DIR, args, None, install).unwrap()).unwrap();
    let selection = r#"{"loader":"twin-mill"}"#;
    let order = starter(&["game-example", "catalog", "--selection", selection]);
    assert_eq!(
        order,
        include_str!("../../../example/extensions/twin-mill/order.json")
    );
    let native = configured(
        &[
            "game",
            "catalog",
            "-",
            "--selection",
            selection,
            "--capability",
            "preview",
        ],
        &order,
    );
    let other = configured(
        &["activities", "-", "--loader", "twin-mill", "--preview"],
        &order,
    );
    assert!(other["revision"].is_string());
    assert_eq!(native["result"]["revision"], other["revision"]);
    let brass = starter(&["game-example", "foundry"]);
    let solved = configured(&["game", "foundry", "-", "--input", ACCEPT], &brass);
    let other = configured(
        &[
            "activities",
            "-",
            "--loader",
            "foundry",
            "--allow-approximate",
        ],
        &brass,
    );
    let cost = other["cost"].as_f64().unwrap();
    assert!((cost - 625.).abs() < 1e-6);
    assert!((solved["result"]["answer"]["cost"].as_f64().unwrap() - cost).abs() < 1e-6);
}

#[test]
fn configuration_is_checked_before_reading_files() {
    let bad = "foundry/export=equipment,foundry/export=-";
    let list = configured(&["games"], bad).unwrap_err();
    let missing = ["game", "foundry", "missing-order.json"];
    let config = configured(&missing, bad).unwrap_err();
    assert_eq!(config["code"], "configuration");
    assert_eq!(config["message"], list["error"]);
    assert!(list["error"].as_str().unwrap().contains("foundry/export"));
    assert_eq!(
        offline::run(DIR, &missing, None, &[]).unwrap_err()["code"],
        "input-error"
    );
}

#[test]
fn a_positional_boolean_is_not_authorization() {
    for extra in [
        ["--input", "[true,null]"],
        ["--selection", "[]"],
        [
            "--input",
            r#"{"allow_approximate":false,"allow_approximate":true}"#,
        ],
    ] {
        let mut args = vec!["game", "foundry", ORDER];
        if extra[0] == "--selection" {
            args.extend(["--input", ACCEPT]);
        }
        args.extend(extra);
        let error = configured(&args, "").unwrap_err();
        assert_eq!(error["code"], "game-error");
    }
}

#[test]
fn game_copy_is_available_without_an_editor_or_permission_to_solve() {
    let off = "foundry/parameters=-,foundry/export=-";
    let saved = configured(&["game-copy", "foundry", ORDER], off).unwrap();
    assert_eq!(saved["selection"], "{}");
    assert_eq!(saved["warnings"], serde_json::json!([]));
    let order: Value = serde_json::from_str(saved["document"].as_str().unwrap()).unwrap();
    assert_eq!(order["machines"][0]["footprint"]["orientation"], "north");
    let reopened = offline::run_configured(
        DIR,
        &[
            "game-copy",
            "foundry",
            "-",
            "--selection",
            saved["selection"].as_str().unwrap(),
        ],
        Some(saved["document"].as_str().unwrap()),
        |command| {
            command.env(metatorio_games::PROVIDERS, off);
        },
    )
    .unwrap();
    assert_eq!(reopened, saved);
    for extra in [["--selection", "[]"], ["--data", ORDER]] {
        let mut invalid = vec!["game-copy", "foundry", ORDER];
        invalid.extend(extra);
        assert_eq!(configured(&invalid, off).unwrap_err()["code"], "game-error");
    }
}

#[test]
fn game_copy_returns_import_warnings_and_the_selection_for_the_saved_file() {
    use serde_json::json;
    const PURCHASES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/purchases"
    );
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/purchases/sample.metatorio"
    ))
    .unwrap();
    source["schema_version"] = json!({"game":"factorio","requires":["extension-records"]});
    source["projects"][0]["id"] = json!(u64::MAX);
    source["projects"][0]["factories"][0]["id"] = json!(u64::MAX - 1);
    // A migration in a different project must survive export and be disclosed.
    source["projects"].as_array_mut().unwrap().push(json!({
        "id":50, "name":"spare", "context_id":"offline",
        "factories":[{"id":51, "name":"spare", "external_inputs":[
            {"id":53, "flow":"Electricity", "penalty":9},
            {"id":54, "flow":"Electricity", "penalty":17}
        ]}]
    }));
    let copy = |text: &str, selection: &str| {
        offline::run(
            PURCHASES,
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
    let old = json!({"project": u64::MAX, "scope":{"factory":u64::MAX-1}});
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
    assert_eq!(new["scope"]["factory"], projects[0]["factories"][0]["id"]);
    let inputs = projects[1]["factories"][0]["external_inputs"]
        .as_array()
        .unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0]["id"], 53);
    assert_eq!(inputs[0]["penalty"], 17.);
    let reopened = copy(document, selection);
    assert_eq!(reopened["selection"], selection);
    assert_eq!(reopened["warnings"], json!([]));
}

#[test]
fn game_edit_returns_a_reopenable_native_copy_even_for_a_no_op() {
    let off = "foundry/export=-";
    let form = ["game", "foundry", ORDER, "--capability", "parameters"];
    let orientation = "orientation/mixer@1";
    let schema = configured(&form, off).unwrap();
    assert_eq!(
        schema["result"]["properties"][orientation]["default"],
        "north"
    );
    let turn = r#"{"orientation/mixer@1":"mirror-east"}"#;
    let mut args = form.to_vec();
    args.extend(["--input", turn]);
    // Reading an editor schema never interprets its input as an edit.
    assert_eq!(configured(&args, off).unwrap_err()["code"], "game-error");

    // Rotation changes the native order without changing any LP coefficient.
    // Use a private copy so a write regression can't overwrite the fixture.
    let dir = std::env::temp_dir().join(format!("metatorio-edit-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join(ORDER);
    let original = include_bytes!("../../metatorio-foundry/fixtures/brass-oriented.json");
    std::fs::write(&path, original).unwrap();
    args[0] = "game-edit";
    let result = offline::run_configured(dir.to_str().unwrap(), &args, None, |command| {
        command.env(metatorio_games::PROVIDERS, off);
    });
    assert_eq!(std::fs::read(&path).unwrap().as_slice(), original);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
    let reply = result.unwrap();
    assert_eq!(reply["game"], "foundry");
    assert_eq!(reply["capability"], "parameters");
    assert_eq!(reply["provider"], "standard");
    assert_eq!(reply["changed"], true);
    let saved = &reply["saved"];
    assert_eq!(saved["warnings"], serde_json::json!([]));
    assert_eq!(saved["selection"], "{}");
    let text = saved["document"].as_str().unwrap();
    let project: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        project["machines"][0]["footprint"]["orientation"],
        "mirror-east"
    );
    assert_eq!(project["machines"][1]["footprint"]["orientation"], "east");

    let second = offline::run(
        DIR,
        &[
            "game-edit",
            "foundry",
            "-",
            "--capability",
            "parameters",
            "--provider",
            "standard",
            "--selection",
            saved["selection"].as_str().unwrap(),
            "--input",
            r#"{"target":"100.0","orientation/mixer@1":"mirror-east"}"#,
        ],
        Some(text),
        &[],
    )
    .unwrap();
    assert_eq!(second["provider"], "standard");
    assert_eq!(second["changed"], false);
    assert_eq!(second["saved"], *saved);
}

#[test]
fn game_edit_checks_the_installed_editor_before_reading_input() {
    let args = |game, provider| {
        [
            "game-edit",
            game,
            "missing-order.json",
            "--capability",
            "parameters",
            "--provider",
            provider,
            "--input",
            "{}",
        ]
    };
    let read_only = [
        "game-edit",
        "foundry",
        "missing.json",
        "--capability",
        "export",
        "--input",
        "{}",
    ];
    let error = configured(&read_only, "").unwrap_err();
    assert!(error["message"].as_str().unwrap().contains("不支持编辑"));
    let valid = args("foundry", "standard");
    let disabled = configured(&valid, "foundry/parameters=-").unwrap_err();
    assert_eq!(disabled["code"], "game-error");
    assert!(disabled["message"].as_str().unwrap().contains("已禁用"));
    for invalid in [args("unknown", "standard"), args("foundry", "unknown")] {
        assert_eq!(configured(&invalid, "").unwrap_err()["code"], "game-error");
    }
    assert_eq!(configured(&valid, "").unwrap_err()["code"], "input-error");
    assert_eq!(
        configured(&valid, "foundry/parameters=unknown").unwrap_err()["code"],
        "configuration"
    );
}

#[test]
fn game_edit_rejects_read_only_services_and_invalid_changes_without_partial_output() {
    let args = |capability, input| {
        [
            "game-edit",
            "foundry",
            ORDER,
            "--capability",
            capability,
            "--input",
            input,
        ]
    };
    let error = configured(&args("export", "{}"), "").unwrap_err();
    assert_eq!(error["code"], "game-error");
    assert!(error["message"].as_str().unwrap().contains("不支持编辑"));
    for input in [
        r#"{"target":"80","target":"100"}"#,
        r#"{"target":"80","machine":"cold"}"#,
        r#"{"target":"80","unknown":"2"}"#,
        r#"{"target":100}"#,
        r#"{"target":"1e-400"}"#,
    ] {
        let error = configured(&args("parameters", input), "").unwrap_err();
        assert_eq!(error["code"], "game-error", "{input}");
    }
    for extra in [["--selection", "[]"], ["--data", ORDER]] {
        let mut invalid = args("parameters", "{}").to_vec();
        invalid.extend(extra);
        assert_eq!(configured(&invalid, "").unwrap_err()["code"], "game-error");
    }
}

#[cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]
#[test]
fn a_basic_solve_accepts_a_file_or_stdin_even_with_export_disabled() {
    let text = include_str!("../../metatorio-foundry/fixtures/brass-oriented.json");
    let args = ["game", "foundry", ORDER, "--input", ACCEPT];
    let file = configured(&args, "foundry/export=-").unwrap();
    let stdin = offline::run(
        DIR,
        &["game", "foundry", "-", "--input", ACCEPT],
        Some(text),
        &[],
    )
    .unwrap();
    assert_eq!(file, stdin);
    assert!(file["provider"].is_null());
    assert!((file["result"]["answer"]["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
    let denied = configured(&args[..3], "").unwrap_err();
    assert_eq!(denied["code"], "game-error");
    assert!(
        denied["message"]
            .as_str()
            .unwrap()
            .contains("approximation-not-authorized")
    );
    let export = configured(
        &[
            "game",
            "foundry",
            ORDER,
            "--capability",
            "export",
            "--input",
            ACCEPT,
        ],
        "",
    )
    .unwrap();
    assert_eq!(export["provider"], "equipment");
}

#[cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]
mod factorio {
    use super::*;
    const PURCHASES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/purchases"
    );
    fn solve(selection: &str, source: Option<&str>) -> Result<Value, Value> {
        offline::run(
            PURCHASES,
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
    fn selection_and_data_are_forwarded_without_normalizing_duplicate_keys() {
        for (selection, expected) in [
            (r#"{"project":1,"scope":{"factory":2}}"#, 14.),
            (r#"{"scope":{"universe":5}}"#, 117.),
        ] {
            let reply = solve(selection, None).unwrap();
            let status = &reply["result"]["result"]["status"];
            assert_eq!(status["status"], "solved", "{reply}");
            let cost = status["cost"].as_f64().unwrap();
            assert!((cost - expected).abs() < 1e-6, "{reply}");
        }
        for bad in [
            r#"{"scope":{"factory":2},"scope":{"universe":5}}"#,
            r#"[1,{"factory":2}]"#,
        ] {
            assert_eq!(solve(bad, None).unwrap_err()["code"], "game-error");
        }
    }

    #[test]
    fn adjacent_file_ids_above_i64_are_resolved_before_import_remaps_them() {
        let mut file: Value = serde_json::from_str(include_str!(
            "../../../example/extensions/purchases/sample.metatorio"
        ))
        .unwrap();
        let project = &mut file["projects"][0];
        project["id"] = u64::MAX.into();
        let factories = project["factories"].as_array_mut().unwrap();
        factories[0]["id"] = (u64::MAX - 1).into();
        let mut other = factories[0].clone();
        other["id"] = (u64::MAX - 2).into();
        other["targets"][0]["id"] = 12.into();
        other["external_inputs"][0]["id"] = 13.into();
        other["external_inputs"][0]["penalty"] = 9.into();
        factories.push(other);
        let source = file.to_string();
        for (factory, cost) in [(u64::MAX - 1, 14.), (u64::MAX - 2, 18.)] {
            let choice = serde_json::json!({"project": u64::MAX,"scope":{"factory":factory}});
            let reply = solve(&choice.to_string(), Some(&source)).unwrap();
            let game = &reply["result"];
            assert_eq!(game["scope"]["factory"], game["result"]["factory"]);
            assert!(game["scope"]["factory"].as_u64().unwrap() < 1 << 53);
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
    let local = r#"{"project":1,"scope":{"factory":2}}"#;
    let orbital = r#"{"project":1,"scope":{"universe":7}}"#;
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
    let peer = "project/1/universe/7/row/8";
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
