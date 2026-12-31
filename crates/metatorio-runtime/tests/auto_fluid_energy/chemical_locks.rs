//! A chemical fuel keeps its energy across temperatures. This does not
//! identify its balance row with every other grade when cooling or metering.
use super::*;
use metatorio_core::{GeneratorMechanic, LocalLocatedMechanic, RecipeMechanic};
use metatorio_runtime::{
    analysis::{AnalysisResult, Budget, Indicator, LinearIndicator, LinearTerm, Measure},
    solve::PlanMethod,
};

const LOCK: f64 = 35.75;

fn dump(generator: bool) -> Value {
    let mut d = data();
    d["fluid"] = json!({"oil":{"default_temperature":15,"max_temperature":100,
        "fuel_value":"60kJ","heat_capacity":"1kJ"}});
    if generator {
        d["assembling-machine"] = json!({});
        d["recipe"] = json!({});
        d["generator"] = json!({"engine":{
            "fluid_box":{"filter":"oil"},"minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
            "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1.,
            "max_power_output":"60kW","energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }});
    } else {
        d["assembling-machine"]["plant"]["energy_usage"] = json!("60kW");
        d["assembling-machine"]["plant"]["energy_source"] = json!({
            "type":"fluid","fluid_box":{"filter":"oil"},
            "minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
            "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1.
        });
    }
    d
}

fn project(generator: bool, supply: f64) -> ProjectDocument {
    let demand = if generator {
        (DualVar::Electricity, 60_000.)
    } else {
        (product(), 1.)
    };
    let mut p = energy_project(fluid("oil", supply), &[demand]);
    p.settings.solver = LpSolver::Highs;
    let (local, universe) = crate::planner::paired(&mut p);
    local.external_inputs[0].penalty = 2.;
    universe.external_inputs[0].penalty = 2.;
    p
}

fn meter(
    mut p: ProjectDocument,
    measure: Measure,
    min: Option<f64>,
    max: Option<f64>,
) -> ProjectDocument {
    // The oil may not be disposed of via an idle heat converter.
    let (local, universe) = crate::planner::paired(&mut p);
    local.strict_sink = true;
    universe.strict_sink = true;
    let budget = |location| Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "test:grade".into(),
            label: "Metered oil".into(),
            unit: "/s".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location,
                measure: measure.clone(),
                factor: 1.,
            }],
        })),
        min,
        max,
        penalty: None,
    };
    local.budgets.push(budget(None));
    universe
        .budgets
        .push(budget(Some(Location::planet("nauvis"))));
    p
}

fn metered(generator: bool) -> ProjectDocument {
    meter(
        project(generator, LOCK),
        Measure::NetInput(fluid("oil", LOCK)),
        Some(1.),
        None,
    )
}

fn fuel() -> Fuel {
    Fuel::Fluid {
        fluid: "oil".into(),
        temperature: Some(at(LOCK)),
    }
}

fn witness(generator: bool) -> LocalActivity {
    if generator {
        LocalActivity::generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: "oil".into(),
            temperature: Some(at(LOCK)),
        })
    } else {
        LocalActivity::recipe(RecipeMechanic {
            recipe: "make".into(),
            machine: "plant".into(),
            fuel: Some(fuel()),
            ..Default::default()
        })
    }
}

fn manual(d: &Value, mut p: ProjectDocument, generator: bool) -> Runtime {
    let row = witness(generator);
    let (local, universe) = crate::planner::paired(&mut p);
    local.mechanics.push(MechanicEntry {
        id: MechanicId(80),
        mechanic: row.clone(),
        enabled: true,
    });
    universe.mechanics.push(UniverseMechanicEntry {
        id: MechanicId(81),
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic: row,
        }),
        enabled: true,
    });

    install(d, p)
}

