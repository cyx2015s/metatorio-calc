use super::*;
use metatorio_core::{
    GeneratorMechanic, ItemFuelMechanic, LocalActivity, LocalLocatedMechanic, LocatedMechanic,
};
use metatorio_runtime::{
    analysis::{Budget, Indicator},
    column_gen::solve_universe_autoplan_column_gen,
};

fn air() -> DualVar {
    DualVar::Pollution {
        name: "pollution".into(),
    }
}

// Both generators are rated at 120 MW and limited to 60 MW. At efficiency
// 2, the input is 30 MW = 0.0375 cells/s. A wheel costs 1 and emits 0.5/s
// at 1x. A clean unit costs 4 and emits 0.25/s at 1x.
fn scenario(fuel: Option<&str>, cap: bool) -> Runtime {
    let mut d = data();
    d["planet"]["nauvis"]["pollutant_type"] = json!("pollution");
    d["airborne-pollutant"] = json!({"pollution":{}});
    d["item"]["neutral"] = d["item"]["charged"].clone();
    d["item"]["charged"]["fuel_emissions_multiplier"] = json!(2.);
    let g = &mut d["burner-generator"]["wheel"];
    g["max_power_output"] = json!("120MW");
    g["energy_source"]["output_flow_limit"] = json!("60MW");
    g["burner"]["emissions_per_minute"]["pollution"] = json!(60.);
    let mut clean = g.clone();
    clean["collision_box"] = json!([[0, 0], [2, 2]]);
    clean["burner"]["emissions_per_minute"]["pollution"] = json!(30.);
    d["burner-generator"]["clean"] = clean;

    let (source, price) = match fuel {
        Some(name) => (DualVar::Item(name.into()), 800.),
        None => (
            DualVar::ItemFuel {
                category: vec!["cell".into()],
                has_burnt_result: true,
            },
            1e-6,
        ),
    };
    let mut p = project(DualVar::Electricity, 60e6, source, price);
    let here = Location::planet("nauvis");
    let f = &mut p.factories[0];
    let u = &mut p.universes[0];

    // A generator row itself never specifies an item. Install a matching
    // conversion explicitly. With an abstract import its only item is
    // unavailable, so even an active meter must accept 1x imported heat.
    for (id, mechanic) in [
        (
            10,
            LocalActivity::generator(GeneratorMechanic {
                generator: "wheel".into(),
                ..Default::default()
            }),
        ),
        (
            11,
            LocalActivity::item_fuel(ItemFuelMechanic {
                item: fuel.unwrap_or("charged").into(),
            }),
        ),
    ] {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(id),
            enabled: true,
            mechanic: mechanic.clone(),
        });
        u.mechanics.push(UniverseMechanicEntry {
            id: MechanicId(id + 10),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: here.clone(),
                mechanic,
            }),
        });
    }
    if cap {
        let budget = Budget {
            metric: Indicator::Pollution("pollution".into()),
            min: None,
            max: Some(0.5),
            penalty: None,
        };
        f.budgets.push(budget.clone());
        u.budgets.push(budget);
    } else {
        // An explicit pollution target exercises the generated model;
        // pollution budgets intentionally use the full model.
        f.targets.push(FlowTarget {
            id: TargetId(8),
            flow: air(),
            amount: 1.,
        });
        u.targets.push(LocatedTarget {
            id: TargetId(9),
            flow: LocatedDualVar::new(here, air()),
            amount: 1.,
        });
    }
    install(&d, p)
}

type Pair = (SolveResult, UniverseSolveResult);

fn fixed(rt: &mut Runtime) -> Pair {
    (
        rt.solve_factory(P, F).unwrap(),
        rt.solve_universe(P, U).unwrap(),
    )
}

fn plan(rt: &mut Runtime) -> Pair {
    (
        rt.auto_plan(P, F).unwrap(),
        rt.auto_plan_universe(P, U).unwrap(),
    )
}

