//! Meter each delayed load in MW, including at locations whose material
//! prices are all zero. A site with generation does not get a net-power cap.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use ecs_app::App;
use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_runtime::column_gen::{
    Algorithm, Decision, Pricing, Round, solve_autoplan_column_gen,
    solve_universe_autoplan_column_gen,
};
use metatorio_runtime::solve::PlanMethod;
use metatorio_runtime::*;
use metatorio_solver::matrix::Phase;
use planner::PlanMode;
use serde_json::json;
use std::sync::Arc;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn cap(max: f64, penalty: Option<f64>) -> Budget {
    Budget {
        metric: Indicator::Power,
        min: None,
        max: Some(max),
        penalty,
    }
}

fn inputs(mut budget: Budget, drain: &str, surplus: bool) -> (serde_json::Value, AppDocument) {
    let effect = if surplus {
        json!({"consumption":1.})
    } else {
        json!({"speed":-0.5,"consumption":-0.75})
    };
    let data = json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{"plate":{"stack_size":1},"order":{"stack_size":1}},
        "module":{"test":{"stack_size":1,"tier":1,"category":"test","effect":effect}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,
            "allowed_effects":["speed","consumption"],"collision_box":[[0,0],[1,1]],
            "energy_usage":"1MW","energy_source":{"type":"electric","drain":drain},
            "surface_conditions":[{"property":"pressure","min":1}]
        }},
        "recipe":{"make":{"enabled":true,"energy_required":1,
            "allow_speed":true,"allow_consumption":true,"ingredients":[],
            "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    let home = Location::planet("nauvis");
    let order = DualVar::Item((if surplus { "order" } else { "plate" }).into());
    let site = if surplus {
        Location::Space
    } else {
        home.clone()
    };
    let located = LocatedDualVar::new(site, order.clone());
    let mut doc: AppDocument = serde_json::from_value(json!({
        "projects":[{"id":P,"context_id":"bench",
            "settings":{"all_accessible":true,"solver":LpSolver::Highs},
            "planning":{"preserve_existing_mechanics":false,"ignore_surface_conditions":false},
            "factories":[{"id":F,"strict_source":true,"strict_sink":false,
                "targets":[{"id":4,"flow":order,"amount":1}],
                "external_inputs":[{"id":5,"flow":DualVar::Electricity,"penalty":0}]}],
            "universes":[{"id":U,"strict_source":true,"strict_sink":false,
                "targets":[{"id":6,"flow":located,"amount":1}],
                "external_inputs":[{"id":7,"flow":LocatedDualVar::new(home.clone(),DualVar::Electricity),"penalty":0}]}]
        }]
    })).unwrap();
    let p = &mut doc.projects[0];
    p.planning.enumerate_modules = vec!["test".into()];
    let (local, universe) = crate::planner::paired(p);
    local.settings.planet = Some("nauvis".into());
    local.budgets = vec![budget.clone()];
    if let Indicator::Linear(metric) = &mut budget.metric {
        for t in &mut metric.terms {
            t.location = Some(home.clone());
        }
    }
    universe.budgets = vec![budget];
    if surplus {
        let (local, universe) = crate::planner::paired(p);
        local.external_inputs.push(ExternalInput {
            id: ExternalInputId(8),
            flow: order,
            penalty: 0.,
        });
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(9),
            flow: located,
            penalty: 0.,
        });
    }
    (data, doc)
}

fn install(data: serde_json::Value, doc: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("bench".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();
    rt
}

fn fixture(budget: Budget, drain: &str, surplus: bool) -> Runtime {
    let (data, doc) = inputs(budget, drain, surplus);
    install(data, doc)
}

// An independent provider derives the reduced cost from the public effective
// prices. It knows this fixture has 1 MW of work power and zero drain.
struct Meter;
impl Algorithm for Meter {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        let pi = |k| round.prices().get(&k).copied().unwrap_or_default();
        let mut selected = Vec::new();
        for family in 0..round.family_count() {
            let mut predicted = None;
            round.probe(
                family,
                |proposal| {
                    let eff = proposal.effect.unwrap();
                    let cost = round.cost_factor();
                    // A paired outlet and absorber have signed rates.
                    // No budget exposed to the replacement pricer.
                    let emission = (pi(DualVar::Pollution {
                        name: "mist".into(),
                    }) - pi(DualVar::Pollution {
                        name: "spores".into(),
                    })) * (1. + eff.consumption)
                        * (1. + eff.pollution);
                    predicted = Some(
                        cost + proposal.budget_adjustment - emission
                            + pi(DualVar::Electricity) * 1e6 * (1. + eff.consumption)
                            - pi(DualVar::Item("plate".into())) * (1. + eff.speed),
                    );
                    true
                },
                |offer| selected.push(offer),
            )?;
            if let Some(offer) = selected.first() {
                near(offer.reduced_cost(), predicted.unwrap());
                return Ok(Decision::Admit(selected));
            }
        }
        Ok(Decision::NoImprovement)
    }
}

