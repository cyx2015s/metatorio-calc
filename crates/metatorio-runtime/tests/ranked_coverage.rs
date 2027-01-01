//! Shortlisting is a user restriction, not a proof of infeasibility. All four
//! rocket builders are legal; three lead the speed ranking but cannot carry
//! the payload in one launch. Adding their public lift cannot repair this.
#![cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "clarabel",
    feature = "soplex"
))]

#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

#[path = "../../../tests/support/order.rs"]
mod order;

use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    DualVar, IdWithQuality, ItemLaunchMechanic, LaunchChoice, LocalActivity, Location,
    RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    Diagnostic, ExternalInputId, FactoryId, MechanicId, ProductionEntry, TargetId,
};
use metatorio_factorio_project::{AppMessage, ProjectDocument, SettingAction, settings};
use metatorio_runtime::*;
use metatorio_solver::FailureReason;
use order::{F, P, U};
use serde_json::{Value, json};

const SCOPES: [FactoryId; 2] = [F, U];

fn catalog() -> PrototypeStore {
    let silo = |speed, weight| {
        json!({
            "crafting_categories":["rocket-building"],"fixed_recipe":"rocket-part",
            "crafting_speed":speed, "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "energy_source":{"type":"void"}, "energy_usage":"1kW",
            "surface_conditions":[{"property":"pressure","min":1}],
            "rocket_parts_required":2, "launch_to_space_platforms":true,
            "lift_weight":weight, "allowed_effects":["speed"], "module_slots":1
        })
    };
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{
            "plate":{"stack_size":100,"weight":100},
            "rocket-part":{"stack_size":1,"weight":100},
            "payload":{"stack_size":1,"weight":1500,
                "rocket_launch_products":[{"name":"science","amount":1}]},
            "science":{"stack_size":1,"weight":500}
        },
        "module":{"boost":{"category":"speed","tier":1,"effect":{"speed":1},"stack_size":50}},
        "recipe":{"rocket-part":{
            "category":"rocket-building","enabled":true,"energy_required":1,"allow_speed":true,
            "ingredients":[{"type":"item","name":"plate","amount":1}],
            "results":[{"type":"item","name":"rocket-part","amount":1}]
        }},
        "rocket-silo":{"fast-a":silo(4,500),"fast-b":silo(3,500),"fast-c":silo(2,500),
                       "heavy":silo(1,2000)}
    }))
    .unwrap()
}

fn workshop(planning: Value, manual: Option<&str>) -> Runtime {
    let item = |id: &str| DualVar::item(id.into());
    let mut p = order::project(
        "test",
        [([4, 5].map(TargetId), item("science"), 1.)],
        [
            ([6, 8].map(ExternalInputId), item("plate"), 1.),
            ([7, 9].map(ExternalInputId), item("payload"), 0.),
        ],
    );
    p.settings.ignore_productivity = true;
    p.planning = serde_json::from_value(planning).unwrap();
    p.planning.enumerate_modules.push("boost".into());
    if let Some(machine) = manual {
        let parts = LocalActivity::recipe(RecipeMechanic {
            machine: machine.into(),
            recipe: "rocket-part".into(),
            ..Default::default()
        });
        let launch = LocalActivity::item_launch(ItemLaunchMechanic {
            item: "payload".into(),
            launch: LaunchChoice::Silo("heavy".into()),
        });
        order::add_local(&mut p, [10, 12].map(MechanicId), parts, true);
        order::add_local(&mut p, [11, 13].map(MechanicId), launch, true);
    }
    order::install_store(catalog(), p)
}

