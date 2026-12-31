//! A budget can force *two* cargoes on the same route. Both planets
//! have the same recipe, machine and purchasable item. Only A has a launch
//! service, and the platform cannot do pressure-dependent manufacturing.

use super::*;
use metatorio_core::{
    LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location,
    OrbitalCargoMechanic, RecipeMechanic,
};
use metatorio_runtime::{
    UniverseId, column_gen::solve_universe_autoplan_column_gen, universe::UniverseSolveStatus,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: UniverseId = UniverseId(2);

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn fixture() -> (PrototypeStore, AppDocument) {
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "planet":{"a":{"surface_properties":{"pressure":1}},
                  "b":{"surface_properties":{"pressure":1}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{"ore":{"weight":2000,"stack_size":1},"gear":{"weight":1000,"stack_size":1}},
        "module":{"fast":{"category":"speed","tier":1,"effect":{"speed":1},
                          "weight":1000,"stack_size":1}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "module_slots":1,"allowed_effects":["speed"],
            "energy_usage":"0W","energy_source":{"type":"void"},
            "surface_conditions":[{"property":"pressure","min":1}]
        }},
        "recipe":{"stamp":{"enabled":true,"energy_required":1,"allow_speed":true,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1}]}}
    }))
    .unwrap();

    let ore = DualVar::Item(id("ore"));
    let located = |site: &str, flow| LocatedDualVar::new(Location::planet(site), flow);
    let doc: AppDocument = serde_json::from_value(json!({
        "projects":[{"id":P,"context_id":"bench",
            "settings":{"all_accessible":true,"solver":LpSolver::Highs,
                "orbital_transport_costs":{"rocket_export_per_kg":1,"orbital_drop_per_stack":1}},
            "planning":{"enumerate_modules":[id("fast")],"preserve_existing_mechanics":false,
                        "ignore_surface_conditions":false},
            "universes":[{"id":U,"strict_source":true,"strict_sink":true,
                "budgets":[
                    {"max":5,"metric":{"linear":{
                        "version":1,"id":"stamp:capacity","label":"Press capacity","unit":"points",
                        "assumptions":[],"terms":[
                            {"location":Location::planet("a"),"measure":{"machine":id("press")},"factor":2},
                            {"location":Location::planet("b"),"measure":{"recipe":id("stamp")},"factor":1}
                        ]
                    }}},
                    {"max":1,"metric":{"supply":{"location":Location::planet("b"),"flow":ore}}}
                ],
                "targets":[{"id":3,"flow":located("b",DualVar::Item(id("gear"))),"amount":6}],
                "external_inputs":[
                    {"id":4,"flow":located("a",ore.clone()),"penalty":1},
                    {"id":5,"flow":located("b",ore.clone()),"penalty":5},
                    {"id":6,"flow":located("a",DualVar::RocketWeightCapacity),"penalty":0.001}
                ]
            }]
        }]
    })).unwrap();
    (store, doc)
}

fn near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-7, "{value} != {expected}");
}

