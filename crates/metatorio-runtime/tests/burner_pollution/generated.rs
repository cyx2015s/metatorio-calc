use super::*;
use metatorio_core::{Context, expand::expand};
use metatorio_production::BalanceModel;
use metatorio_runtime::{
    auto_plan::EnumerateOptions,
    column_gen::{solve_autoplan_column_gen, solve_universe_autoplan_column_gen},
    solve::{ExpandedVarId, add_conversion_flows},
};

#[test]
fn metered_and_deferred_recipes_must_both_speed_up_to_meet_the_target() {
    let mut data = raw();
    // The same module is also a transportable item in the located model.
    data["module"]["fast"] =
        json!({"category":"speed","tier":1,"effect":{"speed":1.},"stack_size":50});
    data["assembling-machine"][MACHINE]["module_slots"] = json!(1);
    data["assembling-machine"][MACHINE]["allowed_effects"] = json!(["speed"]);
    data["recipe"][RECIPE]["allow_speed"] = json!(true);
    data["item"]["grid"] = json!({"place_result":"grid","stack_size":1});
    data["item"]["wire"] = json!({"stack_size":100});
    data["assembling-machine"]["grid"] = json!({
        "crafting_categories":["wire"], "crafting_speed":1, "module_slots":1,
        "collision_box":[[-1.2,-1.2],[1.2,1.2]], "allowed_effects":["speed"],
        "energy_usage":"75kW","energy_source":{"type":"electric",
            "emissions_per_minute":{"pollution":12}}
    });
    data["recipe"]["wire"] = json!({
        "categories":["wire"], "energy_required":1, "enabled":true, "allow_speed":true,
        "ingredients":[{"type":"item","name":"soil","amount":1}],
        "results":[{"type":"item","name":"wire","amount":1}]
    });

    let mut f = line(2, 1., false, false);
    f.budgets.clear();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(24),
        flow: DualVar::Electricity,
        penalty: 0.,
    });
    for (id, flow, amount) in [(25, item("wire"), 1.), (26, air(), 0.45)] {
        f.targets.push(FlowTarget {
            id: TargetId(id),
            flow,
            amount,
        });
    }
    let u = on_nauvis(&f);
    let mut p = ProjectDocument {
        id: P,
        context_id: Some("py".into()),
        factories: vec![f.clone()],
        universes: vec![u.clone()],
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    p.planning.enumerate_modules = vec!["fast".into()];
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p.clone()],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), PrototypeStore::load(&data).unwrap());

    // At one of each product/s, the only possible split is 0.5 of each
    // machine: 0.35 carbon + 0.1 electric pollution. Area 9 + 0.015*100.
    // Both direct CG entries must run Phase I for the delayed grid module;
    // their error cannot silently turn this test into a full reference LP.
    let store = rt.context_store(P).unwrap();
    let access = rt.project_accessibility(P).unwrap();
    let game = rt
        .solve_snapshot_inputs(P, f.id)
        .unwrap()
        .game_state(&access);
    let ctx = Context::new(store, &game);
    let options = EnumerateOptions {
        alternative_count: 3,
        machine_preferences: vec![],
        enumerate_modules: p.planning.enumerate_modules.clone(),
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: f.settings.planet.clone(),
        surface: None,
        ignore_surface_conditions: false,
        heat_temperatures: vec![],
        accessibility: Some(access.clone()),
    };
    let build = |rows: &[Mechanic]| {
        let indexed = rows
            .iter()
            .enumerate()
            .map(|(i, m)| (MechanicId(i as u64), m));
        let mut flows = expand(indexed, &ctx)
            .variables
            .into_iter()
            .map(|v| (ExpandedVarId::Mechanic(v.config), (v.flow, v.cost)))
            .collect();
        let targets = f
            .targets
            .iter()
            .map(|t| (t.flow.clone(), t.amount))
            .collect();
        let sources = f
            .external_inputs
            .iter()
            .map(|s| (s.flow.clone(), s.penalty))
            .collect();
        add_conversion_flows(&mut flows, store, &targets, &sources);
        let mut problem = BalanceModel::new_simple(targets, flows)
            .with_sources(sources)
            .with_strict_source(true)
            .with_solver(LpSolver::Highs);
        problem.unconstrained.insert(air());
        problem.exact_balance.insert(demand());
        problem
    };
    let (_, cost, single) = solve_autoplan_column_gen(
        store,
        &ctx,
        &options,
        &p.settings.orbital_transport_costs,
        &access,
        build,
        &[],
        |_, _| {},
    )
    .unwrap();
    let snapshot = rt.universe_snapshot_inputs(P, u.id).unwrap();
    let (_, located_cost, located) =
        solve_universe_autoplan_column_gen(&snapshot, |_, _| {}).unwrap();
    for (value, stats) in [(cost, &single), (located_cost, &located)] {
        near(value, 10.5);
        assert!(
            stats.phase1_rounds > 0 && stats.phase2_rounds > 0 && stats.added_columns > 0,
            "{stats:?}"
        );
    }
    let result = rt.auto_plan(P, f.id).unwrap();
    near(check(&result, &[]), cost);
    assert_eq!(
        result.report.plan.as_ref().unwrap().model.columns.total,
        single.final_cols
    );
    let result = rt.auto_plan_universe(P, u.id).unwrap();
    let UniverseSolveStatus::Solved { cost, .. } = result.status else {
        panic!()
    };
    near(cost, located_cost);
    assert_eq!(
        result.report.plan.as_ref().unwrap().model.columns.total,
        located.final_cols
    );
}

