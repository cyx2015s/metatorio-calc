use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

#[path = "activities/project.rs"]
mod project;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/ore-washing/washing.json"
);
const INPUT: &str = include_str!("../../../example/extensions/ore-washing/washing.json");

fn run(args: &[&str], stdin: Option<&str>) -> Output {
    run_with_adapters(args, stdin, &[])
}

fn run_with_adapters(args: &[&str], stdin: Option<&str>, manifests: &[&str]) -> Output {
    let data = std::env::temp_dir().join(format!(
        "metatorio-offline-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut child = Command::new(env!("CARGO_BIN_EXE_metatorio-headless"))
        .arg("activities")
        .args(args)
        .env(
            "METATORIO_LUA_ADAPTERS",
            std::env::join_paths(manifests).unwrap(),
        )
        .env("HOME", &data)
        .env("APPDATA", &data)
        .env("XDG_DATA_HOME", &data)
        .env("METATORIO_MCP_PORT", "invalid-in-offline-mode")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(!data.exists(), "offline command created an app directory");
    output
}

fn success(args: &[&str], stdin: Option<&str>) -> Value {
    read_success(run(args, stdin))
}

fn read_success(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn failure(args: &[&str], stdin: Option<&str>) -> Value {
    read_failure(run(args, stdin))
}

fn read_failure(output: Output) -> Value {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let errors = std::str::from_utf8(&output.stderr).unwrap();
    serde_json::from_str(errors.lines().last().unwrap()).unwrap()
}

#[test]
fn registered_native_loader_replays_the_portable_catalogue_without_fallback() {
    let list = success(&["--list-loaders"], None);
    assert_eq!(list[0]["id"], "catalog");
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|loader| loader["id"] == "foundry")
    );
    let project = include_str!("../../metatorio-foundry/fixtures/brass.json");
    let foundry = list
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "foundry")
        .unwrap();
    assert_eq!(foundry["example"]["document"], project);
    assert_eq!(
        list[0]["example"]["document"],
        include_str!("../../../example/extensions/ore-washing/washing.json")
    );
    let catalog = include_str!("../../metatorio-foundry/fixtures/brass.activities.json");
    assert_eq!(
        success(&["-", "--loader", "foundry", "--preview"], Some(project)),
        success(&["-", "--preview"], Some(catalog))
    );
    assert_eq!(
        failure(&["-", "--loader", "missing"], Some(catalog))["code"],
        "unknown-loader"
    );
    assert_eq!(
        failure(&["-", "--loader", "foundry"], Some(project))["code"],
        "approximation-not-authorized"
    );
    assert_eq!(
        failure(&["-", "--preview"], Some(project))["code"],
        "invalid-json"
    );
    let solved = success(
        &["-", "--loader", "foundry", "--allow-approximate"],
        Some(project),
    );
    assert!(
        (solved["cost"].as_f64().unwrap() - 625.).abs() < 1e-5,
        "{solved}"
    );
}

#[test]
fn native_edits_recompile_atomically_and_print_only_the_new_model() {
    let project = include_str!("../../metatorio-foundry/fixtures/brass.json");
    let model = |tail: &[&str]| {
        success(
            &[&["-", "--loader", "foundry"][..], tail].concat(),
            Some(project),
        )
    };
    let fields = model(&["--fields"]);
    let fields = fields.as_array().unwrap();
    assert!(fields.iter().any(|f| f["id"] == "capacity/mill"
        && f["value"].as_str().unwrap().parse::<f64>().unwrap() == 1000.));
    assert!(fields.iter().any(|f| f["id"] == "machine"));
    let modified = model(&["--set", "capacity/mill=750", "--set", "machine=mixer@1"]);
    assert_eq!(modified["networks"][0]["capacity"].as_f64(), Some(750.));
    assert_eq!(modified["selected_machine"], "mixer@1");
    assert_eq!(
        modified["machines"][0]["footprint"]["north_inputs"],
        serde_json::json!([0, 4])
    );
    let new_file = modified.to_string();
    let solved = success(
        &["-", "--loader", "foundry", "--allow-approximate"],
        Some(&new_file),
    );
    assert!((solved["cost"].as_f64().unwrap() - 750.).abs() < 1e-5);
    let exported = success(
        &[
            "-",
            "--loader",
            "foundry",
            "--allow-approximate",
            "--export",
        ],
        Some(&new_file),
    );
    assert_eq!(exported["cost"], solved["cost"]);
    assert_eq!(exported["selected_machine"], "mixer@1");
    assert_eq!(exported["equipment"].as_array().unwrap().len(), 1);
    assert_eq!(
        exported["equipment"][0]["exterior_tiles"][0],
        serde_json::json!([0, -1])
    );
    assert_eq!(
        exported["recipe"]["installed_tool"],
        modified["recipe"]["installed_tool"]
    );
    assert_eq!(exported["stress"][0]["network"]["capacity"], 750.);
    let attached = success(
        &[
            "-",
            "--loader",
            "foundry",
            "--allow-approximate",
            "--export=attached",
        ],
        Some(&new_file),
    );
    assert_eq!(attached["export"]["status"], "ready");
    assert_eq!(
        serde_json::from_str::<Value>(attached["export"]["json"].as_str().unwrap()).unwrap(),
        exported
    );
    assert_eq!(
        failure(&["-", "--loader", "foundry", "--export"], Some(&new_file))["code"],
        "approximation-not-authorized"
    );
    assert_eq!(
        failure(&["-", "--export"], Some(INPUT))["code"],
        "export-unavailable"
    );
    let reset = success(
        &["-", "--loader", "foundry", "--set", "machine="],
        Some(&new_file),
    );
    assert!(reset["selected_machine"].is_null());
    for change in [
        "target=1e-400",
        "missing=3",
        "capacity/mill=900",
        "machine=nonexistent",
        "machine",
    ] {
        let result = failure(
            &[
                "-",
                "--loader",
                "foundry",
                "--set",
                "capacity/mill=750",
                "--set",
                change,
            ],
            Some(project),
        );
        assert!(result["code"].is_string(), "{result}");
    }
    let conflict = run(&["-", "--set", "target=10", "--preview"], None);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(model(&["--fields"]).as_array().unwrap() == fields);
}

