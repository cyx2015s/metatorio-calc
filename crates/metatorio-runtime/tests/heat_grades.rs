//! A heat buffer sets the upper bound on supply temperature. A consumer
//! requires a minimum working temperature, independently of its fluid output.
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;
use metatorio_core::Resource;
use metatorio_core::mechanic::MechanicKind;
use metatorio_factorio_catalog::preset::{MechanicAction, SelectionEdit};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult, PriceReport};
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_factorio_model::plan::PlanColumn;
use metatorio_factorio_model::{
    Diagnostic, ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry,
    ProjectId, RuntimeError, TargetId,
};
use metatorio_factorio_project::{
    AppDocument, AppMessage, BudgetEdit, ExpressionTerm, ExternalInputAction, FactoryDocument,
    ProjectDocument, ProjectSettings, ScopeAction, SettingAction, TargetAction,
    TargetExpressionAction, settings, state,
};
use metatorio_solver::LpSolver;
#[cfg(feature = "highs")]
use planner::PlanMode;

use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, Location, ReactorMechanic, RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);
const MW: f64 = 1e6;

fn item(name: &str) -> DualVar {
    DualVar::item(IdWithQuality::new(name, "normal"))
}
fn heat(t: f64) -> DualVar {
    DualVar::heat_at(t)
}
fn home() -> Location {
    Location::planet("nauvis")
}
fn fixture(
    reactors: &[&str],
    demand: &[(&str, f64)],
    supplies: &[DualVar],
    remote: bool,
) -> Runtime {
    let reactor = |t: f64| {
        json!({"consumption":"1MW","neighbour_bonus":0,"energy_source":{"type":"void"},
           "heat_buffer":{"max_temperature":t,"max_transfer":"1MW","specific_heat":"1MJ",
               "connections":[{"position":[0,0],"direction":0}]}})
    };
    let mut isolated = reactor(100_000.);
    isolated["heat_buffer"]["connections"] = json!({});
    let machine = |name: &str, t: f64| {
        json!({"crafting_speed":1,"crafting_categories":[name],"energy_usage":"1MW",
            "energy_source":{"type":"heat","min_working_temperature":t,"max_temperature":10000,"max_transfer":"1MW","specific_heat":"1MJ"}})
    };
    let recipe = |name: &str| json!({"category":name,"enabled":true,"energy_required":1,"ingredients":[],"results":[{"type":"item","name":name,"amount":1}]});
    let store = PrototypeStore::load(&json!({
        "item":{"hot":{"stack_size":100},"cool":{"stack_size":100},"warm":{"stack_size":100}},
        "planet":{"nauvis":{},"remote":{}},
        "reactor":{"isolated":isolated,"nuclear":reactor(1000.),"almost":reactor(4999.99),"threshold":reactor(5000.),"equal":reactor(5000. + 1. / 60.),"antimatter":reactor(10000.)},
        "assembling-machine":{"hot":machine("hot",5000.),"cool":machine("cool",500.),"warm":machine("warm",15.)},
        "recipe":{"hot":recipe("hot"),"cool":recipe("cool"),"warm":recipe("warm")}
    })).unwrap();
    let mut factory = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    for (i, &name) in reactors.iter().enumerate() {
        factory.mechanics.push(ProductionEntry {
            id: MechanicId(10 + i as u64),
            enabled: true,
            mechanic: LocalActivity::reactor(ReactorMechanic {
                reactor: name.into(),
                neighbours: Some(0),
                fuel: None,
            })
            .into(),
        });
    }
    for (i, &(name, amount)) in demand.iter().enumerate() {
        let flow = if name == "heating" {
            DualVar::heat()
        } else {
            factory.mechanics.push(ProductionEntry {
                id: MechanicId(20 + i as u64),
                enabled: true,
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    recipe: name.into(),
                    machine: name.into(),
                    ..Default::default()
                })
                .into(),
            });
            item(name)
        };
        factory.targets.push(FlowTarget {
            id: TargetId(30 + i as u64),
            flow: flow.into(),
            amount,
        });
    }
    for (i, flow) in supplies.iter().enumerate() {
        factory.external_inputs.push(ExternalInput {
            id: ExternalInputId(40 + i as u64),
            flow: flow.clone().into(),
            penalty: (i as f64 + 1.) / MW,
        });
    }
    build_runtime(store, factory, remote)
}