fn replay(rt: &Runtime, supply: Option<f64>) {
    let f = rt.solve(P, F).unwrap().into_result();
    let u = rt.solve(P, U).unwrap().into_result();
    expect_cost(f.status, u.status, if supply.is_some() { 3. } else { 1. });
    for (report, site) in [
        (&f.report, None),
        (&u.report, Some(Location::planet("nauvis"))),
    ] {
        if let Some(t) = supply {
            let [bought] = report.supplies.as_slice() else {
                panic!("{report:?}")
            };
            assert_eq!(bought.resource.flow, fluid("oil", t));
            assert_eq!(bought.resource.location, site);
            close(bought.amount, 1.);
            close(bought.cost, 2.);
        } else {
            assert!(report.supplies.is_empty(), "{report:?}");
            close(
                report
                    .transfers
                    .iter()
                    .filter_map(|t| t.heat.as_ref().map(|(_, w)| *w))
                    .sum(),
                (100. - LOCK) * 1000.,
            );
        }
    }
}

const MODES: [PlanMode; 2] = [PlanMode::Optimized, PlanMode::Physical];

fn plan(d: &Value, p: ProjectDocument, mode: PlanMode, supply: Option<f64>) {
    let mut rt = install(d, p);
    mode.install(&mut rt);
    let f = rt.auto_plan(P, F);
    let u = rt.auto_plan(P, U);
    assert!(f.is_ok() && u.is_ok(), "{mode:?} {f:?} {u:?}");
    let (f, u) = (f.unwrap(), u.unwrap());
    let costs = [&f.report, &u.report].map(|r| {
        let plan = r.plan.as_ref().unwrap();
        match mode {
            PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
            PlanMode::Optimized => assert!(
                matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
                "{plan:?}"
            ),
        }
        plan.objective
    });
    let cost = if supply.is_some() { 3. } else { 1. };
    assert!(
        costs.into_iter().all(|v| (v - cost).abs() < 1e-7),
        "{mode:?}: {costs:?}"
    );
    expect_cost(f.into_result().status, u.into_result().status, cost);
    replay(&rt, supply);
}

fn infeasible(d: &Value, p: ProjectDocument) {
    for mode in MODES {
        let mut rt = install(d, p.clone());
        mode.install(&mut rt);
        for error in [
            rt.auto_plan(P, F).unwrap_err(),
            rt.auto_plan(P, U).unwrap_err(),
        ] {
            let d = Diagnostic::from(error);
            assert_eq!(d.reason, Some(solve::FailureReason::Infeasible), "{d:?}");
        }
    }
}

#[test]
fn manual_locks_are_physical_witnesses_at_both_sites() {
    for generator in [false, true] {
        let d = dump(generator);
        let rt = manual(&d, project(generator, 100.), generator);
        replay(&rt, Some(100.));
        for report in [
            rt.solve(P, F).unwrap().into_result().report,
            rt.solve(P, U).unwrap().into_result().report,
        ] {
            let release = report
                .transfers
                .iter()
                .find(|t| t.from == fluid("oil", 100.) && t.to == fluid("oil", LOCK))
                .unwrap();
            close(release.amount, 1.);
            close(release.heat.as_ref().unwrap().1, (100. - LOCK) * 1000.);
        }
        let rt = manual(&d, metered(generator), generator);
        replay(&rt, Some(LOCK));
        for report in [
            rt.solve(P, F).unwrap().into_result().report,
            rt.solve(P, U).unwrap().into_result().report,
        ] {
            close(report.budgets[0].value, 1.);
        }
    }
}

#[test]
fn hotter_oil_can_be_cooled_before_combustion() {
    for generator in [false, true] {
        let d = dump(generator);
        let p = project(generator, 100.);
        for mode in MODES {
            plan(&d, p.clone(), mode, Some(100.));
        }
    }
}

#[test]
fn in_range_fuel_works_and_colder_fuel_cannot_be_upgraded() {
    for generator in [false, true] {
        let d = dump(generator);
        for mode in MODES {
            plan(&d, project(generator, LOCK), mode, Some(LOCK));
        }
        infeasible(&d, project(generator, 34.125));
    }
}

