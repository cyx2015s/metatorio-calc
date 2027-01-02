//! Automatic columns and Rust proposals must agree with an explicit conversion edit.
#![cfg(feature = "highs")]

use metatorio_core::PlanColumn;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    FluidFuelMechanic, FluidHeatMechanic, IdWithQuality, ItemFuelMechanic, LocalActivity, Location,
    PlantMechanic, SpoilMechanic, VirtualScienceMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_engine::{SolveStatus, column_gen::solve_autoplan_column_gen};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::{AppMessage, ScopeAction};
use metatorio_runtime::{Runtime, solve::factory_candidates};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);

fn runtime() -> Runtime {
    // A press makes two short-lived byproducts per target. The byproducts
    // disappear in one second. No tile disposal or exports are available.
    let mut dump = json!({
        "quality":{"normal":{"level":0}},
        "planet":{"here":{}},
        "item":{
            "ore":{},"part":{},
            "fade":{"spoil_ticks":60,"stack_size":60},
            "rot":{"spoil_ticks":120,"spoil_result":"ore"},
            "egg":{"spoil_ticks":60,"spoil_to_trigger_result":{
                "items_per_trigger":1,"trigger":{"type":"direct","action_delivery":{
                    "type":"instant","source_effects":[{"type":"create-entity","entity_name":"enemy"}]}}
            }},
            "mod-egg":{"spoil_ticks":60,"spoil_to_trigger_result":{
                "items_per_trigger":"opaque","trigger":[{"unknown":"script"}]
            }},
            "empty-trigger":{"spoil_ticks":60,"spoil_to_trigger_result":{}},
            "inert":{"fuel_value":"1MJ"},
            "fuel":{"fuel_value":"1MJ","fuel_categories":["chemical"]}
        },
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":100,"heat_capacity":"200J"},
            "oil":{"default_temperature":15,"max_temperature":100,"heat_capacity":"0J","fuel_value":"1MJ"},
            "thin":{"fuel_value":"1MJ","default_temperature":15.2,"max_temperature":15.9,"heat_capacity":"200J"},
            "cold":{"default_temperature":-10,"max_temperature":-5.5,"heat_capacity":"200J"}
        },
        "recipe":{"part":{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"part","amount":1},{"type":"item","name":"fade","amount":2}]
        }},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "collision_box":[[0,0],[1,1]],"energy_usage":"0W","energy_source":{"type":"void"}
        }}
    });
    // All items in this catalog can be delivered from orbit.
    for item in dump["item"].as_object_mut().unwrap().values_mut() {
        item.as_object_mut()
            .unwrap()
            .entry("stack_size")
            .or_insert(json!(1));
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let here = Location::planet("here");
    let ore = json!({"Item":["ore","normal"]});
    let part = json!({"Item":["part","normal"]});
    let mut rt = Runtime::from_document(serde_json::from_value(json!({"projects":[{
        "id":P,"context_id":"game","settings":{"all_accessible":true},
        "planning":{"preserve_existing_mechanics":false},
        "factories":[{"id":F,"strict_sink":true,"strict_source":true,"settings":{"planet":"here"},
            "external_inputs":[{"id":4,"flow":ore,"penalty":2}],
            "targets":[{"id":5,"flow":part,"amount":1}]}],
        "universes":[{"id":U,"strict_sink":true,"strict_source":true,
            "external_inputs":[{"id":6,"flow":{"location":here,"flow":ore},"penalty":2}],
            "targets":[{"id":7,"flow":{"location":here,"flow":part},"amount":1}]}]
    }]})).unwrap()).unwrap();
    rt.install_context("game".into(), store).unwrap();
    rt
}

fn spoil(id: &str) -> LocalActivity {
    LocalActivity::spoil(SpoilMechanic { item: id.into() })
}

fn heat(fluid: &str, temperature: impl Into<f64>) -> LocalActivity {
    LocalActivity::fluid_heat(FluidHeatMechanic {
        fluid: fluid.into(),
        temperature: metatorio_core::Temperature::new(temperature.into()),
    })
}

fn item_fuel(item: &str) -> LocalActivity {
    LocalActivity::item_fuel(ItemFuelMechanic { item: item.into() })
}

fn local(mechanic: LocalActivity) -> PlanColumn {
    PlanColumn::placed(mechanic, Some(Location::planet("here")))
}

