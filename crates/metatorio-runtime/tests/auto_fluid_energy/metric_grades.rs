//! The dump has no intermediate water grade. Only a physical-column
//! measurement can distinguish 15→200 from 15→115→200 in this fixture.
use super::*;
use metatorio_core::{BoilerMechanic, LocalLocatedMechanic};
use metatorio_runtime::analysis::{
    AnalysisQuery, AnalysisResult, Budget, Indicator, LinearIndicator, LinearTerm, Measure,
};

fn fixture() -> Value {
    let mut d = data();
    d["planet"]["remote"] = json!({});
    d["fluid"]["water"] =
        json!({"default_temperature":15,"max_temperature":200,"heat_capacity":"1J"});
    d["boiler"]["unit"] = json!({
        "mode":"heat-fluid-inside","fluid_box":{"filter":"water"},"output_fluid_box":{},
        "energy_consumption":"185W","energy_source":{"type":"void"},
        "collision_box":[[0,0],[1,1]]
    });
    // Quotes for this machine depend on the outlets of local boilers.
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"water"},"scale_fluid_usage":true
    });
    d
}

fn meter(site: Option<Location>, temperature: i32, input: bool, factor: f64) -> Indicator {
    let key = fluid("water", temperature);
    Indicator::Linear(Box::new(LinearIndicator {
        version: 1,
        id: format!("test:water-{temperature}"),
        label: "Intermediate flow".into(),
        unit: "/s".into(),
        assumptions: vec![],
        terms: vec![LinearTerm {
            location: site,
            measure: if input {
                Measure::NetInput(key)
            } else {
                Measure::NetOutput(key)
            },
            factor,
        }],
    }))
}

fn minimum(site: Option<Location>, temperature: i32) -> Budget {
    Budget {
        metric: meter(site, temperature, false, 1.),
        min: Some(1.),
        max: None,
        penalty: None,
    }
}

fn project(point: i32) -> ProjectDocument {
    let mut p = energy_project(fluid("water", 15), &[(fluid("water", 200), 1.)]);
    p.settings.solver = LpSolver::Highs;
    let (local, universe) = crate::planner::paired(&mut p);
    local.strict_sink = true;
    universe.strict_sink = true;
    local.budgets.push(minimum(None, point));
    universe
        .budgets
        .push(minimum(Some(Location::planet("nauvis")), point));
    p
}

fn step(lo: i32, hi: i32) -> LocalActivity {
    LocalActivity::boiler(BoilerMechanic {
        boiler: "unit".into(),
        fluid: "water".into(),
        temperature: Some(lo.into()),
        output_temperature: Some(hi.into()),
        ..Default::default()
    })
}

#[test]
fn a_saved_intermediate_output_minimum_survives_planning_and_replay() {
    let d = fixture();
    let p = project(115);
    // At 1 J/K, 1/s needs 100/185 and 85/185 boilers. The direct
    // step has the same cost but no measured 115°C output.
    let expected = [step(15, 115), step(115, 200)];
    let mut manual = p.clone();
    for (i, stage) in expected.iter().enumerate() {
        let (factory, universe) = crate::planner::paired(&mut manual);
        factory.mechanics.push(MechanicEntry {
            id: MechanicId(51 + i as u64),
            mechanic: stage.clone(),
            enabled: true,
        });
        universe.mechanics.push(UniverseMechanicEntry {
            id: MechanicId(61 + i as u64),
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic: stage.clone(),
            }),
            enabled: true,
        });
    }
    let rt = install(&d, manual);
    expect_unit_cost(
        rt.solve(P, F).unwrap().into_result().status,
        rt.solve(P, U).unwrap().into_result().status,
    );
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    assert!(
        snapshot
            .store
            .temperatures("water")
            .is_none_or(|points| !points.contains(&115.into()))
    );
    // Net flows require the optimized planner's full-model fallback.
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(&d, p.clone());
        mode.install(&mut rt);
        expect_unit_cost(
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
        );
        expect_unit_cost(
            rt.solve(P, F).unwrap().into_result().status,
            rt.solve(P, U).unwrap().into_result().status,
        );
        for s in [factory_scope(&rt), universe_scope(&rt)] {
            for stage in &expected {
                assert!(s.rows().any(|m| m.local() == Some(stage.components())));
            }
        }
    }
}