#[test]
fn limited_imports_force_two_priced_cargoes_and_both_local_loadouts() {
    column_generation_session(|| {
        let (store, doc) = fixture();
        let runtime = || {
            let mut runtime = Runtime::from_document(doc.clone()).unwrap();
            runtime
                .install_context("bench".into(), store.clone())
                .unwrap();
            runtime
        };

        // For x gears made at A, even the fastest presses need
        // 2*x/2 + (6-x)/2 <= 5, hence x <= 4. Delivered ore costs
        // 1 + 2 (2 kg at 1/kg) + 2 (2000 g of capacity) + 1 (drop/stack) = 6.
        // A delivered gear costs 1 + 1 + 1 + 1 = 4 before press time.
        // If z ore/s travel from A, B's purchase is 6-x-z <= 1. Total
        // cost is at least 3 presses + 4x + 6z + 5(6-x-z) = 33-x+z.
        // Only x=4, z=1 attains 30. A buys 5 ore and 6000 g/s of capacity.
        let press = |site: &str| {
            LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet(site),
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    machine: id("press"),
                    recipe: id("stamp"),
                    fuel: None,
                    module_config: ModuleConfig {
                        modules: vec![id("fast")],
                        ..Default::default()
                    },
                }),
            })
        };
        let cargo = |transport, site: &str, item: &str| OrbitalCargoMechanic {
            transport,
            location: Location::planet(site),
            item: id(item),
        };
        // Mechanism, operating amount, column cost (purchases are separate).
        let expected = [
            (press("a"), 2., 1.),
            (press("b"), 1., 1.),
            (
                LocatedMechanic::Cargo(cargo(metatorio_core::Transport::RocketExport, "a", "gear")),
                4.,
                1.,
            ),
            (
                LocatedMechanic::Cargo(cargo(metatorio_core::Transport::OrbitalDrop, "b", "gear")),
                4.,
                1.,
            ),
            (
                LocatedMechanic::Cargo(cargo(metatorio_core::Transport::RocketExport, "a", "ore")),
                1.,
                2.,
            ),
            (
                LocatedMechanic::Cargo(cargo(metatorio_core::Transport::OrbitalDrop, "b", "ore")),
                1.,
                1.,
            ),
        ];

        let run = |mode: PlanMode| {
            let mut rt = runtime();
            mode.install(&mut rt);
            let plan = rt.auto_plan_universe(P, U).unwrap();
            assert_eq!(rt.state().revision(), 1);
            let rows = rt
                .state()
                .read_scope(P, AnalysisScope::Universe(U))
                .unwrap();
            assert_eq!(
                rows.budgets(),
                doc.projects[0]
                    .universes()
                    .next()
                    .unwrap()
                    .budgets
                    .as_slice()
            );
            assert_eq!(rows.len(), expected.len());
            assert_eq!(
                plan.report.plan.as_ref().unwrap().candidates_used,
                expected.len()
            );
            let UniverseSolveStatus::Solved {
                cost, mechanics, ..
            } = &plan.status
            else {
                panic!("{plan:?}")
            };
            near(*cost, 30.);
            assert_eq!(plan.report.budgets.len(), 2);
            near(plan.report.budgets[0].value, 5.);
            near(plan.report.budgets[1].value, 1.);
            assert_eq!(mechanics.len(), expected.len());
            let published: Vec<_> = (0..rows.len())
                .map(|i| rows.universe_entry(i).unwrap())
                .collect();
            for (kind, amount, unit_cost) in &expected {
                let row = published
                    .iter()
                    .find(|e| e.enabled && e.mechanic == *kind)
                    .unwrap_or_else(|| panic!("missing {kind:?}"));
                let solved = mechanics.iter().find(|m| m.mechanic == row.id).unwrap();
                assert_eq!(&solved.location, kind.location());
                near(solved.amount, *amount);
                near(solved.cost, *unit_cost);
            }
            (
                plan.report.plan.as_ref().unwrap().model.columns.total,
                plan.report.plan.as_ref().unwrap().candidates,
            )
        };
        let physical = run(PlanMode::Physical);

        let basis = runtime().universe_task(P, U).unwrap().resolve().unwrap();
        // Without cargo B can buy at most 1 ore/s. Even with cargo, the
        // empty-slot seeds need >=6 capacity points. Phase I needs delayed
        // production and transport columns before any feasible solution exists.
        let (used, cost, stats) = solve_universe_autoplan_column_gen(&basis, |_, _| {}).unwrap();
        assert!(
            stats.phase1_rounds > 0 && stats.added_columns >= 6,
            "{stats:?}"
        );

        near(cost, 30.);
        assert_eq!(used.len(), expected.len());
        assert!(
            expected.iter().all(|(m, _, _)| used.contains(m)),
            "{used:?}"
        );

        let priced = run(PlanMode::Optimized);
        assert_eq!(priced, (stats.final_cols, stats.candidate_cols));
        assert_ne!(
            priced, physical,
            "runtime used the full model for both paths"
        );
    });
}

