//! An item launch converts a whole local batch. Export uses continuous
//! weight, but one item still has to fit in a rocket at its origin.
#![cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "clarabel",
    feature = "soplex"
))]

#[path = "../../../tests/support/dump_bytes.rs"]
mod dump_bytes;
#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

#[path = "../../../tests/support/order.rs"]
mod paired;
#[path = "../../../tests/support/rocket.rs"]
mod rocket;

use metatorio_core::DualVar;
use metatorio_core::dual_var::role as port;
use metatorio_core::resource::Resource;
use metatorio_factorio_engine::BoundaryRole;
use metatorio_factorio_engine::{SolveResult, SolveStatus};
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_factorio_model::{
    FlowTarget, RuntimeError, TargetExpression, TargetExpressionId, TargetId, TargetTerm,
    TargetTermId,
};
use metatorio_factorio_output::FlowChannel;
use metatorio_runtime::*;
use metatorio_solver::FailureReason;
use metatorio_solver::LpSolver;
use rocket::*;
use serde_json::{Value, json};

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-7 * expected.abs().max(1.),
        "{actual} vs {expected}"
    );
}

// Infeasibility must come from the model, not a missing solver or invalid input.
fn check(status: &SolveStatus, expected: Option<f64>) {
    match (status, expected) {
        (SolveStatus::Solved { cost, .. }, Some(value)) => near(*cost, value),
        (
            SolveStatus::NotSolved {
                reason: FailureReason::Infeasible,
                ..
            },
            None,
        ) => (),
        _ => panic!("expected {expected:?}, got {status:?}"),
    }
}

fn delivered(rt: &Runtime) -> ScopedSolution {
    let snapshot = rt.factory_snapshot(P, U).unwrap();
    let result = snapshot.solve().unwrap();
    if matches!(result.status, SolveStatus::Solved { .. }) {
        snapshot.delivery(&result).unwrap();
    }
    result
}

fn weight_boundary(result: &SolveResult, role: BoundaryRole, amount: f64) {
    let mut ports = result
        .report
        .boundary
        .iter()
        .filter(|b| b.resource.flow.is::<port::RocketWeightCapacity>());
    let port = ports.next().unwrap();
    assert!(ports.next().is_none());
    assert_eq!(
        port.resource,
        Resource::from(at(HOME, DualVar::rocket_weight()))
    );
    assert_eq!(port.role, role);
    near(port.amount, amount);
}

fn both(rt: &Runtime, expected: Option<f64>) {
    let snapshot = rt.factory_snapshot(P, F).unwrap();
    let result = snapshot.solve().unwrap();
    check(&result.status, expected);
    if expected.is_some() {
        snapshot.delivery(&result).unwrap();
    }
    check(&delivered(rt).status, expected);
}

#[test]
fn local_launch_needs_its_exact_batch_but_not_the_same_silo_name() {
    for weight in [false, true] {
        let mut data = catalog(weight);
        data["rocket-silo"]["peer"] = data["rocket-silo"]["large"].clone();
        for (from, to) in [("small", "large"), ("large", "small")] {
            both(&runtime(&data, local([parts(from), launch(to)])), None);
        }
        // One full rocket plus one launch. A name-only match would reject it.
        both(
            &runtime(&data, local([parts("peer"), launch("large")])),
            Some(16. + 16.),
        );
        // The old pooled model paid 4*2 + 16 using four cheap rockets here.
        both(
            &runtime(
                &data,
                local([parts("small"), parts("large"), launch("large")]),
            ),
            Some(32.),
        );
    }
}

#[test]
fn permissive_sources_check_declared_supply_on_the_public_row_before_classifying() {
    let data = catalog(true);
    let run = |p| delivered(&runtime(&data, p));
    let mut p = heavy();
    p.factories_mut().last().unwrap().strict_source = false;
    // Even one enabled small silo closes the public weight balance. Missing
    // large lift must not open a second, implicit supply on a private row.
    check(&run(p.clone()).status, None);
    p.factories_mut().last().unwrap().mechanics[1].enabled = false;
    let open = run(p);
    check(&open.status, Some(3.));
    weight_boundary(&open, BoundaryRole::OpenInput, -1500.);

    let mut p = local([launch("large")]);
    let (factory, universe) = crate::planner::paired(&mut p);
    factory.strict_source = false;
    universe.strict_source = false;
    both(&runtime(&data, p), Some(16.));
}