fn on_nauvis(f: &FactoryDocument) -> UniverseDocument {
    assert!(f.budgets.is_empty());
    let at = |k: &DualVar| LocatedDualVar::new(Location::planet("nauvis"), k.clone());
    UniverseDocument {
        id: UniverseId(3),
        strict_source: true,
        targets: f
            .targets
            .iter()
            .map(|t| LocatedTarget {
                id: TargetId(100 + t.id.0),
                flow: at(&t.flow),
                amount: t.amount,
            })
            .collect(),
        target_expressions: f
            .target_expressions
            .iter()
            .map(|e| TargetExpression {
                id: TargetExpressionId(100 + e.id.0),
                constant: e.constant,
                terms: e
                    .terms
                    .iter()
                    .map(|t| TargetTerm {
                        id: TargetTermId(100 + t.id.0),
                        flow: at(&t.flow),
                        coefficient: t.coefficient,
                    })
                    .collect(),
            })
            .collect(),
        external_inputs: f
            .external_inputs
            .iter()
            .map(|s| LocatedExternalInput {
                id: ExternalInputId(100 + s.id.0),
                flow: at(&s.flow),
                penalty: s.penalty,
            })
            .collect(),
        ..Default::default()
    }
}

fn check_direction(mut f: FactoryDocument, pollution: f64, expected: f64, mixed_goal: bool) {
    // No side-row failure can trigger the existing budget retry.
    f.budgets.clear();
    f.targets.push(FlowTarget {
        id: TargetId(98),
        flow: air(),
        amount: pollution,
    });
    let u = on_nauvis(&f);
    let mut p = ProjectDocument {
        id: P,
        context_id: Some("py".into()),
        factories: vec![f.clone()],
        universes: vec![u.clone()],
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), fixture());

    let snapshot = rt.universe_snapshot_inputs(P, u.id).unwrap();
    let columns = solve_universe_autoplan_column_gen(&snapshot, |_, _| {});
    let master_columns = columns.as_ref().ok().map(|(_, _, stats)| stats.final_cols);
    if mixed_goal {
        let (message, missing) = columns.unwrap_err();
        assert!(
            missing.is_empty() && message.contains("完整定向模型"),
            "{message}"
        );
    } else {
        near(columns.unwrap().1, expected);
    }

    // Compare the runtime dispatch itself with the forced physical reference.
    // Mixed goals require the directional model even when pricing is installed.
    PlanMode::Physical.install(&mut rt);
    let full = rt.auto_plan(P, f.id).unwrap();
    PlanMode::Optimized.install(&mut rt);
    let planned = rt.auto_plan(P, f.id).unwrap();
    near(check(&full, &[]), expected);
    near(check(&planned, &[]), expected);
    assert_eq!(
        matches!(
            planned.report.plan.as_ref().unwrap().method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        !mixed_goal
    );
    if mixed_goal {
        assert_eq!(
            planned.report.plan.as_ref().unwrap().candidates,
            full.report.plan.as_ref().unwrap().candidates
        );
    }

    PlanMode::Physical.install(&mut rt);
    let full = rt.auto_plan_universe(P, u.id).unwrap();
    PlanMode::Optimized.install(&mut rt);
    let planned = rt.auto_plan_universe(P, u.id).unwrap();
    for result in [&full, &planned] {
        let UniverseSolveStatus::Solved { cost, .. } = &result.status else {
            panic!()
        };
        near(*cost, expected);
    }
    assert_eq!(
        matches!(
            planned.report.plan.as_ref().unwrap().method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        !mixed_goal
    );
    if mixed_goal {
        assert_eq!(
            planned.report.plan.as_ref().unwrap().candidates,
            full.report.plan.as_ref().unwrap().candidates
        );
    } else {
        // A universe also has cargo opportunities. The restricted
        // master can be smaller than the physical catalogue even with
        // the additional fuel balances. Use its measured column count.
        assert_eq!(
            Some(planned.report.plan.as_ref().unwrap().model.columns.total),
            master_columns
        );
    }
}

#[test]
fn direct_energy_goals_keep_generated_pricing_for_either_direction() {
    for key in [supply(), demand()] {
        for (amount, pollution, cost) in [(75000., 0.7, 15.), (0., 0.7, 12.), (-15000., 0.6, 11.4)]
        {
            let mut f = line(2, 1., false, false);
            f.targets.push(FlowTarget {
                id: TargetId(97),
                flow: key.clone(),
                amount,
            });
            check_direction(f, pollution, cost, false);
        }
    }
}

#[test]
fn a_joint_pollution_and_unknown_direction_goal_uses_the_exact_model() {
    // At 0.3 emissions carbon must serve 20% of the load. There is no
    // purchase cap on Y here. For Y at 4, importing B=-0.8 wins, while
    // Y at 5 selects B=+0.5. The zero-weight member leaves Y fixed at 0.5.
    for key in [supply(), demand()] {
        for (weight, price, cost) in [(1., 4., 14.8), (1., 5., 15.9), (0., 4., 11.6)] {
            check_direction(mixed(key.clone(), weight, 1., price), 0.3, cost, true);
        }
    }
}