fn build_runtime(store: PrototypeStore, factory: FactoryDocument, remote: bool) -> Runtime {
    let source_location = if remote {
        Location::planet("remote")
    } else {
        home()
    };
    let universe = FactoryDocument {
        discover_sites: true,
        id: U,
        strict_source: true,
        mechanics: factory
            .mechanics
            .iter()
            .map(|entry| ProductionEntry {
                id: MechanicId(100 + entry.id.0),
                enabled: true,
                mechanic: PlanColumn::placed(
                    entry.mechanic.activity.clone(),
                    Some(
                        if entry.mechanic.components().kind == MechanicKind::Reactor {
                            source_location.clone()
                        } else {
                            home()
                        },
                    ),
                ),
            })
            .collect(),
        targets: factory
            .targets
            .iter()
            .map(|target| FlowTarget {
                id: TargetId(100 + target.id.0),
                flow: Resource::new(home(), target.flow.flow.clone()),
                amount: target.amount,
            })
            .collect(),
        external_inputs: factory
            .external_inputs
            .iter()
            .map(|input| ExternalInput {
                id: ExternalInputId(100 + input.id.0),
                flow: Resource::new(source_location.clone(), input.flow.flow.clone()),
                penalty: input.penalty,
            })
            .collect(),
        ..Default::default()
    };
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory, universe],
            id: P,
            context_id: Some("test".into()),
            settings: ProjectSettings {
                all_accessible: true,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("test".into(), store).unwrap();
    rt
}
fn solve(rt: &mut Runtime) -> SolveStatus {
    rt.solve(P, F).unwrap().into_result().status
}
fn close(x: f64, y: f64) {
    assert!((x - y).abs() < 1e-6, "{x} != {y}");
}
fn prices(rt: &Runtime, scope: FactoryId) -> PriceReport {
    let result = rt
        .factory_snapshot(P, scope)
        .unwrap()
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap()
        .result;
    let AnalysisResult::RecipeLoss(p) = result else {
        panic!()
    };
    p
}

#[cfg(feature = "highs")]
fn exchanger(t: f64) -> Runtime {
    let store = PrototypeStore::load(&json!({
        "planet": {"nauvis": {}, "remote": {}},
        "fluid": {
            "water": {"default_temperature":15, "heat_capacity":"200J"},
            "steam": {"default_temperature":15, "max_temperature":5000, "heat_capacity":"200J"}
        },
        "boiler": {"big": {
            "mode":"output-to-separate-pipe", "target_temperature":5000,
            "energy_consumption":"560MW",
            "energy_source":{"type":"heat", "min_working_temperature":5000,
                "max_temperature":10000,"specific_heat":"1MJ","max_transfer":"2GW"},
            "fluid_box":{"filter":"water"}, "output_fluid_box":{"filter":"steam"}
        }}
    }))
    .unwrap();
    let factory = FactoryDocument {
        id: F,
        strict_source: true,
        targets: vec![FlowTarget {
            id: TargetId(30),
            flow: DualVar::fluid("steam".into(), [5000.into(); 2]).into(),
            amount: 60. / 0.997,
        }],
        external_inputs: vec![
            ExternalInput {
                id: ExternalInputId(40),
                flow: DualVar::fluid("water".into(), [15.into(); 2]).into(),
                penalty: 0.,
            },
            ExternalInput {
                id: ExternalInputId(41),
                flow: heat(t).into(),
                penalty: 1. / MW,
            },
        ],
        ..Default::default()
    };
    build_runtime(store, factory, false)
}

