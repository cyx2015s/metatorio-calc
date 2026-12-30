//! One TURD production line, constrained to its real placement item on Nauvis.
//! No implicit energy purchases. Compare explicit fuel assignments with planning
//! and the resulting fixed model, independent of candidate representation.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

#[path = "burner_pollution/generated.rs"]
mod generated;

use metatorio_core::{Accessible, DualVar, Fuel, IdWithQuality, LocalActivity, RecipeMechanic};
use metatorio_data::{
    profile,
    store::{PrototypeGroup, PrototypeStore},
};
use metatorio_runtime::{
    AppDocument, Diagnostic, ExternalInput, ExternalInputId, FactoryDocument, FactoryId,
    FlowTarget, LpSolver, MechanicEntry, MechanicId, MechanicKind, Milestone, ProjectDocument,
    ProjectId, Runtime, SolveResult, SolveStatus, TargetId,
    analysis::{Budget, Indicator, Resource},
};
use serde_json::json;

#[path = "burner_pollution/loads.rs"]
mod loads;
#[path = "burner_pollution/witness.rs"]
mod witness;

const P: ProjectId = ProjectId(1);
const MACHINE: &str = "assembling-machine-1";
const PRODUCT: &str = "vonix-den-mk01";
const RECIPE: &str = "vonix-den-mk01-free";
const CARBON: &str = "carbon-black";

// Minimal independent fixture using the relevant Py 3.1.9 fields. Neither
// the sole ingredient nor the product is a fuel. No spent items or modules.
fn fixture() -> PrototypeStore {
    PrototypeStore::load(&raw()).unwrap()
}
fn raw() -> serde_json::Value {
    json!({
        "planet": {"nauvis": {"pollutant_type":"pollution"}},
        "airborne-pollutant":{"pollution":{}},
        "fuel-category":{"biomass":{},"chemical":{}},
        "quality":{"normal":{"level":0}},
        "item":{
            (MACHINE):{"place_result":MACHINE,"stack_size":1},
            "soil":{"stack_size":100}, (PRODUCT):{"stack_size":1},
            (CARBON):{"fuel_categories":["biomass"],"fuel_value":"2.5MJ","fuel_emissions_multiplier":3.5,"stack_size":100},
            "wood":{"fuel_categories":["biomass"],"fuel_value":"2MJ","stack_size":100}
        },
        "assembling-machine":{(MACHINE):{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "energy_usage":"75kW","collision_box":[[-1.2,-1.2],[1.2,1.2]],
            "energy_source":{"type":"burner","effectivity":1,"fuel_categories":["chemical","biomass"],
                "fuel_inventory_size":1,"burnt_inventory_size":1,"emissions_per_minute":{"pollution":12}}
        }},
        "recipe":{(RECIPE):{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"soil","amount":20}],
            "results":[{"type":"item","name":PRODUCT,"amount":1}]}}
    })
}

fn item(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::from(name))
}

fn cap(metric: Indicator, max: f64) -> Budget {
    Budget {
        metric,
        min: None,
        max: Some(max),
        penalty: None,
    }
}

fn line(id: u64, limit: f64, wood: bool, manual: bool) -> FactoryDocument {
    let mut f = FactoryDocument {
        id: FactoryId(id),
        strict_source: true,
        ..Default::default()
    };
    f.settings.planet = Some("nauvis".into());
    f.targets.push(FlowTarget {
        id: TargetId(10 * id),
        flow: item(PRODUCT),
        amount: 1.,
    });
    f.budgets
        .push(cap(Indicator::Pollution("pollution".into()), limit));
    let mut supplies = vec![("soil", 0.), (CARBON, 100.)];
    if wood {
        supplies.push(("wood", 160.));
    }
    for (i, (name, penalty)) in supplies.into_iter().enumerate() {
        let key = 10 * id + i as u64 + 1;
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(key),
            flow: item(name),
            penalty,
        });
        if i == 0 {
            continue;
        }
        // Non-binding supply caps expose actual fuel purchases after writeback.
        f.budgets.push(cap(
            Indicator::Supply(Resource {
                flow: item(name),
                location: None,
            }),
            1.,
        ));
        if manual {
            f.mechanics.push(MechanicEntry {
                id: MechanicId(key + 3),
                enabled: true,
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    machine: MACHINE.into(),
                    recipe: RECIPE.into(),
                    module_config: Default::default(),
                    fuel: Some(Fuel::Item { item: name.into() }),
                }),
            });
        }
    }
    f
}

