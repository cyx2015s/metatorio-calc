//! A machine outside the material dependency cone can still be necessary.
//! Its slowest setup is the only feasible column in the cap case, and the
//! cheapest one in the other case. Its regular outputs have zero price.

use super::*;
use metatorio_core::Resource;
use metatorio_factorio_model::ExternalInput;
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_model::FlowTarget;
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use serde_json::json;

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn side_project(weight: f64, cap: Option<f64>) -> (PrototypeStore, AppDocument) {
    with_side_recipe(weight, cap, true)
}

pub(super) fn with_side_recipe(
    weight: f64,
    cap: Option<f64>,
    needs_ore: bool,
) -> (PrototypeStore, AppDocument) {
    let mut raw = json!({
        "planet": {"nauvis": {}},
        "quality":{"normal":{"level":0}},
        "item": {"gear": {"stack_size":1}, "ore": {"stack_size":1}, "surplus": {"stack_size":1}},
        "module": {"slow": {"stack_size":1, "category":"speed", "tier":1, "effect":{"speed":-0.5}}},
        "assembling-machine": {
            "main": {"crafting_speed":1, "crafting_categories":["crafting"],
                "energy_usage":"0W","energy_source":{"type":"void"},
                "collision_box":[[-0.5,-0.5],[0.5,0.5]]},
            "side": {"crafting_speed":1, "crafting_categories":["test"],
                "energy_usage":"0W","energy_source":{"type":"void"},
                "collision_box":[[-0.5,-0.5],[0.5,0.5]],
                "module_slots":1,"allowed_effects":["speed"]}
        },
        "recipe": {
            "main": {"enabled":true, "energy_required":1, "ingredients":[],
                "results":[{"type":"item","name":"gear","amount":1}]},
            "side": {"enabled":true, "category":"test", "energy_required":1, "allow_speed":true,
                "ingredients":[{"type":"item","name":"ore","amount":2}],
                "results":[{"type":"item","name":"surplus","amount":1}]}
        }
    });
    if !needs_ore {
        raw["recipe"]["side"]["ingredients"] = json!([]);
    }
    let store = PrototypeStore::load(&raw).unwrap();
    let mut doc = make_nauvis_project("gear", "normal", "normal", 1., vec![]);
    let project = &mut doc.projects[0];
    project.planning.enumerate_modules = vec![id("slow")];
    let f = project.factories_mut().next().unwrap();
    f.external_inputs = vec![ExternalInput {
        id: ExternalInputId(1),
        flow: DualVar::item(id("ore")).into(),
        penalty: 1.,
    }];
    f.budgets.push(Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "work:side".into(),
            label: "旁路".into(),
            unit: "台".into(),
            assumptions: vec![],
            terms: [Measure::Machine(id("side")), Measure::Recipe(id("side"))]
                .into_iter()
                .map(|measure| LinearTerm {
                    dimensions: Default::default(),
                    location: None,
                    measure,
                    factor: weight / 2.,
                })
                .collect(),
        })),
        min: (weight > 0.).then_some(weight),
        max: (weight < 0.).then_some(weight),
        penalty: None,
    });
    if let Some(max) = cap {
        f.budgets.push(Budget {
            metric: Indicator::Supply(Resource {
                dimensions: Default::default(),
                flow: DualVar::item(id("ore")),
                location: None,
            }),
            min: None,
            max: Some(max),
            penalty: None,
        });
    }
    (store, doc)
}