fn located_side(weight: f64, cap: Option<f64>, needs_ore: bool) -> (PrototypeStore, AppDocument) {
    use metatorio_runtime::{
        UniverseDocument, analysis::Indicator, document::LocatedExternalInput,
    };
    let (store, mut doc) = super::budgets::with_side_recipe(weight, cap, needs_ore);
    let project = &mut doc.projects[0];
    let metatorio_runtime::StoredScope::Factory(f) = project.scopes.pop().unwrap() else {
        panic!("fixture needs a factory")
    };
    let home = Location::planet("nauvis");
    let mut budgets = f.budgets;
    for budget in &mut budgets {
        match &mut budget.metric {
            Indicator::Linear(def) => {
                for t in &mut def.terms {
                    t.location = Some(home.clone());
                }
            }
            Indicator::Supply(resource) => resource.location = Some(home.clone()),
            _ => unreachable!(),
        }
    }
    let (target, source, penalty) = if needs_ore {
        (home.clone(), DualVar::Item(id("ore")), 1.)
    } else {
        // The target can be purchased for free in space. On Nauvis the only
        // incentive to operate the side recipe is its independent lower bound.
        project
            .settings
            .orbital_transport_costs
            .item_flow_penalty_per_sec = 2.;
        (Location::Space, DualVar::Item(id("gear")), 0.)
    };
    project.scopes.push(
        UniverseDocument {
            id: U,
            strict_source: true,
            budgets,
            targets: vec![FlowTarget {
                id: TargetId(3),
                flow: LocatedDualVar::new(target.clone(), DualVar::Item(id("gear"))),
                amount: 1.,
            }],
            external_inputs: vec![LocatedExternalInput {
                id: ExternalInputId(4),
                flow: LocatedDualVar::new(target, source),
                penalty,
            }],
            ..Default::default()
        }
        .into(),
    );
    (store, doc)
}

fn installed(store: &PrototypeStore, doc: &AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    rt.install_context("bench".into(), store.clone()).unwrap();
    rt
}

fn check_side(weight: f64, cap: Option<f64>, needs_ore: bool, price: Option<f64>) {
    let (store, mut doc) = located_side(weight, cap, needs_ore);
    doc.projects[0].universes_mut().next().unwrap().budgets[0].penalty =
        price.map(|p| p / weight.abs());
    let expected = if needs_ore { 3. } else { 2. };
    let run = |mode: PlanMode| {
        let mut rt = installed(&store, &doc);
        mode.install(&mut rt);
        let plan = rt.auto_plan_universe(P, U).unwrap();
        assert!(
            matches!(&plan.status, UniverseSolveStatus::Solved{cost,..} if (*cost-expected).abs()<1e-7),
            "{plan:?}"
        );
        near(plan.report.budgets[0].value / weight, 1.);
        near(plan.report.budgets[0].charge, 0.);
        assert_eq!(
            matches!(
                plan.report.plan.as_ref().unwrap().method,
                metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
            ),
            mode == PlanMode::Optimized
        );
        if cap.is_some() {
            near(plan.report.budgets[1].value, 1.);
        }
        let rows = rt
            .state()
            .read_scope(P, AnalysisScope::Universe(U))
            .unwrap();
        assert!(rows.rows().any(|r| {
            r.location == Some(&Location::planet("nauvis"))
                && r.local().is_some_and(|m| {
                    m.machine == Some(&id("side")) && m.modules.unwrap().modules == [id("slow")]
                })
        }));
        plan.report.plan.as_ref().unwrap().model.columns.total
    };
    let full = run(PlanMode::Physical);
    let basis = installed(&store, &doc)
        .universe_task(P, U)
        .unwrap()
        .resolve()
        .unwrap();
    let (_, cost, stats) = solve_universe_autoplan_column_gen(&basis, |_, _| {}).unwrap();
    near(cost, expected);
    assert!(stats.added_columns > 0, "{stats:?}");
    assert_eq!(stats.phase1_rounds > 0, cap.is_some(), "{stats:?}");
    let priced = run(PlanMode::Optimized);
    assert_eq!(priced, stats.final_cols);
    assert_ne!(full, priced);
}

#[test]
fn located_credits_and_debits_price_delayed_work_in_both_phases() {
    column_generation_session(|| {
        for weight in [1., -1., 1e-13, -1e9] {
            for cap in [Some(1.5), None] {
                check_side(weight, cap, true, None);
            }
        }
    });
}

#[test]
fn a_budget_can_price_a_planet_with_no_nonzero_material_duals() {
    // No input, surplus output and no demand at this site. One machine
    // must run. Slowing it saves 1 in item flow charges (3 -> 2).
    column_generation_session(|| check_side(1., None, false, None));
}

