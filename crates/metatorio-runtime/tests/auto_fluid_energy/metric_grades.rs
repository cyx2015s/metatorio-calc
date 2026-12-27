//! The dump has no intermediate water grade. Only a physical-column
//! measurement can distinguish 15→200 from 15→115→200 in this fixture.
use super::*;
use metatorio_core::{BoilerMechanic, LocalLocatedMechanic};
use metatorio_runtime::{
    analysis::{
        AnalysisQuery, AnalysisResult, Budget, Indicator, LinearIndicator, LinearTerm, Measure,
    },
    auto_plan::{with_default_planner, with_full_enumeration},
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
    p.factories[0].strict_sink = true;
    p.universes[0].strict_sink = true;
    p.factories[0].budgets.push(minimum(None, point));
    p.universes[0]
        .budgets
        .push(minimum(Some(Location::planet("nauvis")), point));
    p
}

fn step(lo: i32, hi: i32) -> Mechanic {
    Mechanic::Boiler(BoilerMechanic {
        boiler: "unit".into(),
        fluid: "water".into(),
        temperature: Some(lo),
        output_temperature: Some(hi),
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
        manual.factories[0].mechanics.push(MechanicEntry {
            id: MechanicId(51 + i as u64),
            mechanic: stage.clone(),
            enabled: true,
        });
        manual.universes[0].mechanics.push(UniverseMechanicEntry {
            id: MechanicId(61 + i as u64),
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic: stage.clone(),
            }),
            enabled: true,
        });
    }
    let mut rt = install(&d, manual);
    expect_unit_cost(
        rt.solve_factory(P, F).unwrap().status,
        rt.solve_universe(P, U).unwrap().status,
    );
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    assert!(
        snapshot
            .store
            .temperatures("water")
            .is_none_or(|points| !points.contains(&115))
    );
    let run = || {
        let mut rt = install(&d, p.clone());
        expect_unit_cost(
            rt.auto_plan(P, F).unwrap().status,
            rt.auto_plan_universe(P, U).unwrap().status,
        );
        expect_unit_cost(
            rt.solve_factory(P, F).unwrap().status,
            rt.solve_universe(P, U).unwrap().status,
        );
        for s in [factory_scope(&rt), universe_scope(&rt)] {
            for stage in &expected {
                assert!(s.rows().any(|m| m.local() == Some(stage.components())));
            }
        }
    };
    // Net flows currently require the default planner's full-model fallback.
    with_default_planner(run);
    with_full_enumeration(run);
}

#[test]
fn both_price_books_use_only_the_measured_sites_local_outlets() {
    let mut rt = install(&fixture(), project(115));
    let cs = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    for stage in [step(15, 115), step(115, 200), step(15, 200)] {
        assert_eq!(cs.iter().filter(|m| **m == stage).count(), 1);
    }
    expect_unit_cost(
        rt.auto_plan(P, F).unwrap().status,
        rt.auto_plan_universe(P, U).unwrap().status,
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
                temperature: Some(115),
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
    clean.factories[0].budgets.clear();
    clean.universes[0].budgets.clear();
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
    p.factories[0].external_inputs.clear();
    p.universes[0].external_inputs.clear();
    let mut rt = install(&fixture(), p);
    assert!(rt.auto_plan(P, F).is_err());
    assert!(rt.auto_plan_universe(P, U).is_err());
}
