use super::*;
use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity,
    mechanic::{SolarMechanic, SpoilMechanic},
};
use metatorio_games::{Preference, Source};
use metatorio_runtime::{
    AppDocument, ExternalInput, ExternalInputId, FactoryDocument, FactoryId, FlowTarget, LpSolver,
    MechanicEntry, MechanicId, ProjectDocument, ProjectId, TargetId, UniverseDocument, UniverseId,
    factorio::ID,
};
use serde_json::json;

pub(super) fn mixed() -> String {
    let bacteria = IdWithQuality::new("iron-bacteria", "legendary");
    let mut factory = FactoryDocument {
        id: FactoryId(2),
        name: "菌株转化与太阳能".into(),
        strict_source: true,
        strict_sink: true,
        mechanics: vec![
            MechanicEntry {
                id: MechanicId(3),
                enabled: true,
                mechanic: LocalActivity::solar(SolarMechanic {
                    solar_panel: IdWithQuality::new("solar-panel", "normal"),
                    accumulator: IdWithQuality::new("accumulator", "normal"),
                }),
            },
            MechanicEntry {
                id: MechanicId(4),
                enabled: true,
                mechanic: LocalActivity::spoil(SpoilMechanic {
                    item: bacteria.clone(),
                }),
            },
        ]
        .into(),
        external_inputs: vec![ExternalInput {
            id: ExternalInputId(5),
            flow: DualVar::Item(bacteria),
            penalty: 1.,
        }],
        targets: vec![
            FlowTarget {
                id: TargetId(6),
                flow: DualVar::Electricity,
                amount: 423_000.,
            },
            FlowTarget {
                id: TargetId(7),
                flow: DualVar::Item(IdWithQuality::new("iron-ore", "legendary")),
                amount: 50.,
            },
        ],
        ..Default::default()
    };
    factory.settings.planet = Some("nauvis".into());
    let mut project = ProjectDocument {
        id: ProjectId(1),
        factories: vec![factory],
        universes: vec![UniverseDocument {
            id: UniverseId(8),
            ..Default::default()
        }],
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.settings.solver = LpSolver::Highs;
    serde_json::to_string(&AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn detached_commands_select_different_cuts_of_one_solved_non_recipe_plant() {
    let games = App::new()
        .add(metatorio_runtime::factorio::install)
        .add(install)
        .try_finish(Games::assemble)
        .unwrap();
    let descriptors = games.descriptors();
    let capability = descriptors
        .iter()
        .find(|g| g.id == ID)
        .unwrap()
        .capabilities
        .iter()
        .find(|c| c.id == Layout::ID)
        .unwrap();
    let schema = &capability.input_schema.as_ref().unwrap()["properties"];
    assert!(schema.get("placement_trials").is_some());
    assert!(schema.get("planner").is_none());
    let dump = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json"),
    )
    .unwrap();
    let document = mixed();
    let source = Source {
        document: &document,
        data: Some(&dump),
    };
    let session = games.open(ID, source, "{}").unwrap();
    let before = session.run(None, None, "{}").unwrap().result;
    let layout = |name, input| session.run(Some(Layout::ID), Some(name), input);
    let solar = layout("factorio.solar-array", r#"{"include_port_labels":true}"#).unwrap();
    let result = &solar.result["result"];
    assert_eq!(solar.provider.as_deref(), Some("factorio.solar-array"));
    assert_eq!(result["planner"]["id"], "factorio.solar-array");
    assert_eq!(result["boundary"]["factory"], 2);
    assert_eq!(result["boundary"]["onsite"], json!([3]));
    assert_eq!(result["boundary"]["offsite"], json!([4]));
    assert_eq!(result["effective_options"]["include_port_labels"], false);
    assert_eq!(
        result["verification_passed"], true,
        "{}",
        result["warnings"]
    );
    assert_eq!(result["covers_all_activities"], false);
    assert!(!result["assumptions"].as_array().unwrap().is_empty());
    let blueprint =
        metatorio_blueprint::decode_blueprint_string(result["blueprint_string"].as_str().unwrap())
            .unwrap();
    assert_eq!(blueprint.label.as_deref(), Some("菌株转化与太阳能"));
    let devices = blueprint.entities;
    assert!(devices.iter().any(|e| e.name == "solar-panel"));
    assert!(devices.iter().any(|e| e.name == "accumulator"));
    let aging = layout("factorio.aging-bank", "{}").unwrap();
    let result = &aging.result["result"];
    assert_eq!(result["boundary"]["onsite"], json!([4]));
    assert_eq!(result["boundary"]["offsite"], json!([3]));
    assert_eq!(result["verification_passed"], false);
    assert_eq!(result["covers_all_activities"], false);
    let stock = result["installations"][0]["amount"].as_f64().unwrap();
    assert!((stock - 7500.).abs() < 1e-8);
    assert!(
        result["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.to_string().contains("待腐"))
    );
    assert!(
        layout("factorio.dense", "{}")
            .unwrap_err()
            .contains("不适用")
    );
    assert!(
        layout("factorio.solar-array", r#"{"planner":"factorio.dense"}"#)
            .unwrap_err()
            .contains("provider")
    );
    assert!(layout("factorio.solar-array", r#"{"max_width":1}"#).is_err());
    assert_eq!(session.run(None, None, "{}").unwrap().result, before);
}

#[test]
fn detached_command_keeps_the_solved_transfer_chain_outside_the_installed_pipe() {
    let games = App::new()
        .add(metatorio_runtime::factorio::install)
        .add(install)
        .try_finish(Games::assemble)
        .unwrap();
    let mut doc: AppDocument = serde_json::from_str(&mixed()).unwrap();
    let f = &mut doc.projects[0].factories[0];
    f.strict_sink = true;
    f.mechanics = vec![MechanicEntry {
        id: MechanicId(3),
        enabled: true,
        mechanic: LocalActivity::generator(metatorio_core::mechanic::GeneratorMechanic {
            generator: IdWithQuality::new("steam-engine", "normal"),
            fluid: "steam".into(),
            temperature: Some(165.into()),
        }),
    }]
    .into();
    let steam = |t: i32| DualVar::Fluid {
        name: "steam".into(),
        temperature: [t.into(); 2],
    };
    f.external_inputs = vec![ExternalInput {
        id: ExternalInputId(5),
        flow: steam(500),
        penalty: 1.,
    }];
    f.targets = vec![
        FlowTarget {
            id: TargetId(6),
            flow: DualVar::Electricity,
            amount: 900_000.,
        },
        FlowTarget {
            id: TargetId(7),
            flow: steam(350),
            amount: 4.,
        },
        FlowTarget {
            id: TargetId(9),
            flow: DualVar::FluidHeat {
                filter: "steam".into(),
            },
            amount: 2_130_000.,
        },
    ];
    let document = serde_json::to_string(&doc).unwrap();
    let dump = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json"),
    )
    .unwrap();
    let session = games
        .open(
            ID,
            Source {
                document: &document,
                data: Some(&dump),
            },
            "{}",
        )
        .unwrap();
    let report = session
        .run(Some(Layout::ID), Some("factorio.fluid-power"), "{}")
        .unwrap();
    let result = &report.result["result"];
    let edges = result["boundary"]["transfers"].as_array().unwrap();
    assert_eq!(edges.len(), 2);
    // 4/s leave at 350°C. Only the other 30/s reach the engine inlet.
    for (a, b, amount, q) in [(500, 350, 34., 1_020_000.), (350, 165, 30., 1_110_000.)] {
        let edge = edges
            .iter()
            .find(|e| e["from"] == json!(steam(a)) && e["to"] == json!(steam(b)))
            .unwrap();
        assert!((edge["amount"].as_f64().unwrap() - amount).abs() < 1e-8);
        assert!((edge["released_heat_watts"].as_f64().unwrap() - q).abs() < 1e-6);
    }
    let circuits = result["circuits"].as_array().unwrap();
    assert_eq!(circuits.len(), 1);
    assert_eq!(circuits[0]["flow"], json!(steam(165)));
    assert!((circuits[0]["rate"].as_f64().unwrap() + 30.).abs() < 1e-8);
    assert_eq!(result["verification_passed"], false);
    assert!(
        result["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.to_string().contains("降温"))
    );
}

#[test]
fn layout_follows_service_and_universe_is_not_an_implicit_local_factory() {
    let mut games = App::new()
        .add(metatorio_runtime::factorio::install)
        .add(install)
        .try_finish(Games::assemble)
        .unwrap();
    let document = mixed();
    let source = Source {
        document: &document,
        data: Some(include_bytes!("../../../assets/demo_dump.json")),
    };
    let installed = |games: &Games| {
        games
            .open(ID, source, r#"{"scope":{"universe":8}}"#)
            .unwrap()
    };
    let loaded = installed(&games);
    // This provider never runs a solver for a universe. A disabled service
    // must be rejected before dispatch, even with a ready catalog.
    let error = |session: &metatorio_games::Session| {
        session
            .run(Some(Layout::ID), Some("factorio.solar-array"), "{}")
            .unwrap_err()
    };
    assert!(error(&loaded).contains("仅支持普通工厂"));
    games
        .set_preference(ID, Layout::ID, Preference::Disabled)
        .unwrap();
    let disabled = error(&installed(&games));
    assert!(disabled.contains("已禁用"), "{disabled}");
    assert!(error(&loaded).contains("仅支持普通工厂"));
}