#[cfg(feature = "highs")]
#[test]
fn exchanger_matches_engine_at_zero_partial_and_rated_heat() {
    // Factorio 2.1.25, SE 0.7.64. A 1 MJ/°C buffer at 5001 °C allows
    // 60 MW, even if the external source has unlimited power at that grade.
    for (t, mw) in [
        (5000., 0.),
        (5000.01, 0.6),
        (5001., 60.),
        (5009., 540.),
        (5000. + 560. / 60., 560.),
        (10000., 560.),
    ] {
        let mut rt = exchanger(t);
        let local = rt.auto_plan(P, F);
        let universe = rt.auto_plan(P, U);
        if mw == 0. {
            assert_eq!(
                Diagnostic::from(local.unwrap_err()).code,
                "auto-plan-not-solved"
            );
            assert_eq!(
                Diagnostic::from(universe.unwrap_err()).code,
                "auto-plan-not-solved"
            );
            continue;
        }
        let local = local.unwrap();
        let universe = universe.unwrap();
        let SolveStatus::Solved { cost, .. } = local.status else {
            panic!("no local plan at {t}: {:?}", local.status)
        };
        let SolveStatus::Solved { cost: joint, .. } = universe.status else {
            panic!("no universe plan at {t}: {:?}", universe.status)
        };
        close(cost, joint);
        let SolveStatus::Solved {
            mechanics,
            cost: replayed,
            ..
        } = solve(&mut rt)
        else {
            panic!()
        };
        close(cost, replayed);
        // Writeback intentionally retains even tiny residuals. Check actual
        // throughput at every grade instead of relying on the document size.
        let mut used = 0.;
        let mut equipment = 0.;
        let factory = rt.state().read_scope(P, F).unwrap();
        for entry in factory.rows() {
            let b = entry.content;
            assert_eq!(b.kind, MechanicKind::Boiler);
            let solved = mechanics.iter().find(|m| m.mechanic == entry.id).unwrap();
            if *b.heat.unwrap() == (mw < 560.).then_some(t) {
                used += solved.amount;
            } else {
                assert!(solved.amount.abs() < 1e-9);
            }
            equipment += solved.amount * solved.cost;
        }
        close(used, 60. / mw);
        close(cost - equipment, 60.);
    }
}
#[cfg(feature = "highs")]
#[test]
fn a_measured_heat_inlet_is_a_load_option_not_a_source() {
    // Nothing in the catalog or balances names the intermediate inlet.
    // At 5000.5°C this exchanger can use exactly 30 MW, so we need two.
    for source in [10000., 5000.25] {
        let mut rt = exchanger(source);
        let f = F;
        let u = U;
        for (scope, location) in [(f, None), (u, Some(home()))] {
            rt.dispatch(AppMessage::edit(
                P,
                scope,
                ScopeAction::SetBudgets(BudgetEdit {
                    expected: None,
                    budgets: vec![Budget {
                        metric: Indicator::Linear(Box::new(LinearIndicator {
                            version: 1,
                            id: "test:partial".into(),
                            label: "Partial draw".into(),
                            unit: "MW".into(),
                            assumptions: vec![],
                            terms: vec![LinearTerm {
                                dimensions: Default::default(),
                                location,
                                measure: Measure::NetInput(heat(5000.5)),
                                factor: 1.,
                            }],
                        })),
                        min: Some(60.),
                        max: None,
                        penalty: None,
                    }],
                }),
            ))
            .unwrap();
        }
        if source < 5000.5 {
            assert!(rt.auto_plan(P, F).is_err());
            assert!(rt.auto_plan(P, U).is_err());
            continue;
        }
        let SolveStatus::Solved { cost, .. } = rt.auto_plan(P, F).unwrap().status else {
            panic!()
        };
        let SolveStatus::Solved { cost: joint, .. } = rt.auto_plan(P, U).unwrap().status else {
            panic!()
        };
        close(joint, cost);
        for scope in [f, u] {
            let unit = rt.state().read_scope(P, scope).unwrap();
            assert!(unit.rows().any(|r| r.content.heat == Some(&Some(5000.5))));
            close(prices(&rt, scope).budgets[0].usage.value, 60.);
        }
        let result = rt.solve(P, F).unwrap().into_result();
        let SolveStatus::Solved {
            cost: replayed,
            mechanics: used,
            ..
        } = result.status
        else {
            panic!()
        };
        close(replayed, cost);
        // The LP is scaled in MW. The public transfer is measured in watts.
        close(used.iter().map(|m| m.amount).sum(), 2.);
        close(
            result.report.transfers.iter().map(|step| step.amount).sum(),
            60. * MW,
        );
        close(cost, 60. + 2. * 16.);
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_limited_warm_source_and_a_hot_source_can_split_the_same_exchanger_duty() {
    let mut rt = exchanger(5001.);
    let message = |action| AppMessage::edit(P, F, action);
    rt.dispatch(message(ScopeAction::ExternalInput(
        ExternalInputAction::Add {
            id: Some(ExternalInputId(42)),
            resource: heat(10000.).into(),
            penalty: 2. / MW,
        },
    )))
    .unwrap();
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::SetBudgets(metatorio_factorio_project::BudgetEdit {
            expected: None,
            budgets: vec![Budget {
                metric: Indicator::Supply(Resource {
                    dimensions: Default::default(),
                    location: None,
                    flow: heat(5001.),
                }),
                min: None,
                max: Some(30.),
                penalty: None,
            }],
        }),
    ))
    .unwrap();
    rt.auto_plan(P, F).unwrap();
    let SolveStatus::Solved {
        mechanics, cost, ..
    } = solve(&mut rt)
    else {
        panic!()
    };
    let factory = rt.state().read_scope(P, F).unwrap();
    assert_eq!(factory.len(), 2);
    let mut equipment = 0.;
    for entry in factory.rows() {
        let b = entry.content;
        assert_eq!(b.kind, MechanicKind::Boiler);
        let result = mechanics.iter().find(|m| m.mechanic == entry.id).unwrap();
        let duty = if *b.heat.unwrap() == Some(5001.) {
            60.
        } else {
            560.
        };
        close(result.amount, 30. / duty);
        equipment += result.amount * result.cost;
    }
    close(cost - equipment, 90.);
    let p = prices(&rt, F);
    close(p.dual_cost, cost);
    close(p.budgets[0].usage.value, 30.);
}