fn both(rt: &Runtime, silos: Option<f64>) {
    for scope in SCOPES {
        let result = rt.solve(P, scope).unwrap();
        assert_eq!(result.scope_key(), (P, scope));
        let (silos, mechanics) = match (silos, &result.status) {
            (
                Some(n),
                SolveStatus::Solved {
                    cost, mechanics, ..
                },
            ) => {
                // Two plates and one launch cost 18 regardless of builder throughput.
                assert!((cost - (18. + n)).abs() < 1e-6, "{result:?}");
                (n, mechanics)
            }
            (
                None,
                SolveStatus::NotSolved {
                    reason: FailureReason::Infeasible,
                    ..
                },
            ) => continue,
            _ => panic!("expected {silos:?} heavy silos, got {result:?}"),
        };
        let plates = order::purchased(scope, &result.report, &DualVar::item("plate".into()));
        assert!((plates - 2.).abs() < 1e-6, "{plates}");
        let rows = rt.state().read_scope(P, scope).unwrap();
        let builder = rows
            .rows()
            .find(|r| r.enabled && r.content.recipe.is_some())
            .unwrap();
        let parts = builder.content;
        assert_eq!(parts.machine.unwrap().id, "heavy");
        if silos == 1. {
            assert_eq!(
                parts.modules.unwrap().modules,
                [IdWithQuality::from("boost")]
            );
        }
        let machine = mechanics.iter().find(|m| m.mechanic == builder.id).unwrap();
        assert_eq!(machine.location, Some(Location::planet("nauvis")));
        assert!((machine.amount - silos).abs() < 1e-6, "{machine:?}");
    }
}

#[test]
fn manual_rows_are_not_restricted_by_the_planning_shortlist() {
    // Two plates at 1 each, two single-tile silos at one part/s each,
    // one launch at 16. Only the fourth machine can supply the 2000 g batch.
    both(
        &workshop(json!({"alternative_count":3}), Some("heavy")),
        Some(2.),
    );
    both(&workshop(json!({}), Some("fast-a")), None);
}

#[cfg(feature = "highs")]
#[test]
fn unbounded_defaults_find_the_fourth_lift_grade_in_both_searches() {
    use metatorio_factorio_engine::PlanMethod;
    use planner::PlanMode;
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for planning in [
            json!({}),
            json!({"alternative_count":null}),
            json!({"alternative_count":4}),
        ] {
            let mut rt = workshop(planning, None);
            mode.install(&mut rt);
            for scope in SCOPES {
                let point = rt.auto_plan(P, scope).unwrap();
                let report = &point.report;
                let plan = report.plan.as_ref().unwrap();
                match mode {
                    PlanMode::Optimized => {
                        assert!(matches!(plan.method, PlanMethod::ColumnGeneration { .. }))
                    }
                    PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                }
                // One speed module doubles throughput. The large silo now
                // needs one tile, not two. The material and launch cost stay.
                assert!((plan.objective - 19.).abs() < 1e-6, "{plan:?}");
                assert!(
                    report.planning_notices.is_empty(),
                    "{:?}",
                    report.planning_notices
                );
            }
            both(&rt, Some(1.));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn an_explicit_three_machine_limit_keeps_the_diagnostic_and_does_not_publish() {
    for mode in [planner::PlanMode::Optimized, planner::PlanMode::Physical] {
        let mut rt = workshop(json!({"alternative_count":3}), None);
        mode.install(&mut rt);
        let before = rt.state().revision();
        for scope in SCOPES {
            let diagnostic = Diagnostic::from(rt.auto_plan(P, scope).unwrap_err());
            assert_eq!(
                diagnostic.reason,
                Some(FailureReason::Infeasible),
                "{diagnostic}"
            );
            assert!(
                diagnostic.message.contains("3/4") && diagnostic.message.contains("heavy"),
                "{diagnostic}"
            );
        }
        assert_eq!(rt.state().revision(), before);
        rt.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<settings::fields::AlternativeCount>(Some(4)),
        })
        .unwrap();
        for scope in SCOPES {
            rt.auto_plan(P, scope).unwrap();
        }
        let saved = serde_json::to_vec(&rt.document_for_save(P).unwrap()).unwrap();
        let mut reopened = Runtime::from_document(serde_json::from_slice(&saved).unwrap()).unwrap();
        reopened.install_context("test".into(), catalog()).unwrap();
        both(&reopened, Some(1.));
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_fully_disabled_constant_panel_must_not_take_the_one_available_slot() {
    use metatorio_core::{IdWithQuality, SolarMechanic};
    use metatorio_runtime::solve::factory_candidates;
    let panel = |name: &str| {
        LocalActivity::solar(SolarMechanic {
            solar_panel: name.into(),
            accumulator: IdWithQuality::new("", "normal"),
        })
    };
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{"surface_properties":{"day-night-cycle":25200}}},
        "quality":{"normal":{"level":0}},
        "solar-panel":{
            "large":{"production":"100W","performance_at_day":1,"performance_at_night":1},
            "small":{"production":"50W","performance_at_day":1,"performance_at_night":1}
        }
    }))
    .unwrap();
    for preserve in [false, true] {
        let mut p: ProjectDocument = serde_json::from_value(json!({
            "id":P,"context_id":"solar","settings":{"all_accessible":true},
            "planning":{"alternative_count":1,"preserve_existing_mechanics":preserve},
            "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"},"targets":[{"id":9,"flow":"Electricity","amount":100.}]}]
        }))
        .unwrap();
        p.factories_mut()
            .next()
            .unwrap()
            .mechanics
            .push(ProductionEntry {
                id: MechanicId(3),
                enabled: false,
                mechanic: panel("large").into(),
            });
        let rt = order::install_store(store.clone(), p);
        let snap = rt.factory_snapshot(P, F).unwrap();
        let (plan, report) = snap.plan(|_| {}).unwrap();
        let expected = panel(if preserve { "small" } else { "large" });
        let actual = factory_candidates(&snap).unwrap();
        assert!(
            actual
                .iter()
                .map(|m| &m.activity)
                .filter(|m| m.kind() == MechanicKind::Solar)
                .eq([&expected])
        );
        assert!(plan.iter().map(|m| &m.activity).any(|m| m == &expected));
        assert_eq!(report.planning_notices.is_empty(), preserve);
    }
}