fn check(rt: &Runtime, (f, u): &Pair, generator: &str, fuel: Option<&str>, emitted: f64) {
    let SolveStatus::Solved {
        cost,
        mechanics,
        flows,
    } = &f.status
    else {
        panic!("{f:?}")
    };
    let UniverseSolveStatus::Solved {
        cost: u_cost,
        mechanics: u_mechanics,
        flows: u_flows,
    } = &u.status
    else {
        panic!("{u:?}")
    };
    let here = Location::planet("nauvis");
    let cost_expected = if generator == "wheel" { 31. } else { 34. };
    check_cost(*cost, cost_expected);
    check_cost(*u_cost, cost_expected);
    let cells = if fuel.is_some() { 0.0375 } else { 0. };
    for (flow, expected) in [
        (DualVar::Electricity, 60e6),
        (air(), emitted),
        (DualVar::Item("spent".into()), cells),
    ] {
        check_cost(
            flows
                .iter()
                .find(|x| x.flow == flow)
                .map_or(0., |x| x.amount),
            expected,
        );
        check_cost(
            u_flows
                .iter()
                .find(|x| x.flow.location == here && x.flow.flow == flow)
                .map_or(0., |x| x.amount),
            expected,
        );
    }

    for (scope, report) in [
        (AnalysisScope::Factory(F), &f.report),
        (AnalysisScope::Universe(U), &u.report),
    ] {
        assert!(report.planning_notices.is_empty(), "{report:?}");
        if emitted == 0.5 {
            // All capped cases bind at 0.5/s.
            assert_eq!(report.budgets.len(), 1);
            check_cost(report.budgets[0].value, emitted);
        }
        let usage = |id| match scope {
            AnalysisScope::Factory(_) => mechanics
                .iter()
                .find(|m| m.mechanic == id)
                .map(|m| (m.amount, m.fuel_draws.as_deref())),
            AnalysisScope::Universe(_) => u_mechanics
                .iter()
                .find(|m| m.mechanic == id && m.location == here)
                .map(|m| (m.amount, m.fuel_draws.as_deref())),
        };
        // Read back the actual committed IDs, including any renumbered
        // converter. A receipt for the temporary candidate ID is not enough.
        let rows = rt.state().read_scope(P, scope).unwrap();
        let unit = rows
            .rows()
            .find(|r| r.local().and_then(|m| m.machine) == Some(&IdWithQuality::from(generator)))
            .unwrap();
        let (quantity, draws) = usage(unit.id).unwrap();
        check_cost(quantity, 1.);
        if let Some(name) = fuel {
            let cell = rows
                .rows()
                .find(|r| r.local().and_then(|m| m.item) == Some(&IdWithQuality::from(name)))
                .unwrap();
            check_cost(usage(cell.id).unwrap().0, cells);
            if name == "charged" {
                let draws = draws.unwrap();
                assert_eq!(draws.len(), 1);
                assert_eq!(draws[0].source, cell.id);
                check_cost(draws[0].watts, 30e6);
                assert_eq!(draws[0].emission_delta.len(), 1);
                assert_eq!(draws[0].emission_delta[0].0, "pollution");
                check_cost(draws[0].emission_delta[0].1, emitted / 2.);
                continue;
            }
        }
        assert!(draws.unwrap_or_default().is_empty());
    }
}

#[test]
fn generated_and_physical_plans_pay_the_same_actual_generator_emissions() {
    let fuel = Some("charged");
    let mut rt = scenario(fuel, false);
    let manual = fixed(&mut rt);
    check(&rt, &manual, "wheel", fuel, 1.);
    let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
    let (_, cg_cost, stats) = solve_universe_autoplan_column_gen(&snapshot, |_, _| {}).unwrap();
    check_cost(cg_cost, 31.);
    PlanMode::Physical.install(&mut rt);
    let full = plan(&mut rt);
    check(&rt, &full, "wheel", fuel, 1.);
    PlanMode::Optimized.install(&mut rt);
    let generated = plan(&mut rt);
    check(&rt, &generated, "wheel", fuel, 1.);
    assert!(matches!(
        generated.0.report.plan.as_ref().unwrap().method,
        metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
    ));
    assert_eq!(
        full.0.report.plan.as_ref().unwrap().method,
        metatorio_runtime::solve::PlanMethod::Enumerated
    );
    assert_eq!(
        generated
            .1
            .report
            .plan
            .as_ref()
            .unwrap()
            .model
            .columns
            .total,
        stats.final_cols
    );
    let replay = fixed(&mut rt);
    check(&rt, &replay, "wheel", fuel, 1.);
}

#[test]
fn the_cap_selects_an_expensive_clean_generator_only_for_the_actual_dirty_item() {
    for fuel in [Some("charged"), Some("neutral"), None] {
        let mut rt = scenario(fuel, true);
        let manual = fixed(&mut rt);
        // Nominal emissions would falsely allow the wheel at exactly 0.5/s.
        let winner = if fuel == Some("charged") {
            assert!(matches!(manual.0.status, SolveStatus::NotSolved { .. }));
            assert!(matches!(
                manual.1.status,
                UniverseSolveStatus::NotSolved { .. }
            ));
            "clean"
        } else {
            check(&rt, &manual, "wheel", fuel, 0.5);
            "wheel"
        };
        let planned = plan(&mut rt);
        for report in [&planned.0.report, &planned.1.report] {
            assert!(
                matches!(
                    report.plan.as_ref().unwrap().method,
                    metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
                ),
                "{report:?}"
            );
        }
        check(&rt, &planned, winner, fuel, 0.5);
        let replay = fixed(&mut rt);
        check(&rt, &replay, winner, fuel, 0.5);
    }
}
