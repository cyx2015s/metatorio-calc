//! Automatic columns and Rust proposals must agree with an explicit conversion edit.
#![cfg(feature = "highs")]

use metatorio_core::{
    FluidFuelMechanic, FluidHeatMechanic, IdWithQuality, ItemFuelMechanic, LocalActivity,
    LocalLocatedMechanic, LocatedMechanic, Location, PlantMechanic, SpoilMechanic,
    VirtualScienceMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::{
    AppMessage, FactoryId, MechanicAction, MechanicId, MechanicKind, ProjectId, Runtime,
    ScopeAction, SolveStatus, UniverseId,
    analysis::{
        AnalysisScope::{Factory, Universe},
        AnalysisSnapshot,
    },
    column_gen::{solve_autoplan_column_gen, solve_universe_autoplan_column_gen},
    solve::factory_candidates,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(2);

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

fn local(mechanic: LocalActivity) -> LocatedMechanic {
    LocatedMechanic::Local(LocalLocatedMechanic {
        location: Location::planet("here"),
        mechanic,
    })
}

#[test]
fn a_mixed_rust_proposal_cannot_bypass_conversion_eligibility() {
    let mut rt = runtime();
    let f = rt.analysis_snapshot(P, Factory(F)).unwrap();
    let u = rt.analysis_snapshot(P, Universe(U)).unwrap();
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
    let rows = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(rows.contains(&item_fuel("fuel")));
    assert!(!rows.contains(&item_fuel("inert")));
    assert!(rows.contains(&heat("water", 100)));
    assert!(rows.contains(&heat("cold", -5.5)));
    assert!(rows.contains(&heat("thin", 15.9)));
    assert!(rows.contains(&LocalActivity::fluid_fuel(FluidFuelMechanic {
        fluid: "thin".into()
    })));
    assert!(!rows.iter().any(|m| {
        let h = m.components();
        h.kind == MechanicKind::FluidHeat
            && (h.fluid.unwrap() == "oil"
                || h.fluid.unwrap() == "cold" && h.input == Some(&Some((-5).into())))
    }));
    assert!(rows.contains(&LocalActivity::fluid_fuel(FluidFuelMechanic {
        fluid: "oil".into()
    })));
}

#[test]
fn heat_edits_and_previews_share_the_grade_check_before_commit() {
    let mut rt = runtime();
    let f = rt.analysis_snapshot(P, Factory(F)).unwrap();
    f.publish(&mut rt, &[heat("cold", -6)]).unwrap();
    let store = rt.context_store(P).unwrap().clone();
    let before = rt.state().read_snapshot();
    let scope = Factory(F);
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
        MechanicAction::SetTemperature(metatorio_runtime::TemperatureEdit::Input(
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
    let f = rt.solve_snapshot_inputs(P, F).unwrap();
    let rows = factory_candidates(&f).unwrap();
    assert!(rows.contains(&spoil("rot")));
    for name in ["egg", "mod-egg", "empty-trigger"] {
        assert!(!rows.contains(&spoil(name)), "trigger on {name} was lost");
    }
    assert!(rows.contains(&spoil("fade")));
    // The historical manual converter only models material consumption.
    // Explicit rows remain editable, including an unconfigured draft.
    rt.analysis_snapshot(P, Factory(F))
        .unwrap()
        .publish(
            &mut rt,
            &[spoil("egg"), LocalActivity::item_fuel(Default::default())],
        )
        .unwrap();
}

#[test]
fn a_catalog_change_reports_only_active_conflicts_and_allows_repair() {
    let store = runtime().context_store(P).unwrap().clone();
    let mut rt = Runtime::from_document(
        serde_json::from_value(json!({"projects":[{
            "id":P,"context_id":"game","planning":{"preserve_existing_mechanics":false},
            "factories":[{"id":F,"mechanics":[
                {"id":10,"mechanic":item_fuel("part")},
                {"id":11,"mechanic":item_fuel("inert"),"enabled":false},
                {"id":12,"mechanic":item_fuel("missing-mod")},
                {"id":13,"mechanic":item_fuel("")}
            ]}],
            "universes":[{"id":U,"mechanics":[
                {"id":20,"mechanic":local(item_fuel("part"))},
                {"id":21,"mechanic":local(item_fuel("inert")),"enabled":false},
                {"id":22,"mechanic":local(item_fuel("missing-mod"))},
                {"id":23,"mechanic":local(item_fuel(""))}
            ]}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    rt.install_context("game".into(), store.clone()).unwrap();
    let before = rt.state().read_snapshot();
    assert!(rt.solve(P, F).unwrap_err().to_string().contains("part"));
    assert!(rt.solve(P, U).unwrap_err().to_string().contains("part"));
    let view = rt.universe_snapshot_inputs(P, U).unwrap().preview();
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
    let f = rt.analysis_snapshot(P, Factory(F)).unwrap();
    let u = rt.analysis_snapshot(P, Universe(U)).unwrap();
    assert!(f.publish(&mut rt, &[item_fuel("inert")]).is_err());
    assert!(u.publish(&mut rt, &[local(item_fuel("inert"))]).is_err());
    assert!(before.is_current(rt.state()));
    for (scope, id) in [(Factory(F), MechanicId(10)), (Universe(U), MechanicId(20))] {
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
    let f = rt.solve_snapshot_inputs(P, F).unwrap();
    let u = rt.universe_snapshot_inputs(P, U).unwrap();
    // One purchase at 2, a 1x1 press and two disappearing items per second
    // costing (60 ticks / stack of 60) / 16 each.
    let expected = 2. + 1. + 2. / 16.;
    let (rows, cost, _) = solve_autoplan_column_gen(&f, |_, _| {}).unwrap();
    assert!(rows.contains(&spoil("fade")));
    assert!((cost - expected).abs() < 1e-7, "{cost}");
    let (located, cost, _) = solve_universe_autoplan_column_gen(&u, |_, _| {}).unwrap();
    assert!(located.contains(&local(spoil("fade"))));
    assert!((cost - expected).abs() < 1e-7, "{cost}");
    // Both tables have ID 2 and the same planet. Even so, a selected
    // column must never gain or lose its explicit site on publication.
    let factory = AnalysisSnapshot::Factory(f);
    let universe = AnalysisSnapshot::Universe(u);
    let before = rt.state().read_snapshot();
    assert!(factory.publish(&mut rt, &located).is_err());
    assert!(universe.publish(&mut rt, &rows).is_err());
    assert!(before.is_current(rt.state()));
    assert!(factory.publish(&mut rt, &rows).unwrap().changed);
    assert!(universe.publish(&mut rt, &located).unwrap().changed);
    for scope in [Factory(F), Universe(U)] {
        let SolveStatus::Solved { cost, .. } = rt.solve(P, scope).unwrap().status else {
            panic!("{scope:?} plan did not replay")
        };
        assert!((cost - expected).abs() < 1e-7, "{cost}");
    }
}