#[test]
fn local_conversion_and_export_compete_for_the_same_large_rockets() {
    let mut p = local([parts("small"), parts("large"), launch("large")]);
    ship(&mut p, HOME, "heavy", 1.);
    // Physical demand is 2000 + 1500. Independent lower bounds on each
    // consumer would allow 2000 large and 1500 small, reusing the same lift.
    let result = delivered(&runtime(&catalog(true), p));
    check(&result.status, Some(1.75 * 16. + 16. + 3.));
}

#[test]
fn continuous_weight_charges_the_eligible_silo_and_counts_only_true_outside_supply() {
    let mut data = catalog(true);
    let run = |p| delivered(&runtime(&data, p));
    check(&run(heavy()).status, None);
    let mut p = local([parts("large"), launch("large")]);
    ship(&mut p, HOME, "light", 1.);
    check(&run(p).status, Some(32. + 16. / 4. + 1.));
    let mut p = heavy();
    p.factories_mut()
        .last()
        .unwrap()
        .external_inputs
        .push(supply(21, at(HOME, DualVar::rocket_weight()), 0.01));
    let paid = run(p.clone());
    // Three small rockets cost only 6. No part of that weight can substitute
    // for the purchased 1500 g. Freight is still 2 per kg, with no rounding.
    check(&paid.status, Some(15. + 3.));
    near(
        paid.report
            .supplies
            .iter()
            .find(|s| s.resource.flow.is::<port::RocketWeightCapacity>())
            .unwrap()
            .amount,
        1500.,
    );
    // Abstract capacity also works above the last known physical class.
    data["item"]["heavy"]["weight"] = json!(2500);
    check(&delivered(&runtime(&data, p)).status, Some(25. + 5.));
}

#[test]
fn signed_public_targets_charge_only_the_net_unassigned_lift() {
    for (amount, rocket_cost) in [(500., 12. + 2.), (0., 12.), (-500., 8.)] {
        let mut p = heavy();
        let u = p.factories_mut().last().unwrap();
        u.mechanics.push(row(20, on(HOME, parts("large"))));
        u.targets.push(FlowTarget {
            id: TargetId(21),
            flow: at(HOME, DualVar::rocket_weight()).into(),
            amount,
        });
        // Positive: 1500 g of heavy lift plus 500 g of public small lift.
        // Negative: 500 g of abstract inbound weight leaves 1000 g to make.
        let result = delivered(&runtime(&catalog(true), p));
        check(&result.status, Some(rocket_cost + 3.));
        weight_boundary(&result, BoundaryRole::Order, amount);
        // A batch sent straight to the outlet is included in the order.
        let direct = result
            .report
            .transfers
            .iter()
            .filter(|t| {
                t.to.flow.is::<port::RocketWeightCapacity>() && t.to_channel == FlowChannel::Outlet
            })
            .map(|t| t.amount)
            .sum();
        near(direct, amount.max(0.));
    }
}

#[test]
fn mixed_expression_does_not_exchange_physical_surplus_for_abstract_lift() {
    // W + 500 * Y = b allows the optimizer to choose the sign of W.
    // Buying Y can fund a true net import. Making cheap small batches,
    // "exporting" them and immediately importing a different grade cannot.
    for strict in [false, true] {
        for (large, amount, price, expected) in [
            (false, 0., 5., 3. * 5.),
            (true, 0., 5., 12.),
            (true, 500., 5., 12. + 2.),
            (true, 500., 1., 4.),
            (true, -500., 5., 8.),
        ] {
            let mut p = heavy();
            let u = p.factories_mut().last().unwrap();
            u.strict_sink = strict;
            if large {
                u.mechanics.push(row(20, on(HOME, parts("large"))));
            }
            let y = at(HOME, item("light"));
            u.external_inputs.push(supply(21, y.clone(), price));
            u.target_expressions.push(TargetExpression {
                id: TargetExpressionId(22),
                constant: amount,
                terms: vec![
                    TargetTerm {
                        id: TargetTermId(23),
                        flow: at(HOME, DualVar::rocket_weight()).into(),
                        coefficient: 1.,
                    },
                    TargetTerm {
                        id: TargetTermId(24),
                        flow: y.into(),
                        coefficient: 500.,
                    },
                ],
            });
            let rt = runtime(&catalog(true), p);
            let result = delivered(&rt);
            check(&result.status, Some(3. + expected));
            serde_json::to_value(&result.report).unwrap();
            serde_json::to_value(&result.status).unwrap();
        }
    }
}