#[cfg(feature = "highs")]
#[test]
fn solar_ranking_counts_usable_pairs_and_ignores_dormant_storage() {
    use metatorio_core::{IdWithQuality, SolarMechanic};
    use metatorio_runtime::solve::factory_candidates;
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{"surface_properties":{"day-night-cycle":25200}}},
        "quality":{"normal":{"level":0}},
        "solar-panel":{
            "large":{"production":"200W","performance_at_day":1,"performance_at_night":0},
            "small":{"production":"100W","performance_at_day":1,"performance_at_night":0},
            "steady":{"production":"50W","performance_at_day":1,"performance_at_night":1}
        },
        "accumulator":{
            "big":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"}},
            "little":{"energy_source":{"type":"electric","buffer_capacity":"2MJ"}}
        }
    }))
    .unwrap();
    let pair = |panel: &str, storage: &str| {
        LocalActivity::solar(SolarMechanic {
            solar_panel: IdWithQuality::new(panel, "normal"),
            accumulator: IdWithQuality::new(storage, "normal"),
        })
    };
    let choices = |disabled: Vec<LocalActivity>, limit: Option<usize>| {
        let mut p: ProjectDocument = serde_json::from_value(json!({
            "id":P,"context_id":"solar","settings":{"all_accessible":true},
            "planning":{"alternative_count":limit,"preserve_existing_mechanics":true},
            "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"},"targets":[{"id":9,"flow":"Electricity","amount":100.}]}]
        }))
        .unwrap();
        p.factories_mut().next().unwrap().mechanics = disabled
            .into_iter()
            .enumerate()
            .map(|(i, mechanic)| ProductionEntry {
                id: MechanicId((3 + i) as _),
                enabled: false,
                mechanic: mechanic.into(),
            })
            .collect();
        let rt = order::install_store(store.clone(), p);
        let snap = rt.factory_snapshot(P, F).unwrap();
        let c = factory_candidates(&snap).unwrap();
        let rows: Vec<_> = c
            .iter()
            .map(|m| &m.activity)
            .filter(|m| m.kind() == MechanicKind::Solar)
            .cloned()
            .collect();
        let (plan, report) = snap.plan(|_| {}).unwrap();
        assert!(plan.iter().map(|m| &m.activity).any(|m| rows.contains(m)));
        (rows, report.planning_notices)
    };
    let mut disabled = vec![pair("large", "big")];
    let (rows, note) = choices(disabled.clone(), Some(1));
    assert_eq!(rows, [pair("large", "little")]);
    assert!(!note.is_empty());
    disabled.push(pair("large", "little"));
    let (rows, note) = choices(disabled.clone(), Some(1));
    assert_eq!(rows, [pair("small", "big")]);
    assert!(!note.is_empty());
    disabled.push(pair("steady", "big"));
    let (rows, note) = choices(disabled, None);
    assert_eq!(rows, [pair("small", "big"), pair("small", "little")]);
    assert!(note.is_empty(), "{note:?}");
}
