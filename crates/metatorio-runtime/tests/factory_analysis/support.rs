//! Candidate filtering may discard a zero-load column but must not erase
//! a location's natural supply or a temperature grade used by the solution.

use super::*;
#[cfg(feature = "highs")]
use metatorio_core::Accessible;
use metatorio_runtime::universe::UniverseSolveStatus;
use metatorio_solver::LpSolver;

fn setup(
    solver: LpSolver,
    preserve: bool,
    cooling: bool,
    edit: impl FnOnce(&mut ProjectDocument),
) -> Runtime {
    let data = PrototypeStore::load(&json!({
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}, "remote":{"surface_properties":{"pressure":0},"map_gen_settings":{"autoplace_settings":{"entity":{"settings":{"patch":{}}}}}}},
        "technology":{"survey":{"unit":{"count":1,"time":1,"ingredients":[["science",1]]},"effects":[{"type":"unlock-space-location","space_location":"remote"}]}},
        "resource":{"patch":{"autoplace":{"control":"patch"},"minable":{"mining_time":1,"result":"ore","count":1}}},
        "item":{"plate":{"stack_size":100},"ore":{"stack_size":100},"science":{"stack_size":100}},
        "quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}},
        "recipe":{
            "smelt":{"enabled":true,"category":"crafting","energy_required":1,"ingredients":[],"results":[{"type":"item","name":"plate","amount":1}]},
            "witness":{"enabled":true,"category":"crafting","surface_conditions":[{"property":"pressure","min":1}],"energy_required":1,"ingredients":[],"results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]}
        },
        "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":0,
            "fluid_boxes":[{"production_type":"output","volume":100,"pipe_connections":[]}],
            "energy_usage":"100W","energy_source":{"type":"electric"},"collision_box":[[0,0],[1,1]]}}
    })).unwrap();
    let site = Location::planet("nauvis");
    let located = |flow| LocatedDualVar::new(site.clone(), flow);
    let mut targets = vec![item("plate")];
    let mut inputs = vec![DualVar::Electricity];
    if cooling {
        targets.push(DualVar::Fluid {
            name: "steam".into(),
            temperature: [120, 200].map(Into::into),
        });
        inputs.push(DualVar::Fluid {
            name: "steam".into(),
            temperature: [500.into(); 2],
        });
    }
    let mut factory = FactoryDocument {
        id: FACTORY,
        strict_source: true,
        ..Default::default()
    };
    factory.settings.planet = Some("nauvis".into());
    let mut universe = UniverseDocument {
        id: UNIVERSE,
        strict_source: true,
        ..Default::default()
    };
    for (i, flow) in targets.into_iter().enumerate() {
        factory.targets.push(FlowTarget {
            id: TargetId(10 + i as u64),
            amount: 1.,
            flow: flow.clone(),
        });
        universe.targets.push(LocatedTarget {
            id: TargetId(20 + i as u64),
            amount: 1.,
            flow: located(flow),
        });
    }
    for (i, flow) in inputs.into_iter().enumerate() {
        factory.external_inputs.push(ExternalInput {
            id: ExternalInputId(30 + i as u64),
            penalty: 0.,
            flow: flow.clone(),
        });
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(40 + i as u64),
            penalty: 0.,
            flow: located(flow),
        });
    }
    let mut project = ProjectDocument {
        scopes: vec![factory.into(), universe.into()],
        id: PROJECT,
        settings: ProjectSettings {
            all_accessible: true,
            solver,
            ..Default::default()
        },
        context_id: Some("ctx".into()),
        ..Default::default()
    };
    project.planning.preserve_existing_mechanics = preserve;
    edit(&mut project);
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context("ctx".into(), data).unwrap();
    runtime
}

fn recipe(name: &str) -> LocalActivity {
    LocalActivity::recipe(RecipeMechanic {
        recipe: id(name),
        machine: id("assembler"),
        module_config: Default::default(),
        fuel: None,
    })
}

fn resource_metric(linear: bool) -> Indicator {
    let location = Some(Location::planet("remote"));
    let flow = DualVar::Entity(id("patch"));
    if linear {
        Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "test:supply".into(),
            label: "矿脉".into(),
            unit: "/s".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location,
                measure: Measure::Supply(flow),
                factor: 2.,
            }],
        }))
    } else {
        Indicator::Supply(Resource { location, flow })
    }
}

