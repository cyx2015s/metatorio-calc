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