#[test]
fn opposite_shortfalls_on_two_planets_cannot_trade_eligibility() {
    let mut data = catalog(true);
    data["planet"]["distant"] = json!({"surface_properties":{"pressure":1000}});
    let mut p = heavy();
    ship(&mut p, "distant", "light", 3.);
    let u = p.factories_mut().last().unwrap();
    u.external_inputs
        .push(supply(20, at("distant", item("plate")), 1.));
    u.mechanics.push(row(21, on("distant", parts("large"))));
    // The two public balances can both be exactly zero. A global rather than
    // per-site auxiliary row could quietly swap 1500 g of small and large lift.
    check(&delivered(&runtime(&data, p)).status, None);
}

#[cfg(feature = "highs")]
#[test]
fn delayed_silo_loadouts_and_freight_agree_with_full_physics_and_replay() {
    use metatorio_factorio_engine::{PlanMethod, SolveDiagnostics};
    use planner::PlanMode;
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let plan = |report: &SolveDiagnostics, expected: f64| {
            let summary = report.plan.as_ref().unwrap();
            assert_eq!(report.solver, LpSolver::Highs);
            match mode {
                PlanMode::Optimized => assert!(matches!(
                    summary.method,
                    PlanMethod::ColumnGeneration { .. }
                )),
                PlanMode::Physical => assert_eq!(summary.method, PlanMethod::Enumerated),
            }
            near(summary.objective, expected);
        };
        for weight in [false, true] {
            let mut data = catalog(weight);
            data["rocket-silo"]["large"]["module_slots"] = json!(2);
            data["module"] = json!({"fast":{"category":"speed","tier":1,"effect":{"speed":0.5},"stack_size":50,"weight":10}});
            let mut p = local([]);
            p.planning.enumerate_modules.push("fast".into());
            let mut rt = runtime(&data, p);
            mode.install(&mut rt);
            // The bare large silo is dominated at the pooled price, as is
            // the fully accelerated one. At its own lift price both sockets
            // must be filled: eight plates, four machines and one launch.
            let expected = 8. + 4. + 16.;
            for scope in [F, U] {
                let solution = rt.auto_plan(P, scope).unwrap();
                plan(&solution.report, expected);
                check(&solution.status, Some(expected));
            }
            both(&rt, Some(expected));
        }
        let mut p = heavy();
        p.factories_mut().last().unwrap().mechanics.clear();
        // A cursor-only tool is a real prototype in Space Age. It has no
        // physical parcel and must not invalidate an unrelated shipment.
        let mut data = catalog(true);
        data["capsule"] =
            json!({"remote":{"flags":["only-in-cursor","spawnable"], "stack_size":1}});
        let mut rt = runtime(&data, p);
        mode.install(&mut rt);
        let u = rt.auto_plan(P, U).unwrap();
        plan(&u.report, 15.);
        check(&u.status, Some(15.));
        check(&delivered(&rt).status, Some(15.));
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_manifest_can_be_required_by_two_quotas_without_any_item_order() {
    use metatorio_core::{Location, process::orbital_export};
    use metatorio_factorio_engine::PlanMethod;
    use planner::PlanMode;

    let quota = |name: &str, measure, value| Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: format!("test:{name}"),
            label: name.into(),
            unit: "per second".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location: Some(Location::planet(HOME)),
                dimensions: Default::default(),
                measure,
                factor: 1.,
            }],
        })),
        min: Some(value),
        max: Some(value),
        penalty: None,
    };
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut p = heavy();
        let u = p.factories_mut().last().unwrap();
        u.mechanics.clear();
        u.targets.clear();
        // No item price can seed the first shipment. Only a heavy item
        // consumes 1500 g in one operation. The 500 g silo is ineligible.
        u.budgets = vec![
            quota("mass", Measure::NetInput(DualVar::rocket_weight()), 1500.),
            quota("count", Measure::Mode(orbital_export().into()), 1.),
        ];
        let mut rt = runtime(&catalog(true), p);
        mode.install(&mut rt);
        let planned = rt.auto_plan(P, U).unwrap();
        let method = &planned.report.plan.as_ref().unwrap().method;
        match mode {
            PlanMode::Physical => assert_eq!(*method, PlanMethod::Enumerated),
            PlanMode::Optimized => assert!(matches!(method, PlanMethod::ColumnGeneration { .. })),
        }
        for result in [&planned, &delivered(&rt)] {
            check(&result.status, Some(15.));
            near(result.report.budgets[0].value, 1500.);
            near(result.report.budgets[1].value, 1.);
        }
    }
}