#[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
#[test]
fn cleanup_also_prevents_losing_a_borrowed_input_in_relaxed_supply_mode() {
    use metatorio_runtime::message::CleanupAction;
    for (temperature, destination) in [(165, [120, 200]), (500, [165, 165])] {
        let mut rt = setup(vertex_solvers().next().unwrap(), false, true, |p| {
            let f = p.factories_mut().next().unwrap();
            f.strict_source = false;
            f.targets.remove(0);
            f.targets[0].flow = DualVar::Fluid {
                name: "steam".into(),
                temperature: destination.map(Into::into),
            };
            f.external_inputs.clear();
            f.mechanics.push(MechanicEntry {
                id: MechanicId(77),
                enabled: true,
                mechanic: LocalActivity::fluid_heat(metatorio_core::mechanic::FluidHeatMechanic {
                    fluid: "steam".into(),
                    temperature: Some(temperature.into()),
                }),
            });
        });
        let revision = rt.state().revision();
        close(cost(&mut rt), 0.);
        let outcome = rt
            .run_command(&RuntimeCommand::Cleanup {
                project: PROJECT,
                target: FACTORY.into(),
                action: CleanupAction::RemoveUnused,
            })
            .unwrap();
        let solve::CommandEffect::Solve(solve::ScopedSolution::Factory(solved)) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(solved.report.conversion_witnesses, Some(1));
        assert_eq!(rt.state().revision(), revision);
        assert!(!ordinary(&rt.state().read_snapshot()).strict_source());
        close(cost(&mut rt), 0.);
    }
}

fn budget(metric: Indicator) -> Budget {
    Budget {
        metric,
        min: None,
        max: Some(2.),
        penalty: None,
    }
}

fn check_history(rt: &mut Runtime, before: ReadSnapshot) {
    let after = rt.state().read_snapshot();
    assert_ne!(before.export_document(), after.export_document());
    rt.undo().unwrap();
    assert_saved_state(rt, &before);
    rt.redo().unwrap();
    assert_saved_state(rt, &after);
}

// These checks distinguish an exactly idle witness from an arbitrarily
// small but necessary positive flow. Cleanup also runs on the other vertex solvers.
#[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
fn vertex_solvers() -> impl Iterator<Item = LpSolver> {
    [LpSolver::Highs, LpSolver::Microlp, LpSolver::Soplex]
        .into_iter()
        .filter(|s| s.is_available())
}

#[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
#[test]
fn cleanup_removes_all_idle_grade_rows_while_replaying_the_interval_order() {
    use metatorio_runtime::{message::CleanupAction, solve::CommandEffect};

    let action = CleanupAction::RemoveUnused;
    let mut rt = setup(vertex_solvers().next().unwrap(), false, true, |p| {
        for (i, name) in ["witness", "smelt", "witness"].into_iter().enumerate() {
            let mechanic = recipe(name);
            let (local, remote) = crate::planner::paired(p);
            local.mechanics.push(MechanicEntry {
                id: MechanicId(50 + i as u64),
                enabled: true,
                mechanic: mechanic.clone(),
            });
            remote.mechanics.push(UniverseMechanicEntry {
                id: MechanicId(60 + i as u64),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet("nauvis"),
                    mechanic,
                }),
            });
        }
        p.factories_mut().next().unwrap().budgets = vec![budget(Indicator::Machines)];
    });
    let f = RuntimeCommand::Cleanup {
        project: PROJECT,
        target: FACTORY.into(),
        action,
    };
    let u = RuntimeCommand::Cleanup {
        project: PROJECT,
        target: UNIVERSE.into(),
        action,
    };
    let before = rt.state().read_snapshot();
    let CommandEffect::Solve(ScopedSolution::Factory(result)) = rt.run_command(&f).unwrap() else {
        panic!("missing factory result after cleanup")
    };
    assert_eq!(result.report.conversion_witnesses, None);
    let frame = rt.state().read_snapshot();
    let table = ordinary(&frame);
    let ids: Vec<_> = (0..table.len())
        .map(|i| table.row_id(i).unwrap().0)
        .collect();
    assert_eq!(ids, [51]);
    close(result.report.budgets[0].value, 1.);
    check_history(&mut rt, before);
    close(cost(&mut rt), 1.);
    let before = rt.state().read_snapshot();
    let CommandEffect::Solve(ScopedSolution::Universe(result)) = rt.run_command(&u).unwrap() else {
        panic!("missing universe result after cleanup")
    };
    assert_eq!(result.report.conversion_witnesses, None);
    let frame = rt.state().read_snapshot();
    let table = located_rows(&frame);
    let ids: Vec<_> = (0..table.len())
        .map(|i| table.row_id(i).unwrap().0)
        .collect();
    assert_eq!(ids, [61]);
    assert!(matches!(result.status, UniverseSolveStatus::Solved { .. }));
    check_history(&mut rt, before);
    let revision = rt.state().revision();
    assert_eq!(rt.run_command(&f).unwrap(), CommandEffect::Nothing);
    assert_eq!(rt.run_command(&u).unwrap(), CommandEffect::Nothing);
    assert_eq!(rt.state().revision(), revision);
}

