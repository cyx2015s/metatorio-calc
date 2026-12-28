use ecs_app::App;
use metatorio_activity_io::{
    Mode, NativeExport,
    editor::Change,
    loaders::{self, Loaders},
};
use metatorio_foundry::{LOADER_ID, Project, install};
use serde_json::{Value, json};

const BRASS: &str = include_str!("../fixtures/brass.json");
const ORIENTED: &str = include_str!("../fixtures/brass-oriented.json");

fn app() -> Loaders {
    App::new()
        .add(install)
        .add(loaders::install)
        .try_finish(|slots| {
            metatorio_games::Games::assemble(slots)?.bind_adapters(slots)?;
            Loaders::assemble(slots)
        })
        .unwrap()
}

fn change(id: &str, value: &str) -> Change {
    Change {
        id: id.into(),
        value: value.into(),
    }
}

#[test]
fn read_only_form_uses_native_network_order_and_eligible_machines() {
    let app = app();
    assert_eq!(
        app.descriptors()
            .iter()
            .map(|d| d.editable)
            .collect::<Vec<_>>(),
        [false, true]
    );
    let input = format!("\u{feff}{BRASS}");
    let form = app.configure(LOADER_ID, input, vec![]).unwrap();
    let fields = &form.fields;
    assert_eq!(
        fields
            .iter()
            .map(|f| (f.id.as_str(), f.value.as_str()))
            .collect::<Vec<_>>(),
        [
            ("target", "100"),
            ("capacity/mill", "1000"),
            ("capacity/aux", "5000"),
            ("machine", "")
        ]
    );
    let wire = serde_json::to_value(form).unwrap();
    assert_eq!(wire.get("document"), Some(&Value::Null));
    assert_eq!(wire.get("preview"), Some(&Value::Null));
    assert_eq!(
        wire["fields"][0]["kind"],
        json!({"number":{"unit":"items/s"}})
    );
    assert_eq!(wire["fields"][1]["kind"], json!({"number":{"unit":"SU"}}));
    let choices = wire["fields"][3]["kind"]["choice"]["options"]
        .as_array()
        .unwrap();
    assert_eq!(
        choices
            .iter()
            .map(|c| c["value"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["", "mixer@1", "mixer@2", "mixer@3"]
    );
}

#[test]
fn opt_in_layout_changes_the_equipment_export_without_changing_the_program() {
    let app = app();
    let form = app.configure(LOADER_ID, ORIENTED.into(), vec![]).unwrap();
    assert_eq!(form.fields.len(), 6);
    let selected = form.fields[4..]
        .iter()
        .map(|f| (f.id.as_str(), f.value.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        selected,
        [
            ("orientation/mixer@1", "north"),
            ("orientation/mixer@2", "east")
        ]
    );
    let options = serde_json::to_value(&form.fields[4].kind).unwrap();
    assert_eq!(options["choice"]["options"].as_array().unwrap().len(), 8);
    let key = "orientation/mixer@1";
    for (source, value) in [(BRASS, "west"), (ORIENTED, "up")] {
        let error = app
            .configure(
                LOADER_ID,
                source.into(),
                vec![change("target", "80"), change(key, value)],
            )
            .unwrap_err();
        assert_eq!(error.code, "invalid-change");
    }
    let edit = app
        .configure(LOADER_ID, ORIENTED.into(), vec![change(key, "mirror-east")])
        .unwrap();
    let source = edit.document.unwrap();
    let base = app
        .evaluate(LOADER_ID, BRASS.into(), Mode::Preview, false)
        .unwrap();
    assert_eq!(edit.preview.unwrap().revision(), base.revision());
    let project: Project = serde_json::from_str(&source).unwrap();
    assert_eq!(
        serde_json::to_value(project.compile().unwrap().catalog().unwrap()).unwrap(),
        serde_json::from_str::<Value>(include_str!("../fixtures/brass.activities.json")).unwrap()
    );
    let restored = app.configure(LOADER_ID, source.clone(), vec![]).unwrap();
    assert_eq!(restored.fields[4].value, "mirror-east");
    let result = app
        .evaluate_with_export(LOADER_ID, source, Mode::Full(None), true)
        .unwrap();
    let Some(NativeExport::Ready { details, json, .. }) = result.export() else {
        panic!("expected native equipment export");
    };
    assert!(
        details
            .iter()
            .any(|s| s.contains("镜像后朝东 3 × 5 格 · 2 入 3 出"))
    );
    assert!(
        details
            .iter()
            .any(|s| s.contains("朝东 2 × 3 格 · 2 入 3 出"))
    );
    let report: Value = serde_json::from_str(json).unwrap();
    assert!((report["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
    let first = &report["equipment"][0];
    assert_eq!(first["layout"]["orientation"], "mirror-east");
    assert_eq!(first["layout"]["width"], 3);
    assert_eq!(first["layout"]["height"], 5);
    assert_eq!(
        first["exterior_tiles"],
        json!([[3, 4], [3, 0], [-1, 4], [-1, 2], [-1, 0]])
    );
    assert_eq!(
        report["equipment"][1]["exterior_tiles"],
        json!([[2, 0], [2, 2], [-1, 0], [-1, 1], [-1, 2]])
    );
    let ports = first["layout"]["ports"].as_array().unwrap();
    assert_eq!(ports.len(), 5);
    for (i, port) in ports.iter().enumerate() {
        assert_eq!(port["exterior"], first["exterior_tiles"][i]);
        if i < 2 {
            assert_eq!(port["role"], "input");
            assert_eq!(port["facing"], "east");
            assert_eq!(port["item"], report["recipe"]["inputs"][i]["item"]);
        } else {
            assert_eq!(port["role"], "output");
            assert_eq!(port["facing"], "west");
            assert_eq!(port["item"], report["recipe"]["output"]["item"]);
        }
    }
}

#[test]
fn native_layout_version_is_distinct_from_the_frozen_linear_model() {
    use ecs_app::order::Node;
    use metatorio_activity_io::loaders::Loader;
    use metatorio_activity_io::project::{ActivityCompatibility, pack, read};

    let current = app();
    let mut previous = App::new().add(loaders::install);
    previous.provide::<Loaders>(Node::new(
        LOADER_ID,
        Loader::new("黄铜混料", "旧版规则", |source| {
            assert_eq!(source, BRASS);
            let project: Project = serde_json::from_str(source).unwrap();
            Ok(project.compile().unwrap().catalog().unwrap())
        })
        .with_revision(&["foundry/1"]),
    ));
    let previous = previous.try_finish(Loaders::assemble).unwrap();
    let old = pack(&previous, LOADER_ID, BRASS, None).unwrap();
    let recovery = read(&old, Some(&current)).unwrap();
    assert_eq!(recovery.state, ActivityCompatibility::Changed);
    assert_eq!(recovery.source, BRASS);
    let new = pack(&current, LOADER_ID, ORIENTED, Some(&recovery.revision)).unwrap();
    let recovered = read(&new, Some(&current)).unwrap();
    assert_eq!(recovered.state, ActivityCompatibility::Matching);
    assert_eq!(recovered.source, ORIENTED);
    assert_eq!(recovered.revision, recovery.revision);
}

#[test]
fn network_keys_cannot_alias_the_cli_separator_or_its_escape() {
    let app = app();
    let input = BRASS
        .replace("\"mill\"", "\"主=网\"")
        .replace("\"aux\"", "\"主%3D网\"")
        .replace("\"mixer@1\"", "\"mixer=1\"");
    let result = app
        .configure(
            LOADER_ID,
            input,
            vec![
                change("capacity/主%253D网", "50"),
                change("capacity/主%3D网", "749"),
                change("machine", "mixer=1"),
            ],
        )
        .unwrap();
    let document = result.document.unwrap();
    let saved: Project = serde_json::from_str(&document).unwrap();
    assert_eq!(saved.selected_machine.as_deref(), Some("mixer=1"));
    assert_eq!(saved.networks[0].id, "主=网");
    assert_eq!(saved.networks[0].capacity, 749.);
    assert_eq!(saved.networks[1].id, "主%3D网");
    assert_eq!(saved.networks[1].capacity, 50.);
    // Syntactically valid and physically meaningful, but not enough SU
    // for the target. A preview must not imply feasibility.
    assert!(result.preview.is_some());
    assert_eq!(
        app.evaluate(LOADER_ID, document, Mode::Full(None), true)
            .unwrap_err()
            .code,
        "infeasible"
    );
}

#[test]
fn edits_round_trip_through_the_original_loader_with_assumptions_intact() {
    let app = app();
    let updated = app
        .configure(
            LOADER_ID,
            BRASS.into(),
            vec![
                change("machine", "mixer@2"),
                change("target", "8e1"),
                change("capacity/mill", "1200"),
                change("capacity/aux", "0"),
            ],
        )
        .unwrap();
    let text = updated.document.unwrap();
    let mut expected: Project = serde_json::from_str(BRASS).unwrap();
    expected.selected_machine = Some("mixer@2".into());
    expected.target_per_second = 80.;
    expected.networks[0].capacity = 1200.;
    expected.networks[1].capacity = 0.;
    assert_eq!(text, serde_json::to_string_pretty(&expected).unwrap());
    let replay = app.configure(LOADER_ID, text.clone(), vec![]).unwrap();
    assert_eq!(
        serde_json::to_value(updated.fields).unwrap(),
        serde_json::to_value(replay.fields).unwrap()
    );
    let preview = app
        .evaluate(LOADER_ID, text.clone(), Mode::Preview, false)
        .unwrap();
    assert_eq!(
        serde_json::to_value(updated.preview.unwrap()).unwrap(),
        serde_json::to_value(preview).unwrap()
    );
    assert_eq!(
        app.evaluate(LOADER_ID, text.clone(), Mode::Full(None), false)
            .unwrap_err()
            .code,
        "approximation-not-authorized"
    );
    // 80 items/s × 15s ÷ 2 items ÷ speed 2 = 300 mixers, exactly 1200 SU.
    let plan = app
        .evaluate(LOADER_ID, text.clone(), Mode::Full(None), true)
        .unwrap();
    let solved = serde_json::to_value(plan).unwrap();
    assert!((solved["cost"].as_f64().unwrap() - 300.).abs() < 1e-6);
    let auto = app
        .configure(LOADER_ID, text, vec![change("machine", "")])
        .unwrap();
    let restored: Project = serde_json::from_str(&auto.document.unwrap()).unwrap();
    assert_eq!(restored.selected_machine, None);
    assert_eq!(restored.target_per_second, 80.);
}

#[test]
fn rejected_batches_return_neither_a_partial_edit_nor_an_unvalidated_preview() {
    let app = app();
    let error = |input: &str, changes| {
        app.configure(LOADER_ID, input.into(), changes)
            .unwrap_err()
            .code
    };
    for bad in [change("target", "0.0"), change("capacity/aux", "-1")] {
        assert_eq!(
            error(BRASS, vec![change("machine", "mixer@1"), bad]),
            "invalid-model"
        );
    }
    for bad in [
        change("machine", "cold"),
        change("machine", "unknown"),
        change("capacity/aux", "1e-400"),
        change("capacity/aux", "1e400"),
        change("capacity/aux", "NaN"),
        change("capacity/bogus", "7"),
        change("target", "90"),
    ] {
        assert_eq!(
            error(BRASS, vec![change("target", "90"), bad]),
            "invalid-change"
        );
    }
    let mut project: Project = serde_json::from_str(BRASS).unwrap();
    project.machines[1].footprint.north_inputs.pop();
    let input = serde_json::to_string(&project).unwrap();
    assert_eq!(
        error(&input, vec![change("machine", "mixer@2")]),
        "invalid-change"
    );
    for selected in ["", "mixer@2", "cold"] {
        project.selected_machine = Some(selected.into());
        let input = serde_json::to_string(&project).unwrap();
        assert_eq!(error(&input, vec![]), "invalid-model");
        assert_eq!(error(&input, vec![change("target", "90")]), "invalid-model");
    }
    let unchanged = app.configure(LOADER_ID, BRASS.into(), vec![]).unwrap();
    assert_eq!(unchanged.fields[0].value, "100");
    assert_eq!(unchanged.fields[3].value, "");
}
