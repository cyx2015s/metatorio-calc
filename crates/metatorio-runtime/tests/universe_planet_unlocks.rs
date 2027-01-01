#![cfg(feature = "highs")]

use metatorio_core::Resource;
use metatorio_core::{Accessible, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::ProjectId;
use metatorio_factorio_project::{
    message::{AppMessage, SettingAction},
    settings::fields,
};
use metatorio_runtime::solve::Runtime;
use serde_json::{Value, json};

fn send(runtime: &mut Runtime, message: Value) -> metatorio_factorio_project::DispatchResult {
    runtime
        .dispatch(serde_json::from_value::<AppMessage>(message).unwrap())
        .unwrap()
}

fn setup(
    unlocked: bool,
    all_accessible: bool,
    local_production: bool,
    space_input: bool,
    location: Location,
) -> (Runtime, ProjectId, FactoryId) {
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{},"fulgora":{}},
        "quality":{"normal":{"level":0}},
        "item":{"plate":{"stack_size":50,"weight":1000},"science":{"stack_size":200,"weight":1000}},
        "technology":{"survey-other-world":{"unit":{"count":1,"time":1,"ingredients":[["science",1]]},"effects":[{"type":"unlock-space-location","space_location":"fulgora"}]}},
        "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1,"energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]}},
        "recipe":if local_production {json!({"plate":{"enabled":true,"energy_required":1,"ingredients":[],"results":[{"type":"item","name":"plate","amount":1}]}})} else {json!({})}
    })).unwrap();
    let mut runtime = Runtime::new();
    runtime.install_context("test".into(), store).unwrap();
    runtime.set_active_context(Some("test".into()));
    let p = send(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"test"}}}),
    )
    .created
    .projects[0];
    let action = |action| AppMessage::Settings {
        project: p,
        target: None,
        action,
    };
    runtime
        .dispatch(action(SettingAction::replace::<fields::AllAccessible>(
            all_accessible,
        )))
        .unwrap();
    for (node, unlocked) in [
        (
            Accessible::technology("survey-other-world".into()),
            unlocked,
        ),
        (Accessible::item("plate".into()), true),
        (Accessible::entity("assembler".into()), true),
        (Accessible::recipe("plate".into()), local_production),
    ] {
        runtime
            .dispatch(action(SettingAction::AddMilestone { node, unlocked }))
            .unwrap();
    }
    let u = send(
        &mut runtime,
        json!({"scope":"project","action":{"project":p,"action":{"add-factory":{"name":"test"}}}}),
    )
    .created
    .single_factory()
    .unwrap();
    runtime
        .dispatch(AppMessage::edit(p, u, ScopeAction::SetDiscoverSites(true)))
        .unwrap();
    use metatorio_core::{DualVar, IdWithQuality};
    use metatorio_factorio_project::{ExternalInputAction, ScopeAction, TargetAction};
    let plate = |site| Resource::new(site, DualVar::item(IdWithQuality::new("plate", "normal")));
    if space_input {
        runtime
            .dispatch(AppMessage::edit(
                p,
                u,
                ScopeAction::ExternalInput(ExternalInputAction::add(plate(Location::space()), 0.)),
            ))
            .unwrap();
    }
    runtime
        .dispatch(AppMessage::edit(
            p,
            u,
            ScopeAction::Target(TargetAction::add(plate(location), 1.)),
        ))
        .unwrap();
    (runtime, p, u)
}

#[test]
fn locked_planet_gets_neither_local_production_nor_orbital_delivery() {
    for local in [false, true] {
        let (mut runtime, p, u) = setup(false, false, local, true, Location::planet("fulgora"));
        let error = runtime.auto_plan(p, u).unwrap_err();
        assert!(
            matches!(error,metatorio_factorio_model::RuntimeError::Diagnostic(ref diagnostic) if diagnostic.code=="auto-plan-not-solved"),
            "expected missing supply on locked planet, got {error:?}"
        );
        assert!(
            runtime.state().read_scope(p, u).unwrap().is_empty(),
            "failed plan must not write back"
        );
    }
}

#[test]
fn unlock_effect_and_all_accessible_allow_the_planet() {
    for (unlocked, all_accessible, local) in [
        (true, false, true),
        (true, false, false),
        (false, true, false),
    ] {
        let (mut runtime, p, u) = setup(
            unlocked,
            all_accessible,
            local,
            !local,
            Location::planet("fulgora"),
        );
        let result = runtime.auto_plan(p, u).unwrap();
        assert!(matches!(result.status, SolveStatus::Solved { .. }));
        let universe = runtime.state().read_scope(p, u).unwrap();
        assert!(universe.rows().any(|row| {
            row.location == Some(&Location::planet("fulgora"))
                && if local {
                    row.content.recipe.is_some()
                } else {
                    row.content.process == Some(&metatorio_core::process::orbital_drop())
                        && row.content.item == Some(&"plate".into())
                        && row.content.peer == Some(&Location::space())
                }
        }));
    }
}

#[test]
fn starting_planet_and_space_still_enumerate_without_other_planet_unlocks() {
    for location in [Location::planet("nauvis"), Location::space()] {
        let (mut runtime, p, u) = setup(false, false, true, false, location);
        assert!(matches!(
            runtime.auto_plan(p, u).unwrap().status,
            SolveStatus::Solved { .. }
        ));
    }
}