#[test]
fn an_exact_input_meter_distinguishes_a_locked_chemical_inlet() {
    for generator in [false, true] {
        check_column(&dump(generator), metered(generator), witness(generator), 3.);
    }
}

#[test]
fn returning_the_same_grade_can_make_a_net_output_limit_feasible() {
    let mut d = dump(false);
    let source = &mut d["assembling-machine"]["plant"]["energy_source"];
    source["output_fluid_box"] = json!({"filter":"oil"});
    source["spent_fluid"] = json!({"name":"oil","temperature":LOCK,"amount":0.25});
    let p = meter(
        project(false, LOCK),
        Measure::NetOutput(fluid("oil", LOCK)),
        None,
        Some(0.),
    );
    // Locked: -1 + 0.25 on one physical key. The open inlet instead has
    // -1 on the range and +0.25 on the return point. Internal transfers
    // cannot erase a net output from the physical process.
    check_column(&d, p, witness(false), 1. + 0.75 * 2.);
}

#[test]
fn the_candidate_price_book_replays_the_metered_point() {
    let rt = install(&dump(false), metered(false));
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let page = rt
            .analysis_snapshot(P, scope)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap()
            .page(0, 64, Some("make"))
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = page.result else {
            panic!()
        };
        close(prices.cost, 3.);
        close(prices.budgets[0].usage.value, 1.);
        // The open row can carry one ulp of the load at a degenerate
        // optimum. Identify both rows independently of their order.
        let site = match scope {
            AnalysisScope::Factory(_) => None,
            AnalysisScope::Universe(_) => Some(Location::planet("nauvis")),
        };
        let rows = prices.recipes.iter().filter(|r| r.location == site);
        assert_eq!(rows.clone().count(), 2);
        for row in prices.recipes.iter().filter(|r| r.location != site) {
            assert_ne!(
                row.fuel.as_ref(),
                Some(&fuel()),
                "a meter cannot escape its location"
            );
            close(row.amount, 0.);
        }
        let selected = rows
            .clone()
            .find(|r| r.fuel.as_ref() == Some(&fuel()))
            .unwrap();
        assert_eq!(
            selected.status,
            metatorio_runtime::analysis::RecipeStatus::Used
        );
        close(selected.amount, 1.);
        let open = rows
            .clone()
            .find(|r| {
                r.fuel
                    == Some(Fuel::Fluid {
                        fluid: "oil".into(),
                        temperature: None,
                    })
            })
            .unwrap();
        close(open.amount, 0.);
        close(open.amount + selected.amount, 1.);
    }
}

fn exact_cooling(power: f64) -> ProjectDocument {
    add_heat(
        signed_project(fluid("oil", 100.), 1., (product(), 1.)),
        power,
    )
}

fn add_heat(mut p: ProjectDocument, power: f64) -> ProjectDocument {
    let (local, universe) = crate::planner::paired(&mut p);
    local.strict_sink = true;
    universe.strict_sink = true;
    let heat = DualVar::FluidHeat {
        filter: "oil".into(),
    };
    local.targets.push(FlowTarget {
        id: TargetId(15),
        flow: heat.clone(),
        amount: power,
    });
    universe.targets.push(LocatedTarget {
        id: TargetId(25),
        flow: LocatedDualVar::new(Location::planet("nauvis"), heat),
        amount: power,
    });
    p
}

#[test]
fn one_forced_unit_can_yield_an_intermediate_amount_of_heat_before_burning() {
    // No extra oil for a FluidHeat converter. 64.25 kW lies strictly
    // between the endpoint releases of 64.1 and 65.8 kW.
    let d = dump(false);
    let p = exact_cooling((100. - LOCK) * 1000.);
    replay(&manual(&d, p.clone(), false), None);
    for mode in MODES {
        plan(&d, p.clone(), mode, None);
    }
}