#[test]
fn stale_or_cancelled_cleanup_cannot_remove_later_edits() {
    use metatorio_runtime::message::CleanupAction;
    let mut rt = setup(LpSolver::default(), false, false, |p| {
        p.factories_mut()
            .next()
            .unwrap()
            .mechanics
            .push(MechanicEntry {
                id: MechanicId(81),
                enabled: true,
                mechanic: recipe("smelt"),
            });
    });
    let stale = snapshot(&rt)
        .prepare_cleanup(CleanupAction::RemoveUnused)
        .unwrap();
    save(&mut rt, vec![budget(Indicator::Machines)]);
    let before = rt.state().read_snapshot();
    let revision = rt.state().revision();
    assert!(stale.apply(&mut rt).is_err());
    let pending = snapshot(&rt)
        .prepare_cleanup(CleanupAction::RemoveUnused)
        .unwrap();
    let token = metatorio_tasks::CancellationToken::default();
    token.cancel();
    assert!(token.scope(|| pending.apply(&mut rt)).is_err());
    assert!(
        token
            .scope(|| snapshot(&rt).prepare_cleanup(CleanupAction::RemoveUnused))
            .is_err()
    );
    assert_untouched(&rt, &before);
    assert_eq!(rt.state().revision(), revision);
}

#[cfg(feature = "highs")]
#[test]
fn unused_remote_cards_can_be_removed_without_invalidating_natural_supply_budgets() {
    for linear in [false, true] {
        for enabled in [false, true] {
            let mut rt = setup(LpSolver::Highs, false, false, |project| {
                let doc = project.universes_mut().next().unwrap();
                doc.mechanics.push(UniverseMechanicEntry {
                    id: MechanicId(88),
                    enabled,
                    mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                        location: Location::planet("remote"),
                        mechanic: recipe("smelt"),
                    }),
                });
                doc.budgets = vec![budget(resource_metric(linear))];
            });
            let before = rt.state().read_snapshot();
            let result = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
            assert!(matches!(result.status, UniverseSolveStatus::Solved { .. }));
            close(result.report.budgets[0].value, 0.);
            assert_eq!(located_rows(&rt.state().read_snapshot()).len(), 1);
            check_history(&mut rt, before);
            let snapshot = rt.universe_snapshot_inputs(PROJECT, UNIVERSE).unwrap();
            let preview = snapshot.preview();
            assert!(preview.sources.contains(&LocatedDualVar::new(
                Location::planet("remote"),
                DualVar::Entity(id("patch"))
            )));
            assert!(matches!(
                rt.solve_universe(PROJECT, UNIVERSE).unwrap().status,
                UniverseSolveStatus::Solved { .. }
            ));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn automatic_plans_do_not_install_idle_rows_to_reach_a_fluid_range() {
    // The [120,200] order itself allows cooling. Only the user's explicit
    // preservation policy may keep an idle producer of 165 °C steam.
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for budgeted in [false, true] {
            for existing in [false, true] {
                let mut rt = setup(LpSolver::Highs, existing, true, |p| {
                    if budgeted {
                        let (local, universe) = crate::planner::paired(p);
                        local.budgets = vec![budget(Indicator::Machines)];
                        universe.budgets = vec![budget(Indicator::Machines)];
                    }
                    if existing {
                        let (local, universe) = crate::planner::paired(p);
                        local.mechanics.push(MechanicEntry {
                            id: MechanicId(78),
                            enabled: true,
                            mechanic: recipe("witness"),
                        });
                        universe.mechanics.push(UniverseMechanicEntry {
                            id: MechanicId(79),
                            enabled: true,
                            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                                location: Location::planet("nauvis"),
                                mechanic: recipe("witness"),
                            }),
                        });
                    }
                });
                mode.install(&mut rt);
                let before = rt.state().read_snapshot();
                let f = rt.auto_plan(PROJECT, FACTORY).unwrap();
                let SolveStatus::Solved {
                    cost: objective, ..
                } = f.status
                else {
                    panic!("{f:?}")
                };
                close(objective, 1.);
                assert_eq!(f.report.plan.as_ref().unwrap().candidates_used, 1);
                assert_eq!(f.report.conversion_witnesses, None);
                if budgeted {
                    close(f.report.budgets[0].value, 1.);
                }
                assert_eq!(
                    ordinary(&rt.state().read_snapshot()).len(),
                    1 + usize::from(existing)
                );
                check_history(&mut rt, before);
                close(cost(&mut rt), 1.);
                let before = rt.state().read_snapshot();
                let u = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
                let UniverseSolveStatus::Solved {
                    cost: objective, ..
                } = u.status
                else {
                    panic!("{u:?}")
                };
                close(objective, 1.);
                assert_eq!(u.report.plan.as_ref().unwrap().candidates_used, 1);
                assert_eq!(u.report.conversion_witnesses, None);
                if budgeted {
                    close(u.report.budgets[0].value, 1.);
                }
                let frame = rt.state().read_snapshot();
                let rows = located_rows(&frame);
                assert_eq!(rows.len(), 1 + usize::from(existing));
                assert!(
                    (0..rows.len())
                        .all(|i| rows.row(i).location == Some(&Location::planet("nauvis")))
                );
                check_history(&mut rt, before);
                assert!(matches!(
                    rt.solve_universe(PROJECT, UNIVERSE).unwrap().status,
                    UniverseSolveStatus::Solved { .. }
                ));
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn disabled_candidate_is_not_resurrected_to_supply_a_temperature_in_either_scope() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for budgeted in [false, true] {
            let mut rt = setup(LpSolver::Highs, true, true, |p| {
                let (factory, universe) = crate::planner::paired(p);
                factory.mechanics.push(MechanicEntry {
                    id: MechanicId(99),
                    enabled: false,
                    mechanic: recipe("witness"),
                });
                universe.mechanics.push(UniverseMechanicEntry {
                    id: MechanicId(100),
                    enabled: false,
                    mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                        location: Location::planet("nauvis"),
                        mechanic: recipe("witness"),
                    }),
                });
                if budgeted {
                    let (factory, universe) = crate::planner::paired(p);
                    factory.budgets = vec![budget(Indicator::Machines)];
                    universe.budgets = vec![budget(Indicator::Machines)];
                }
            });
            mode.install(&mut rt);
            let f = rt.auto_plan(PROJECT, FACTORY).unwrap();
            let u = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
            assert_eq!(f.report.conversion_witnesses, None);
            assert_eq!(u.report.conversion_witnesses, None);
            let snapshot = rt.state().read_snapshot();
            for (scope, id) in [(ordinary(&snapshot), 99), (located_rows(&snapshot), 100)] {
                assert_eq!(scope.len(), 2);
                let row = scope.rows().find(|r| r.id == MechanicId(id)).unwrap();
                assert!(!row.enabled);
                assert_eq!(row.local().unwrap().recipe.unwrap().id, "witness");
                assert!(
                    scope
                        .rows()
                        .all(|r| !r.enabled || r.local().unwrap().recipe.unwrap().id == "smelt")
                );
            }
            close(cost(&mut rt), 1.);
            let UniverseSolveStatus::Solved { cost: value, .. } =
                rt.solve_universe(PROJECT, UNIVERSE).unwrap().status
            else {
                panic!()
            };
            close(value, 1.);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_target_already_naming_its_grade_needs_no_temperature_witness() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = setup(LpSolver::Highs, false, true, |p| {
            p.factories_mut().next().unwrap().targets[1].flow = DualVar::Fluid {
                name: "steam".into(),
                temperature: [165.into(); 2],
            };
        });
        mode.install(&mut rt);
        let f = rt.auto_plan(PROJECT, FACTORY).unwrap();
        assert!(matches!(f.status, SolveStatus::Solved { .. }));
        assert_eq!(f.report.conversion_witnesses, None);
        assert_eq!(ordinary(&rt.state().read_snapshot()).len(), 1);
    }
}