#[test]
fn a_mixed_rust_proposal_cannot_bypass_conversion_eligibility() {
    let mut rt = runtime();
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    let before = rt.state().read_snapshot();
    let history = rt.state().history_status();
    for (bad, name) in [
        (item_fuel("inert"), "inert"),
        (item_fuel("gone"), "gone"),
        (item_fuel("part"), "part"),
        (spoil("part"), "part"),
        (
            LocalActivity::plant(PlantMechanic {
                seed: "part".into(),
            }),
            "part",
        ),
        (
            LocalActivity::virtual_science(VirtualScienceMechanic {
                item: IdWithQuality::new("part", "normal"),
            }),
            "part",
        ),
        (
            LocalActivity::fluid_fuel(FluidFuelMechanic {
                fluid: "water".into(),
            }),
            "water",
        ),
        (heat("oil", 100), "oil"),
        (heat("cold", -5), "cold"),
        (heat("thin", 15.2), "thin"),
        (heat("thin", 15.9001), "thin"),
    ] {
        let rows = [item_fuel("fuel"), bad];
        let err = f.publish(&mut rt, &rows).unwrap_err().to_string();
        assert!(err.contains(name), "{err}");
        let err = u
            .publish(&mut rt, &rows.map(local))
            .unwrap_err()
            .to_string();
        assert!(err.contains(name), "{err}");
        assert!(before.is_current(rt.state()));
        assert_eq!(history, rt.state().history_status());
    }
}

#[test]
fn automatic_conversions_require_a_carrier_and_keep_the_exact_ceiling() {
    let rt = runtime();
    let rows = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
    assert!(
        rows.iter()
            .map(|m| &m.activity)
            .any(|m| m == &item_fuel("fuel"))
    );
    assert!(
        !rows
            .iter()
            .map(|m| &m.activity)
            .any(|m| m == &item_fuel("inert"))
    );
    assert!(
        rows.iter()
            .map(|m| &m.activity)
            .any(|m| m == &heat("water", 100))
    );
    assert!(
        rows.iter()
            .map(|m| &m.activity)
            .any(|m| m == &heat("cold", -5.5))
    );
    assert!(
        rows.iter()
            .map(|m| &m.activity)
            .any(|m| m == &heat("thin", 15.9))
    );
    assert!(rows.iter().map(|m| &m.activity).any(|m| m
        == &LocalActivity::fluid_fuel(FluidFuelMechanic {
            fluid: "thin".into()
        })));
    assert!(!rows.iter().any(|m| {
        let h = m.components();
        h.kind == MechanicKind::FluidHeat
            && (h.fluid.unwrap() == "oil"
                || h.fluid.unwrap() == "cold" && h.input == Some(&Some((-5).into())))
    }));
    assert!(rows.iter().map(|m| &m.activity).any(|m| m
        == &LocalActivity::fluid_fuel(FluidFuelMechanic {
            fluid: "oil".into()
        })));
}

#[test]
fn heat_edits_and_previews_share_the_grade_check_before_commit() {
    let mut rt = runtime();
    let f = rt.factory_snapshot(P, F).unwrap();
    f.publish(&mut rt, &[heat("cold", -6)]).unwrap();
    let store = rt.context_arc(P).unwrap().as_ref().clone();
    let before = rt.state().read_snapshot();
    let scope = F;
    let view = before.scope(P, scope).unwrap();
    let id = view.rows().next().unwrap().id;
    let set = |action| {
        AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic: id,
                action,
            },
        )
    };
    let grade = |value: Option<i32>| {
        MechanicAction::SetTemperature(metatorio_factorio_catalog::preset::TemperatureEdit::Input(
            value.map(Into::into),
        ))
    };
    for action in [
        grade(Some(-11)),
        grade(Some(-10)),
        grade(Some(-5)),
        MechanicAction::Select(SelectionEdit::Fluid("water".into())),
    ] {
        assert!(view.preview_local_edit(&store, id, action.clone()).is_err());
        assert!(rt.dispatch(set(action)).is_err());
        assert!(before.is_current(rt.state()));
    }
    rt.dispatch(set(grade(None))).unwrap();
    rt.dispatch(set(MechanicAction::Select(SelectionEdit::Fluid(
        "water".into(),
    ))))
    .unwrap();
    rt.dispatch(set(grade(Some(100)))).unwrap();
}

#[test]
fn natural_expiry_is_a_sink_but_triggers_are_not_automatic_waste_disposal() {
    let mut rt = runtime();
    let f = rt.factory_snapshot(P, F).unwrap();
    let rows = factory_candidates(&f).unwrap();
    assert!(rows.iter().map(|m| &m.activity).any(|m| m == &spoil("rot")));
    for name in ["egg", "mod-egg", "empty-trigger"] {
        assert!(
            !rows.iter().map(|m| &m.activity).any(|m| m == &spoil(name)),
            "trigger on {name} was lost"
        );
    }
    assert!(
        rows.iter()
            .map(|m| &m.activity)
            .any(|m| m == &spoil("fade"))
    );
    // The historical manual converter only models material consumption.
    // Explicit rows remain editable, including an unconfigured draft.
    rt.factory_snapshot(P, F)
        .unwrap()
        .publish(
            &mut rt,
            &[spoil("egg"), LocalActivity::item_fuel(Default::default())],
        )
        .unwrap();
}