#[test]
fn a_closed_cooling_path_cannot_hide_or_invent_heat() {
    for watts in [64_000., 66_000.] {
        infeasible(&dump(false), exact_cooling(watts));
    }
}

fn economic_case(mode: PlanMode, cap: bool) {
    // The open window accepts 100 directly. Ignoring cooling buys
    // another 64.25/85 units and silently reports 4.51176 rather than 3.
    let mut d = dump(false);
    d["assembling-machine"]["plant"]["energy_source"]["maximum_input_temperature"] = json!(100.);
    let mut p = add_heat(project(false, 100.), (100. - LOCK) * 1000.);
    if cap {
        let cap = Budget {
            metric: Indicator::Cost,
            min: None,
            max: Some(3.1),
            penalty: None,
        };
        let (local, universe) = crate::planner::paired(&mut p);
        local.budgets.push(cap.clone());
        universe.budgets.push(cap);
    }
    replay(&manual(&d, p.clone(), false), Some(100.));
    plan(&d, p, mode, Some(100.));
}
#[test]
fn recover_sensible_heat_before_combustion_in_column_generation() {
    economic_case(PlanMode::Optimized, false);
}
#[test]
fn recover_sensible_heat_before_combustion_in_full_enumeration() {
    economic_case(PlanMode::Physical, false);
}
#[test]
fn the_recovered_heat_can_make_a_binding_cost_ceiling_feasible() {
    for mode in MODES {
        economic_case(mode, true);
    }
}

// An independent heat converter consumes the final point physically as
// well. A meter cannot create supply, but this site has a hotter source.
#[test]
fn a_metered_standalone_extractor_can_use_a_proven_hotter_source() {
    let mut d = dump(true);
    d["generator"] = json!({});
    let mut p = meter(
        project(false, 100.),
        Measure::NetInput(fluid("oil", LOCK)),
        Some(1.),
        None,
    );
    let heat = DualVar::FluidHeat {
        filter: "oil".into(),
    };
    let (local, universe) = crate::planner::paired(&mut p);
    local.targets[0].flow = heat.clone();
    local.targets[0].amount = 85_000.;
    universe.targets[0].flow.flow = heat;
    universe.targets[0].amount = 85_000.;
    // Cooling: 64.25 kW. Final chemical-free extraction: 20.75 kW.
    check_column(
        &d,
        p,
        LocalActivity::fluid_heat(metatorio_core::FluidHeatMechanic {
            fluid: "oil".into(),
            temperature: Some(at(LOCK)),
        }),
        2.,
    );
}

#[test]
fn additional_quotes_keep_both_the_site_metered_port_and_the_open_window() {
    let p = meter(
        project(false, LOCK),
        Measure::NetInput(fluid("oil", LOCK)),
        None,
        Some(1.),
    );
    let mut rt = install(&dump(false), p);
    // Buy the product directly. The existing optimum is feasible and
    // contains no machine that could silently contribute the missing inlet.
    another_source(&mut rt, product());
    for (scope, site) in [
        (AnalysisScope::Factory(F), None),
        (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
    ] {
        let page = rt
            .analysis_snapshot(P, scope)
            .unwrap()
            .recipe_quotes(|_, _| {})
            .unwrap()
            .page(0, 64, Some("make"))
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = page.result else {
            panic!()
        };
        assert!(prices.quotes);
        close(prices.cost, 0.);
        close(prices.budgets[0].usage.value, 0.);
        for expected in [
            fuel(),
            Fuel::Fluid {
                fluid: "oil".into(),
                temperature: None,
            },
        ] {
            assert_eq!(
                prices
                    .recipes
                    .iter()
                    .filter(|r| r.fuel.as_ref() == Some(&expected) && r.location == site)
                    .count(),
                1,
                "{expected:?} in {scope:?}: {:?}",
                prices.recipes
            );
        }
    }
}