#[test]
fn file_and_stdin_preview_return_the_same_json() {
    let file = success(&[FIXTURE, "--preview"], None);
    assert_eq!(file["status"], "preview");
    assert_eq!(file, success(&["-", "--preview"], Some(INPUT)));
    assert_eq!(file["rows"][4]["id"], "drive");
}

#[test]
fn rejects_invalid_data_and_conflicting_methods() {
    assert_eq!(failure(&["-"], Some("return {}"))["code"], "invalid-json");
    assert_eq!(
        failure(&["missing-activity-catalog.json"], None)["code"],
        "input-error"
    );
    let conflicting = run(&[FIXTURE, "--preview", "--column-generation"], None);
    assert_eq!(conflicting.status.code(), Some(2));
    assert!(conflicting.stdout.is_empty());
}

#[test]
fn approximation_requires_opt_in_and_keeps_the_explanation() {
    let approx = INPUT.replace("\"exact\"", "\"approximate\"");
    let error = failure(&["-"], Some(&approx));
    assert_eq!(error["code"], "approximation-not-authorized");
    assert_eq!(error["model"]["fidelity"], "approximate");
    #[cfg(any(
        feature = "highs",
        feature = "microlp",
        feature = "clarabel",
        feature = "soplex"
    ))]
    {
        let solved = success(&["-", "--allow-approximate"], Some(&approx));
        assert_eq!(solved["status"], "solved");
        assert_eq!(solved["model"], error["model"]);
        assert_eq!(solved["method"], "full");
        assert!((solved["cost"].as_f64().unwrap() - 35.).abs() < 1e-6);
    }
}

#[cfg(feature = "highs")]
#[test]
fn generation_matches_full_solution_and_rejects_insufficient_capacity() {
    let full = success(&[FIXTURE, "--solver", "highs"], None);
    let generated = success(&["-", "--column-generation"], Some(INPUT));
    assert_eq!(generated["method"], "column-generation");
    assert_eq!(generated["solver"], "highs");
    assert!(generated["pricing_passes"].as_u64().unwrap() > 0);
    assert_eq!(generated["cost"], 35.);
    assert_eq!(generated["activities"], full["activities"]);
    assert_eq!(generated["rows"], full["rows"]);
    let mut constrained: Value = serde_json::from_str(INPUT).unwrap();
    constrained["rows"][4]["bound"]["at-most"] = 5.into();
    let input = constrained.to_string();
    for arg in ["--column-generation", "--solver=highs"] {
        assert_eq!(failure(&["-", arg], Some(&input))["code"], "infeasible");
    }
}

#[cfg(feature = "highs")]
#[test]
#[ignore = "requires Lua 5.2+ on PATH"]
fn external_lua_matches_fixture_and_changes_water_demand() {
    let script = std::path::Path::new(FIXTURE).with_extension("lua");
    for (args, cost) in [(vec![], 35.), (vec!["9", "0.5"], 35.5)] {
        let generated = Command::new("lua")
            .arg(&script)
            .args(&args)
            .output()
            .unwrap();
        assert!(generated.status.success(), "{generated:?}");
        let input = String::from_utf8(generated.stdout).unwrap();
        if args.is_empty() {
            let checked_in: Value = serde_json::from_str(INPUT).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&input).unwrap(), checked_in);
        }
        let report = success(&["-", "--column-generation"], Some(&input));
        assert!((report["cost"].as_f64().unwrap() - cost).abs() < 1e-8);
    }
}