#[test]
fn side_requirement_finds_a_delayed_column_in_each_phase_with_either_sign() {
    column_generation_session(|| {
        for weight in [1., -1., 1e-13, -1e9] {
            for cap in [Some(1.5), None] {
                let (store, doc) = side_project(weight, cap);
                let run = |mode: PlanMode| {
                    let mut rt = Runtime::from_document(doc.clone()).unwrap();
                    mode.install(&mut rt);
                    rt.install_context("bench".into(), store.clone()).unwrap();
                    let solution = rt
                        .auto_plan(ProjectId(1), FactoryId(2))
                        .unwrap()
                        .into_result();
                    let SolveStatus::Solved { cost, .. } = solution.status else {
                        panic!()
                    };
                    assert!((cost - 3.).abs() < 1e-7, "{cost}");
                    assert!((solution.report.budgets[0].value / weight - 1.).abs() < 1e-8);
                    let factory = bench_factory(&rt);
                    assert_eq!(factory.len(), 2);
                    assert!(factory.rows().any(|e| {
                        let refs = e.content;
                        refs.machine == Some(&id("side"))
                            && refs.modules.unwrap().modules == [id("slow")]
                    }));
                    let plan = solution.report.plan.unwrap();
                    assert_eq!(plan.candidates, 3);
                    (
                        plan.model.columns.total,
                        matches!(
                            plan.method,
                            metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
                        ),
                    )
                };
                let full = run(PlanMode::Physical);
                let delayed = run(PlanMode::Optimized);
                // Both models contain the three process columns and the ore purchase.
                assert_eq!(
                    (full, delayed),
                    ((4, false), (4, true)),
                    "weight {weight}, cap {cap:?}"
                );
            }
        }
    });
}

#[test]
fn default_planner_prices_a_delayed_fill_with_hard_and_soft_caps() {
    use metatorio_core::mechanic::MechanicKind;
    use metatorio_factorio_engine::AutoPlanStage;
    use metatorio_factorio_model::{MechanicId, ProductionEntry};

    let (store, mut doc) = side_project(1., Some(1.5));
    doc.projects[0].settings.solver = ProjectSettings::default().solver;
    let runtime = |doc: &AppDocument| {
        let mut rt = Runtime::from_document(doc.clone()).unwrap();
        rt.install_context("bench".into(), store.clone()).unwrap();
        rt
    };
    let mut rt = runtime(&doc);
    let snapshot = |rt: &Runtime| rt.factory_snapshot(ProjectId(1), FactoryId(2)).unwrap();
    let optimized = snapshot(&rt);
    PlanMode::Physical.install(&mut rt);
    let physical = snapshot(&rt);
    let plan = |snapshot: &metatorio_runtime::FactorySnapshot| {
        let mut sizes = Vec::new();
        let (_, report) = snapshot
            .plan(|p| {
                if p.stage == AutoPlanStage::Solving {
                    sizes.push(p.variables.unwrap());
                }
            })
            .unwrap();
        assert_eq!(report.plan.model.solver, LpSolver::Highs);
        assert_eq!(report.plan.candidates_used, 2);
        assert_eq!(report.plan.candidates, 3);
        (sizes, report.plan.model.columns.total, report.plan.method)
    };

    // Same input, same solver. The seed has two bare recipes and an ore
    // source. Only pricing the slow fill makes the hard cap feasible.
    let reference = plan(&physical);
    assert_eq!(reference.1, 4);
    assert_eq!(
        reference.2,
        metatorio_factorio_engine::PlanMethod::Enumerated
    );
    // Even on another thread, the previously frozen task keeps its own
    // optimized planner while this host and its new snapshots use physical.
    let (seeds, columns, method) =
        std::thread::scope(|scope| scope.spawn(|| plan(&optimized)).join().unwrap());
    assert_eq!(seeds, [3]);
    assert_eq!(columns, 4);
    assert!(matches!(
        method,
        metatorio_factorio_engine::PlanMethod::ColumnGeneration {
            added_columns: 1,
            ..
        }
    ));
    assert_eq!(plan(&physical), reference);

    // Even with the slow fill the ore cap cannot be met. There is one
    // paid excess column, but still just three physical candidates.
    // 1 main + 1 side + 1 ore + (1 - 0.5) * 2 penalty = 4.
    let ore = &mut doc.projects[0].factories_mut().next().unwrap().budgets[1];
    ore.max = Some(0.5);
    ore.penalty = Some(2.);
    // An enabled editor draft survives publication but has no process column.
    let draft = ProductionEntry {
        id: MechanicId(75),
        mechanic: MechanicKind::Recipe.default_activity().unwrap().into(),
        ..Default::default()
    };
    doc.projects[0].planning.preserve_existing_mechanics = true;
    doc.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(draft.clone());
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = runtime(&doc);
        mode.install(&mut rt);
        let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        assert_eq!(result.report.solver, LpSolver::Highs);
        let plan = result.report.plan.as_ref().unwrap();
        assert_eq!((plan.candidates, plan.candidates_used), (3, 2));
        assert_eq!(plan.model.columns.total, 5);
        assert_eq!(bench_factory(&rt).factory_entry(0).as_ref(), Some(&draft));
        assert_eq!(
            matches!(
                plan.method,
                metatorio_factorio_engine::PlanMethod::ColumnGeneration {
                    added_columns: 1,
                    ..
                }
            ),
            mode == PlanMode::Optimized
        );
        for checked in [result, rt.solve(ProjectId(1), FactoryId(2)).unwrap()] {
            assert!((checked.report.budgets[1].charge - 1.).abs() < 1e-8);
            assert!(
                matches!(checked.into_result().status, SolveStatus::Solved { cost, mechanics, .. }
                    if (cost - 4.).abs() < 1e-8 && mechanics.len() == 2)
            );
        }
    }
}