fn runtime(store: PrototypeStore, factories: Vec<FactoryDocument>) -> Runtime {
    let mut project = ProjectDocument {
        id: P,
        context_id: Some("py".into()),
        factories,
        ..Default::default()
    };
    project.settings.solver = LpSolver::Highs;
    project.settings.ignore_productivity = true;
    project.settings.quality_limit = Some("normal".into());
    project.planning.preserve_existing_mechanics = false;
    // Restrict only the technology slice, not the prototype store or profile.
    let roots = &mut project.settings.milestones;
    for r in store.group(PrototypeGroup::Entity) {
        if r.name != MACHINE {
            roots.push(Milestone {
                node: Accessible::Entity(r.name.clone()),
                unlocked: false,
            });
        }
    }
    for r in store.group(PrototypeGroup::Recipe) {
        roots.push(Milestone {
            node: Accessible::Recipe(r.name.clone()),
            unlocked: r.name == RECIPE,
        });
    }
    for name in [MACHINE, "soil", CARBON, "wood"] {
        roots.push(Milestone {
            node: Accessible::Item(name.into()),
            unlocked: true,
        });
    }
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), store).unwrap();
    rt
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} vs {expected}");
}

fn check(result: &SolveResult, expected: &[f64]) -> f64 {
    let SolveStatus::Solved { cost, .. } = &result.status else {
        panic!("{:?}", result.status)
    };
    assert_eq!(result.report.budgets.len(), expected.len());
    for (usage, &value) in result.report.budgets.iter().zip(expected) {
        near(usage.value, value);
    }
    *cost
}

fn carbon_only(store: PrototypeStore) {
    let mut rt = runtime(
        store,
        vec![
            line(2, 1., false, true),
            line(3, 0.3, false, true),
            line(4, 1., false, false),
            line(5, 0.3, false, false),
        ],
    );
    // One craft/s. 75kW / 2.5MJ = 0.03/s, 12/min * 3.5 = 0.7/s.
    let cost = check(&rt.solve_factory(P, FactoryId(2)).unwrap(), &[0.7, 0.03]);
    let fixed = rt.solve_factory(P, FactoryId(3)).unwrap();
    assert!(
        matches!(fixed.status, SolveStatus::NotSolved { .. }),
        "{fixed:?}"
    );

    let relaxed = rt.auto_plan(P, FactoryId(4)).unwrap();
    let before = rt.state().revision();
    let strict = rt
        .auto_plan(P, FactoryId(5))
        .expect_err("0.3/s is impossible with carbon black alone");
    assert_eq!(Diagnostic::from(strict).code, "auto-plan-not-solved");
    assert_eq!(rt.state().revision(), before);
    near(check(&relaxed, &[0.7, 0.03]), cost);
}

#[test]
fn a_hard_cap_cannot_be_bypassed_by_converting_carbon_black_to_anonymous_energy() {
    carbon_only(fixture());
}

#[test]
fn a_hard_cap_can_require_two_distinct_assignments_on_identical_machines() {
    // Wood emits 0.2/s and costs 6/s. Carbon emits 0.7/s and costs 3/s.
    // A 0.3/s limit permits exactly 20% carbon at the cost optimum.
    let mut rt = runtime(
        fixture(),
        vec![line(2, 0.3, true, true), line(3, 0.3, true, false)],
    );
    let expected = [0.3, 0.006, 0.030]; // pollution/s, carbon/s, wood/s
    let cost = check(&rt.solve_factory(P, FactoryId(2)).unwrap(), &expected);
    near(
        check(&rt.auto_plan(P, FactoryId(3)).unwrap(), &expected),
        cost,
    );
    near(
        check(&rt.solve_factory(P, FactoryId(3)).unwrap(), &expected),
        cost,
    );
}

