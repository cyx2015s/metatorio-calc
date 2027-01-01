//! External planners get no write handle. Choose physical configurations
//! in one batch, subject to the game's own eligibility and persisted limits.
use super::*;
use metatorio_factorio_engine::{PlanMethod, SolveStatus};
use metatorio_factorio_model::ExternalInput;

use metatorio_factorio_engine::column_gen::solve_autoplan_column_gen;
use metatorio_factorio_engine::planning::{Job, Planner, Planning, Verified};
use metatorio_factorio_project::ScopeAction;

struct NoModules;
fn empty_slots(row: metatorio_core::mechanic::MechanicComponents<'_>) -> bool {
    row.recipe.is_some() && row.modules.is_some_and(|m| m.modules.is_empty())
}

impl Planner for NoModules {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        // Independently compare unrestricted and restricted physical plans.
        // An operator wants empty sockets even if that costs more machines.
        let best = job.minimize()?;
        assert_eq!(best.cost(), 2.0);
        let plan = job.select(|available| {
            Ok(available
                .enumerate()
                .filter_map(|(i, row)| empty_slots(row.activity.components()).then_some(i))
                .collect())
        })?;
        assert_eq!(plan.cost(), 6.0);
        Ok(plan)
    }
}

fn planner(strategy: impl Planner + 'static) -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(Provider::new::<Planning>(
        "community",
        "Operator",
        "Independent planning policy",
        Arc::new(strategy),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference("factorio", "plan", Preference::Provider("community".into()))
        .unwrap();
    games
}

#[test]
fn custom_subset_runs_through_both_commits_and_keeps_its_scope_notice() {
    let mut rt = fixture(planner(NoModules), true, false);
    for scope in [F, U] {
        let snapshot = rt.factory_snapshot(P, scope).unwrap();
        let (rows, report) = snapshot.plan(|_| {}).unwrap();
        let [row] = rows.as_slice() else {
            panic!("{rows:?}")
        };
        assert!(empty_slots(row.components()));
        assert_eq!(row.location(), Some(&Location::planet("nauvis")));
        assert_eq!(report.plan.objective, 6.);
        assert!(
            report
                .planning_notices
                .iter()
                .any(|s| s.contains("最优性只针对所选集合"))
        );
        let result = rt.auto_plan(P, scope).unwrap();
        assert!(matches!(result.status, SolveStatus::Solved { cost, .. } if cost == 6.));
    }
}

struct Indices(Vec<usize>);
impl Planner for Indices {
    fn plan<'a>(&self, mut job: Job<'a>) -> Result<Verified<'a>, RuntimeError> {
        job.select(|_| Ok(self.0.clone()))
    }
}

#[test]
fn invalid_duplicate_and_infeasible_subsets_are_rejected_before_mutation() {
    for indices in [vec![], vec![0, 0], vec![usize::MAX]] {
        let mut rt = fixture(planner(Indices(indices)), true, false);
        let revision = rt.state().revision();
        assert!(rt.auto_plan(P, F).is_err());
        assert!(rt.auto_plan(P, U).is_err());
        assert_eq!(rt.state().revision(), revision);
    }
}

#[test]
fn an_empty_selection_can_deliver_through_a_retained_drop_at_the_default_site() {
    use metatorio_core::{ProcessMechanic, Resource, process::orbital_drop};
    let mut rt = fixture(planner(Indices(vec![])), false, false);
    let mut doc = rt.state().read_snapshot().export_document();
    let project = &mut doc.projects[0];
    project.planning.preserve_existing_mechanics = true;
    let id = MechanicId(9);
    let drop = LocalActivity::process(ProcessMechanic {
        process: orbital_drop(),
        item: Some("plate".into()),
        peer: Some(Location::space()),
        ..Default::default()
    });
    order::add_local(project, [id; 2], drop, true);
    let source = Resource::new(Location::space(), DualVar::item("plate".into()));
    for table in project.factories_mut() {
        table.external_inputs.push(ExternalInput {
            id: ExternalInputId(8),
            flow: source.clone(),
            penalty: 2.,
        });
    }
    rt.replace_workspace(RuntimeState::new(doc).unwrap())
        .unwrap();

    // The selector supplies no new rows. Both scopes must use the original
    // drop, including its address choice when the plan is committed.
    for scope in [F, U] {
        let before = rt.state().read_scope(P, scope).unwrap().factory_entry(0);
        let result = rt.auto_plan(P, scope).unwrap().into_result();
        let SolveStatus::Solved { mechanics, .. } = result.status else {
            panic!("{:?}", result.status);
        };
        assert!(
            mechanics
                .iter()
                .any(|m| m.mechanic == id && m.amount == 12.)
        );
        assert!(
            result
                .report
                .supplies
                .iter()
                .any(|s| s.resource == source && s.amount == 12.)
        );
        let after = rt.state().read_scope(P, scope).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after.factory_entry(0), before);

        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic: id,
                enabled: false,
            }),
        ))
        .unwrap();
        assert!(rt.auto_plan(P, scope).is_err());
    }
}