#[test]
fn two_sided_soft_requirement_prices_delayed_work_in_physical_units() {
    column_generation_session(|| {
        // A bare side machine costs 3, a slow one costs 2. At most 0.5
        // slow machines fit within the hard ore cap, so the target of
        // one machine is unattainable even after pricing.
        for weight in [1.0_f64, -1., 1e-13, -1e-13] {
            for (price, amount, expected) in [(1.5, 0., 2.5), (2.5, 0.5, 3.25)] {
                let (store, mut doc) = side_project(weight, Some(0.5));
                let budget = &mut doc.projects[0].factories_mut().next().unwrap().budgets[0];
                budget.min = Some(weight);
                budget.max = Some(weight);
                budget.penalty = Some(price / weight.abs());
                for mode in [PlanMode::Physical, PlanMode::Optimized] {
                    let mut rt = Runtime::from_document(doc.clone()).unwrap();
                    mode.install(&mut rt);
                    rt.install_context("bench".into(), store.clone()).unwrap();
                    let plan = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
                    let stats = plan.report.plan.as_ref().unwrap();
                    assert_eq!(
                        matches!(
                            stats.method,
                            metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
                        ),
                        mode == PlanMode::Optimized,
                        "{stats:?}"
                    );
                    for result in [plan, rt.solve(ProjectId(1), FactoryId(2)).unwrap()] {
                        let usage = &result.report.budgets[0];
                        assert!((usage.value / weight - amount).abs() < 1e-8);
                        assert!((usage.excess / weight.abs() - (1. - amount)).abs() < 1e-8);
                        assert!((usage.charge - price * (1. - amount)).abs() < 1e-8);
                        assert!((result.report.budgets[1].value - amount).abs() < 1e-8);
                        assert!(
                            matches!(result.status, SolveStatus::Solved {cost, ..} if (cost-expected).abs()<1e-8)
                        );
                    }
                }
            }
        }
    });
}