#[test]
fn both_price_books_use_only_the_measured_sites_local_outlets() {
    let mut rt = install(&fixture(), project(115));
    let cs = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    for stage in [step(15, 115), step(115, 200), step(15, 200)] {
        assert_eq!(cs.iter().filter(|m| **m == stage).count(), 1);
    }
    expect_unit_cost(
        rt.auto_plan(P, F).unwrap().into_result().status,
        rt.auto_plan(P, U).unwrap().into_result().status,
    );
    for (scope, site) in [
        (AnalysisScope::Factory(F), None),
        (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
    ] {
        for quotes in [false, true] {
            let s = rt.analysis_snapshot(P, scope).unwrap();
            let book = if quotes {
                s.recipe_quotes(|_, _| {})
            } else {
                s.candidate_recipe_prices(|_, _| {})
            }
            .unwrap();
            let page = book.page(0, 64, Some("make")).unwrap();
            let AnalysisResult::RecipeLoss(prices) = page.result else {
                unreachable!()
            };
            close(prices.cost, 1.);
            close(prices.budgets[0].usage.value, 1.);
            let fuel = Fuel::Fluid {
                fluid: "water".into(),
                temperature: Some(115.into()),
            };
            let sites = prices
                .recipes
                .iter()
                .filter(|r| r.fuel.as_ref() == Some(&fuel))
                .map(|r| r.location.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(sites, vec![site.as_ref()]);
        }
    }
}

#[test]
fn frontier_replaces_saved_measurements_and_both_axes_can_request_steps() {
    let d = fixture();
    let mut clean = project(165);
    let (local, universe) = crate::planner::paired(&mut clean);
    local.budgets.clear();
    universe.budgets.clear();
    let a = install(&d, clean);
    let b = install(&d, project(165));
    for (scope, site) in [
        (AnalysisScope::Factory(F), None),
        (AnalysisScope::Universe(U), Some(Location::planet("nauvis"))),
    ] {
        // Minimize negative throughputs. One boiler's heat budget rules
        // out any reheating loop. Both maxima are reached by the same
        // 15→90→115→145→200 path, with no extra 165°C observation.
        let query = AnalysisQuery::Frontier {
            x: meter(site.clone(), 90, true, -1.),
            y: meter(site.clone(), 145, false, -1.),
            budgets: vec![
                minimum(site, 115),
                Budget {
                    metric: Indicator::Machines,
                    min: None,
                    max: Some(1.),
                    penalty: None,
                },
            ],
            budget: 16,
            tolerance: 1e-6,
        };
        let evaluate = |rt: &Runtime| {
            rt.analysis_snapshot(P, scope)
                .unwrap()
                .analyze(true, &query, |_, _| {})
                .unwrap()
        };
        let report = evaluate(&b);
        assert_eq!(report.variables, evaluate(&a).variables);
        let AnalysisResult::Frontier(frontier) = report.result else {
            unreachable!()
        };
        assert_eq!(frontier.points.len(), 1);
        let p = &frontier.points[0];
        close(p.x, -1.);
        close(p.y, -1.);
        close(p.cost, 1.);
        close(p.limits[0].value, 1.);
        close(p.limits[1].value, 1.);
    }
}

#[test]
fn a_measurement_is_not_a_water_supply() {
    let mut p = project(115);
    let (local, universe) = crate::planner::paired(&mut p);
    local.external_inputs.clear();
    universe.external_inputs.clear();
    let mut rt = install(&fixture(), p);
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());
}

fn measured_inlet(source: i32) -> (Value, ProjectDocument) {
    let mut d = fixture();
    d["boiler"] = json!({});
    let mut p = energy_project(fluid("water", source), &[(product(), 1.)]);
    p.settings.solver = LpSolver::Highs;
    let (local, universe) = crate::planner::paired(&mut p);
    local.external_inputs[0].penalty = 1.;
    universe.external_inputs[0].penalty = 1.;
    let budget = |site| Budget {
        metric: meter(site, 115, true, 1.),
        min: Some(6.),
        max: None,
        penalty: None,
    };
    local.budgets.push(budget(None));
    universe
        .budgets
        .push(budget(Some(Location::planet("nauvis"))));
    (d, p)
}

#[test]
fn a_metered_thermal_inlet_can_use_a_hotter_supply_via_cooling() {
    // No boiler, target or supply at 115°C. The 600 W plant needs
    // 600 / (115 - 15) = 6 water/s. Cooling 200→115 releases 510 W
    // of surplus heat; the plant costs 1 and buying all six units costs 6.
    let (d, p) = measured_inlet(200);
    let fuel = Fuel::Fluid {
        fluid: "water".into(),
        temperature: Some(115.into()),
    };
    let plant = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: "make".into(),
        machine: "plant".into(),
        fuel: Some(fuel.clone()),
        ..Default::default()
    });
    check_column(&d, p.clone(), plant, 7.);

    // Pricing recomputes the candidates from the empty factory, not
    // from a committed row that might itself introduce the missing grade.
    let rt = install(&d, p);
    for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        let page = rt
            .analysis_snapshot(P, scope)
            .unwrap()
            .candidate_recipe_prices(|_, _| {})
            .unwrap()
            .page(0, 64, Some("make"))
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = page.result else {
            unreachable!()
        };
        close(prices.cost, 7.);
        close(prices.budgets[0].usage.value, 6.);
        let used = prices.recipes.iter().find(|r| r.amount > 0.).unwrap();
        assert_eq!(used.fuel.as_ref(), Some(&fuel));
        close(used.amount, 1.);
    }
}

#[test]
fn a_metered_inlet_cannot_upgrade_a_colder_supply() {
    let (d, mut p) = measured_inlet(95);
    let mut rt = install(&d, p.clone());
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan(P, U).is_err());

    // This water can power the same plant directly at 600 / (95 - 15)
    // = 7.5 units/s. Only the required 115°C inlet makes the plan infeasible.
    let (local, universe) = crate::planner::paired(&mut p);
    local.budgets.clear();
    universe.budgets.clear();
    let mut unrestricted = install(&d, p);
    expect_cost(
        unrestricted.auto_plan(P, F).unwrap().into_result().status,
        unrestricted.auto_plan(P, U).unwrap().into_result().status,
        8.5,
    );
}
