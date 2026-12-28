//! Producer half of the shared vector consumed by metatorio-headless.

use ecs_app::App;
use metatorio_activity_io::{
    Mode,
    loaders::{self, DEFAULT_ID, Loaders},
};
use metatorio_foundry::{LOADER_ID, Project, install};
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const BRASS: &str = include_str!("../fixtures/brass.json");
const CATALOG: &str = include_str!("../fixtures/brass.activities.json");

#[test]
fn command_exports_the_portable_brass_catalog() {
    let output = Command::new(env!("CARGO_BIN_EXE_metatorio-foundry"))
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/brass.json"))
        .arg("catalog")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    let expected: Value = serde_json::from_str(CATALOG).unwrap();
    assert_eq!(actual, expected);
    assert!(serde_json::from_value::<Project>(actual).is_err());
}

#[test]
fn stdin_and_loader_share_the_native_compiler_and_assumptions() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_metatorio-foundry"))
        .args(["-", "catalog"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = format!("\u{feff}{BRASS}");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let exported = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&exported).unwrap(),
        serde_json::from_str::<Value>(CATALOG).unwrap()
    );

    let app = App::new()
        .add(install)
        .add(loaders::install)
        .try_finish(|slots| {
            metatorio_games::Games::assemble(slots)?.bind_adapters(slots)?;
            Loaders::assemble(slots)
        })
        .unwrap();
    let descriptors = app.descriptors();
    assert_eq!(
        descriptors
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
        [DEFAULT_ID, LOADER_ID]
    );
    let run = |id, data: &str, mode, allow| {
        app.evaluate(id, data.to_owned(), mode, allow)
            .map(|r| serde_json::to_value(r).unwrap())
    };
    let preview = run(LOADER_ID, &input, Mode::Preview, false).unwrap();
    assert_eq!(preview["model"]["fidelity"], "approximate");
    assert_eq!(preview["model"]["assumptions"].as_array().unwrap().len(), 3);
    assert_eq!(
        preview,
        run(DEFAULT_ID, &exported, Mode::Preview, false).unwrap()
    );
    for mode in [Mode::Full(None), Mode::ColumnGeneration] {
        assert_eq!(
            run(LOADER_ID, BRASS, mode, false).unwrap_err().code,
            "approximation-not-authorized"
        );
    }
    let solved = run(LOADER_ID, BRASS, Mode::Full(None), true).unwrap();
    assert!((solved["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
    assert_eq!(
        solved,
        run(DEFAULT_ID, &exported, Mode::Full(None), true).unwrap()
    );
    #[cfg(feature = "highs")]
    {
        let cg = run(LOADER_ID, BRASS, Mode::ColumnGeneration, true).unwrap();
        assert!((cg["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
        assert_eq!(
            cg,
            run(DEFAULT_ID, &exported, Mode::ColumnGeneration, true).unwrap()
        );
    }
    if !metatorio_solver::LpSolver::Highs.is_available() {
        assert_eq!(
            run(LOADER_ID, BRASS, Mode::ColumnGeneration, true)
                .unwrap_err()
                .code,
            "backend-unavailable"
        );
    }
}

#[test]
fn loader_selection_is_explicit_and_rereads_native_rules() {
    let app = App::new()
        .add(loaders::install)
        .try_finish(Loaders::assemble)
        .unwrap();
    assert_eq!(
        app.evaluate(LOADER_ID, CATALOG.into(), Mode::Preview, true)
            .unwrap_err()
            .code,
        "unknown-loader"
    );
    let app = App::new()
        .add(loaders::install)
        .add(install)
        .try_finish(|slots| {
            metatorio_games::Games::assemble(slots)?.bind_adapters(slots)?;
            Loaders::assemble(slots)
        })
        .unwrap();
    let error = |id, text: &str| {
        app.evaluate(id, text.into(), Mode::Full(None), true)
            .unwrap_err()
            .code
    };
    assert_eq!(error(DEFAULT_ID, BRASS), "invalid-json");
    assert_eq!(error(LOADER_ID, CATALOG), "invalid-json");
    assert_eq!(
        error(
            LOADER_ID,
            &BRASS.replace("\"version\": 1", "\"version\": 2")
        ),
        "unsupported-version"
    );
    assert_eq!(
        error(
            LOADER_ID,
            &BRASS.replace(
                "\"selected_machine\": null",
                "\"selected_machine\": \"cold\""
            )
        ),
        "invalid-model"
    );
    assert_eq!(
        error(
            LOADER_ID,
            &BRASS.replace("\"capacity\": 1000", "\"capacity\": 749")
        ),
        "infeasible"
    );
    assert_eq!(
        error(
            LOADER_ID,
            &BRASS.replacen("\"stress\": 1,", "\"stress\": 1e-400,", 1)
        ),
        "invalid-json"
    );
}

fn catalog(p: &Project) -> Value {
    serde_json::to_value(p.compile().unwrap().catalog().unwrap()).unwrap()
}

#[test]
fn native_input_must_not_drop_a_nonzero_load_before_export() {
    // Quantizing 1e-400 to zero would permit a mixer on an idle network.
    let input = BRASS.replace("\"capacity\": 1000", "\"capacity\": 0");
    for (token, allowed) in [("1e-400", false), ("-1e-400", false), ("0e-400", true)] {
        let data = input.replacen("\"stress\": 1,", &format!("\"stress\": {token},"), 1);
        assert_ne!(data, input);
        assert_eq!(serde_json::from_str::<Project>(&data).is_ok(), allowed);
        assert_eq!(
            serde_json::from_reader::<_, Project>(data.as_bytes()).is_ok(),
            allowed
        );
    }
    let parsed = serde_json::from_str(BRASS).unwrap();
    let p: Project = serde_json::from_value(parsed).unwrap();
    assert_eq!(catalog(&p), catalog(&serde_json::from_str(BRASS).unwrap()));
}

#[test]
fn native_keys_survive_reordering_and_do_not_alias_across_fields() {
    let mut p: Project = serde_json::from_str(BRASS).unwrap();
    // Both names would become "矿@区@A@1" if the fields were joined with @.
    for (i, (id, variant)) in [("矿@区@A", "1"), ("矿@区", "A@1")].into_iter().enumerate() {
        let item = &mut p.recipe.inputs[i].item;
        item.id = id.into();
        item.variant = variant.into();
        p.supplies[i].item = item.clone();
    }
    p.machines[0].id = "混料器@@1".into();
    p.selected_machine = Some(p.machines[0].id.clone());
    let original = catalog(&p);
    p.machines.reverse();
    p.supplies.reverse();
    let mut refreshed = catalog(&p);
    assert_eq!(refreshed["rows"], original["rows"]);
    let columns = refreshed["activities"].as_array_mut().unwrap();
    columns[1..].reverse();
    assert_eq!(*columns, *original["activities"].as_array().unwrap());
    assert_eq!(columns.len(), 4);
    assert_eq!(columns[0]["id"], json!(["mix", "混料器@@1"]).to_string());
    for (i, input) in p.recipe.inputs.iter().enumerate() {
        let item = &input.item;
        let row = json!(["material", item.id, item.variant]).to_string();
        assert_eq!(columns[0]["terms"][i]["row"], row);
        assert_eq!(columns[i + 1]["terms"][0]["row"], row);
        assert_eq!(
            columns[i + 1]["id"],
            json!(["import", item.id, item.variant]).to_string()
        );
    }
    // A refresh also has to change bounds and eligibility.
    p.networks[0].capacity = 749.;
    let updated = catalog(&p);
    let stress_id = json!(["stress", "mill"]).to_string();
    let row = updated["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == stress_id)
        .unwrap();
    assert_eq!(row["bound"]["at-most"], 749.);
    p.machines.last_mut().unwrap().heat_modes.clear();
    assert!(p.compile().unwrap_err().contains("unsupported heat"));
}
