//! Signed target rows are balances, including the ones on heat grades.
use super::*;
use metatorio_runtime::solve::BoundaryRole;

fn local(rt: &mut Runtime, action: FactoryAction) {
    rt.dispatch(AppMessage::Factory {
        project: P,
        factory: F,
        action,
    })
    .unwrap();
}

fn joint(rt: &mut Runtime, action: UniverseAction) {
    rt.dispatch(AppMessage::Universe {
        project: P,
        universe: U,
        action,
    })
    .unwrap();
}

fn cost(status: SolveStatus) -> f64 {
    let SolveStatus::Solved { cost, .. } = status else {
        panic!("{status:?}")
    };
    cost
}

fn joint_cost(status: UniverseSolveStatus) -> f64 {
    let UniverseSolveStatus::Solved { cost, .. } = status else {
        panic!("{status:?}")
    };
    cost
}

#[test]
fn a_signed_heat_target_needs_no_idle_reactor_or_external_input() {
    // In both cases the downgrade x (MW) satisfies -1e6 x = -1e6 and
    // +1e6 x = 1e6. The optional positive-price purchase must stay zero.
    for sources in [vec![], vec![heat(500.)]] {
        let mut rt = fixture(&[], &[], &sources, false);
        for (flow, amount) in [(heat(500.), -MW), (heat(100.), MW)] {
            local(
                &mut rt,
                FactoryAction::Table(TableAction::Target(TargetAction::add(flow.clone(), amount))),
            );
            joint(
                &mut rt,
                UniverseAction::Table(TableAction::Target(TargetAction::add(
                    LocatedDualVar::new(home(), flow),
                    amount,
                ))),
            );
        }
        let f = rt.solve_snapshot_inputs(P, F).unwrap();
        let u = rt.universe_snapshot_inputs(P, U).unwrap();
        let local = metatorio_runtime::solve_snapshot(&f).unwrap();
        let joint = u.solve().unwrap();
        assert!(f.delivery(&local).unwrap().activities.is_empty());
        assert!(u.delivery(&joint).unwrap().activities.is_empty());
        let (local, joint) = (local.into_result(), joint.into_result());
        close(joint_cost(joint.status), 0.);
        let SolveStatus::Solved {
            mechanics, cost, ..
        } = local.status
        else {
            panic!()
        };
        close(cost, 0.);
        assert!(mechanics.is_empty());
        for (site, report) in [(None, local.report), (Some(home()), joint.report)] {
            let [step] = report.transfers.as_slice() else {
                panic!("{report:?}")
            };
            assert_eq!(step.location, site);
            assert_eq!(step.from, heat(500.));
            assert_eq!(step.to, heat(100.));
            close(step.amount, MW);
            assert!(step.heat.is_none());
        }
    }
}

#[test]
fn a_missing_consumer_grade_is_not_a_supply_and_rhs_edits_reuse_the_same_edges() {
    // Keep a 1 MW machine at its actual rated grade as an expensive sink.
    // If a template omitted the edge at b=0, b=-1 MW is still feasible:
    // run the machine, discard its product and buy the low-grade demand.
    // The resulting cost (16 + 1) would be wrong, without an infeasibility
    // to trigger a fresh solve.
    let prepare = |strict| {
        let mut rt = fixture(&[], &[("hot", MW)], &[heat(100.)], false);
        local(
            &mut rt,
            FactoryAction::Table(TableAction::Target(TargetAction::SetFlow {
                target: TargetId(30),
                flow: heat(100.),
            })),
        );
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::SetStrictSource { strict },
        ))
        .unwrap();
        rt
    };
    let inlet = heat(5000. + 1. / 60.);
    let add_grade = |rt: &mut Runtime, amount| {
        local(
            rt,
            FactoryAction::Table(TableAction::Target(TargetAction::Add {
                id: Some(TargetId(62)),
                flow: inlet.clone(),
                amount,
            })),
        );
    };
    for strict in [false, true] {
        let mut rt = prepare(strict);
        // No provider and no high-grade target. Even in non-strict mode
        // the machine input cannot be downgraded into a free supply.
        close(cost(solve(&mut rt)), 1.);
        add_grade(&mut rt, 0.);
        close(cost(solve(&mut rt)), 1.);
        for (amount, expected) in [(-MW, 0.), (-MW / 2., 0.5), (0., 1.)] {
            local(
                &mut rt,
                FactoryAction::Table(TableAction::Target(TargetAction::SetAmount {
                    target: TargetId(62),
                    amount,
                })),
            );
            let mut cold = prepare(strict);
            add_grade(&mut cold, amount);
            for table in [&rt, &cold] {
                let point = table.solve_factory(P, F).unwrap();
                close(cost(point.status), expected);
                let ports = &point.report.boundary;
                for (grade, rate) in [(inlet.clone(), amount), (heat(100.), MW)] {
                    let mut matches = ports.iter().filter(|b| b.resource.flow == grade);
                    let order = matches.next().unwrap();
                    assert!(matches.next().is_none());
                    assert_eq!(order.role, BoundaryRole::Order);
                    assert_eq!(order.direct_target, Some(rate));
                    close(order.amount, rate);
                }
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn direct_and_expression_supply_reach_rated_and_part_load_boilers_in_both_planners() {
    for (t, duty) in [(10000., 560.), (5001., 60.)] {
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = exchanger(t);
            mode.install(&mut rt);
            rt.dispatch(AppMessage::Settings {
                project: P,
                target: None,
                action: SettingAction::replace::<settings::fields::Solver>(LpSolver::Highs),
            })
            .unwrap();
            // Keep only water as a purchase. In the universe, -2 H = 120 MW
            // provides the same 60 MW as the ordinary factory's H = -60 MW.
            local(
                &mut rt,
                FactoryAction::Table(TableAction::ExternalInput(ExternalInputAction::Remove {
                    input: ExternalInputId(41),
                })),
            );
            joint(
                &mut rt,
                UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::Remove {
                    input: ExternalInputId(141),
                })),
            );
            local(
                &mut rt,
                FactoryAction::Table(TableAction::Target(TargetAction::add(heat(t), -60. * MW))),
            );
            joint(
                &mut rt,
                UniverseAction::Table(TableAction::TargetExpression(TargetExpressionAction::Add {
                    id: None,
                    constant: 120. * MW,
                    terms: vec![ExpressionTerm {
                        id: None,
                        flow: LocatedDualVar::new(home(), heat(t)),
                        coefficient: -2.,
                    }],
                })),
            );
            // Each unit costs 16 and draws min(560, 60*(T-5000)) MW.
            // Steam demand is 60/0.997 units/s, i.e. exactly 60 MW.
            let expected = 16. * 60. / duty;
            close(cost(rt.auto_plan(P, F).unwrap().status), expected);
            close(
                joint_cost(rt.auto_plan_universe(P, U).unwrap().status),
                expected,
            );
            close(cost(solve(&mut rt)), expected);
            close(
                joint_cost(rt.solve_universe(P, U).unwrap().status),
                expected,
            );
            for scope in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
                let rows = rt.state().read_scope(P, scope).unwrap();
                assert!(rows.rows().any(|r| {
                    r.local().is_some_and(|m| {
                        m.kind == MechanicKind::Boiler
                            && *m.heat.unwrap() == (duty < 560.).then_some(t)
                    })
                }));
            }
        }
    }
}