#[test]
fn impossible_budget_leaves_no_partial_plan_or_history() {
    use metatorio_factorio_project::{AppMessage, BudgetEdit, ScopeAction};

    column_generation_session(|| {
        let (store, doc) = side_project(1., Some(0.75));
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = Runtime::from_document(doc.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let before = rt.state().read_snapshot().export_document();
            assert_infeasible_plan(&mut rt, ProjectId(1), FactoryId(2));

            // A side machine with a slow module needs exactly one ore/s.
            let original = &before.projects[0].factories().next().unwrap().budgets;
            let mut budgets = original.clone();
            budgets[1].max = Some(1.);
            rt.dispatch(AppMessage::edit(
                ProjectId(1),
                FactoryId(2),
                ScopeAction::SetBudgets(BudgetEdit {
                    budgets,
                    expected: Some(original.clone()),
                }),
            ))
            .unwrap();
            let result = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            assert!(
                matches!(result.status, SolveStatus::Solved { cost, .. } if (cost - 3.).abs() < 1e-8)
            );
            assert!((result.report.budgets[0].value - 1.).abs() < 1e-8);
            assert!((result.report.budgets[1].value - 1.).abs() < 1e-8);
            rt.undo().unwrap();
            rt.undo().unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), before);
        }
    });
}

#[test]
fn replacement_reenables_the_only_budget_feasible_configuration_in_one_edit() {
    column_generation_session(|| {
        let (store, doc) = side_project(1., Some(1.5));
        let mut initial = Runtime::from_document(doc).unwrap();
        initial
            .install_context("bench".into(), store.clone())
            .unwrap();
        initial.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
        let mut before = initial.state().read_snapshot().export_document();
        let project = &mut before.projects[0];
        assert!(!project.planning.preserve_existing_mechanics);
        let entries = &mut project.factories_mut().next().unwrap().mechanics;
        entries.reverse();
        let planned = entries.clone();
        entries
            .iter_mut()
            .find(|e| e.mechanic.components().references().machine == Some(&id("side")))
            .unwrap()
            .enabled = false;
        for mode in [PlanMode::Physical, PlanMode::Optimized] {
            let mut rt = Runtime::from_document(before.clone()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let revision = rt.state().revision();
            let reply = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            assert!(
                matches!(reply.status, SolveStatus::Solved {cost, ..} if (cost - 3.).abs() < 1e-7)
            );
            assert_eq!(reply.report.budgets.len(), 2);
            assert_eq!(rt.state().revision(), revision + 1);
            let factory = bench_factory(&rt);
            assert_eq!(factory.len(), planned.len());
            for (i, row) in planned.iter().enumerate() {
                assert_eq!(factory.factory_entry(i).as_ref(), Some(row));
            }
            let after = rt.state().read_snapshot().export_document();
            rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            assert_eq!(rt.state().revision(), revision + 1);
            rt.undo().unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), before);
            rt.redo().unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), after);
        }
    });
}

#[test]
fn low_level_universe_pricing_cannot_drop_independent_rows() {
    let (store, doc) = side_project(1., None);
    let id = metatorio_factorio_model::FactoryId(3);
    // With no purchase ports only the main machine can run. Two units
    // of work cost two, unless there is nowhere to put the gears.
    let solve = |min, max, strict_sink| {
        let mut doc = doc.clone();
        doc.projects[0].scopes.push(
            metatorio_factorio_project::FactoryDocument {
                discover_sites: true,
                id,
                strict_sink,
                budgets: vec![Budget {
                    metric: Indicator::Machines,
                    min,
                    max,
                    penalty: None,
                }],
                ..Default::default()
            }
            .into(),
        );
        let mut runtime = Runtime::from_document(doc).unwrap();
        runtime
            .install_context("bench".into(), store.clone())
            .unwrap();
        let snapshot = runtime.factory_snapshot(ProjectId(1), id).unwrap();
        metatorio_factorio_engine::column_gen::solve_autoplan_column_gen(
            &snapshot.factory_inputs(),
            |_, _| {},
        )
    };
    let (idle, cost, _) = solve(None, Some(0.), false).unwrap();
    assert!(idle.is_empty());
    assert_eq!(cost, 0.);
    let (running, cost, _) = solve(Some(2.), None, false).unwrap();
    assert!(!running.is_empty());
    assert!((cost - 2.).abs() < 1e-8, "{cost}");
    let failure =
        metatorio_factorio_model::Diagnostic::from(solve(Some(2.), None, true).unwrap_err());
    assert_eq!(
        failure.reason,
        Some(metatorio_solver::FailureReason::Infeasible),
        "{failure:?}"
    );
}

