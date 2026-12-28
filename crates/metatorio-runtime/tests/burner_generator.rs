//! Both registered planners must preserve the generator and its item
//! conversion through reachability checks, optimization and replay.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{analysis::AnalysisScope, *};
use serde_json::{Value, json};

#[path = "burner_generator/metered.rs"]
mod metered;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn data() -> Value {
    json!({
        "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
        "item":{
            "charged":{"stack_size":10,"weight":1000,"fuel_value":"800MJ","fuel_categories":["other","cell"],"burnt_result":"spent"},
            "spent":{"stack_size":10,"weight":1000}
        },
        "burner-generator":{"wheel":{
            "max_power_output":"111MW", "collision_box":[[0,0],[1,1]],
            "burner":{"type":"burner","fuel_inventory_size":1,"fuel_categories":["cell"],
                "burnt_inventory_size":1,"effectivity":2,"emissions_per_minute":{"pollution":0}},
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}
        }}
    })
}

fn runtime(data: &Value, target: f64) -> Runtime {
    with_target(data, DualVar::Electricity, target)
}

fn with_target(data: &Value, flow: DualVar, target: f64) -> Runtime {
    install(
        data,
        project(flow, target, DualVar::Item("charged".into()), 800.),
    )
}

fn project(flow: DualVar, target: f64, source: DualVar, price: f64) -> ProjectDocument {
    let here = Location::planet("nauvis");
    serde_json::from_value(json!({
        "id":P,"context_id":"power","settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"preserve_existing_mechanics":false},
        "factories":[{"id":F,"settings":{"planet":"nauvis"},"strict_source":true,
            "external_inputs":[{"id":4,"flow":source,"penalty":price}],
            "targets":[{"id":5,"flow":flow,"amount":target}]}],
        "universes":[{"id":U,"strict_source":true,
            "external_inputs":[{"id":6,"flow":LocatedDualVar::new(here.clone(),source),"penalty":price}],
            "targets":[{"id":7,"flow":LocatedDualVar::new(here,flow),"amount":target}]}]
    })).unwrap()
}

fn install(data: &Value, project: ProjectDocument) -> Runtime {
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("power".into(), PrototypeStore::load(data).unwrap())
        .unwrap();
    rt
}

fn check_cost(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} vs {expected}");
}

#[test]
fn both_scopes_dispatch_by_prototype_and_pay_for_the_fuel() {
    // One square of machinery plus 800 per 800 MJ of fuel. At 22 MW the
    // default efficiency costs 22. The 111 MW model consumes 55.5 MJ/s.
    for (power, watts, expected_cost, cells) in [
        ("22MW", 22_000_000., 23., 0.0275),
        ("111MW", 111_000_000., 56.5, 0.069375),
    ] {
        let mut d = data();
        let g = &mut d["burner-generator"]["wheel"];
        g["max_power_output"] = json!(power);
        if power == "22MW" {
            g["burner"].as_object_mut().unwrap().remove("effectivity");
        }
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = runtime(&d, watts);
            mode.install(&mut rt);
            let f = rt.auto_plan(P, F).unwrap();
            let u = rt.auto_plan_universe(P, U).unwrap();
            assert!(f.report.planning_notices.is_empty());
            assert!(u.report.planning_notices.is_empty());
            let SolveStatus::Solved {
                cost, mechanics, ..
            } = f.status
            else {
                panic!("{f:?}")
            };
            check_cost(cost, expected_cost);
            let factory = rt.state().read_scope(P, AnalysisScope::Factory(F)).unwrap();
            assert_eq!(factory.len(), 2);
            for row in factory.rows() {
                let amount = mechanics
                    .iter()
                    .find(|m| m.mechanic == row.id)
                    .unwrap()
                    .amount;
                let local = row.local().unwrap();
                match local.kind {
                    MechanicKind::Generator => {
                        assert_eq!(local.machine.unwrap(), &IdWithQuality::from("wheel"));
                        assert!(local.fluid.unwrap().is_empty() && local.input.unwrap().is_none());
                        check_cost(amount, 1.);
                    }
                    MechanicKind::ItemFuel => {
                        assert_eq!(local.item.unwrap(), &IdWithQuality::from("charged"));
                        check_cost(amount, cells);
                    }
                    other => panic!("{other:?}"),
                }
            }
            let UniverseSolveStatus::Solved { cost, .. } = u.status else {
                panic!("{u:?}")
            };
            check_cost(cost, expected_cost);
            let universe = rt
                .state()
                .read_scope(P, AnalysisScope::Universe(U))
                .unwrap();
            assert_eq!(universe.len(), factory.len());
            for row in factory.rows() {
                assert!(universe.rows().any(|m| {
                    m.location == Some(&Location::planet("nauvis")) && m.local() == row.local()
                }));
            }
            let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
                panic!()
            };
            check_cost(cost, expected_cost);
            let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status
            else {
                panic!()
            };
            check_cost(cost, expected_cost);
        }
    }
}