#[test]
fn planning_is_optional_and_cannot_revive_a_prepared_result() {
    let original = factorio::bundled();
    let mut rt = fixture(original.clone(), true, false);
    let task = rt.factory_task(P, F).unwrap().resolve().unwrap();
    let prepared = task.prepare_auto_plan(|_| {}).unwrap();
    let version = rt.state().revision();
    let mut off = original.clone();
    off.set_preference("factorio", "plan", Preference::Disabled)
        .unwrap();
    rt.install_games(off).unwrap();
    let error = rt.auto_plan(P, F).unwrap_err();
    assert!(error.to_string().contains("factorio/plan"));
    assert!(
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::Solve(SolveAction::AutoPlan)
        ))
        .is_err()
    );
    assert!(
        !factory_candidates(&rt.factory_snapshot(P, F).unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(rt.solve(P, F).is_ok());
    rt.install_games(original).unwrap();
    assert!(prepared.publish(&mut rt).is_err());
    assert_eq!(rt.state().revision(), version);
}

#[test]
fn explicit_physical_provider_does_not_call_the_pricer() {
    let counter = Arc::new(First::default());
    let mut rt = fixture(custom(counter.clone()), true, false);
    PlanMode::Physical.install(&mut rt);
    let factory = rt.factory_task(P, F).unwrap();
    let universe = rt.factory_task(P, U).unwrap();
    let version = rt.state().revision();

    // Freeze before switching the live host. A worker may complete its
    // physical plan independently but cannot publish into the new host.
    PlanMode::Optimized.install(&mut rt);
    for task in [factory, universe] {
        let prepared =
            std::thread::spawn(move || task.resolve().unwrap().prepare_auto_plan(|_| {}).unwrap())
                .join()
                .unwrap();
        assert!(prepared.publish(&mut rt).is_err());
        assert_eq!(rt.state().revision(), version);
    }
    PlanMode::Physical.install(&mut rt);
    verify(&mut rt, "compact", 4.);
    assert_eq!(counter.cost.load(Ordering::SeqCst), 0);
    assert_eq!(counter.feasibility.load(Ordering::SeqCst), 0);
}

#[test]
fn a_cheaper_delayed_press_is_not_hidden_by_a_successful_seed_replay() {
    // The former callback could charge 1/4 of the physical cost on seeds
    // and replay, but not on the delayed columns. At 12/s this certified 3
    // instead of 1. In native units x = old_x / 4, the very same LP requests
    // 3/s at unit machine cost. An empty press is feasible, never optimal.
    let mut rt = fixture(custom(Arc::new(First::default())), false, false);
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::Target(TargetAction::SetAmount {
            target: TargetId(4),
            amount: 3.,
        }),
    ))
    .unwrap();
    rt.dispatch(AppMessage::edit(
        P,
        U,
        ScopeAction::Target(TargetAction::SetAmount {
            target: TargetId(5),
            amount: 3.,
        }),
    ))
    .unwrap();
    PlanMode::Physical.install(&mut rt);
    let objective = |rt: &Runtime| {
        [F, U].map(|scope| {
            let (_, report) = rt.factory_snapshot(P, scope).unwrap().plan(|_| {}).unwrap();
            report.plan.objective
        })
    };
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::Planning(PlanningAction::RemoveEnumeratedModule {
            module: "speed".into(),
        }),
    })
    .unwrap();
    assert_eq!(objective(&rt), [3.; 2]);
    rt.undo().unwrap();
    assert_eq!(objective(&rt), [1.; 2]);

    PlanMode::Optimized.install(&mut rt);
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    let mut loads = factory_candidates(&f)
        .unwrap()
        .into_iter()
        .filter(|m| m.components().kind == MechanicKind::Recipe)
        .map(|m| m.components().modules.unwrap().modules.len())
        .collect::<Vec<_>>();
    loads.sort();
    assert_eq!(loads, [0, 1, 2]);
    let (ordinary, cost, stats) =
        solve_autoplan_column_gen(&f.factory_inputs(), |_, _| {}).unwrap();
    let (located, value, other) =
        solve_autoplan_column_gen(&u.factory_inputs(), |_, _| {}).unwrap();
    assert_eq!([cost, value], [1.; 2]);
    for stat in [stats, other] {
        assert_eq!(stat.phase1_rounds, 0, "{stat:?}");
        assert!(stat.added_columns > 0 && stat.phase2_rounds > 1, "{stat:?}");
    }
    let [press] = ordinary.as_slice() else {
        panic!("{ordinary:?}")
    };
    let row = press.components();
    assert_eq!(row.kind, MechanicKind::Recipe);
    assert_eq!(row.modules.unwrap().modules.len(), 2);
    assert_eq!(located, ordinary);

    rt.auto_plan(P, F).unwrap();
    rt.auto_plan(P, U).unwrap();
    assert!(matches!(rt.solve(P,F).unwrap().status, SolveStatus::Solved {cost,..} if cost == 1.));
    assert!(matches!(rt.solve(P,U).unwrap().status, SolveStatus::Solved {cost,..} if cost == 1.));
}

