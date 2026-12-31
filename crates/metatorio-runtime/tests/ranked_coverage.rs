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

use metatorio_core::{
    DualVar, IdWithQuality, ItemLaunchMechanic, LaunchChoice, LocalActivity, Location,
    RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    solve::{FailureReason, ProductionStatus, SolveDiagnostics},
    *,
};
use order::{F, P, U};
use serde_json::{Value, json};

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
    let item = |id: &str| DualVar::Item(id.into());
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
    fn loads<M: std::fmt::Debug, I: std::fmt::Debug>(
        status: &ProductionStatus<M, I>,
        silos: Option<f64>,
    ) -> &[M] {
        match (status, silos) {
            (
                ProductionStatus::Solved {
                    cost, mechanics, ..
                },
                Some(n),
            ) => {
                // Two plates and one launch cost 18 regardless of builder throughput.
                assert!((cost - (18. + n)).abs() < 1e-6, "{status:?}");
                mechanics
            }
            (
                ProductionStatus::NotSolved {
                    reason: FailureReason::Infeasible,
                    ..
                },
                None,
            ) => &[],
            _ => panic!("expected {silos:?} heavy silos, got {status:?}"),
        }
    }
    let f = rt.solve_factory(P, F).unwrap();
    let u = rt.solve_universe(P, U).unwrap();
    let local = loads(&f.status, silos);
    let remote = loads(&u.status, silos);
    let Some(silos) = silos else { return };
    let builder = |scope, report: &SolveDiagnostics| {
        let plates = order::purchased(scope, report, &DualVar::Item("plate".into()));
        assert!((plates - 2.).abs() < 1e-6, "{plates}");
        let rows = rt.state().read_scope(P, scope).unwrap();
        let builder = rows
            .rows()
            .find(|r| r.enabled && r.local().and_then(|m| m.recipe).is_some())
            .unwrap();
        let parts = builder.local().unwrap();
        assert_eq!(parts.machine.unwrap().id, "heavy");
        if silos == 1. {
            assert_eq!(
                parts.modules.unwrap().modules,
                [IdWithQuality::from("boost")]
            );
        }
        builder.id
    };
    let here = builder(F.into(), &f.report);
    let there = builder(U.into(), &u.report);
    let machine = local.iter().find(|m| m.mechanic == here).unwrap();
    let placed = remote.iter().find(|m| m.mechanic == there).unwrap();
    assert_eq!(placed.location, Location::planet("nauvis"));
    for amount in [machine.amount, placed.amount] {
        assert!((amount - silos).abs() < 1e-6, "{amount}");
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
    use metatorio_runtime::solve::PlanMethod;
    use planner::PlanMode;
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for planning in [
            json!({}),
            json!({"alternative_count":null}),
            json!({"alternative_count":4}),
        ] {
            let mut rt = workshop(planning, None);
            mode.install(&mut rt);
            let f = rt.auto_plan(P, F).unwrap();
            let u = rt.auto_plan_universe(P, U).unwrap();
            for report in [f.report, u.report] {
                let plan = report.plan.unwrap();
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
        for err in [
            rt.auto_plan(P, F).unwrap_err(),
            rt.auto_plan_universe(P, U).unwrap_err(),
        ] {
            let diagnostic = Diagnostic::from(err);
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
        rt.auto_plan(P, F).unwrap();
        rt.auto_plan_universe(P, U).unwrap();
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
    use metatorio_runtime::solve::factory_candidates_with_coverage;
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
            "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"}}]
        }))
        .unwrap();
        p.factories_mut()
            .next()
            .unwrap()
            .mechanics
            .push(MechanicEntry {
                id: MechanicId(3),
                enabled: false,
                mechanic: panel("large"),
            });
        let rt = order::install_store(store.clone(), p);
        let snap = rt.solve_snapshot_inputs(P, F).unwrap();
        let candidates = factory_candidates_with_coverage(&snap).unwrap();
        let actual = candidates
            .mechanics
            .into_iter()
            .filter(|m| m.kind() == MechanicKind::Solar)
            .collect::<Vec<_>>();
        assert_eq!(actual, [panel(if preserve { "small" } else { "large" })]);
        assert_eq!(candidates.coverage.notices().is_empty(), preserve);
    }
}

#[cfg(feature = "highs")]
#[test]
fn solar_ranking_counts_usable_pairs_and_ignores_dormant_storage() {
    use metatorio_core::{IdWithQuality, SolarMechanic};
    use metatorio_runtime::solve::factory_candidates_with_coverage;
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
            "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"}}]
        }))
        .unwrap();
        p.factories_mut().next().unwrap().mechanics = disabled
            .into_iter()
            .enumerate()
            .map(|(i, mechanic)| MechanicEntry {
                id: MechanicId((3 + i) as _),
                enabled: false,
                mechanic,
            })
            .collect();
        let rt = order::install_store(store.clone(), p);
        let c = factory_candidates_with_coverage(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        let rows: Vec<_> = c
            .mechanics
            .into_iter()
            .filter(|m| m.kind() == MechanicKind::Solar)
            .collect();
        (rows, c.coverage.notices().join(" / "))
    };
    let mut disabled = vec![pair("large", "big")];
    let (rows, note) = choices(disabled.clone(), Some(1));
    assert_eq!(rows, [pair("large", "little")]);
    assert!(
        note.contains("太阳能板") && note.contains("1/3") && !note.contains("蓄电器"),
        "{note}"
    );
    disabled.push(pair("large", "little"));
    let (rows, note) = choices(disabled.clone(), Some(1));
    assert_eq!(rows, [pair("small", "big")]);
    assert!(
        note.contains("太阳能板") && note.contains("1/2") && note.contains("蓄电器"),
        "{note}"
    );
    disabled.push(pair("steady", "big"));
    let (rows, note) = choices(disabled, None);
    assert_eq!(rows, [pair("small", "big"), pair("small", "little")]);
    assert!(note.is_empty(), "{note}");
}