#[test]
fn direct_pollution_target_prices_the_fuel_in_both_planners() {
    // Pollution budgets use the complete LP. A separate, budget-free pollution
    // target exercises normal pricing. Anonymous energy would require 3.5 machines.
    let mut lines = vec![
        line(2, 1., false, true),
        line(3, 1., false, false),
        line(4, 1., false, false),
    ];
    for f in &mut lines {
        f.budgets.clear();
        f.targets.push(FlowTarget {
            id: TargetId(f.id.0 * 10 + 8),
            flow: DualVar::Pollution {
                name: "pollution".into(),
            },
            amount: 0.7,
        });
    }
    let mut rt = runtime(fixture(), lines);
    let reference = check(&rt.solve_factory(P, FactoryId(2)).unwrap(), &[]);
    PlanMode::Physical.install(&mut rt);
    let full = rt.auto_plan(P, FactoryId(3)).unwrap();
    PlanMode::Optimized.install(&mut rt);
    let default = rt.auto_plan(P, FactoryId(4)).unwrap();
    near(check(&default, &[]), reference);
    near(check(&full, &[]), reference);
}

#[test]
#[ignore = "METATORIO_TURD_DUMPS must contain the real derived path1.json"]
fn py_vonix_dermal_uses_actual_biomass_emissions_on_nauvis() {
    let dir = std::path::PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").unwrap());
    let raw = std::fs::read(dir.join("path1.json")).unwrap();
    let dump: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    drop(raw);
    let rules = profile::provenance(&dump).unwrap().unwrap();
    assert_eq!(rules.force, "path1");
    assert_eq!(
        rules.authoring.unwrap().values["metatorio-py-turd/vonix-upgrade"],
        "dermal"
    );
    assert_eq!(dump["planet"]["nauvis"]["pollutant_type"], "pollution");
    let store = PrototypeStore::load(&dump).unwrap();
    drop(dump);
    assert_eq!(store.recipe_replacement(PRODUCT), Some(RECIPE));
    carbon_only(store);
}

use metatorio_core::{ItemFuelMechanic, LocatedDualVar, Location};
use metatorio_runtime::{
    LocatedExternalInput, LocatedTarget, UniverseDocument, UniverseId, UniverseSolveStatus,
    analysis::{
        AnalysisQuery, AnalysisResult, AnalysisScope, LinearIndicator, LinearTerm, Measure,
    },
};

fn anonymous(id: u64, limit: f64, wood: bool) -> FactoryDocument {
    let mut f = line(id, limit, wood, true);
    assert_eq!(f.mechanics[0].mechanic.kind(), MechanicKind::Recipe);
    *f.mechanics[0].mechanic.fuel_mut().unwrap() = None;
    f.mechanics.truncate(1);
    for (i, name) in [CARBON, "wood"]
        .into_iter()
        .take(if wood { 2 } else { 1 })
        .enumerate()
    {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(10 * id + 6 + i as u64),
            enabled: true,
            mechanic: LocalActivity::item_fuel(ItemFuelMechanic { item: name.into() }),
        });
    }
    f
}

fn air() -> DualVar {
    DualVar::Pollution {
        name: "pollution".into(),
    }
}

fn linear(measure: Measure, factor: f64) -> Indicator {
    Indicator::Linear(Box::new(LinearIndicator {
        id: match &measure {
            Measure::NetOutput(_) => "meter:emit",
            Measure::NetInput(DualVar::ItemFuel { .. }) => "meter:demand",
            Measure::NetInput(DualVar::ItemFuelSupply { .. }) => "meter:supply",
            _ => "meter:absorb",
        }
        .into(),
        version: 1,
        label: "meter".into(),
        unit: "/s".into(),
        assumptions: vec![],
        terms: vec![LinearTerm {
            measure,
            factor,
            location: None,
        }],
    }))
}