#[cfg(feature = "highs")]
#[test]
fn applying_a_candidate_vertex_replays_its_interval_without_idle_producers() {
    for scope in [
        AnalysisScope::Factory(FACTORY),
        AnalysisScope::Universe(UNIVERSE),
    ] {
        let mut rt = setup(vertex_solvers().next().unwrap(), false, true, |_| {});
        let before = rt.state().read_snapshot();
        let query = frontier(Indicator::Machines, vec![]);
        let run = start(&rt, scope, true, query);
        let report = run.report();
        let AnalysisResult::Frontier(frontier) = &report.result else {
            panic!()
        };
        let point = &frontier.points[0];
        assert_eq!(point.mechanics.len(), 1);
        close(point.mechanics[0].amount, 1.);
        close(point.x, 1.);
        close(point.cost, 1.);
        run.apply(&mut rt, 0).unwrap();
        check_history(&mut rt, before);
        match scope {
            AnalysisScope::Factory(_) => close(cost(&mut rt), 1.),
            AnalysisScope::Universe(_) => {
                let u = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
                assert!(matches!(u.status, UniverseSolveStatus::Solved { .. }));
                close(u.report.budgets[0].value, 1.);
            }
        }
    }
}

#[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
#[test]
fn an_axis_can_measure_a_real_remote_source_before_any_budget_has_been_saved() {
    let mut rt = setup(vertex_solvers().next().unwrap(), false, false, |project| {
        project
            .universes_mut()
            .next()
            .unwrap()
            .mechanics
            .push(UniverseMechanicEntry {
                id: MechanicId(88),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet("nauvis"),
                    mechanic: recipe("smelt"),
                }),
            });
    });
    let before = rt.state().read_snapshot();
    let query = frontier(resource_metric(true), vec![]);
    start(&rt, AnalysisScope::Universe(UNIVERSE), false, query)
        .apply(&mut rt, 0)
        .unwrap();
    check_history(&mut rt, before);
    close(
        rt.solve_universe(PROJECT, UNIVERSE).unwrap().report.budgets[0].value,
        0.,
    );
}