#[cfg(feature = "highs")]
#[test]
fn automatic_plan_replays_the_required_heat_source_despite_cheap_low_grade_imports() {
    let mut rt = fixture(&[], &[("hot", 1.)], &[heat(1000.)], false);
    let result = rt.auto_plan(P, F).unwrap();
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    let hot = |row: state::read::ReadRow<'_>| {
        let m = row.content;
        m.kind == MechanicKind::Reactor
            && matches!(m.machine.unwrap().id.as_str(), "equal" | "antimatter")
    };
    let factory = rt.state().read_scope(P, F).unwrap();
    assert!(factory.rows().any(hot));
    let result = rt.auto_plan(P, U).unwrap();
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    let universe = rt.state().read_scope(P, U).unwrap();
    assert!(
        universe
            .rows()
            .any(|row| row.location == Some(&home()) && hot(row))
    );
}

#[test]
fn a_reactor_without_a_heat_connection_can_be_repaired_in_both_scopes() {
    // Keep a disconnected device in the old project. It cannot be a heat
    // supplier, even when the prototype has a very high max_temperature.
    let mut rt = fixture(
        &["isolated"],
        &[("hot", 1.), ("cool", 1.), ("warm", 1.)],
        &[],
        false,
    );
    assert!(matches!(rt.solve(P, F), Err(RuntimeError::InvalidValue(_))));
    assert!(matches!(rt.solve(P, U), Err(RuntimeError::InvalidValue(_))));
    let choose = |scope, id, name: &str| {
        AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic: MechanicId(id),
                action: MechanicAction::Select(SelectionEdit::Machine(name.into())),
            },
        )
    };
    for (scope, id) in [(F, 10), (U, 110)] {
        rt.dispatch(choose(scope, id, "equal")).unwrap();
        let before = rt.state().checkpoint();
        assert!(rt.dispatch(choose(scope, id, "isolated")).is_err());
        assert_eq!(rt.state().checkpoint(), before);
    }
    assert!(matches!(solve(&mut rt), SolveStatus::Solved { .. }));
    assert!(matches!(
        rt.solve(P, U).unwrap().status,
        SolveStatus::Solved { .. }
    ));
}

