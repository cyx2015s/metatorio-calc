#![cfg(feature = "highs")]

use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ApplicationAction, ExternalInputAction, HistoryAction, ProjectAction,
    ScopeAction, SettingAction, TargetAction, settings,
};
use metatorio_runtime::*;
use serde_json::json;

fn setup() -> (Runtime, ProjectId, FactoryId) {
    let store = PrototypeStore::load(&json!({
        "item": {"chunk-item": {}, "plate": {}, "red": {}, "not-science": {}},
        "assembling-machine": {"machine": {"crafting_speed": 1, "crafting_categories": ["crafting"], "energy_usage": "0J", "energy_source": {"type": "void"}}},
        "recipe": {"plate": {"energy_required": 1, "enabled": true, "ingredients": [{"type": "item", "name": "chunk-item", "amount": 1}], "results": [{"type": "item", "name": "plate", "amount": 1}]}},
        "lab": {"lab": {"inputs": ["red"]}},
        "quality": {"normal": {"level": 0, "order": "a", "next": "legendary"}, "legendary": {"level": 5, "order": "b"}},
        "planet": {"nauvis": {"asteroid_spawn_definitions": [{"type":"asteroid-chunk","asteroid": "chunk-entity", "probability": 1}]}},
        "surface": {"space-platform": {"surface_properties": {"gravity": 0}}},
        "asteroid-chunk": {"chunk-entity": {"minable": {"mining_time": 1, "result": "chunk-item"}}}
    })).unwrap();
    let mut runtime = Runtime::new();
    runtime.install_context("test".into(), store).unwrap();
    runtime.set_active_context(Some("test".into()));
    let created = runtime
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "test".into(),
        }))
        .unwrap()
        .created;
    let project = created.projects[0];
    let factory = created.single_factory().unwrap();
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<settings::fields::AllAccessible>(true),
        })
        .unwrap();
    runtime
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::AddFactory {
                name: "test".into(),
            },
        })
        .unwrap();
    runtime
        .dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::SetStrictSource { strict: true },
        ))
        .unwrap();
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::Context(metatorio_factorio_model::FactoryEnvironment {
            location: Some(metatorio_core::Location::planet("nauvis")),
            surface: Some("space-platform".into()),
        }),
    );
    (runtime, project, factory)
}

fn send(runtime: &mut Runtime, project: ProjectId, factory: FactoryId, action: ScopeAction) {
    runtime
        .dispatch(AppMessage::edit(project, factory, action))
        .unwrap();
}

fn cost(result: ScopedSolution) -> f64 {
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!("{:?}", result.status)
    };
    cost
}

#[test]
fn implicit_source_promotion_overrides_zero_cost_and_supports_history_and_reload() {
    let (mut runtime, project, factory) = setup();
    let flow = DualVar::item(IdWithQuality::new("chunk-item", "normal"));
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::Target(TargetAction::add(
            DualVar::item(IdWithQuality::new("plate", "normal")),
            2.0,
        )),
    );
    let baseline = cost(runtime.auto_plan(project, factory).unwrap());
    assert_eq!(cost(runtime.solve(project, factory).unwrap()), baseline);
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::ExternalInput(ExternalInputAction::add(flow.clone(), 3.0)),
    );
    assert_eq!(
        cost(runtime.solve(project, factory).unwrap()),
        baseline + 6.0
    );
    let scope = factory;
    let active = runtime.state().read_scope(project, scope).unwrap();
    assert_eq!(active.external_input_count(), 1);
    assert_eq!(active.external_input(0), (&flow.into(), 3.0));
    let original = active.external_input_id(0).unwrap();
    let document = runtime.document_for_save(project).unwrap();
    let serialized = serde_json::to_string(&document).unwrap();
    let reloaded: AppDocument = serde_json::from_str(&serialized).unwrap();
    assert_eq!(
        reloaded.projects[0]
            .factories()
            .next()
            .unwrap()
            .external_inputs[0]
            .penalty,
        3.0
    );
    runtime
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    assert_eq!(
        runtime
            .state()
            .read_scope(project, scope)
            .unwrap()
            .external_input_count(),
        0
    );
    assert_eq!(cost(runtime.solve(project, factory).unwrap()), baseline);
    runtime
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
        .unwrap();
    assert_eq!(
        cost(runtime.auto_plan(project, factory).unwrap()),
        baseline + 6.0
    );
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::Context(metatorio_factorio_model::FactoryEnvironment::at(
            metatorio_core::Location::planet("nauvis"),
        )),
    );
    let input = runtime
        .state()
        .read_scope(project, scope)
        .unwrap()
        .external_input_id(0)
        .unwrap();
    assert_eq!(input, original);
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::ExternalInput(ExternalInputAction::Remove { input }),
    );
    assert!(matches!(
        runtime.solve(project, factory).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}

#[test]
fn auto_plan_converts_legendary_science_and_writes_back_zero_cost_mechanism() {
    let (mut runtime, project, factory) = setup();
    runtime
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<settings::fields::QualityLimit>(Some(
                "legendary".into(),
            )),
        })
        .unwrap();
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::Target(TargetAction::add(
            DualVar::virtual_science("red".into()),
            12.0,
        )),
    );
    send(
        &mut runtime,
        project,
        factory,
        ScopeAction::ExternalInput(ExternalInputAction::add(
            DualVar::item(IdWithQuality::new("red", "legendary")),
            3.0,
        )),
    );
    let result = runtime.auto_plan(project, factory).unwrap();
    assert_eq!(cost(result), 6.0);
    let scope = runtime.state().read_scope(project, factory).unwrap();
    assert_eq!(scope.len(), 1);
    let science = scope.row(0).content;
    assert_eq!(science.kind, MechanicKind::VirtualScience);
    assert_eq!(science.item.unwrap().quality, "legendary");
    assert_eq!(cost(runtime.solve(project, factory).unwrap()), 6.0);
    for name in ["not-science", "missing"] {
        let error = runtime.dispatch(AppMessage::edit(
            project,
            factory,
            ScopeAction::Target(TargetAction::add(
                DualVar::virtual_science(name.into()),
                1.0,
            )),
        ));
        assert!(error.is_err());
    }
}