#[cfg(feature = "highs")]
fn lock_remote(project: &mut ProjectDocument) {
    project.settings.all_accessible = false;
    project.settings.milestones = [
        (Accessible::Tech("survey".into()), false),
        (Accessible::Item("plate".into()), true),
        (Accessible::Entity("assembler".into()), true),
        (Accessible::Recipe("smelt".into()), true),
    ]
    .into_iter()
    .map(|(node, unlocked)| document::Milestone { node, unlocked })
    .collect();
}

#[cfg(feature = "highs")]
#[test]
fn measuring_a_supply_never_unlocks_a_planet_or_creates_a_nonexistent_source() {
    for locked in [false, true] {
        let mut rt = setup(LpSolver::default(), false, false, |project| {
            let metric = if locked {
                lock_remote(project);
                resource_metric(false)
            } else {
                Indicator::Supply(Resource {
                    location: Some(Location::planet("remote")),
                    flow: item("ore"),
                })
            };
            project.universes_mut().next().unwrap().budgets = vec![budget(metric)];
        });
        let before = rt.state().read_snapshot();
        let revision = rt.state().revision();
        let e = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap_err();
        assert!(e.to_string().contains("外部供给列"), "{e}");
        assert_untouched(&rt, &before);
        assert_eq!(rt.state().revision(), revision);
    }
}

// A disabled card still declares a site. The budget alone cannot make that
// site available. The plan must predict what its *published* rows declare.
#[cfg(feature = "highs")]
fn locked_site(preserve: bool, linear: bool) -> Runtime {
    setup(LpSolver::Highs, preserve, false, |project| {
        lock_remote(project);
        let u = project.universes_mut().next().unwrap();
        for (site, enabled, key) in [("nauvis", true, 87), ("remote", false, 88)] {
            u.mechanics.push(UniverseMechanicEntry {
                id: MechanicId(key),
                enabled,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet(site),
                    mechanic: recipe("smelt"),
                }),
            });
        }
        u.budgets = vec![budget(resource_metric(linear))];
    })
}