/// The price of a machine in the master also depends on which supply column
/// its energy lands on. Tighten that *same* shared row and compare with a
/// separately built LP on all module configurations.
#[test]
#[ignore = "release comparison against a full budgeted Space Age LP"]
fn processing_units_with_a_binding_linear_budget() {
    column_generation_session(|| {
        let store = load_real_store();
        let solve = |cap: f64, mode: PlanMode| {
            let mut doc = make_nauvis_project("processing-unit", "rare", "rare", 1., vec![]);
            doc.projects[0].factories_mut().next().unwrap().budgets = vec![Budget {
                metric: Indicator::Linear(Box::new(LinearIndicator {
                    version: 1,
                    id: "test:operating".into(),
                    label: "运行额度".into(),
                    unit: "点".into(),
                    assumptions: vec![],
                    terms: vec![
                        LinearTerm {
                            dimensions: Default::default(),
                            measure: Measure::Supply(DualVar::electricity()),
                            location: None,
                            factor: 1.,
                        },
                        LinearTerm {
                            dimensions: Default::default(),
                            measure: Measure::Recipe(IdWithQuality::new("processing-unit", "rare")),
                            location: None,
                            factor: 1.,
                        },
                    ],
                })),
                min: None,
                max: Some(cap),
                penalty: None,
            }];
            let mut rt = Runtime::from_document(doc).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let start = Instant::now();
            let solution = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            let SolveStatus::Solved { cost, .. } = solution.status else {
                panic!()
            };
            let columns = solution.report.plan.as_ref().unwrap().model.columns.total;
            let usage = &solution.report.budgets[0];
            eprintln!(
                "cap {cap} columns {columns} cost {cost} budget {usage:?} {:?}",
                start.elapsed()
            );
            assert!(usage.value <= cap + 1e-7);
            (cost, usage.value, columns)
        };
        let (baseline, unconstrained, _) = solve(1e8, PlanMode::Optimized);
        let cap = 0.9 * unconstrained;
        let (full, expected, all) = solve(cap, PlanMode::Physical);
        let (generated, actual, master) = solve(cap, PlanMode::Optimized);
        assert!(full > baseline + 1e-5 && (expected - cap).abs() < 1e-7);
        assert!((full - generated).abs() < 1e-7 * full);
        assert!((actual - cap).abs() < 1e-7);
        assert!(master < all / 2, "fell back to a full solve");
    });
}

fn epic_circuit() -> AppDocument {
    let beacon = AutoBeaconPlan {
        strategy: Default::default(),
        module_config: ModuleConfig {
            modules: vec![],
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "epic"),
                count: 8,
                share: 8.,
                modules: vec![(IdWithQuality::new("speed-module-3", "epic"), 16)],
            }],
        },
    };
    let mut base = make_nauvis_project("electronic-circuit", "epic", "epic", 1., vec![beacon]);
    let p = &mut base.projects[0];
    p.planning.alternative_count = Some(3);
    p.planning.enumerate_modules.rotate_right(1);
    p.settings.all_accessible = false;
    let local = p.factories_mut().next().unwrap();
    local.strict_source = false;
    local.external_inputs.clear();
    base
}

