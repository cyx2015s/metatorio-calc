//! An item launch converts a whole local batch. Export uses continuous
//! weight, but one item still has to fit in a rocket at its origin.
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
    LocatedMechanic, Location, OrbitalCargoMechanic, RecipeMechanic,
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
const HOME: &str = "nauvis";
const W: DualVar = DualVar::RocketWeightCapacity;

// One craft/s at cost one, plus one plate at cost one. A small rocket costs
// 2 for 500 g (one slot), a large one costs 16 for 2000 g (four slots).
fn catalog(weight: bool) -> Value {
    let silo = |units: u32, parts: u32| {
        json!({
            "crafting_categories":["rocket-building"], "fixed_recipe":"rocket-part",
            "crafting_speed":1, "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "energy_source":{"type":"void"}, "energy_usage":"1kW",
            "surface_conditions":[{"property":"pressure","min":1}],
            "rocket_parts_required":parts, "launch_to_space_platforms":weight,
            "lift_weight":500 * units, "to_be_inserted_to_rocket_inventory_size":units,
            "allowed_effects":["speed"], "module_slots":0
        })
    };
    json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{
            "plate":{"stack_size":100,"weight":100},
            "rocket-part":{"stack_size":1,"weight":100},
            "payload":{"stack_size":1,"weight":500,
                "rocket_launch_products":[{"name":"science","amount":1}]},
            "science":{"stack_size":1,"weight":500},
            "light":{"stack_size":10,"weight":500},
            "heavy":{"stack_size":10,"weight":1500}
        },
        "recipe":{"rocket-part":{
            "category":"rocket-building","energy_required":1,"allow_speed":true,"enabled":true,
            "ingredients":[{"type":"item","name":"plate","amount":1}],
            "results":[{"type":"item","name":"rocket-part","amount":1}]
        }},
        "rocket-silo":{"small":silo(1,1),"large":silo(4,8)}
    })
}

fn item(name: &str) -> DualVar {
    DualVar::Item(name.into())
}

fn at(site: &str, flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::planet(site), flow)
}

fn supply<F>(id: u64, flow: F, penalty: f64) -> ExternalInput<F> {
    ExternalInput {
        id: ExternalInputId(id),
        flow,
        penalty,
    }
}

fn row<M>(id: u64, mechanic: M) -> MechanicEntry<M> {
    MechanicEntry {
        id: MechanicId(id),
        enabled: true,
        mechanic,
    }
}

fn on(site: &str, mechanic: LocalActivity) -> LocatedMechanic {
    LocatedMechanic::Local(LocalLocatedMechanic {
        location: Location::planet(site),
        mechanic,
    })
}

fn parts(machine: &str) -> LocalActivity {
    LocalActivity::recipe(RecipeMechanic {
        machine: machine.into(),
        recipe: "rocket-part".into(),
        ..Default::default()
    })
}

fn launch(name: &str) -> LocalActivity {
    LocalActivity::item_launch(ItemLaunchMechanic {
        item: "payload".into(),
        launch: LaunchChoice::Silo(name.into()),
    })
}

fn order() -> ProjectDocument {
    serde_json::from_value(json!({
        "id":P,"context_id":"launch",
        "settings":{"all_accessible":true,"ignore_productivity":true,
                    "orbital_transport_costs":{"rocket_export_per_kg":2}},
        "universes":[{"id":U,"strict_source":true}]
    }))
    .unwrap()
}

fn runtime(data: &Value, p: ProjectDocument) -> Runtime {
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("launch".into(), PrototypeStore::load(data).unwrap())
        .unwrap();
    rt
}

fn local(rows: impl IntoIterator<Item = LocalActivity>) -> ProjectDocument {
    let mut p = order();
    let mut f = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    f.settings.planet = Some(HOME.into());
    let u = &mut p.universes[0];
    f.targets.push(FlowTarget {
        id: TargetId(4),
        flow: item("science"),
        amount: 4.,
    });
    u.targets.push(FlowTarget {
        id: TargetId(5),
        flow: at(HOME, item("science")),
        amount: 4.,
    });
    f.external_inputs = vec![supply(6, item("plate"), 1.), supply(7, item("payload"), 0.)];
    u.external_inputs = vec![
        supply(8, at(HOME, item("plate")), 1.),
        supply(9, at(HOME, item("payload")), 0.),
    ];
    for (i, mechanic) in rows.into_iter().enumerate() {
        f.mechanics.push(row(10 + 2 * i as u64, mechanic.clone()));
        u.mechanics.push(row(11 + 2 * i as u64, on(HOME, mechanic)));
    }
    p.factories.push(f);
    p
}

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-7 * expected.abs().max(1.),
        "{actual} vs {expected}"
    );
}