fn metered(rt: &mut Runtime) {
    let mut app = App::new();
    factorio::install(&mut app);
    app.provide::<Provider>(Provider::new::<Pricing>(
        "meter",
        "Meter",
        "Test",
        Arc::new(Meter),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference("factorio", "pricing", Preference::Provider("meter".into()))
        .unwrap();
    rt.install_games(games).unwrap();
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn compare(mut rt: Runtime, expected: f64, usage: f64, charge: f64, phase: Option<Phase>) {
    // Freeze both physical references before either planning action publishes.
    PlanMode::Physical.install(&mut rt);
    for report in [
        rt.solve_snapshot_inputs(P, F)
            .unwrap()
            .plan(|_| {})
            .unwrap()
            .1,
        rt.universe_snapshot_inputs(P, U)
            .unwrap()
            .plan(|_| {})
            .unwrap()
            .1,
    ] {
        assert_eq!(report.plan.method, PlanMethod::Enumerated);
        near(report.plan.objective, expected);
    }
    PlanMode::Optimized.install(&mut rt);
    let selected = rt.games().select::<Pricing>(None).unwrap().id().to_owned();
    for universe in [false, true] {
        let (cost, report) = if universe {
            let r = rt.auto_plan(P, U).unwrap().into_result();
            let SolveStatus::Solved { cost, .. } = r.status else {
                panic!("{r:?}")
            };
            (cost, r.report)
        } else {
            let r = rt.auto_plan(P, F).unwrap().into_result();
            let SolveStatus::Solved { cost, .. } = r.status else {
                panic!("{r:?}")
            };
            (cost, r.report)
        };
        let plan = report.plan.unwrap();
        near(cost, expected);
        near(plan.objective, expected);
        near(report.budgets[0].value / usage, 1.);
        near(report.budgets[0].charge, charge);
        let PlanMethod::ColumnGeneration {
            pricing,
            added_columns,
            phase1_rounds,
            ..
        } = plan.method
        else {
            panic!("full fallback: {plan:?} {:?}", report.planning_notices)
        };
        assert_eq!(pricing, selected);
        if let Some(phase) = phase {
            assert!(added_columns > 0);
            assert_eq!(phase1_rounds > 0, phase == Phase::Feasibility);
        }
    }
}

/// Two identical presses with a module run at half speed, each
/// drawing 1/4 MW and emitting 1/4 mist/s, absorbing 1/4 spores/s.
/// Neither pollutant has an ordinary material dual. Test both rows
/// independently, then alongside a load meter and a cost ceiling.
#[test]
fn charged_and_hard_emission_rows_keep_the_sign_of_absorption() {
    for (key, sign) in [("mist", 1.), ("spores", -1.)] {
        for (price, ceiling, cost, total, charge, phase) in [
            (None, 2., 2., 0.5, 0., Some(Phase::Feasibility)),
            // The bare press with a paid excess costs 2.5. Changing only
            // the ceiling moves the exact same offer from repair to pricing.
            (Some(3.), 2., 2., 0.5, 0., Some(Phase::Feasibility)),
            (Some(3.), 3., 2., 0.5, 0., Some(Phase::Cost)),
            (Some(1.), 2., 1.5, 1., 0.5, None),
        ] {
            let b = Budget {
                metric: Indicator::Pollution(key.into()),
                min: (sign < 0.).then_some(-0.5),
                max: (sign > 0.).then_some(0.5),
                penalty: price,
            };
            let (mut data, mut doc) = inputs(b, "0W", false);
            data["assembling-machine"]["press"]["energy_source"]["emissions_per_minute"] =
                json!({"mist":60,"spores":-60});
            let (f, u) = planner::paired(&mut doc.projects[0]);
            f.budgets.extend([
                cap(1.5, None),
                Budget {
                    metric: Indicator::Cost,
                    ..cap(ceiling, None)
                },
            ]);
            u.budgets.clone_from(&f.budgets);
            for replace in [false, true] {
                let mut rt = install(data.clone(), doc.clone());
                if replace {
                    metered(&mut rt);
                }
                compare(rt, cost, sign * total, charge, phase);
            }
        }
    }
}

#[test]
fn a_hard_power_cap_needs_a_delayed_low_power_machine_in_phase_one() {
    // One bare press costs 1 and draws 1 MW. The slow setup needs two
    // presses, each at 0.25 MW. Free purchased watts are not another load.
    compare(
        fixture(cap(0.5, None), "0W", false),
        2.,
        0.5,
        0.,
        Some(Phase::Feasibility),
    );
}

#[test]
fn soft_power_prices_include_the_load_even_when_the_grid_is_free() {
    compare(
        fixture(cap(0.5, Some(3.)), "0W", false),
        2.,
        0.5,
        0.,
        Some(Phase::Cost),
    );
    compare(fixture(cap(0.5, Some(1.)), "0W", false), 1.5, 1., 0.5, None);
}

#[test]
fn third_party_prices_reproduce_the_offers_in_both_phases() {
    for (penalty, phase) in [(None, Phase::Feasibility), (Some(3.), Phase::Cost)] {
        let mut rt = fixture(cap(0.5, penalty), "0W", false);
        metered(&mut rt);
        compare(rt, 2., 0.5, 0., Some(phase));
    }
}

#[test]
fn a_power_minimum_can_pay_for_a_site_without_material_prices() {
    // Free order in space, free electricity on Nauvis. The plate has no
    // customer. The high-draw module meets the 2 MW requirement with one
    // press instead of two. The same test exercises an unlocated factory.
    let budget = Budget {
        min: Some(2.),
        max: None,
        metric: Indicator::Power,
        penalty: None,
    };
    compare(fixture(budget, "0W", true), 1., 2., 0., Some(Phase::Cost));
}

#[path = "energy_pricing/combinations.rs"]
mod combinations;

fn linear(terms: impl IntoIterator<Item = (Measure, f64)>) -> Indicator {
    Indicator::Linear(Box::new(LinearIndicator {
        version: 1,
        id: "power:meter".into(),
        label: "meter".into(),
        unit: "credits".into(),
        assumptions: vec![],
        terms: terms
            .into_iter()
            .map(|(measure, factor)| LinearTerm {
                location: None,
                measure,
                factor,
            })
            .collect(),
    }))
}

#[test]
fn scaled_signed_load_penalties_keep_the_unavoidable_excess() {
    // The soft row is normalized by metric_scale. Its dual must be
    // converted back before it is applied to the full wattage.
    for weight in [1e-13_f64, -1e-13] {
        let budget = Budget {
            metric: linear([(Measure::NetInput(DualVar::Electricity), weight)]),
            min: (weight < 0.).then_some(0.25 * weight),
            max: (weight > 0.).then_some(0.25 * weight),
            penalty: Some(3. / weight.abs()),
        };
        // Two slow machines cost 2 + 0.25 * 3, compared with 1 + 0.75 * 3.
        compare(
            fixture(budget, "0W", false),
            2.75,
            weight * 0.5,
            0.75,
            Some(Phase::Cost),
        );
    }
}

#[test]
fn fuel_generation_does_not_cancel_local_electric_load() {
    let (mut data, mut doc) = inputs(cap(0.5, None), "0W", false);
    data["item"]["fuel"] = json!({"stack_size":1,"fuel_value":"1MJ","fuel_categories":["cell"]});
    data["burner-generator"] = json!({"wheel":{
        "collision_box":[[0,0],[1,1]],"max_power_output":"1MW",
        "burner":{"type":"burner","fuel_inventory_size":1,"fuel_categories":["cell"]},
        "energy_source":{"type":"electric","usage_priority":"secondary-output"}
    }});
    let p = &mut doc.projects[0];
    let fuel = DualVar::Item("fuel".into());
    let (local, universe) = crate::planner::paired(p);
    local.external_inputs[0].flow = fuel.clone();
    universe.external_inputs[0].flow.flow = fuel;
    // Generation matches demand in both plans. A net-grid cap would
    // incorrectly allow the cheap 1 MW press and one full generator.
    compare(install(data, doc), 2.5, 0.5, 0., Some(Phase::Feasibility));
}

#[test]
fn a_signed_meter_can_mix_actual_draw_with_equipment_and_drains() {
    let budget = Budget {
        metric: linear([
            (Measure::NetInput(DualVar::Electricity), -2.),
            (Measure::NetOutput(DualVar::Electricity), 100.),
            (Measure::Machine("press".into()), 0.25),
        ]),
        min: Some(-1.),
        max: None,
        penalty: None,
    };
    // -2 * (1 + 0.125) + 0.25 = -2 bare, or
    // 2 * (-2 * (0.25 + 0.125) + 0.25) = -1 with two slow presses.
    compare(
        fixture(budget, "125kW", false),
        2.,
        -1.,
        0.,
        Some(Phase::Feasibility),
    );
}

fn rejected_before_master(rt: &Runtime, expected: &str) {
    let f = rt.solve_snapshot_inputs(P, F).unwrap();
    let u = rt.universe_snapshot_inputs(P, U).unwrap();
    for error in [
        solve_autoplan_column_gen(&f, |_, _| panic!("unsupported model")).unwrap_err(),
        solve_universe_autoplan_column_gen(&u, |_, _| panic!("unsupported model")).unwrap_err(),
    ] {
        let diagnostic = metatorio_runtime::Diagnostic::from(error);
        assert!(diagnostic.message.contains(expected), "{diagnostic:?}");
        assert!(diagnostic.no_provider.is_empty() && diagnostic.no_provider.is_empty());
    }
}

#[test]
fn a_mixed_indicator_must_not_silently_drop_a_non_electrical_rate() {
    let budget = Budget {
        metric: linear([
            (Measure::NetInput(DualVar::Electricity), 1.),
            (Measure::NetOutput(DualVar::Item("plate".into())), 1.),
        ]),
        ..cap(1.5, None)
    };
    let mut rt = fixture(budget, "0W", false);
    rejected_before_master(&rt, "自定义预算");
    // Ignoring the item term would wrongly admit the 1 MW bare press.
    for result in [
        rt.auto_plan(P, F).unwrap().into_result().report,
        rt.auto_plan(P, U).unwrap().into_result().report,
    ] {
        near(result.budgets[0].value, 1.5);
        let plan = result.plan.unwrap();
        near(plan.objective, 2.);
        assert!(!matches!(plan.method, PlanMethod::ColumnGeneration { .. }));
    }
}

#[test]
fn a_generating_press_cannot_receive_a_consumption_only_price() {
    // The permissive dump reader accepts a negative drain. Both press
    // variants now export electricity. A consumption cap is still zero.
    let mut rt = fixture(cap(0., None), "-2MW", false);
    rejected_before_master(&rt, "用电");
    for result in [
        rt.auto_plan(P, F).unwrap().into_result().report,
        rt.auto_plan(P, U).unwrap().into_result().report,
    ] {
        assert_eq!(result.budgets[0].value, 0.);
        let plan = result.plan.unwrap();
        near(plan.objective, 1.);
        assert!(!matches!(plan.method, PlanMethod::ColumnGeneration { .. }));
        assert!(result.planning_notices.iter().any(|m| m.contains("用电")));
    }
}

#[test]
fn a_meter_minimum_can_be_the_only_requirement_without_inventing_an_order() {
    let budget = Budget {
        min: Some(2.),
        max: None,
        metric: Indicator::Power,
        penalty: None,
    };
    let (data, mut doc) = inputs(budget, "0W", true);
    for p in &mut doc.projects {
        let (local, universe) = crate::planner::paired(p);
        local.targets.clear();
        universe.targets.clear();
        local.external_inputs.truncate(1);
        universe.external_inputs.truncate(1);
    }
    // Only electricity is purchased. Running a 2 MW press costs 1.
    // No output row, binding or route may be fabricated by the planner.
    let mut r = install(data, doc);
    metered(&mut r);
    compare(r, 1., 2., 0., Some(Phase::Cost));
}

#[test]
fn no_requirements_cannot_erase_the_factory_or_commit_an_empty_replacement() {
    let (data, mut doc) = inputs(cap(2., None), "0W", false);
    let p = &mut doc.projects[0];
    let press = json!({"type":"recipe","machine":{"id":"press","quality":"normal"},"recipe":{"id":"make","quality":"normal"}});
    let f = p.factories_mut().next().unwrap();
    f.targets.clear();
    f.budgets.clear();
    f.mechanics =
        serde_json::from_value(json!([{"id":30,"enabled":true,"mechanic":press}])).unwrap();
    let u = p.universes_mut().next().unwrap();
    u.targets.clear();
    u.budgets.clear();
    u.mechanics=serde_json::from_value(json!([{"id":31,"enabled":true,"mechanic":{"type":"local","location":Location::planet("nauvis"),"mechanic":press}}])).unwrap();
    let mut r = install(data, doc);
    let before = r.state().read_snapshot();
    let before_rev = r.state().revision();
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        mode.install(&mut r);
        for error in [
            r.auto_plan(P, F).unwrap_err().to_string(),
            r.auto_plan(P, U).unwrap_err().to_string(),
        ] {
            assert!(error.contains("预算") && error.contains("目标"), "{error}");
        }
        assert_eq!(r.state().revision(), before_rev);
        assert_eq!(
            r.state().read_snapshot().export_document(),
            before.export_document()
        );
    }
}