/// Independently enumerate the physical catalogue for the current game data.
#[test]
#[ignore = "release full enumeration of a beaconed circuit"]
fn epic_circuit_reference_matches_full_enumeration() {
    column_generation_session(|| {
        let store = load_real_store();
        let solve = |mode: PlanMode| {
            let mut rt = Runtime::from_document(epic_circuit()).unwrap();
            mode.install(&mut rt);
            rt.install_context("bench".into(), store.clone()).unwrap();
            let reply = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
            let SolveStatus::Solved {
                cost,
                ref mechanics,
                ..
            } = reply.status
            else {
                panic!()
            };
            // All deposits here are unpriced. The whole bill must be
            // accounted for by the installed production rows.
            let bill: f64 = mechanics.iter().map(|m| m.cost * m.amount).sum();
            assert!(bill > 0. && (bill - cost).abs() < 1e-7);
            (
                cost,
                reply.report.plan.as_ref().unwrap().model.columns.total,
            )
        };
        let (full, candidates) = solve(PlanMode::Physical);
        let (priced, columns) = solve(PlanMode::Optimized);
        eprintln!("epic circuit: {full} ({candidates}) vs {priced} ({columns})");
        assert!(candidates > 2 * columns);
        assert!((full - priced).abs() < 1e-7);
    });
}

/// A disjoint free demand and a shared but loose machine cap both used to
/// hide trace production in the restricted master. The cap also defeated
/// full enumeration. Check the committed document, including its inputs.
#[test]
fn an_epic_circuit_keeps_its_unit_cost_across_disparate_bounds() {
    column_generation_session(|| {
        let store = load_real_store();
        let base = epic_circuit();
        let mut reference = None;
        for (amount, shared) in [(1., false), (1e-9, false), (1e-9, true), (1e-12, true)] {
            let mut doc = base.clone();
            let f = doc.projects[0].factories_mut().next().unwrap();
            f.targets[0].amount = amount;
            let product = Resource::new(
                metatorio_core::Location::planet("nauvis"),
                DualVar::item(IdWithQuality::new("electronic-circuit", "epic")),
            );
            if shared {
                f.budgets.push(Budget {
                    metric: Indicator::Machines,
                    min: None,
                    max: Some(1e12),
                    penalty: None,
                });
            } else if amount < 1. {
                let flow = DualVar::custom("independent".into());
                f.targets.push(FlowTarget {
                    id: TargetId(999),
                    flow: flow.clone().into(),
                    amount: 1e12,
                });
                f.external_inputs.push(ExternalInput {
                    id: ExternalInputId(998),
                    flow: flow.into(),
                    penalty: 0.,
                });
            }
            let mut rt = Runtime::from_document(doc).unwrap();
            rt.install_context("bench".into(), store.clone()).unwrap();
            let reply = rt
                .auto_plan(ProjectId(1), FactoryId(2))
                .unwrap_or_else(|e| panic!("amount={amount} shared={shared}: {e:?}"))
                .into_result();
            let SolveStatus::Solved {
                cost,
                mechanics,
                flows,
            } = reply.status
            else {
                panic!(
                    "unverified trace demand {amount} shared={shared}: {:?}",
                    reply.status
                );
            };
            let delivered = flows.iter().find(|f| f.resource == product).unwrap().amount;
            assert!((delivered / amount - 1.).abs() < 1e-8);
            assert!(mechanics.iter().all(|m| m.amount >= 0.));
            for f in flows {
                if !f.resource.flow.is::<port::Entity>() && !f.resource.flow.is::<port::Pollution>()
                {
                    assert!(f.amount >= -1e-7 * amount, "{amount} {f:?}");
                }
            }
            let unit = cost / amount;
            let expected = *reference.get_or_insert(unit);
            assert!(expected.is_finite() && expected > 0.);
            assert!(
                (unit - expected).abs() < 1e-7,
                "unit cost {unit} at {amount}"
            );
        }
    });
}