// Infeasibility must come from the model, not a missing solver or invalid input.
fn check<M: std::fmt::Debug, I: std::fmt::Debug>(
    status: &ProductionStatus<M, I>,
    expected: Option<f64>,
) {
    match (status, expected) {
        (ProductionStatus::Solved { cost, .. }, Some(value)) => near(*cost, value),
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

fn both(rt: &Runtime, expected: Option<f64>) {
    check(&rt.solve_factory(P, F).unwrap().status, expected);
    check(&rt.solve_universe(P, U).unwrap().status, expected);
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

fn ship(p: &mut ProjectDocument, site: &str, name: &str, amount: f64) {
    let u = &mut p.universes[0];
    let next = 100 + 3 * u.targets.len() as u64;
    u.targets.push(FlowTarget {
        id: TargetId(next),
        flow: LocatedDualVar::new(Location::Space, item(name)),
        amount,
    });
    u.external_inputs
        .push(supply(next + 1, at(site, item(name)), 0.));
    u.mechanics.push(row(
        next + 2,
        LocatedMechanic::Cargo(OrbitalCargoMechanic {
            transport: metatorio_core::Transport::RocketExport,
            location: Location::planet(site),
            item: name.into(),
        }),
    ));
}

fn heavy() -> ProjectDocument {
    let mut p = order();
    ship(&mut p, HOME, "heavy", 1.);
    let u = &mut p.universes[0];
    u.external_inputs
        .push(supply(10, at(HOME, item("plate")), 1.));
    u.mechanics.push(row(11, on(HOME, parts("small"))));
    p
}

#[test]
fn permissive_sources_check_declared_supply_on_the_public_row_before_classifying() {
    let data = catalog(true);
    let run = |p| runtime(&data, p).solve_universe(P, U).unwrap();
    let mut p = heavy();
    p.universes[0].strict_source = false;
    // Even one enabled small silo closes the public weight balance. Missing
    // large lift must not open a second, implicit supply on a private row.
    check(&run(p.clone()).status, None);
    p.universes[0].mechanics[1].enabled = false;
    check(&run(p).status, Some(3.));

    let mut p = local([launch("large")]);
    p.factories[0].strict_source = false;
    p.universes[0].strict_source = false;
    both(&runtime(&data, p), Some(16.));
}

#[test]
fn local_conversion_and_export_compete_for_the_same_large_rockets() {
    let mut p = local([parts("small"), parts("large"), launch("large")]);
    ship(&mut p, HOME, "heavy", 1.);
    // Physical demand is 2000 + 1500. Independent lower bounds on each
    // consumer would allow 2000 large and 1500 small, reusing the same lift.
    let result = runtime(&catalog(true), p).solve_universe(P, U).unwrap();
    check(&result.status, Some(1.75 * 16. + 16. + 3.));
}

#[test]
fn continuous_weight_charges_the_eligible_silo_and_counts_only_true_outside_supply() {
    let mut data = catalog(true);
    let run = |p| runtime(&data, p).solve_universe(P, U).unwrap();
    check(&run(heavy()).status, None);
    let mut p = local([parts("large"), launch("large")]);
    ship(&mut p, HOME, "light", 1.);
    check(&run(p).status, Some(32. + 16. / 4. + 1.));
    let mut p = heavy();
    p.universes[0]
        .external_inputs
        .push(supply(21, at(HOME, W), 0.01));
    let paid = run(p.clone());
    // Three small rockets cost only 6. No part of that weight can substitute
    // for the purchased 1500 g. Freight is still 2 per kg, with no rounding.
    check(&paid.status, Some(15. + 3.));
    near(
        paid.report
            .supplies
            .iter()
            .find(|s| s.resource.flow == W)
            .unwrap()
            .amount,
        1500.,
    );
    // Abstract capacity also works above the last known physical class.
    data["item"]["heavy"]["weight"] = json!(2500);
    check(
        &runtime(&data, p).solve_universe(P, U).unwrap().status,
        Some(25. + 5.),
    );
}

#[test]
fn signed_public_targets_charge_only_the_net_unassigned_lift() {
    for (amount, rocket_cost) in [(500., 12. + 2.), (0., 12.), (-500., 8.)] {
        let mut p = heavy();
        let u = &mut p.universes[0];
        u.mechanics.push(row(20, on(HOME, parts("large"))));
        u.targets.push(FlowTarget {
            id: TargetId(21),
            flow: at(HOME, W),
            amount,
        });
        // Positive: 1500 g of heavy lift plus 500 g of public small lift.
        // Negative: 500 g of abstract inbound weight leaves 1000 g to make.
        check(
            &runtime(&catalog(true), p)
                .solve_universe(P, U)
                .unwrap()
                .status,
            Some(rocket_cost + 3.),
        );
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
            let u = &mut p.universes[0];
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
                        flow: at(HOME, W),
                        coefficient: 1.,
                    },
                    TargetTerm {
                        id: TargetTermId(24),
                        flow: y,
                        coefficient: 500.,
                    },
                ],
            });
            let rt = runtime(&catalog(true), p);
            let result = rt.solve_universe(P, U).unwrap();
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
    let u = &mut p.universes[0];
    u.external_inputs
        .push(supply(20, at("distant", item("plate")), 1.));
    u.mechanics.push(row(21, on("distant", parts("large"))));
    // The two public balances can both be exactly zero. A global rather than
    // per-site auxiliary row could quietly swap 1500 g of small and large lift.
    check(
        &runtime(&data, p).solve_universe(P, U).unwrap().status,
        None,
    );
}