#[test]
fn a_soft_limit_alone_can_price_a_planet_without_material_duals() {
    // Buying the target in space is free. Paying the entire penalty of
    // 2.5 on Nauvis beats the bare recipe (3) but not the slow setup (2).
    column_generation_session(|| {
        for weight in [1., -1., 1e-13, -1e-13] {
            check_side(weight, None, false, Some(2.5));
        }
    });
}

#[test]
fn a_soft_import_cap_changes_the_route_without_relaxing_press_capacity() {
    column_generation_session(|| {
        let (store, mut doc) = fixture();
        doc.projects[0].universes_mut().next().unwrap().budgets[1].penalty = Some(0.5);
        // Same x <= 4 and cost 33 - x + z as the hard case above.
        // Adding 0.5 * max(0,5 - x - z) makes x=4,z=0 uniquely optimal.
        // Local ore now beats shipping ore, but the gear route is required.
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = installed(&store, &doc);
            mode.install(&mut rt);
            let plan = rt.auto_plan_universe(P, U).unwrap();
            let stats = plan.report.plan.as_ref().unwrap();
            assert_eq!(
                matches!(
                    stats.method,
                    metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
                ),
                mode == PlanMode::Optimized,
                "{stats:?}"
            );
            assert_eq!(stats.candidates_used, 4);
            for result in [plan, rt.solve_universe(P, U).unwrap()] {
                near(result.report.budgets[0].value, 5.);
                near(result.report.budgets[1].value, 2.);
                near(result.report.budgets[1].charge, 0.5);
                let UniverseSolveStatus::Solved { cost, .. } = result.status else {
                    panic!("{result:?}")
                };
                near(cost, 29.5);
            }
        }
    });
}

#[test]
fn strict_sink_verification_cannot_replace_a_required_drop_with_a_free_local_source() {
    use metatorio_runtime::{
        analysis::{Budget, Indicator, Resource},
        document::LocatedExternalInput,
    };
    column_generation_session(|| {
        let (store, mut doc) = located_side(1., None, false);
        let project = &mut doc.projects[0];
        project
            .settings
            .orbital_transport_costs
            .orbital_drop_per_stack = 0.;
        let u = project.universes_mut().next().unwrap();
        let home = Location::planet("nauvis");
        u.targets[0].flow.location = home.clone();
        u.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(5),
            flow: u.targets[0].flow.clone(),
            penalty: 0.,
        });
        u.strict_sink = true;
        u.budgets = vec![Budget {
            metric: Indicator::Supply(Resource {
                location: Some(Location::Space),
                flow: DualVar::Item(id("gear")),
            }),
            min: Some(1.),
            max: None,
            penalty: None,
        }];
        let drop = LocatedMechanic::Cargo(OrbitalCargoMechanic {
            transport: metatorio_core::Transport::OrbitalDrop,
            location: home,
            item: id("gear"),
        });
        let basis = installed(&store, &doc)
            .universe_task(P, U)
            .unwrap()
            .resolve()
            .unwrap();
        let (used, cost, stats) = solve_universe_autoplan_column_gen(&basis, |_, _| {}).unwrap();
        near(cost, 0.);
        assert_eq!(used, vec![drop.clone()]);
        let run = |mode: PlanMode| {
            let mut rt = installed(&store, &doc);
            mode.install(&mut rt);
            let plan = rt.auto_plan_universe(P, U).unwrap();
            near(plan.report.budgets[0].value, 1.);
            assert!(matches!(
                plan.status,
                UniverseSolveStatus::Solved { cost: 0., .. }
            ));
            let rows = rt
                .state()
                .read_scope(P, AnalysisScope::Universe(U))
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows.universe_entry(0).unwrap().mechanic, drop);
            plan.report.plan.as_ref().unwrap().model.columns.total
        };
        run(PlanMode::Physical);
        assert_eq!(run(PlanMode::Optimized), stats.final_cols);
    });
}