#[test]
fn a_free_purchase_can_satisfy_the_entire_plan_but_cannot_escape_a_supply_budget() {
    use metatorio_core::Location;
    use metatorio_factorio_engine::SolveStatus;
    column_generation_session(|| {
        let (store, _) = side_project(1., None);
        let key = DualVar::custom("water-credit".into());
        let site = Resource::new(Location::planet("nauvis"), key.clone());
        for (cap, penalty) in [
            (None, None),
            (Some(3.), None),
            (Some(2.), None),
            (Some(2.), Some(2.)),
            (Some(2.), Some(1e-9)),
        ] {
            // A very small charge needs objective scaling across the full
            // model. It cannot be dropped merely because the source is free.
            let needs_scaling = penalty == Some(1e-9);
            let budgets = |location| {
                cap.map(|max| Budget {
                    metric: Indicator::Supply(Resource {
                        dimensions: Default::default(),
                        flow: key.clone(),
                        location,
                    }),
                    min: None,
                    max: Some(max),
                    penalty,
                })
                .into_iter()
                .collect::<Vec<_>>()
            };
            let doc:AppDocument=serde_json::from_value(json!({"projects":[{
               "id":1,"context_id":"bench","settings":{"solver":LpSolver::Highs,"all_accessible":true},
               "factories":[{"id":2,"strict_source":true,"strict_sink":false,
                    "targets":[{"id":3,"flow":key,"amount":3}],
                    "external_inputs":[{"id":4,"flow":key,"penalty":0}],
                    "budgets": budgets(None)}],
               "universes":[{"id":5,"strict_source":true,"strict_sink":false,
                    "targets":[{"id":6,"flow":site,"amount":3}],
                    "external_inputs":[{"id":7,"flow":site,"penalty":0}],
                    "budgets":budgets(site.location.clone())}]
            }]})).unwrap();
            for mode in [PlanMode::Optimized, PlanMode::Physical] {
                let mut rt = Runtime::from_document(doc.clone()).unwrap();
                mode.install(&mut rt);
                rt.install_context("bench".into(), store.clone()).unwrap();
                if cap == Some(2.) && penalty.is_none() {
                    assert_infeasible_plan(&mut rt, ProjectId(1), FactoryId(2));
                    assert_infeasible_plan(&mut rt, ProjectId(1), FactoryId(5));
                    continue;
                }
                let local = rt.auto_plan(ProjectId(1), FactoryId(2)).unwrap();
                let located = rt.auto_plan(ProjectId(1), FactoryId(5)).unwrap();
                let expected = penalty.unwrap_or(0.);
                assert!(
                    matches!(local.status,SolveStatus::Solved{cost,ref mechanics,..} if cost==expected && mechanics.is_empty())
                );
                assert!(
                    matches!(located.status,SolveStatus::Solved{cost,ref mechanics,..} if cost==expected && mechanics.is_empty())
                );
                for (report, location) in [
                    (&local.report, None),
                    (&located.report, site.location.as_ref()),
                ] {
                    let [purchase] = report.supplies.as_slice() else {
                        panic!("expected one water credit purchase: {:?}", report.supplies);
                    };
                    assert_eq!(purchase.resource.flow, key);
                    assert_eq!(purchase.resource.location.as_ref(), location);
                    assert_eq!(purchase.amount, 3.);
                    assert_eq!(purchase.cost, 0.);
                    let plan = report.plan.as_ref().unwrap();
                    assert_eq!(plan.candidates_used, 0);
                    if cap.is_some() {
                        assert_eq!(report.budgets[0].value, 3.);
                        assert_eq!(report.budgets[0].charge, expected);
                    }
                    if penalty.is_some() {
                        assert_eq!(
                            matches!(
                                plan.method,
                                metatorio_factorio_engine::PlanMethod::ColumnGeneration { .. }
                            ),
                            mode == PlanMode::Optimized && !needs_scaling
                        );
                        assert_eq!(
                            report
                                .planning_notices
                                .iter()
                                .filter(|note| note.contains("缩放"))
                                .count(),
                            usize::from(mode == PlanMode::Optimized && needs_scaling)
                        );
                    }
                }
            }
        }
    })
}
