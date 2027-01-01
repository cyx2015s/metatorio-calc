use super::*;
use metatorio_core::Resource;
use metatorio_factorio_engine::column_gen::solve_autoplan_column_gen;
use metatorio_factorio_model::ExternalInput;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::FlowTarget;
use metatorio_factorio_model::TargetExpression;
use metatorio_factorio_model::TargetTerm;
use metatorio_factorio_project::FactoryDocument;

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
        flow: DualVar::electricity().into(),
        penalty: 0.,
    });
    for (id, flow, amount) in [(25, item("wire"), 1.), (26, air(), 0.45)] {
        f.targets.push(FlowTarget {
            id: TargetId(id),
            flow: flow.into(),
            amount,
        });
    }
    let u = on_nauvis(&f);
    let mut p = ProjectDocument {
        scopes: vec![f.clone(), u.clone()],
        id: P,
        context_id: Some("py".into()),
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    p.planning.enumerate_modules = vec!["fast".into()];
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();

    // At one of each product/s, the only possible split is 0.5 of each
    // machine: 0.35 carbon + 0.1 electric pollution. Area 9 + 0.015*100.
    // Both direct CG entries must run Phase I for the delayed grid module;
    // their error cannot silently turn this test into a full reference LP.
    let factory = rt.factory_snapshot(P, f.id).unwrap();
    let (_, cost, single) =
        solve_autoplan_column_gen(&factory.factory_inputs(), |_, _| {}).unwrap();
    let snapshot = rt.factory_snapshot(P, u.id).unwrap();
    let (_, located_cost, located) =
        solve_autoplan_column_gen(&snapshot.factory_inputs(), |_, _| {}).unwrap();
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
    let result = rt.auto_plan(P, u.id).unwrap();
    let SolveStatus::Solved { cost, .. } = result.status else {
        panic!()
    };
    near(cost, located_cost);
    assert_eq!(
        result.report.plan.as_ref().unwrap().model.columns.total,
        located.final_cols
    );
}

fn on_nauvis(f: &FactoryDocument) -> FactoryDocument {
    assert!(f.budgets.is_empty());
    let at = |k: &DualVar| Resource::new(Location::planet("nauvis"), k.clone());
    FactoryDocument {
        discover_sites: true,
        id: FactoryId(3),
        strict_source: true,
        targets: f
            .targets
            .iter()
            .map(|t| FlowTarget {
                id: TargetId(100 + t.id.0),
                flow: at(&t.flow.flow).into(),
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
                        flow: at(&t.flow.flow).into(),
                        coefficient: t.coefficient,
                    })
                    .collect(),
            })
            .collect(),
        external_inputs: f
            .external_inputs
            .iter()
            .map(|s| ExternalInput {
                id: ExternalInputId(100 + s.id.0),
                flow: at(&s.flow.flow).into(),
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
        flow: air().into(),
        amount: pollution,
    });
    let u = on_nauvis(&f);
    let mut p = ProjectDocument {
        scopes: vec![f.clone(), u.clone()],
        id: P,
        context_id: Some("py".into()),
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), fixture()).unwrap();

    let factory = rt.factory_snapshot(P, f.id).unwrap();
    let ordinary = solve_autoplan_column_gen(&factory.factory_inputs(), |_, _| {});
    let snapshot = rt.factory_snapshot(P, u.id).unwrap();
    let columns = solve_autoplan_column_gen(&snapshot.factory_inputs(), |_, _| {});
    let master_columns = columns.as_ref().ok().map(|(_, _, stats)| stats.final_cols);
    if mixed_goal {
        for error in [ordinary.unwrap_err(), columns.unwrap_err()] {
            let diagnostic = metatorio_factorio_model::Diagnostic::from(error);
            assert_eq!(
                diagnostic.reason,
                Some(metatorio_solver::FailureReason::UnsupportedModel)
            );
            assert!(diagnostic.no_provider.is_empty() && diagnostic.no_provider.is_empty());
        }
    } else {
        near(ordinary.unwrap().1, expected);
        near(columns.unwrap().1, expected);
    }
    let check_notices = |full: &[String], automatic: &[String]| {
        let count = |notices: &[String]| {
            notices
                .iter()
                .filter(|n| n.contains("完整定向模型"))
                .count()
        };
        assert_eq!(count(full), 0, "{full:?}");
        assert_eq!(count(automatic), usize::from(mixed_goal), "{automatic:?}");
    };

    // Compare the runtime dispatch itself with the forced physical reference.
    // Mixed goals require the directional model even when pricing is installed.
    PlanMode::Physical.install(&mut rt);
    let full = rt.auto_plan(P, f.id).unwrap();
    PlanMode::Optimized.install(&mut rt);
    let planned = rt.auto_plan(P, f.id).unwrap();
    near(check(&full, &[]), expected);
    near(check(&planned, &[]), expected);
    check_notices(
        &full.report.planning_notices,
        &planned.report.planning_notices,
    );
    assert_eq!(
        matches!(
            planned.report.plan.as_ref().unwrap().method,
            metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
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
    let full = rt.auto_plan(P, u.id).unwrap();
    PlanMode::Optimized.install(&mut rt);
    let planned = rt.auto_plan(P, u.id).unwrap();
    check_notices(
        &full.report.planning_notices,
        &planned.report.planning_notices,
    );
    for result in [&full, &planned] {
        let SolveStatus::Solved { cost, .. } = &result.status else {
            panic!()
        };
        near(*cost, expected);
    }
    assert_eq!(
        matches!(
            planned.report.plan.as_ref().unwrap().method,
            metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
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
                flow: key.clone().into(),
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
    // Y at 5 selects B=+0.5.
    for key in [supply(), demand()] {
        for (price, cost) in [(4., 14.8), (5., 15.9)] {
            check_direction(mixed(key.clone(), 1., 1., price), 0.3, cost, true);
        }
    }
}

#[test]
fn zero_weight_does_not_create_a_direction_or_prevent_column_generation() {
    // Pollution fixes carbon at 15 kW, wood at 60 kW. Y = 0.5 adds 2.
    // Keep the inactive term in the universe DTO as well as the local one.
    for key in [supply(), demand()] {
        let mut f = mixed(key, 0., 1., 4.);
        check_direction(f.clone(), 0.3, 16.4, false);
        f.target_expressions[0].terms.remove(0);
        check_direction(f, 0.3, 16.4, false);
    }
}