fn spent_target(data: &Value) -> Runtime {
    with_target(data, DualVar::Item("spent".into()), 1.)
}

#[test]
fn spent_fuel_requires_a_sink_on_both_sides_of_the_compatibility_link() {
    // One spent cell/s needs 800 MJ/s at the burner. Its output electricity
    // can be a surplus. Neither end of the accounting link can be discarded.
    let mut rt = spent_target(&data());
    let expected = 800. + 1_600. / 111.;
    let f = rt.auto_plan(P, F).unwrap();
    let SolveStatus::Solved { cost, .. } = f.status else {
        panic!("{f:?}")
    };
    check_cost(cost, expected);
    let u = rt.auto_plan_universe(P, U).unwrap();
    let UniverseSolveStatus::Solved { cost, .. } = u.status else {
        panic!("{u:?}")
    };
    check_cost(cost, expected);
    let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    check_cost(cost, expected);
    let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status else {
        panic!()
    };
    check_cost(cost, expected);
    // With a real generator still present, an exact 111 MW target cannot
    // coexist with the full 1/s of spent fuel.
    rt.dispatch(AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::Target(TargetAction::Add {
            id: Some(TargetId(100)),
            flow: DualVar::Electricity,
            amount: 111_000_000.,
        })),
    })
    .unwrap();
    assert!(matches!(
        rt.solve_factory(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    assert!(rt.auto_plan(P, F).is_err());
}

#[test]
fn conversion_alone_cannot_produce_spent_fuel() {
    let mut d = data();
    d.as_object_mut().unwrap().remove("burner-generator");
    let mut rt = spent_target(&d);
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());
}

#[test]
fn fuel_category_and_spent_slot_are_both_required() {
    for (key, value) in [
        ("fuel_categories", json!(["chemical"])),
        ("burnt_inventory_size", json!(0)),
    ] {
        let mut d = data();
        d["burner-generator"]["wheel"]["burner"][key] = value;
        let mut rt = runtime(&d, 111_000_000.);
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan_universe(P, U).is_err());
    }
}

#[test]
fn invalid_generator_is_explained_even_if_an_alternative_succeeds() {
    let mut d = data();
    d["burner-generator"]["wheel"]["max_power_output"] = json!("0W");
    let mut rt = runtime(&d, 111_000_000.);
    for error in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan_universe(P, U).unwrap_err(),
    ] {
        let message = error.to_string();
        assert!(
            message.contains("wheel") && message.contains("额定发电功率"),
            "{message}"
        );
    }
    d["burner-generator"]["clean"] = data()["burner-generator"]["wheel"].clone();
    let mut rt = runtime(&d, 111_000_000.);
    for report in [
        rt.auto_plan(P, F).unwrap().report,
        rt.auto_plan_universe(P, U).unwrap().report,
    ] {
        assert!(
            report
                .planning_notices
                .iter()
                .any(|note| note.contains("wheel") && note.contains("额定发电功率"))
        );
    }
}