#[test]
fn a_catalog_change_reports_only_active_conflicts_and_allows_repair() {
    let store = runtime().context_arc(P).unwrap().as_ref().clone();
    let mut project = metatorio_factorio_project::ProjectDocument {
        id: P,
        context_id: Some("game".into()),
        ..Default::default()
    };
    project.planning.preserve_existing_mechanics = false;
    for (id, offset, location) in [(F, 10, None), (U, 20, Some(Location::planet("here")))] {
        let mechanics = ["part", "inert", "missing-mod", ""]
            .into_iter()
            .enumerate()
            .map(|(i, item)| metatorio_factorio_model::ProductionEntry {
                id: MechanicId(offset + i as u64),
                enabled: item != "inert",
                mechanic: PlanColumn::placed(item_fuel(item), location.clone()),
            })
            .collect();
        project
            .scopes
            .push(metatorio_factorio_project::FactoryDocument {
                id,
                mechanics,
                ..Default::default()
            });
    }
    let mut rt = Runtime::from_document(metatorio_factorio_project::AppDocument::from_projects(
        vec![project],
    ))
    .unwrap();
    rt.install_context("game".into(), store.clone()).unwrap();
    let before = rt.state().read_snapshot();
    assert!(rt.solve(P, F).unwrap_err().to_string().contains("part"));
    assert!(rt.solve(P, U).unwrap_err().to_string().contains("part"));
    let view = rt.factory_snapshot(P, U).unwrap().preview();
    assert!(
        view.mechanics[0]
            .expansion
            .error
            .as_ref()
            .is_some_and(|e| e.contains("part"))
    );
    assert!(view.mechanics[0].expansion.flows.is_none());
    // Reactivating an exact match is a new decision even when its ECS row
    // and all the attached metadata can be retained.
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    assert!(f.publish(&mut rt, &[item_fuel("inert")]).is_err());
    assert!(u.publish(&mut rt, &[local(item_fuel("inert"))]).is_err());
    assert!(before.is_current(rt.state()));
    for (scope, id) in [(F, MechanicId(10)), (U, MechanicId(20))] {
        let issues = |rt: &Runtime| {
            rt.machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap()
                .issues
        };
        assert_eq!(issues(&rt).len(), 1);
        assert_eq!(issues(&rt)[0].mechanic, id);
        let action = MechanicAction::Select(SelectionEdit::Item("fuel".into()));
        let saved = rt.state().read_snapshot();
        let old = saved.scope(P, scope).unwrap();
        let preview = old.preview_local_edit(&store, id, action.clone()).unwrap();
        assert!(preview.issues.is_empty());
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic: id,
                action,
            },
        ))
        .unwrap();
        assert!(issues(&rt).is_empty());
        assert_eq!(
            rt.state().read_scope(P, scope).unwrap().row_entity(0),
            old.row_entity(0)
        );
        rt.undo().unwrap();
        assert_eq!(issues(&rt)[0].mechanic, id);
        rt.redo().unwrap();
        assert!(issues(&rt).is_empty());
    }
    assert!(rt.solve(P, F).is_ok());
    assert!(rt.solve(P, U).is_ok());
}

#[test]
fn both_column_masters_use_natural_expiry_and_the_saved_rows_replay() {
    let mut rt = runtime();
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    // One purchase at 2, a 1x1 press and two disappearing items per second
    // costing (60 ticks / stack of 60) / 16 each.
    let expected = 2. + 1. + 2. / 16.;
    for snapshot in [f, u] {
        let (rows, cost, _) =
            solve_autoplan_column_gen(&snapshot.factory_inputs(), |_, _| {}).unwrap();
        assert!(rows.contains(&local(spoil("fade"))));
        assert!((cost - expected).abs() < 1e-7, "{cost}");
        assert!(snapshot.publish(&mut rt, &rows).unwrap().changed);
    }
    for scope in [F, U] {
        let SolveStatus::Solved { cost, .. } = rt.solve(P, scope).unwrap().status else {
            panic!("{scope:?} plan did not replay")
        };
        assert!((cost - expected).abs() < 1e-7, "{cost}");
    }
}