#[cfg(feature = "highs")]
fn check_locked_site_plan(mode: PlanMode) {
    for preserve in [false, true] {
        for linear in [false, true] {
            let mut rt = locked_site(preserve, linear);
            mode.install(&mut rt);
            let before = rt.state().read_snapshot();
            let manual = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
            let UniverseSolveStatus::Solved { cost, .. } = manual.status else {
                panic!("{manual:?}")
            };
            close(cost, 1.);
            close(manual.report.budgets[0].value, 0.);
            let planned = rt.auto_plan_universe(PROJECT, UNIVERSE);
            if !preserve {
                let error = planned.unwrap_err();
                assert!(error.to_string().contains("外部供给列"), "{error}");
                assert_untouched(&rt, &before);
                continue;
            }
            let result = planned.unwrap();
            let UniverseSolveStatus::Solved { cost: actual, .. } = result.status else {
                panic!("{result:?}")
            };
            close(actual, cost);
            close(result.report.budgets[0].value, 0.);
            let after = rt.state().read_snapshot();
            let rows = located_rows(&after);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows.row_entity(1), located_rows(&before).row_entity(1));
            assert!(!rows.row(1).enabled);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn optimized_plan_tracks_disabled_locked_site() {
    check_locked_site_plan(PlanMode::Optimized);
}

#[cfg(feature = "highs")]
#[test]
fn physical_plan_tracks_disabled_locked_site() {
    check_locked_site_plan(PlanMode::Physical);
}

#[cfg(feature = "highs")]
#[test]
fn candidate_prices_track_disabled_locked_site() {
    let rt = locked_site(true, true);
    let before = rt.state().read_snapshot();
    let run = start(&rt, UNIVERSE.into(), true, AnalysisQuery::RecipeLoss);
    let AnalysisResult::RecipeLoss(prices) = &run.report().result else {
        panic!()
    };
    close(prices.cost, 1.);
    assert_untouched(&rt, &before);
}

#[cfg(feature = "highs")]
#[test]
fn only_the_source_at_the_receiving_site_can_cool_to_its_order() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for budgeted in [true, false] {
            for local in [false, true] {
                let mut rt = setup(LpSolver::Highs, false, true, |p| {
                    let u = p.universes_mut().next().unwrap();
                    // The 165° recipe is only available on the pressurized planet.
                    // A remote [120,200] order needs the 500° source there,
                    // even though the 165° recipe itself is never needed.
                    u.targets[1].flow.location = Location::planet("remote");
                    if local {
                        u.external_inputs[1].flow.location = Location::planet("remote");
                    }
                    if budgeted {
                        u.budgets = vec![budget(resource_metric(false))];
                    }
                });
                mode.install(&mut rt);
                let before = rt.state().read_snapshot();
                let revision = rt.state().revision();
                let result = rt.auto_plan_universe(PROJECT, UNIVERSE);
                if local {
                    let result = result.unwrap();
                    let UniverseSolveStatus::Solved { cost, .. } = result.status else {
                        panic!()
                    };
                    close(cost, 1.);
                    assert_eq!(result.report.conversion_witnesses, None);
                    assert!(
                        result
                            .report
                            .transfers
                            .iter()
                            .any(|t| t.location == Some(Location::planet("remote"))
                                && t.heat.as_ref().is_some_and(|(_, w)| *w > 0.))
                    );
                } else {
                    assert!(result.is_err());
                    assert_eq!(rt.state().revision(), revision);
                    assert_untouched(&rt, &before);
                }
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn strict_sink_cooling_delivers_the_exact_enthalpy_without_an_intermediate_device() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = setup(LpSolver::Highs, false, true, |p| {
            let heat = DualVar::FluidHeat {
                filter: "steam".into(),
            };
            let released = (500. - 165.) * 200.;
            let (local, universe) = crate::planner::paired(p);
            local.strict_sink = true;
            local.targets.push(FlowTarget {
                id: TargetId(70),
                flow: heat.clone(),
                amount: released,
            });
            universe.strict_sink = true;
            universe.targets.push(LocatedTarget {
                id: TargetId(71),
                flow: LocatedDualVar::new(Location::planet("nauvis"), heat),
                amount: released,
            });
        });
        mode.install(&mut rt);
        let f = rt.auto_plan(PROJECT, FACTORY).unwrap();
        let SolveStatus::Solved { cost, flows, .. } = f.status else {
            panic!("{f:?}")
        };
        close(cost, 1.);
        let heat = flows
            .iter()
            .find(|f| matches!(f.flow, DualVar::FluidHeat { .. }))
            .unwrap();
        close(heat.amount, 67000.);
        assert_eq!(f.report.conversion_witnesses, None);
        let u = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
        let UniverseSolveStatus::Solved { cost, flows, .. } = u.status else {
            panic!("{u:?}")
        };
        close(cost, 1.);
        let heat = flows
            .iter()
            .find(|f| matches!(f.flow.flow, DualVar::FluidHeat { .. }))
            .unwrap();
        close(heat.amount, 67000.);
        assert_eq!(u.report.conversion_witnesses, None);
    }
}

#[cfg(feature = "highs")]
#[test]
fn planned_support_replays_without_cutting_small_positive_amounts() {
    for budgeted in [false, true] {
        // Fix the incoming 500 °C volume just below demand. The deficit
        // must come from a positive but small 165 °C production activity.
        let missing = 1e-5;
        let mut rt = setup(LpSolver::Highs, false, true, |p| {
            let f = p.factories_mut().next().unwrap();
            f.targets.push(FlowTarget {
                id: TargetId(87),
                flow: f.external_inputs.pop().unwrap().flow,
                amount: missing - 1.,
            });
            let u = p.universes_mut().next().unwrap();
            u.targets.push(LocatedTarget {
                id: TargetId(88),
                flow: u.external_inputs.pop().unwrap().flow,
                amount: missing - 1.,
            });
            if budgeted {
                let (factory, universe) = crate::planner::paired(p);
                factory.budgets = vec![budget(Indicator::Machines)];
                universe.budgets = vec![budget(Indicator::Machines)];
            }
        });
        let f = rt.auto_plan(PROJECT, FACTORY).unwrap();
        assert_eq!(f.report.solver, LpSolver::Highs);
        assert_eq!(f.report.conversion_witnesses, None);
        let SolveStatus::Solved {
            cost: objective, ..
        } = f.status
        else {
            panic!("{f:?}")
        };
        close(objective, 1. + missing);
        let frame = rt.state().read_snapshot();
        let entries = ordinary(&frame);
        assert!(
            (0..entries.len())
                .any(|i| entries.factory_entry(i).unwrap().mechanic == recipe("witness"))
        );
        assert_eq!(
            entries.len(),
            f.report.plan.as_ref().unwrap().candidates_used
                + f.report.conversion_witnesses.unwrap_or_default()
        );
        close(cost(&mut rt), 1. + missing);
        let u = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
        assert_eq!(u.report.solver, LpSolver::Highs);
        assert_eq!(u.report.conversion_witnesses, None);
        let UniverseSolveStatus::Solved {
            cost: objective, ..
        } = u.status
        else {
            panic!("{u:?}")
        };
        close(objective, 1. + missing);
        let frame = rt.state().read_snapshot();
        let entries = located_rows(&frame);
        assert!((0..entries.len()).any(|i|matches!(entries.universe_entry(i).unwrap().mechanic,
            LocatedMechanic::Local(local) if local.location==Location::planet("nauvis") && local.mechanic==recipe("witness")
        )));
        assert_eq!(
            entries.len(),
            u.report.plan.as_ref().unwrap().candidates_used
                + u.report.conversion_witnesses.unwrap_or_default()
        );
        // The fixed support must remain feasible for the interior solver
        // as well. Selection above always uses the HiGHS planner.
        #[cfg(feature = "clarabel")]
        {
            rt.dispatch(AppMessage::Settings {
                project: PROJECT,
                target: None,
                action: SettingAction::replace::<settings::fields::Solver>(LpSolver::Clarabel),
            })
            .unwrap();
            close(cost(&mut rt), 1. + missing);
        }
        assert!(matches!(
            rt.solve_universe(PROJECT, UNIVERSE).unwrap().status,
            UniverseSolveStatus::Solved { .. }
        ));
    }
}