#[test]
fn a_soft_cap_keeps_pricing_but_tiny_deferred_prices_require_the_full_objective() {
    column_generation_session(|| {
        for soft in [false, true] {
            let (store, mut doc) = located_side(1., Some(if soft { 0.5 } else { 1.5 }), true);
            let project = &mut doc.projects[0];
            if soft {
                project.universes_mut().next().unwrap().budgets[1].penalty = Some(2.);
            } else {
                project
                    .settings
                    .orbital_transport_costs
                    .orbital_drop_per_stack = 1e-12;
            }
            let basis = installed(&store, &doc)
                .universe_task(P, U)
                .unwrap()
                .resolve()
                .unwrap();
            let priced = if soft {
                let (_, cost, stats) =
                    solve_universe_autoplan_column_gen(&basis, |_, _| {}).unwrap();
                near(cost, 4.);
                assert!(stats.added_columns > 0, "{stats:?}");
                Some(stats.candidate_cols)
            } else {
                let rejected = solve_universe_autoplan_column_gen(&basis, |_, _| {
                    panic!("must reject before solving")
                })
                .unwrap_err();
                let diagnostic = metatorio_runtime::Diagnostic::from(rejected);
                assert_eq!(
                    diagnostic.reason,
                    Some(metatorio_runtime::solve::FailureReason::UnsupportedModel),
                    "{diagnostic:?}"
                );
                None
            };

            let run = |mode: PlanMode| {
                let mut rt = installed(&store, &doc);
                mode.install(&mut rt);
                let plan = rt.auto_plan_universe(P, U).unwrap();
                let UniverseSolveStatus::Solved { cost, .. } = plan.status else {
                    panic!("{plan:?}")
                };
                near(cost, if soft { 4. } else { 3. });
                near(plan.report.budgets[1].value, 1.);
                near(plan.report.budgets[1].charge, if soft { 1. } else { 0. });
                assert_eq!(
                    matches!(
                        plan.report.plan.as_ref().unwrap().method,
                        metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
                    ),
                    soft && mode == PlanMode::Optimized
                );
                let reason = if soft { "预算" } else { "缩放" };
                assert_eq!(
                    plan.report
                        .planning_notices
                        .iter()
                        .filter(|note| note.contains(reason))
                        .count(),
                    usize::from(!soft && mode == PlanMode::Optimized),
                    "{:?}",
                    plan.report.planning_notices
                );
                plan.report.plan.as_ref().unwrap().candidates
            };
            let full = run(PlanMode::Physical);
            assert_eq!(run(PlanMode::Optimized), priced.unwrap_or(full));
        }
    });
}

#[test]
fn located_pricing_requires_explicit_valid_origins_and_keeps_expression_only_targets() {
    use metatorio_runtime::analysis::Indicator;
    let (store, mut doc) = located_side(1., Some(1.5), true);
    let u = doc.projects[0].universes_mut().next().unwrap();
    let target = u.targets.pop().unwrap();
    u.target_expressions.push(
        serde_json::from_value(json!({
            "id":5,"constant":1,"terms":[{"id":6,"flow":target.flow,"coefficient":1}]
        }))
        .unwrap(),
    );
    let input = installed(&store, &doc)
        .universe_task(P, U)
        .unwrap()
        .resolve()
        .unwrap();
    assert!(input.frame().targets.is_empty());
    assert_eq!(input.frame().target_expressions.len(), 1);
    let (_, cost, stats) = solve_universe_autoplan_column_gen(&input, |_, _| {}).unwrap();
    near(cost, 3.);
    assert!(stats.added_columns > 0);
    // A missing origin is a structural error, rejected even before a World
    // exists. An explicit but unknown planet needs the snapshot's catalog.
    let Indicator::Linear(metric) =
        &mut doc.projects[0].universes_mut().next().unwrap().budgets[0].metric
    else {
        unreachable!()
    };
    metric.terms[0].location = Some(Location::planet("missing"));
    let malformed = installed(&store, &doc)
        .universe_snapshot_inputs(P, U)
        .unwrap();
    let error = solve_universe_autoplan_column_gen(&malformed, |_, _| {
        panic!("an invalid origin cannot enter pricing")
    })
    .unwrap_err();
    let invalid = metatorio_runtime::Diagnostic::from(error);
    assert!(invalid.reason.is_none(), "{invalid:?}");
    assert!(invalid.message.contains("missing"), "{invalid:?}");
    let Indicator::Linear(metric) =
        &mut doc.projects[0].universes_mut().next().unwrap().budgets[0].metric
    else {
        unreachable!()
    };
    metric.terms[0].location = None;
    let error = Runtime::from_document(doc)
        .err()
        .expect("a located term requires an origin");
    assert!(error.to_string().contains("地点"), "{error}");
}