#[cfg(feature = "highs")]
#[test]
fn delayed_silo_loadouts_and_freight_agree_with_full_physics_and_replay() {
    use metatorio_runtime::solve::{PlanMethod, SolveDiagnostics};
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
            let f = rt.auto_plan(P, F).unwrap();
            let u = rt.auto_plan_universe(P, U).unwrap();
            for report in [&f.report, &u.report] {
                plan(report, expected);
            }
            check(&f.status, Some(expected));
            check(&u.status, Some(expected));
            both(&rt, Some(expected));
        }
        let mut p = heavy();
        p.universes[0].mechanics.clear();
        let mut rt = runtime(&catalog(true), p);
        mode.install(&mut rt);
        let u = rt.auto_plan_universe(P, U).unwrap();
        plan(&u.report, 15.);
        check(&u.status, Some(15.));
        check(&rt.solve_universe(P, U).unwrap().status, Some(15.));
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
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump.json"
    ))
    .unwrap();
    let raw: Stock = serde_json::from_slice(&bytes).unwrap();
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
        let u = &mut p.universes[0];
        u.mechanics.push(row(10, on(HOME, parts("rocket-silo"))));
        for (i, flow) in [
            item("rocket-fuel"),
            item("processing-unit"),
            item("low-density-structure"),
            DualVar::Electricity,
        ]
        .into_iter()
        .enumerate()
        {
            u.external_inputs
                .push(supply(20 + i as u64, at(HOME, flow), 0.));
        }
        let result = runtime(&data, p).solve_universe(P, U).unwrap();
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
    use metatorio_runtime::analysis::{AnalysisQuery, AnalysisResult, AnalysisScope};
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
            doc.universes[0].strict_sink = strict_sink;
            // Four 500g batches and 1000g of export, six plates, six
            // machines, four launches and 1 kg of freight.
            let expected = Some(6. * 2. + 4. * 16. + 2.);
            let rt = runtime(data, doc.clone());
            check(&rt.solve_universe(P, U).unwrap().status, expected);
            let snapshot = rt.analysis_snapshot(P, AnalysisScope::Universe(U)).unwrap();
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
                let plan = rt.auto_plan_universe(P, U).unwrap();
                check(&plan.status, expected);
                check(&rt.solve_universe(P, U).unwrap().status, expected);
                let mut bad = heavy();
                bad.universes[0].strict_sink = strict_sink;
                let mut rt = runtime(data, bad);
                mode.install(&mut rt);
                let failure = rt.solve_universe(P, U).unwrap();
                check(&failure.status, None);
                serde_json::to_string(&failure.status).unwrap();
                assert!(
                    matches!(rt.auto_plan_universe(P,U),Err(RuntimeError::Diagnostic(d)) if d.reason == Some(FailureReason::Infeasible))
                );
                assert_eq!(rt.state().revision(), 0);
            }
        }
    }
}