#[test]
fn no_internal_balances_escape_full_or_windowed_prices_and_emission_costs_arrive_once() {
    let rt = runtime(fixture(), vec![anonymous(2, 0.3, true)]);
    let read = || {
        rt.analysis_snapshot(P, AnalysisScope::Factory(FactoryId(2)))
            .unwrap()
    };
    for candidates in [false, true] {
        let report = read()
            .analyze(candidates, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
        serde_json::to_value(&report).expect("prices must have public keys only");
        let AnalysisResult::RecipeLoss(full) = report.result else {
            panic!()
        };
        near(full.cost, 14.4);
        near(full.dual_cost, full.cost);
        near(full.budgets[0].usage.value, 0.3);
        near(full.budgets[0].max_price.unwrap(), -6.);
        let used = full.recipes.iter().find(|r| r.amount > 0.).unwrap();
        near(used.amount, 1.);
        near(used.reduced_cost.unwrap(), 0.);
        let energy = used
            .terms
            .iter()
            .find(|t| matches!(t.resource.flow, DualVar::ItemFuel { .. }))
            .unwrap();
        near(energy.amount, -75000.);
        let pollution = used
            .terms
            .iter()
            .find(|t| t.resource.flow == air())
            .expect("show the marginal fuel's emissions");
        near(used.budget_cost, 6. * pollution.amount);
        // Buying a marginal MW at a binding cap is not the average
        // fuel bill. Wood costs 6 + 0.2*6 and carbon 3 + 0.7*6.
        near(used.inputs + used.budget_cost, 7.2);
        near(full.target_prices[0].price, 16.2);
        near(full.target_prices[0].price - 0.3 * 6., full.cost);
        if candidates {
            let page = read()
                .candidate_recipe_prices(|_, _| {})
                .unwrap()
                .page(0, 100, None)
                .unwrap();
            let AnalysisResult::RecipeLoss(page) = page.result else {
                panic!()
            };
            assert_eq!(json!(page.recipes), json!(full.recipes));
        }
    }
}

fn demand() -> DualVar {
    DualVar::ItemFuel {
        category: vec!["chemical".into(), "biomass".into()],
        has_burnt_result: true,
    }
}
fn supply() -> DualVar {
    DualVar::ItemFuelSupply {
        category: vec!["biomass".into()],
        has_burnt_result: false,
    }
}

#[test]
fn signed_caps_count_gross_demand_only_on_the_equipment_and_keep_a_real_receipt() {
    let mut f = anonymous(2, 1., true);
    // Wood now costs 1.5. The negative weight forces the opposite end
    // of the same segment. It cannot be met with fictional burned watts.
    f.external_inputs[2].penalty = 40.;
    f.budgets[0] = cap(linear(Measure::NetOutput(air()), -1.), -0.3);
    f.budgets
        .push(cap(linear(Measure::NetInput(demand()), 1.), 0.075));
    f.budgets
        .push(cap(linear(Measure::NetInput(supply()), 1.), 0.));
    let mut bad = anonymous(3, 1., true);
    bad.budgets
        .push(cap(linear(Measure::NetInput(demand()), 1.), 0.0749));
    let rt = runtime(fixture(), vec![f, bad]);
    let result = rt.solve_factory(P, FactoryId(2)).unwrap();
    near(check(&result, &[-0.3, 0.006, 0.03, 0.075, 0.]), 10.8);
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = &result.status
    else {
        panic!()
    };
    let draws = mechanics
        .iter()
        .find_map(|m| m.fuel_draws.as_ref())
        .unwrap();
    assert_eq!(draws.len(), 1);
    assert_eq!(draws[0].source, MechanicId(26));
    near(draws[0].watts, 15000.);
    assert_eq!(draws[0].emission_delta.len(), 1);
    assert_eq!(draws[0].emission_delta[0].0, "pollution");
    near(draws[0].emission_delta[0].1, 0.1);
    near(
        flows.iter().find(|row| row.flow == air()).unwrap().amount,
        0.3,
    );
    assert!(flows.iter().all(|row| !row.flow.internal()));
    assert_eq!(
        serde_json::from_value::<SolveResult>(json!(result))
            .unwrap()
            .status,
        result.status
    );
    assert!(matches!(
        rt.solve_factory(P, FactoryId(3)).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}

#[test]
fn multipliers_below_one_reduce_output_without_creating_a_pollution_input() {
    let mut data = raw();
    data["item"][CARBON]["fuel_emissions_multiplier"] = json!(0.5);
    let mut f = anonymous(2, 0.1, false);
    f.budgets
        .push(cap(linear(Measure::NetInput(air()), 1.), 0.));
    f.budgets
        .push(cap(linear(Measure::NetOutput(air()), 1.), 0.1));
    let mut rt = runtime(PrototypeStore::load(&data).unwrap(), vec![f]);
    near(
        check(
            &rt.solve_factory(P, FactoryId(2)).unwrap(),
            &[0.1, 0.03, 0., 0.1],
        ),
        12.,
    );
    near(
        check(
            &rt.auto_plan(P, FactoryId(2)).unwrap(),
            &[0.1, 0.03, 0., 0.1],
        ),
        12.,
    );
}

#[test]
fn planetary_burns_and_supply_caps_do_not_borrow_a_multiplier_across_sites() {
    let mut data = raw();
    data["planet"]["other"] = data["planet"]["nauvis"].clone();
    let mut rt = runtime(PrototypeStore::load(&data).unwrap(), vec![]);
    let id = UniverseId(2);
    let mut universe = UniverseDocument {
        id,
        strict_source: true,
        ..Default::default()
    };
    let mut next = 2;
    for (site, fuel, price, limit) in [("nauvis", CARBON, 100., 0.7), ("other", "wood", 160., 0.2)]
    {
        let location = Location::planet(site);
        let at = |flow| LocatedDualVar::new(location.clone(), flow);
        for (raw, penalty) in [("soil", 0.), (fuel, price)] {
            next += 1;
            universe.external_inputs.push(LocatedExternalInput {
                id: ExternalInputId(next),
                flow: at(item(raw)),
                penalty,
            });
        }
        next += 1;
        universe.targets.push(LocatedTarget {
            id: TargetId(next),
            flow: at(item(PRODUCT)),
            amount: 1.,
        });
        universe.budgets.push(cap(
            Indicator::Linear(Box::new(LinearIndicator {
                id: format!("emissions:{site}"),
                version: 1,
                label: site.into(),
                unit: "/s".into(),
                assumptions: vec![],
                terms: vec![LinearTerm {
                    measure: Measure::NetOutput(air()),
                    factor: 1.,
                    location: Some(location),
                }],
            })),
            limit,
        ));
    }
    let mut doc = rt.state().read_snapshot().export_document();
    doc.projects[0].settings.milestones.push(Milestone {
        node: Accessible::Planet("other".into()),
        unlocked: true,
    });
    doc.projects[0].universes.push(universe);
    rt = Runtime::from_document(doc).unwrap();
    rt.install_context("py".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();
    let result = rt.auto_plan_universe(P, id).unwrap();
    let UniverseSolveStatus::Solved {
        cost,
        mechanics,
        flows,
    } = &result.status
    else {
        panic!()
    };
    near(*cost, 27.);
    near(result.report.budgets[0].value, 0.7);
    near(result.report.budgets[1].value, 0.2);
    let row = mechanics.iter().find(|m| m.fuel_draws.is_some()).unwrap();
    assert_eq!(row.location, Location::planet("nauvis"));
    let draw = &row.fuel_draws.as_ref().unwrap()[0];
    near(draw.watts, 75000.);
    assert!(
        mechanics
            .iter()
            .any(|m| m.mechanic == draw.source && m.location == row.location)
    );
    assert!(flows.iter().all(|v| !v.flow.flow.internal()));
    serde_json::to_value(&result).unwrap();
}

#[test]
fn positive_and_negative_category_targets_cannot_turn_high_emissions_into_neutral_energy() {
    let mut docs = Vec::new();
    for (i, (key, amount)) in [
        (supply(), 75000.),
        (demand(), 75000.),
        (supply(), -15000.),
        (demand(), -15000.),
    ]
    .into_iter()
    .enumerate()
    {
        let mut f = anonymous(2 + i as u64, 1., false);
        f.targets.push(FlowTarget {
            id: TargetId(500 + i as u64),
            flow: key,
            amount,
        });
        docs.push(f);
    }
    let rt = runtime(fixture(), docs);
    for id in 2..6 {
        let result = rt.solve_factory(P, FactoryId(id)).unwrap();
        if id < 4 {
            near(check(&result, &[0.7, 0.06]), 15.);
        } else {
            near(check(&result, &[0.6, 0.024]), 11.4);
        }
    }
}

#[test]
fn frontier_reports_only_physical_tight_balances_and_both_ends_of_the_fuel_tradeoff() {
    let rt = runtime(fixture(), vec![anonymous(2, 1., true)]);
    let read = rt
        .analysis_snapshot(P, AnalysisScope::Factory(FactoryId(2)))
        .unwrap();
    let query = AnalysisQuery::Frontier {
        x: Indicator::Pollution("pollution".into()),
        y: Indicator::Cost,
        budgets: vec![],
        budget: 16,
        tolerance: 1e-6,
    };
    for candidates in [false, true] {
        let report = read.analyze(candidates, &query, |_, _| {}).unwrap();
        serde_json::to_value(&report).expect("no assignment equations in the public frontier");
        let AnalysisResult::Frontier(frontier) = report.result else {
            panic!()
        };
        assert_eq!(frontier.points.len(), 2);
        for (point, (pollution, cost)) in frontier.points.iter().zip([(0.2, 15.), (0.7, 12.)]) {
            near(point.x, pollution);
            near(point.y, cost);
            assert!(point.binding.iter().all(|r| !r.flow.internal()));
            assert!(point.binding.iter().any(|r| r.flow == item("soil")));
        }
    }
}

#[test]
fn free_non_spent_surplus_can_cross_a_zero_target_without_losing_its_meter() {
    let mut data = raw();
    data["assembling-machine"][MACHINE]["energy_source"]["burnt_inventory_size"] = json!(0);
    let mut ok = anonymous(2, 1., false);
    ok.targets.extend([
        FlowTarget {
            id: TargetId(80),
            flow: supply(),
            amount: 0.,
        },
        // A forced 150 kW input. Of this, 75 kW must be burned and
        // 75 kW can leave the non-strict machine-side energy pool.
        FlowTarget {
            id: TargetId(81),
            flow: item(CARBON),
            amount: -0.06,
        },
    ]);
    let bad = |id, strict, max| {
        let mut f = anonymous(id, max, false);
        f.strict_sink = strict;
        for (i, (flow, amount)) in [(supply(), 0.), (item(CARBON), -0.06)]
            .into_iter()
            .enumerate()
        {
            f.targets.push(FlowTarget {
                id: TargetId(10 * id + 8 + i as u64),
                flow,
                amount,
            });
        }
        f
    };
    let rt = runtime(
        PrototypeStore::load(&data).unwrap(),
        vec![ok, bad(3, true, 1.), bad(4, false, 0.3)],
    );
    let snapshot = rt.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let result = metatorio_runtime::solve_snapshot(&snapshot).unwrap();
    near(check(&result, &[0.7, 0.]), 9.);
    let delivery = snapshot.delivery(&result).unwrap();
    // The converter supplied 150 kW. Only half was burned by a machine.
    near(
        delivery
            .settlement
            .transfers
            .iter()
            .filter(|t| t.from == supply())
            .map(|t| t.amount)
            .sum(),
        150_000.,
    );
    near(
        delivery
            .activities
            .iter()
            .flat_map(|a| a.row.fuel_draws.iter().flatten())
            .map(|d| d.watts)
            .sum(),
        75_000.,
    );
    let SolveStatus::Solved { flows, .. } = &result.status else {
        unreachable!()
    };
    near(
        flows
            .iter()
            .find(|f| matches!(f.flow, DualVar::ItemFuel { .. }))
            .unwrap()
            .amount,
        75000.,
    );
    for id in [3, 4] {
        assert!(matches!(
            rt.solve_factory(P, FactoryId(id)).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}

#[test]
fn an_internal_balance_cannot_be_requested_by_a_project_or_external_client() {
    assert!(serde_json::from_value::<DualVar>(json!({"Internal":1})).is_err());
}

use metatorio_runtime::{TargetExpression, TargetExpressionId, TargetTerm, TargetTermId};

/// B is the signed category export in units of a 75 kW machine. Y is
/// an independent purchase. Positive and negative B must both be tried;
/// allowing simultaneous import and export would "wash" carbon into
/// clean fuel for a spurious total of 13.5 at either price.
fn mixed(key: DualVar, weight: f64, sign: f64, price: f64) -> FactoryDocument {
    let mut f = anonymous(2, 0.3, true);
    let y = item(MACHINE);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(91),
        flow: y.clone(),
        penalty: price,
    });
    f.budgets.push(cap(
        Indicator::Supply(Resource {
            flow: y.clone(),
            location: None,
        }),
        1.,
    ));
    f.target_expressions.push(TargetExpression {
        id: TargetExpressionId(92),
        constant: 0.5 * sign,
        terms: vec![
            TargetTerm {
                id: TargetTermId(93),
                flow: key,
                coefficient: weight * sign / 75000.,
            },
            TargetTerm {
                id: TargetTermId(94),
                flow: y,
                coefficient: sign,
            },
        ],
    });
    f
}

#[test]
fn signed_exports_choose_the_cheapest_physical_direction_and_zero_has_no_port() {
    for key in [supply(), demand()] {
        for (weight, price, cost, carbon, wood, y) in [
            (1., 4., 15.4, 0.006, 0.01125, 1.),
            (1., 5., 15.9, 0.021, 0.03, 0.),
            (-1., 4., 11.4, 0.006, 0.01125, 0.),
            // Both +0 and -0 leave Y = 0.5. No free category import:
            // 20% carbon and 80% wood cost 0.6 + 4.8, plus 9 + 2.
            (0., 4., 16.4, 0.006, 0.03, 0.5),
        ] {
            for sign in [-1., 1.] {
                let mut rt = runtime(fixture(), vec![mixed(key.clone(), weight, sign, price)]);
                let result = rt.solve_factory(P, FactoryId(2)).unwrap();
                let usage = [0.3, carbon, wood, y];
                near(check(&result, &usage), cost);
                let read = rt
                    .analysis_snapshot(P, AnalysisScope::Factory(FactoryId(2)))
                    .unwrap();
                let report = read
                    .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                    .unwrap();
                serde_json::to_value(&report).unwrap();
                let AnalysisResult::RecipeLoss(p) = report.result else {
                    panic!()
                };
                near(p.cost, cost);
                near(p.dual_cost, cost);
                assert_eq!(p.target_prices.len(), 2);
                if weight == 0. {
                    let y = p
                        .target_prices
                        .iter()
                        .find(|t| t.constant == 0.5 * sign)
                        .unwrap();
                    assert_eq!(y.terms.len(), 1);
                    assert_eq!(y.terms[0].resource.flow, item(MACHINE));
                    near(y.terms[0].coefficient, sign);
                }
                PlanMode::Physical.install(&mut rt);
                let plan = rt.auto_plan(P, FactoryId(2)).unwrap();
                near(check(&plan, &usage), cost);
                near(
                    check(&rt.solve_factory(P, FactoryId(2)).unwrap(), &usage),
                    cost,
                );
            }
        }
    }
}

#[test]
fn only_an_explicit_export_can_absorb_the_forced_carbon_surplus() {
    for key in [supply(), demand()] {
        let mut zero = mixed(key.clone(), 0., 1., 4.);
        zero.strict_sink = true;
        zero.targets.push(FlowTarget {
            id: TargetId(95),
            flow: item(CARBON),
            amount: -0.03,
        });
        let mut absent = zero.clone();
        absent.id = FactoryId(3);
        absent.target_expressions[0].terms.remove(0);
        let mut exported = zero.clone();
        exported.id = FactoryId(4);
        exported.targets.push(FlowTarget {
            id: TargetId(96),
            flow: key,
            amount: 60000.,
        });
        let rt = runtime(fixture(), vec![zero, absent, exported]);
        // Input is 75 kW, but the 0.3/s cap permits only 15 kW of carbon.
        // Neither absence nor a zero weight grants the missing 60 kW outlet.
        for id in [2, 3] {
            let result = rt.solve_factory(P, FactoryId(id)).unwrap();
            assert!(
                matches!(
                    result.status,
                    SolveStatus::NotSolved {
                        reason: metatorio_runtime::solve::FailureReason::Infeasible,
                        ..
                    }
                ),
                "{result:?}"
            );
        }
        let result = rt.solve_factory(P, FactoryId(4)).unwrap();
        // No carbon purchase, 60 kW of wood and Y = 0.5.
        near(check(&result, &[0.3, 0., 0.03, 0.5]), 15.8);
    }
}

#[test]
fn explicit_net_energy_targets_have_public_marginals_in_physical_watts() {
    for key in [supply(), demand()] {
        for (mw, cost, marginal) in [(0.075, 17.4, 3.), (-0.0375, 11.4, 6.)] {
            let mut f = anonymous(2, 0.3, true);
            f.targets.push(FlowTarget {
                id: TargetId(88),
                flow: key.clone(),
                amount: mw * 1e6,
            });
            let rt = runtime(fixture(), vec![f]);
            let read = rt
                .analysis_snapshot(P, AnalysisScope::Factory(FactoryId(2)))
                .unwrap();
            let report = read
                .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                .unwrap();
            serde_json::to_value(&report).unwrap();
            let AnalysisResult::RecipeLoss(p) = report.result else {
                panic!()
            };
            near(p.cost, cost);
            near(p.dual_cost, cost);
            assert_eq!(p.target_prices.len(), 2);
            let price = &p.target_prices[1];
            assert_eq!(price.terms[0].resource.flow, key);
            near(price.price * 75000., marginal);
        }
    }
}

#[test]
fn supporting_points_can_choose_different_directions_without_certifying_the_line_between_them() {
    let doc = mixed(supply(), 1., 1., 4.);
    // Retain the price-4 Y cap. With carbon fuel share x in [0,1],
    // the best import costs 16-3x for x<=1/2 then 15-x. The best
    // export costs 16.5-3x. The chord between x=1/2 and x=1 is
    // strictly below the feasible costs, so must not be interpolated.
    let query = AnalysisQuery::Frontier {
        x: Indicator::Pollution("pollution".into()),
        y: Indicator::Cost,
        budgets: doc.budgets[1..].to_vec(),
        budget: 32,
        tolerance: 1e-6,
    };
    let rt = runtime(fixture(), vec![doc]);
    let read = rt
        .analysis_snapshot(P, AnalysisScope::Factory(FactoryId(2)))
        .unwrap();
    let report = read.analyze(false, &query, |_, _| {}).unwrap();
    serde_json::to_value(&report).unwrap();
    assert!(
        report
            .planning_notices
            .iter()
            .any(|s| s.contains("两点之间"))
    );
    let AnalysisResult::Frontier(f) = report.result else {
        panic!()
    };
    assert_eq!(f.points.len(), 3);
    for (p, (x, y)) in f.points.iter().zip([(0.2, 16.), (0.45, 14.5), (0.7, 13.5)]) {
        near(p.x, x);
        near(p.y, y);
        near(p.cost, y);
        assert_eq!(p.exchange, None);
    }
}

#[path = "burner_pollution/quotes.rs"]
mod quotes;