#[test]
fn local_lua_package_is_opt_in_and_a_bad_registration_never_publishes_a_partial_list() {
    let manifest = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/twin-mill/adapter.json"
    );
    let order = include_str!("../../../example/extensions/twin-mill/order.json");
    let args = &["-", "--loader", "twin-mill", "--preview"];
    assert_eq!(failure(args, Some(order))["code"], "unknown-loader");
    // A document cannot provide an installation path.
    assert_eq!(
        failure(
            args,
            Some(&serde_json::json!({"script":manifest}).to_string())
        )["code"],
        "unknown-loader"
    );
    for paths in [vec![manifest, manifest], vec!["adapter.json"]] {
        let out = run_with_adapters(&["--list-loaders"], None, &paths);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("extension-error"));
    }
    let out = run_with_adapters(&["--list-loaders"], None, &[manifest]);
    assert!(out.status.success(), "{out:?}");
    let list: Value = serde_json::from_slice(&out.stdout).unwrap();
    let descriptor = list.as_array().unwrap().last().unwrap();
    assert_eq!(descriptor["id"], "twin-mill");
    assert_eq!(descriptor["example"]["document"], order);
    assert_eq!(descriptor["editable"], true);
    let apply = run_with_adapters(
        &[
            "-",
            "--loader",
            "twin-mill",
            "--set",
            "/mills/wet/grid=blue",
        ],
        Some(order),
        &[manifest],
    );
    assert!(apply.status.success(), "{apply:?}");
    let text = std::str::from_utf8(&apply.stdout).unwrap();
    assert!(text.ends_with('}'), "the CLI must not append a line ending");
    let edited: Value = serde_json::from_str(text).unwrap();
    assert_eq!(edited["mills"]["wet"]["grid"], "blue");
    assert_eq!(edited["notes"]["batches"], serde_json::json!([]));
    let out = run_with_adapters(args, Some(text), &[manifest]);
    assert!(out.status.success(), "{out:?}");
    let preview: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(preview["activities"][2]["terms"][2]["row"], "grid/blue");
    #[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
    {
        let out = run_with_adapters(
            &["-", "--loader", "twin-mill", "--export"],
            Some(text),
            &[manifest],
        );
        assert!(out.status.success(), "{out:?}");
        let export: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!((export["points"].as_f64().unwrap() - 26.).abs() < 1e-7);
        assert_eq!(export["machines"][1]["grid"], "blue");
        assert_eq!(export["notes"], edited["notes"]);
    }
}

#[test]
fn freeze_keeps_even_unused_candidates_and_consent_after_the_loader_is_removed() {
    let manifest = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../example/extensions/twin-mill/adapter.json"
    );
    let mut order: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/twin-mill/order.json"
    ))
    .unwrap();
    order["treatment"] = "recover".into();
    order["mills"]["wet"]["grid"] = "blue".into();
    let order = order.to_string();
    let output = run_with_adapters(
        &["-", "--loader", "twin-mill", "--freeze"],
        Some(&order),
        &[manifest],
    );
    assert!(output.status.success(), "{output:?}");
    let file = std::str::from_utf8(&output.stdout).unwrap();
    let frozen: Value = serde_json::from_str(file).unwrap();
    let preview = success(&["-", "--preview"], Some(file));
    for key in ["version", "model", "rows", "activities"] {
        assert_eq!(frozen[key], preview[key]);
    }
    assert_eq!(frozen.as_object().unwrap().len(), 4);
    assert_eq!(frozen["activities"].as_array().unwrap().len(), 3);
    assert_eq!(
        failure(&["-"], Some(file))["code"],
        "approximation-not-authorized"
    );
    #[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
    {
        let solved = success(&["-", "--allow-approximate"], Some(file));
        assert!((solved["cost"].as_f64().unwrap() - 24.).abs() < 1e-7);
        assert_eq!(solved["activities"].as_array().unwrap().len(), 2);
        assert_eq!(
            failure(&["-", "--allow-approximate", "--export"], Some(file))["code"],
            "export-unavailable"
        );
    }
}

#[test]
fn expected_revision_spans_cli_processes_and_rejects_a_changed_matrix() {
    let preview = success(&["-", "--preview"], Some(INPUT));
    let revision = preview["revision"].as_str().unwrap();
    assert_eq!(revision.len(), 32);
    let changed = INPUT.replace("\"at-most\":9", "\"at-most\":16");
    assert_ne!(INPUT, changed);
    let args = ["-", "--expect-revision", revision];
    assert_eq!(failure(&args, Some(&changed))["code"], "stale-preview");
    assert_eq!(
        failure(
            &["-", "--freeze", "--expect-revision", revision],
            Some(&changed)
        )["code"],
        "stale-preview"
    );
    if !preview["available_solvers"].as_array().unwrap().is_empty() {
        assert_eq!(success(&args, Some(INPUT))["revision"], revision);
    }
}