#[test]
fn stock_space_age_silo_lifts_a_reactor_but_cannot_split_an_atomic_bomb() {
    // Skip unrelated tables during deserialization and send only the real
    // records involved to PrototypeStore. No full-game enumeration.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Stock {
        rocket_silo: Value,
        utility_constants: Value,
        quality: Value,
        surface_property: Value,
        recipe: Value,
        item: Value,
        ammo: Value,
        planet: Value,
    }
    let raw: Stock = serde_json::from_slice(&dump_bytes::read("data-raw-dump.json")).unwrap();
    assert_eq!(raw.rocket_silo.as_object().unwrap().len(), 1);
    let data = json!({
        "rocket-silo":raw.rocket_silo, "utility-constants":raw.utility_constants,
        "recipe":{"rocket-part":raw.recipe["rocket-part"]},
        "planet":{"nauvis":raw.planet["nauvis"]}, "quality":raw.quality,
        "surface-property":raw.surface_property,
        "item":{"rocket-part":raw.item["rocket-part"],"nuclear-reactor":raw.item["nuclear-reactor"],
            "rocket-fuel":raw.item["rocket-fuel"],"processing-unit":raw.item["processing-unit"],
            "low-density-structure":raw.item["low-density-structure"]},
        "ammo":{"atomic-bomb":raw.ammo["atomic-bomb"]}
    });
    assert_eq!(data["item"]["nuclear-reactor"]["weight"], 1_000_000);
    assert_eq!(data["ammo"]["atomic-bomb"]["weight"], 1_500_000);
    for name in ["nuclear-reactor", "atomic-bomb"] {
        let mut p = order();
        ship(&mut p, HOME, name, 1.);
        let u = p.factories_mut().last().unwrap();
        u.mechanics.push(row(10, on(HOME, parts("rocket-silo"))));
        for (i, flow) in [
            item("rocket-fuel"),
            item("processing-unit"),
            item("low-density-structure"),
            DualVar::electricity(),
        ]
        .into_iter()
        .enumerate()
        {
            u.external_inputs
                .push(supply(20 + i as u64, at(HOME, flow), 0.));
        }
        let result = delivered(&runtime(&data, p));
        if name == "atomic-bomb" {
            check(&result.status, None);
        } else {
            // 50 crafts of 3 s each at 9x9 area plus export of 1000 kg.
            check(&result.status, Some(50. * 3. * 81. + 2000.));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_single_grade_matches_the_routed_model_including_disabled_oversize_and_quotes() {
    use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult};
    use planner::PlanMode;
    let mut single = catalog(true);
    single["rocket-silo"]
        .as_object_mut()
        .unwrap()
        .remove("large");
    // Retain a second grade in the catalog, inaccessible at every site of
    // the test, to force the general LP without changing the physical set.
    let mut multi = catalog(true);
    multi["rocket-silo"]["large"]["surface_conditions"] =
        json!([{"property":"pressure","min":8000}]);
    for data in [&single, &multi] {
        for strict_sink in [false, true] {
            let mut doc = local([parts("small"), launch("small")]);
            ship(&mut doc, HOME, "light", 2.);
            doc.factories_mut().last().unwrap().strict_sink = strict_sink;
            // Four 500g batches and 1000g of export, six plates, six
            // machines, four launches and 1 kg of freight.
            let expected = Some(6. * 2. + 4. * 16. + 2.);
            let rt = runtime(data, doc.clone());
            check(&delivered(&rt).status, expected);
            let snapshot = rt.factory_snapshot(P, U).unwrap();
            let AnalysisResult::RecipeLoss(prices) = snapshot
                .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                .unwrap()
                .result
            else {
                panic!()
            };
            near(prices.cost, expected.unwrap());
            assert_eq!(prices.recipes.len(), 1);
            serde_json::to_string(&prices).unwrap();
            for mode in [PlanMode::Optimized, PlanMode::Physical] {
                let mut rt = runtime(data, doc.clone());
                mode.install(&mut rt);
                let plan = rt.auto_plan(P, U).unwrap();
                check(&plan.status, expected);
                check(&delivered(&rt).status, expected);
                let mut bad = heavy();
                bad.factories_mut().last().unwrap().strict_sink = strict_sink;
                let mut rt = runtime(data, bad);
                mode.install(&mut rt);
                let failure = delivered(&rt);
                check(&failure.status, None);
                serde_json::to_string(&failure.status).unwrap();
                assert!(
                    matches!(rt.auto_plan(P,U),Err(RuntimeError::Diagnostic(d)) if d.reason == Some(FailureReason::Infeasible))
                );
                assert_eq!(rt.state().revision(), 0);
            }
        }
    }
}
