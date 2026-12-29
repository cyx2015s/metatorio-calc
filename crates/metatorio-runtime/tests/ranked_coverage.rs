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

use metatorio_core::{
    DualVar, ItemLaunchMechanic, LaunchChoice, LocalActivity, LocalLocatedMechanic, LocatedDualVar,
    LocatedMechanic, Location, RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    solve::{FailureReason, ProductionStatus},
    *,
};
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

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

fn order(planning: Value, manual: Option<&str>) -> Runtime {
    let mut p: ProjectDocument = serde_json::from_value(json!({
        "id":P, "context_id":"test", "settings":{"all_accessible":true, "ignore_productivity":true},
        "planning":planning,
        "factories":[{"id":F,"strict_source":true,"settings":{"planet":"nauvis"}}],
        "universes":[{"id":U,"strict_source":true}]
    }))
    .unwrap();
    p.planning.enumerate_modules.push("boost".into());
    let f = &mut p.factories[0];
    let u = &mut p.universes[0];
    let planet = Location::planet("nauvis");
    let product = DualVar::Item("science".into());
    f.targets.push(FlowTarget {
        id: TargetId(4),
        flow: product.clone(),
        amount: 1.,
    });
    u.targets.push(FlowTarget {
        id: TargetId(5),
        flow: LocatedDualVar::new(planet.clone(), product),
        amount: 1.,
    });
    for (id, material, penalty) in [(6, "plate", 1.), (7, "payload", 0.)] {
        let flow = DualVar::Item(material.into());
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(id),
            flow: flow.clone(),
            penalty,
        });
        u.external_inputs.push(ExternalInput {
            id: ExternalInputId(id + 2),
            flow: LocatedDualVar::new(planet.clone(), flow),
            penalty,
        });
    }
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
        for (id, mechanic) in [(10, parts), (11, launch)] {
            f.mechanics.push(MechanicEntry {
                id: MechanicId(id),
                enabled: true,
                mechanic: mechanic.clone(),
            });
            u.mechanics.push(UniverseMechanicEntry {
                id: MechanicId(id + 2),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: planet.clone(),
                    mechanic,
                }),
            });
        }
    }
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("test".into(), catalog()).unwrap();
    rt
}

fn both(rt: &Runtime, expected: Option<f64>) {
    fn check<M: std::fmt::Debug, I: std::fmt::Debug>(
        status: &ProductionStatus<M, I>,
        expected: Option<f64>,
    ) {
        match (status, expected) {
            (ProductionStatus::Solved { cost, .. }, Some(value)) => {
                assert!((cost - value).abs() < 1e-6, "{status:?}")
            }
            (
                ProductionStatus::NotSolved {
                    reason: FailureReason::Infeasible,
                    ..
                },
                None,
            ) => (),
            _ => panic!("expected {expected:?}, got {status:?}"),
        }
    }
    check(&rt.solve_factory(P, F).unwrap().status, expected);
    check(&rt.solve_universe(P, U).unwrap().status, expected);
}

#[test]
fn manual_rows_are_not_restricted_by_the_planning_shortlist() {
    // Two plates at 1 each, two single-tile silos at one part/s each,
    // one launch at 16. Only the fourth machine can supply the 2000 g batch.
    both(
        &order(json!({"alternative_count":3}), Some("heavy")),
        Some(20.),
    );
    both(&order(json!({}), Some("fast-a")), None);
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
            let mut rt = order(planning, None);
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
            both(&rt, Some(19.));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn an_explicit_three_machine_limit_keeps_the_diagnostic_and_does_not_publish() {
    for mode in [planner::PlanMode::Optimized, planner::PlanMode::Physical] {
        let mut rt = order(json!({"alternative_count":3}), None);
        mode.install(&mut rt);
        let before = rt.state().revision();
        for err in [
            rt.auto_plan(P, F).unwrap_err(),
            rt.auto_plan_universe(P, U).unwrap_err(),
        ] {
            let reason = err.to_string();
            assert!(
                reason.contains("3/4") && reason.contains("heavy"),
                "{reason}"
            );
        }
        assert_eq!(rt.state().revision(), before);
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
        p.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(3),
            enabled: false,
            mechanic: panel("large"),
        });
        let mut rt = Runtime::from_document(AppDocument {
            projects: vec![p],
            ..Default::default()
        })
        .unwrap();
        rt.install_context("solar".into(), store.clone()).unwrap();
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
        p.factories[0].mechanics = disabled
            .into_iter()
            .enumerate()
            .map(|(i, mechanic)| MechanicEntry {
                id: MechanicId((3 + i) as _),
                enabled: false,
                mechanic,
            })
            .collect();
        let mut rt = Runtime::from_document(AppDocument {
            projects: vec![p],
            ..Default::default()
        })
        .unwrap();
        rt.install_context("solar".into(), store.clone()).unwrap();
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