#[test]
fn heat_cannot_be_upgraded_even_with_a_lower_temperature_path() {
    for source in ["nuclear", "almost", "threshold"] {
        let mut rt = fixture(
            &[source],
            &[("hot", 1.), ("cool", 1.), ("warm", 1.)],
            &[],
            false,
        );
        assert!(matches!(solve(&mut rt), SolveStatus::NotSolved { .. }));
        assert!(matches!(
            rt.solve(P, U).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
    let mut rated = fixture(&[], &[("hot", 1.)], &[heat(4999.99)], false);
    assert!(matches!(solve(&mut rated), SolveStatus::NotSolved { .. }));
    let value = heat(4999.99);
    let data = serde_json::to_value(&value).unwrap();
    assert_eq!(data, json!({"HeatAt":{"temperature":4999.99}}));
    assert_eq!(serde_json::from_value::<DualVar>(data).unwrap(), value);
    assert!(value.is_energy());
}

#[test]
fn exact_grade_and_downgrades_share_one_conserved_heat_budget() {
    for source in ["equal", "antimatter"] {
        let mut rt = fixture(
            &[source],
            &[
                ("hot", 1.),
                ("cool", 2.),
                ("warm", 3.),
                ("heating", 4. * MW),
            ],
            &[],
            false,
        );
        let result = solve(&mut rt);
        let SolveStatus::Solved {
            mechanics, cost, ..
        } = result
        else {
            panic!("{result:?}")
        };
        close(
            mechanics
                .iter()
                .find(|m| m.mechanic == MechanicId(10))
                .unwrap()
                .amount,
            10.,
        );
        let SolveStatus::Solved { cost: joint, .. } = rt.solve(P, U).unwrap().status else {
            panic!()
        };
        close(joint, cost);
        close(prices(&rt, F).dual_cost, cost);
    }
}
#[test]
fn an_ungraded_external_input_pays_and_uses_its_limit_once_across_grades() {
    check_ungraded_input(metatorio_solver::LpSolver::default());
}

#[cfg(feature = "microlp")]
#[test]
fn microlp_prices_a_binding_mw_budget_in_a_watt_balance() {
    check_ungraded_input(metatorio_solver::LpSolver::Microlp);
}

fn check_ungraded_input(solver: metatorio_solver::LpSolver) {
    let mut rt = fixture(
        &[],
        &[("hot", 1.), ("cool", 2.), ("heating", MW)],
        &[DualVar::heat()],
        false,
    );
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::Solver>(solver),
    })
    .unwrap();
    let metric = Indicator::Supply(Resource {
        dimensions: Default::default(),
        flow: DualVar::heat(),
        location: None,
    });
    for limit in [4., 3.] {
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::SetBudgets(metatorio_factorio_project::BudgetEdit {
                expected: None,
                budgets: vec![Budget {
                    metric: metric.clone(),
                    min: None,
                    max: Some(limit), // Supply indicators use MW, not W.
                    penalty: None,
                }],
            }),
        ))
        .unwrap();
        if limit == 4. {
            assert!(matches!(solve(&mut rt), SolveStatus::Solved { .. }));
            let p = prices(&rt, F);
            close(p.budgets[0].usage.value, 4.);
            close(p.cost, p.dual_cost);
            close(prices(&rt, U).cost, p.cost);
        } else {
            assert!(matches!(solve(&mut rt), SolveStatus::NotSolved { .. }));
        }
    }
}
#[test]
fn marginal_cost_reflects_the_cheapest_adequate_temperature() {
    let mut rt = fixture(
        &[],
        &[("hot", 1.), ("cool", 1.)],
        &[heat(1000.), heat(10000.)],
        false,
    );
    let SolveStatus::Solved { cost, .. } = solve(&mut rt) else {
        panic!()
    };
    for scope in [F, U] {
        let p = prices(&rt, scope);
        close(p.cost, cost);
        close(p.dual_cost, cost);
        for (t, v) in [
            (500. + 1. / 60., 1.),
            (1000., 1.),
            (5000. + 1. / 60., 2.),
            (10000., 2.),
        ] {
            close(
                MW * p
                    .prices
                    .iter()
                    .find(|row| row.resource.flow == heat(t))
                    .unwrap()
                    .price,
                v,
            );
        }
    }
}
#[test]
fn neither_graded_nor_legacy_heat_can_cross_locations() {
    for (reactors, supplies) in [
        (vec!["antimatter"], vec![]),
        (vec![], vec![DualVar::heat()]),
        (vec![], vec![heat(5010.)]),
    ] {
        let mut rt = fixture(&reactors, &[("hot", 1.)], &supplies, true);
        assert!(matches!(solve(&mut rt), SolveStatus::Solved { .. }));
        assert!(matches!(
            rt.solve(P, U).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}

#[path = "heat_grades/target_sources.rs"]
mod target_sources;