#[test]
fn explicit_columns_pin_seed_prices_delayed_prices_and_replay_in_both_scopes() {
    let counter = Arc::new(First::default());
    let mut rt = fixture(custom(counter.clone()), false, false);
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::OrbitalTransportCosts>(
            metatorio_factorio_model::OrbitalTransportCosts {
                item_flow_penalty_per_sec: 0.25,
                ..Default::default()
            },
        ),
    })
    .unwrap();
    let factory = rt.factory_snapshot(P, F).unwrap();
    let universe = rt.factory_snapshot(P, U).unwrap();
    PlanMode::Physical.install(&mut rt);
    // The selected compact machine produces 1/s empty or 3/s loaded.
    // At 12/s, cost is 12 + 3 for the seed, 4 + 3 after admitting speed.
    // The default generator would instead pick line, with total cost 2 + 3.
    for scope in [F, U] {
        let (_, reference) = rt.factory_snapshot(P, scope).unwrap().plan(|_| {}).unwrap();
        assert_eq!(reference.plan.objective, 7.);
    }
    assert_eq!(counter.cost.load(Ordering::SeqCst), 0);
    // Changing both the live objective and the host must not affect either
    // side of the frozen column-generation run.
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::OrbitalTransportCosts>(
            Default::default(),
        ),
    })
    .unwrap();
    rt.install_games(factorio::bundled()).unwrap();
    let (rows, cost, stats) =
        solve_autoplan_column_gen(&factory.factory_inputs(), |_, _| {}).unwrap();
    assert_eq!(cost, 7.);
    assert!(stats.added_columns > 0 && counter.cost.load(Ordering::SeqCst) > 0);
    let [ordinary] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    let winner = ordinary.components();
    assert_eq!(winner.kind, MechanicKind::Recipe);
    assert_eq!(winner.machine.unwrap().id, "compact");
    let before = counter.cost.load(Ordering::SeqCst);
    let (rows, cost, stats) =
        solve_autoplan_column_gen(&universe.factory_inputs(), |_, _| {}).unwrap();
    assert_eq!(cost, 7.);
    assert!(stats.added_columns > 0 && counter.cost.load(Ordering::SeqCst) > before);
    assert_eq!(rows.as_slice(), std::slice::from_ref(ordinary));
}

fn rejected_before_master(rt: &Runtime, reason: &str) {
    let version = rt.state().revision();
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    for error in [
        solve_autoplan_column_gen(&f.factory_inputs(), |_, _| panic!("unexpected master"))
            .unwrap_err(),
        solve_autoplan_column_gen(&u.factory_inputs(), |_, _| panic!("unexpected master"))
            .unwrap_err(),
    ] {
        let refusal = metatorio_factorio_model::Diagnostic::from(error);
        assert!(refusal.reason.is_none(), "provider checks precede the LP");
        assert!(refusal.message.contains(reason), "{refusal:?}");
    }
    assert_eq!(rt.state().revision(), version);
}

#[test]
fn explicit_columns_never_revive_disabled_services_or_change_backends() {
    for capability in ["plan", "candidates", "pricing"] {
        let mut games = factorio::bundled();
        games
            .set_preference("factorio", capability, Preference::Disabled)
            .unwrap();
        rejected_before_master(&fixture(games, false, false), capability);
    }
    #[cfg(feature = "microlp")]
    {
        let mut rt = fixture(factorio::bundled(), false, false);
        rt.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<settings::fields::Solver>(LpSolver::Microlp),
        })
        .unwrap();
        rejected_before_master(&rt, "HiGHS");
    }
}

#[test]
fn an_imported_unavailable_backend_cannot_pass_as_a_trivial_solution() {
    let Some(solver) = LpSolver::ALL.into_iter().find(|s| !s.is_available()) else {
        // The all-backend test host has no unavailable choice to import.
        return;
    };
    // Simulate an existing file from another host. There are no eligible
    // machines. Both targets could otherwise be met entirely by purchases.
    let initial = fixture(factorio::bundled(), true, false);
    let mut saved = initial.state().read_snapshot().export_document();
    let project = &mut saved.projects[0];
    project.settings.solver = solver;
    project.planning.enumerate_modules.clear();
    let f = project.factories_mut().next().unwrap();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(6),
        flow: f.targets[0].flow.clone().into(),
        penalty: 1.,
    });
    let u = project.factories_mut().last().unwrap();
    u.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: u.targets[0].flow.clone().into(),
        penalty: 1.,
    });
    let mut rt = Runtime::from_document(saved).unwrap();
    rt.install_context(
        "press".into(),
        PrototypeStore::load(&json!({
            "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
            "item":{"plate":{"stack_size":20}}
        }))
        .unwrap(),
    )
    .unwrap();
    let version = rt.state().revision();
    for error in [
        rt.auto_plan(P, F).unwrap_err(),
        rt.auto_plan(P, U).unwrap_err(),
    ] {
        let RuntimeError::Diagnostic(diagnostic) = error else {
            panic!("{error:?}")
        };
        assert_eq!(
            diagnostic.reason,
            Some(metatorio_solver::FailureReason::Backend)
        );
        assert!(diagnostic.message.contains(&solver.unavailable_reason()));
    }
    assert_eq!(rt.state().revision(), version);
}

#[test]
fn soft_machine_caps_and_hard_cost_floors_use_the_selected_pricer() {
    let provider = Arc::new(First::default());
    let mut rt = fixture(custom(provider.clone()), false, false);
    use super::budget_proof::install;
    let soft = Budget {
        metric: Indicator::Machines,
        min: None,
        max: Some(3.),
        penalty: Some(2.),
    };
    install(&mut rt, vec![soft.clone()]);
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    let (_, cost, stats) = solve_autoplan_column_gen(&f.factory_inputs(), |_, _| {}).unwrap();
    assert_eq!(cost, 6.);
    assert!(stats.added_columns > 0 && provider.cost.load(Ordering::SeqCst) > 0);
    let before = provider.cost.load(Ordering::SeqCst);
    let (_, cost, stats) = solve_autoplan_column_gen(&u.factory_inputs(), |_, _| {}).unwrap();
    assert_eq!(cost, 6.);
    assert!(stats.added_columns > 0 && provider.cost.load(Ordering::SeqCst) > before);

    let check = |rt: &mut Runtime| {
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            mode.install(rt);
            for scope in [F, U] {
                let (_, report) = rt.factory_snapshot(P, scope).unwrap().plan(|_| {}).unwrap();
                // Four compact machines + 2 per machine above three,
                // or the hard lower bound on the unpenalized cost.
                assert_eq!(report.plan.objective, 6.);
                assert_eq!(
                    matches!(report.plan.method, PlanMethod::ColumnGeneration { .. }),
                    mode == PlanMode::Optimized,
                    "{report:?}"
                );
                assert_eq!(
                    report
                        .planning_notices
                        .iter()
                        .filter(|n| n.contains("预算") && n.contains("列生成"))
                        .count(),
                    0,
                    "{report:?}"
                );
            }
        }
    };
    check(&mut rt);
    // A cap is a test on the *minimum* penalized cost.
    install(
        &mut rt,
        vec![
            soft,
            Budget {
                metric: Indicator::Cost,
                min: None,
                max: Some(6.),
                penalty: None,
            },
        ],
    );
    check(&mut rt);
    // A floor changes that minimum (four would be feasible without it).
    // Neither explicit call may silently substitute another model.
    install(
        &mut rt,
        vec![Budget {
            metric: Indicator::Cost,
            min: Some(6.),
            max: None,
            penalty: None,
        }],
    );
    let f = rt.factory_snapshot(P, F).unwrap();
    let u = rt.factory_snapshot(P, U).unwrap();
    assert_eq!(
        solve_autoplan_column_gen(&f.factory_inputs(), |_, _| {})
            .unwrap()
            .1,
        6.
    );
    assert_eq!(
        solve_autoplan_column_gen(&u.factory_inputs(), |_, _| {})
            .unwrap()
            .1,
        6.
    );
    check(&mut rt);
}
