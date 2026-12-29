#[cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;
#[cfg(feature = "highs")]
use planner::PlanMode;

use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic,
    Location, RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::*,
    document::LocatedExternalInput,
    state::read::{ReadScope, ReadSnapshot},
    *,
};
use serde_json::json;

#[path = "factory_analysis/linear.rs"]
mod linear;
#[cfg(feature = "highs")]
#[path = "factory_analysis/quote_rows.rs"]
mod quote_rows;
#[path = "factory_analysis/references.rs"]
mod references;
#[path = "factory_analysis/support.rs"]
mod support;
#[path = "factory_analysis/trades.rs"]
mod trades;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: UniverseId = UniverseId(3);

fn ordinary(frame: &ReadSnapshot) -> ReadScope<'_> {
    frame
        .scope(PROJECT, AnalysisScope::Factory(FACTORY))
        .unwrap()
}

fn located_rows(frame: &ReadSnapshot) -> ReadScope<'_> {
    frame
        .scope(PROJECT, AnalysisScope::Universe(UNIVERSE))
        .unwrap()
}

// Undo advances the session. Compare all persisted fields, including other
// scopes, without expecting their live handles or revisions to rewind.
fn assert_saved_state(rt: &Runtime, expected: &ReadSnapshot) {
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        expected.export_document()
    );
}

fn assert_untouched(rt: &Runtime, expected: &ReadSnapshot) {
    assert!(expected.is_current(rt.state()));
    assert_saved_state(rt, expected);
}
fn id(s: &str) -> IdWithQuality {
    IdWithQuality::new(s, "normal")
}
fn item(s: &str) -> DualVar {
    DualVar::Item(id(s))
}
fn supply(location: Option<Location>) -> Indicator {
    Indicator::Supply(Resource {
        flow: item("ore"),
        location,
    })
}
fn cap(value: f64) -> Budget {
    Budget {
        metric: supply(None),
        min: None,
        max: Some(value),
        penalty: None,
    }
}
fn frontier(x: Indicator, budgets: Vec<Budget>) -> AnalysisQuery {
    AnalysisQuery::Frontier {
        x,
        y: Indicator::Cost,
        budgets,
        budget: 24,
        tolerance: 1e-6,
    }
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}
fn fixture_items() -> serde_json::Value {
    json!({"ore":{},"copper":{},"gear":{},"exotic":{}})
}
fn fixture() -> Runtime {
    fixture_with_items(fixture_items())
}
fn fixture_with_items(items: serde_json::Value) -> Runtime {
    fixture_with_budgets(items, vec![])
}
fn fixture_with_budgets(items: serde_json::Value, budgets: Vec<Budget>) -> Runtime {
    // Both routes use both inputs so their purchase prices are pinned even when lean is idle.
    let store=PrototypeStore::load(&json!({
        "item":items,
        "planet":{"nauvis":{}},
        "assembling-machine":{"assembler":{"crafting_speed":1,"crafting_categories":["crafting"],"energy_usage":"0J","energy_source":{"type":"void"}}},
        "recipe":{
            "unknown":{"enabled":true,"energy_required":1,"ingredients":[{"type":"item","name":"exotic","amount":1}],"results":[{"type":"item","name":"gear","amount":1}]},
            "cheap":{"enabled":true,"energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":2},{"type":"item","name":"copper","amount":1}],"results":[{"type":"item","name":"gear","amount":1}]},
            "lean":{"enabled":true,"energy_required":1,"ingredients":[{"type":"item","name":"ore","amount":1},{"type":"item","name":"copper","amount":5}],"results":[{"type":"item","name":"gear","amount":1}]}
        }
    })).unwrap();
    let mechanics = ["cheap", "lean"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| MechanicEntry {
            id: MechanicId(10 + i as u64),
            enabled: true,
            mechanic: LocalActivity::recipe(RecipeMechanic {
                recipe: id(name),
                machine: id("assembler"),
                module_config: Default::default(),
                fuel: None,
            }),
        })
        .collect::<Vec<_>>();
    let inputs = ["ore", "copper"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| ExternalInput {
            id: ExternalInputId(20 + i as u64),
            flow: item(name),
            penalty: 3.,
        })
        .collect::<Vec<_>>();
    let located = |flow| LocatedDualVar::new(Location::planet("nauvis"), flow);
    let universe = UniverseDocument {
        budgets: budgets.clone(),
        id: UNIVERSE,
        strict_source: true,
        targets: vec![LocatedTarget {
            id: TargetId(40),
            flow: located(item("gear")),
            amount: 1.,
        }],
        mechanics: mechanics
            .iter()
            .map(|m| UniverseMechanicEntry {
                id: MechanicId(50 + m.id.0),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: Location::planet("nauvis"),
                    mechanic: m.mechanic.clone(),
                }),
            })
            .collect(),
        external_inputs: inputs
            .iter()
            .map(|i| LocatedExternalInput {
                id: ExternalInputId(i.id.0 + 50),
                flow: located(i.flow.clone()),
                penalty: i.penalty,
            })
            .collect(),
        ..Default::default()
    };
    let factory = FactoryDocument {
        budgets,
        id: FACTORY,
        strict_source: true,
        mechanics: mechanics.into(),
        external_inputs: inputs,
        targets: vec![FlowTarget {
            id: TargetId(30),
            flow: item("gear"),
            amount: 1.,
        }],
        ..Default::default()
    };
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            id: PROJECT,
            settings: ProjectSettings {
                all_accessible: true,
                ..Default::default()
            },
            context_id: Some("ctx".into()),
            factories: vec![factory],
            universes: vec![universe],
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    runtime.install_context("ctx".into(), store).unwrap();
    runtime
}
fn start(
    runtime: &Runtime,
    scope: AnalysisScope,
    candidates: bool,
    query: AnalysisQuery,
) -> AnalysisRun {
    runtime
        .analysis_task(PROJECT, scope)
        .unwrap()
        .resolve()
        .unwrap()
        .analyze_run(candidates, query, |_, _| {})
        .unwrap()
}

fn snapshot(runtime: &Runtime) -> AnalysisSnapshot {
    runtime
        .analysis_snapshot(PROJECT, AnalysisScope::Factory(FACTORY))
        .unwrap()
}
fn prices(runtime: &Runtime) -> PriceReport {
    let p = snapshot(runtime)
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(p) = p.result else {
        panic!()
    };
    p
}
fn save(runtime: &mut Runtime, budgets: Vec<Budget>) {
    runtime
        .dispatch(AppMessage::edit(
            PROJECT,
            FACTORY,
            ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
                expected: None,
                budgets,
            }),
        ))
        .unwrap();
}
fn cost(runtime: &mut Runtime) -> f64 {
    let solved = runtime.solve_factory(PROJECT, FACTORY).unwrap();
    let SolveStatus::Solved { cost, .. } = solved.status else {
        panic!("{solved:?}")
    };
    cost
}

#[test]
fn reduced_cost_uses_the_current_budget_and_includes_soft_penalties() {
    let mut rt = fixture();
    let p = prices(&rt);
    close(cost(&mut rt), p.cost);
    close(p.dual_cost, p.cost);
    close(p.target_prices[0].price, p.cost);
    let lean = p.recipes.iter().find(|r| r.recipe.id == "lean").unwrap();
    assert_eq!(lean.status, RecipeStatus::Loss);
    close(lean.reduced_cost.unwrap(), 9.);
    close(lean.loss.unwrap(), 9. / (lean.cost + 18.));
    close(lean.outputs, p.cost);
    close(lean.inputs, 18.);
    save(&mut rt, vec![cap(1.5)]);
    let constrained = prices(&rt);
    close(constrained.cost, p.cost + 4.5);
    close(constrained.budgets[0].max_price.unwrap(), -9.);
    for row in constrained.recipes {
        close(row.amount, 0.5);
        close(row.reduced_cost.unwrap(), 0.);
    }
    save(
        &mut rt,
        vec![
            Budget {
                metric: Indicator::Cost,
                max: Some(p.cost + 1.),
                ..cap(0.)
            },
            Budget {
                min: Some(1.),
                penalty: Some(1.),
                ..cap(1.5)
            },
        ],
    );
    let soft = prices(&rt);
    close(soft.cost, p.cost + 0.5);
    close(cost(&mut rt), soft.cost);
    let diagnostics = rt.solve_factory(PROJECT, FACTORY).unwrap().report;
    close(diagnostics.budgets[1].value, 2.);
    close(diagnostics.budgets[1].charge, 0.5);
    close(soft.budgets[0].max_price.unwrap(), 0.);
    close(soft.budgets[1].min_price.unwrap(), 0.);
    close(soft.budgets[1].max_price.unwrap(), -1.);
    close(soft.budgets[1].usage.excess, 0.5);
    close(soft.budgets[1].usage.charge, 0.5);
    let lean = soft.recipes.iter().find(|r| r.recipe.id == "lean").unwrap();
    // The cap prices the purchase column. Its marginal cost is already
    // included in the ore balance, not charged directly to the recipe again.
    close(lean.budget_cost, 0.);
    close(lean.inputs, 19.);
    close(
        soft.prices
            .iter()
            .find(|v| v.resource.flow == item("ore"))
            .unwrap()
            .price,
        4.,
    );
    close(lean.reduced_cost.unwrap(), 8.);
    close(soft.max_complementarity, 0.);
    save(
        &mut rt,
        vec![Budget {
            metric: Indicator::Machines,
            penalty: Some(2.),
            ..cap(0.5)
        }],
    );
    let equipment = prices(&rt);
    close(equipment.budgets[0].max_price.unwrap(), -2.);
    for row in equipment.recipes {
        close(row.budget_cost, 2.);
    }
}

#[test]
fn frontier_caps_are_persistent_undoable_and_bound_to_the_input_snapshot() {
    let mut rt = fixture();
    let before = rt.state().read_snapshot();
    let query = frontier(supply(None), vec![cap(1.8)]);
    let run = start(&rt, AnalysisScope::Factory(FACTORY), false, query);
    let report = run.report();
    let AnalysisResult::Frontier(f) = &report.result else {
        panic!()
    };
    assert_eq!(f.points.len(), 2);
    close(f.points[0].x, 1.);
    close(f.points[1].x, 1.8);
    close(f.points[1].exchange.unwrap(), 9.);
    assert_untouched(&rt, &before);
    assert!(run.apply(&mut rt, 2).is_err());
    assert!(run.apply(&mut rt, 0).unwrap().changed);
    let frame = rt.state().read_snapshot();
    close(cost(&mut rt), f.points[0].y);
    assert_eq!(ordinary(&frame).budgets(), &[cap(1.)]);
    let applied = frame.export_document();
    assert!(run.apply(&mut rt, 1).is_err());
    let restored: AppDocument =
        serde_json::from_str(&serde_json::to_string(&applied).unwrap()).unwrap();
    assert_eq!(restored, applied);
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &before);
    rt.dispatch(AppMessage::History(HistoryAction::Redo))
        .unwrap();
    assert_saved_state(&rt, &frame);
    close(cost(&mut rt), f.points[0].y);
}

#[cfg(feature = "highs")]
#[test]
fn auto_candidates_are_not_written_until_confirmation() {
    let mut rt = fixture();
    rt.solve_snapshot_inputs(PROJECT, FACTORY)
        .unwrap()
        .publish(&mut rt, vec![])
        .unwrap();
    let before = rt.state().read_snapshot();
    let query = frontier(supply(None), vec![]);
    let run = start(&rt, AnalysisScope::Factory(FACTORY), true, query);
    let report = run.report();
    let AnalysisResult::Frontier(f) = &report.result else {
        panic!()
    };
    assert_eq!(f.points.len(), 2);
    assert_untouched(&rt, &before);
    run.apply(&mut rt, 0).unwrap();
    assert_eq!(ordinary(&rt.state().read_snapshot()).len(), 1);
    close(cost(&mut rt), f.points[0].cost);
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &before);
}

#[test]
fn located_resource_prices_and_caps_do_not_leak_across_locations() {
    let mut rt = fixture();
    let scope = AnalysisScope::Universe(UNIVERSE);
    let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
    assert!(
        s.analyze(
            false,
            &frontier(supply(Some(Location::Space)), vec![]),
            |_, _| {}
        )
        .is_err()
    );
    let q = frontier(supply(Some(Location::planet("nauvis"))), vec![]);
    let run = start(&rt, scope, false, q);
    let report = run.report();
    let AnalysisResult::Frontier(f) = &report.result else {
        panic!()
    };
    assert_eq!(f.points.len(), 2);
    let original = rt.state().read_snapshot();
    run.apply(&mut rt, 0).unwrap();
    let new = rt.analysis_snapshot(PROJECT, scope).unwrap();
    let p = new
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(p) = p.result else {
        panic!()
    };
    close(p.cost, f.points[0].cost);
    assert!(
        p.recipes
            .iter()
            .all(|r| r.location == Some(Location::planet("nauvis")))
    );
    assert_eq!(
        rt.state()
            .read_snapshot()
            .export_project(PROJECT)
            .unwrap()
            .factories,
        original.export_project(PROJECT).unwrap().factories
    );
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &original);
}

#[test]
fn invalid_or_infeasible_previews_leave_document_untouched() {
    let rt = fixture();
    let s = snapshot(&rt);
    let before = rt.state().read_snapshot();
    for request in [
        frontier(Indicator::Cost, vec![]),
        frontier(supply(None), vec![cap(0.9)]),
        frontier(
            Indicator::Power,
            vec![Budget {
                min: Some(5.),
                ..cap(1.)
            }],
        ),
        frontier(
            Indicator::Power,
            vec![Budget {
                penalty: Some(0.),
                ..cap(1.)
            }],
        ),
    ] {
        assert!(s.analyze(false, &request, |_, _| {}).is_err());
    }
    let conflict = frontier(
        supply(None),
        vec![
            cap(1.5),
            Budget {
                min: Some(2.),
                ..cap(3.)
            },
        ],
    );
    let error = s
        .analyze(false, &conflict, |_, _| {})
        .unwrap_err()
        .to_string();
    assert!(error.contains("预算 2") && error.contains("预算 1"));
    assert_untouched(&rt, &before);
}

#[test]
fn invalid_budget_edits_are_rejected_before_history_or_document_changes() {
    let mut rt = fixture();
    let before = rt.state().read_snapshot();
    let revision = rt.state().revision();
    for budgets in [
        vec![
            cap(1.),
            Budget {
                min: Some(2.),
                ..cap(3.)
            },
        ],
        vec![Budget {
            metric: supply(Some(Location::Space)),
            ..cap(4.)
        }],
        vec![Budget {
            metric: Indicator::Machine(id("no-such-machine")),
            ..cap(5.)
        }],
        vec![Budget {
            metric: Indicator::Pollution("".into()),
            ..cap(7.)
        }],
    ] {
        assert!(
            rt.dispatch(AppMessage::edit(
                PROJECT,
                FACTORY,
                ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
                    expected: None,
                    budgets,
                })
            ))
            .is_err()
        );
    }
    for metric in [
        supply(None),
        supply(Some(Location::planet("no-such-planet"))),
    ] {
        assert!(
            rt.dispatch(AppMessage::edit(
                PROJECT,
                UNIVERSE,
                ScopeAction::SetBudgets(metatorio_runtime::BudgetEdit {
                    expected: None,
                    budgets: vec![Budget { metric, ..cap(2.) }],
                })
            ))
            .is_err()
        );
    }
    assert_untouched(&rt, &before);
    assert_eq!(rt.state().revision(), revision);
}

#[cfg(feature = "highs")]
#[test]
fn new_recipe_columns_use_the_current_dual_and_never_assume_unknown_inputs_are_free() {
    let mut rt = fixture();
    let lean = ordinary(&rt.state().read_snapshot())
        .factory_entry(1)
        .unwrap()
        .mechanic;
    rt.solve_snapshot_inputs(PROJECT, FACTORY)
        .unwrap()
        .publish(&mut rt, vec![lean])
        .unwrap();
    save(
        &mut rt,
        vec![Budget {
            metric: Indicator::Machines,
            penalty: Some(2.),
            ..cap(0.5)
        }],
    );
    let before = rt.state().read_snapshot();
    let s = snapshot(&rt);
    let current = prices(&rt);
    let report = s
        .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
        .unwrap();
    assert!(
        s.analyze(true, &AnalysisQuery::RecipeQuotes, |_, _| {})
            .is_err()
    );
    let AnalysisResult::RecipeLoss(q) = report.result else {
        panic!()
    };
    assert!(q.quotes);
    assert_eq!(q.recipes.len(), 2);
    close(q.cost, current.cost);
    close(q.target_prices[0].price, current.target_prices[0].price);
    let cheap = q.recipes.iter().find(|r| r.recipe.id == "cheap").unwrap();
    assert_eq!(cheap.status, RecipeStatus::Opportunity);
    close(cheap.budget_cost, 2.);
    close(cheap.reduced_cost.unwrap(), -9.);
    let unknown = q.recipes.iter().find(|r| r.recipe.id == "unknown").unwrap();
    assert_eq!(unknown.status, RecipeStatus::MissingPrice);
    assert_eq!(unknown.reduced_cost, None);
    assert_eq!(unknown.loss, None);
    assert!(
        unknown
            .terms
            .iter()
            .any(|t| t.resource.flow == item("exotic") && t.price.is_none() && t.missing)
    );
    let full = s
        .analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(full) = full.result else {
        panic!()
    };
    close(full.cost, current.cost - 9.);
    assert!(!full.quotes);
    assert!(
        full.recipes
            .iter()
            .any(|r| r.recipe.id == "cheap" && r.status == RecipeStatus::Used)
    );
    assert_untouched(&rt, &before);
}

#[cfg(feature = "highs")]
#[test]
fn quotes_never_borrow_a_price_from_another_location() {
    let mut rt = fixture();
    let current = located_rows(&rt.state().read_snapshot())
        .universe_entry(1)
        .unwrap()
        .mechanic;
    rt.universe_snapshot_inputs(PROJECT, UNIVERSE)
        .unwrap()
        .publish(&mut rt, vec![current])
        .unwrap();
    let before = rt.state().read_snapshot();
    let s = rt
        .analysis_snapshot(PROJECT, AnalysisScope::Universe(UNIVERSE))
        .unwrap();
    let report = s
        .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(q) = report.result else {
        panic!()
    };
    let local = q
        .recipes
        .iter()
        .find(|r| r.recipe.id == "cheap" && r.location == Some(Location::planet("nauvis")))
        .unwrap();
    assert_eq!(local.status, RecipeStatus::Opportunity);
    close(local.reduced_cost.unwrap(), -9.);
    let space = q
        .recipes
        .iter()
        .find(|r| r.recipe.id == "cheap" && r.location == Some(Location::Space))
        .unwrap();
    assert_eq!(space.status, RecipeStatus::MissingPrice);
    assert!(space.reduced_cost.is_none());
    assert_untouched(&rt, &before);
}

#[cfg(feature = "highs")]
#[test]
fn indexed_quotes_match_full_column_valuation_and_reject_replaced_inputs() {
    let mut rt = fixture();
    let lean = ordinary(&rt.state().read_snapshot())
        .factory_entry(1)
        .unwrap()
        .mechanic;
    rt.solve_snapshot_inputs(PROJECT, FACTORY)
        .unwrap()
        .publish(&mut rt, vec![lean])
        .unwrap();
    let current = located_rows(&rt.state().read_snapshot())
        .universe_entry(1)
        .unwrap()
        .mechanic;
    rt.universe_snapshot_inputs(PROJECT, UNIVERSE)
        .unwrap()
        .publish(&mut rt, vec![current])
        .unwrap();
    save(
        &mut rt,
        vec![Budget {
            metric: Indicator::Machines,
            penalty: Some(2.),
            ..cap(0.5)
        }],
    );

    for scope in [
        AnalysisScope::Factory(FACTORY),
        AnalysisScope::Universe(UNIVERSE),
    ] {
        let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
        let full = s
            .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
            .unwrap();
        let book = s.recipe_quotes(|_, _| {}).unwrap();
        assert!(book.current(&rt));
        let AnalysisResult::RecipeLoss(expected) = full.result else {
            panic!()
        };
        assert!(!expected.recipes.is_empty());
        let mut rows = vec![];
        for offset in 0..=expected.recipes.len() {
            let page = book.page(offset, 1, None).unwrap();
            assert_eq!(page.revision, full.revision);
            assert_eq!(page.planning_notices, full.planning_notices);
            let AnalysisResult::RecipeLoss(q) = page.result else {
                panic!()
            };
            let w = q.quote_window.unwrap();
            assert_eq!(
                (w.offset, w.limit, w.total),
                (offset, 1, expected.recipes.len())
            );
            assert!(q.quotes);
            close(q.cost, expected.cost);
            assert_eq!(
                q.recipes.len(),
                usize::from(offset < expected.recipes.len())
            );
            rows.extend(q.recipes);
        }
        assert_eq!(
            serde_json::to_value(&rows).unwrap(),
            serde_json::to_value(&expected.recipes).unwrap()
        );
        let sites = match scope {
            AnalysisScope::Factory(_) => vec![None],
            AnalysisScope::Universe(_) => {
                vec![Some(Location::planet("nauvis")), Some(Location::Space)]
            }
        };
        for (filter, n) in [("che", sites.len()), ("absent", 0)] {
            let q = book.page(0, 2, Some(filter)).unwrap();
            let AnalysisResult::RecipeLoss(q) = q.result else {
                panic!()
            };
            assert_eq!(q.quote_window.unwrap().total, n);
            assert_eq!(q.recipes.len(), n);
            if n != 0 {
                let old = rows
                    .iter()
                    .filter(|x| x.recipe.id == "cheap")
                    .collect::<Vec<_>>();
                assert_eq!(
                    old.iter().map(|r| r.location.clone()).collect::<Vec<_>>(),
                    sites
                );
                assert_eq!(
                    serde_json::to_value(&q.recipes).unwrap(),
                    serde_json::to_value(old).unwrap()
                );
            }
        }
    }
    let book = snapshot(&rt).recipe_quotes(|_, _| {}).unwrap();
    save(&mut rt, vec![]);
    assert!(!book.current(&rt));
}

#[cfg(feature = "highs")]
#[test]
fn a_detached_frontier_cannot_replace_columns_or_redirect_the_commit() {
    let mut rt = fixture();
    let scope = AnalysisScope::Factory(FACTORY);
    let before = rt.state().read_snapshot();
    let run = start(&rt, scope, true, frontier(Indicator::Machines, vec![]));
    let mut detached = run.report().clone();
    let AnalysisResult::Frontier(frontier) = &mut detached.result else {
        panic!()
    };
    assert!(!frontier.points[0].mechanics.is_empty());
    frontier.points[0].mechanics.clear();
    frontier.points[0].x = 0.;

    // The old apply API accepted this factory's result on the universe
    // snapshot and silently dropped all ordinary rows. Neither the receiving
    // scope nor the columns can be provided by the caller now.
    let commit = run.prepare_point(0, Some(vec![cap(9.)])).unwrap();
    assert_eq!(
        Diagnostic::from(commit(&mut rt).unwrap_err()).code,
        "stale-budgets"
    );
    assert_untouched(&rt, &before);
    let result = run.apply(&mut rt, 0).unwrap();
    assert!(result.changed);
    assert!(result.commands.contains(&RuntimeCommand::Recompute {
        project: PROJECT,
        target: FACTORY.into()
    }));
    let next = rt.state().read_snapshot();
    assert!(!ordinary(&next).is_empty());
    assert!(ordinary(&next).budgets()[0].max.unwrap() > 0.);
    assert_eq!(
        located_rows(&next).solve_version(),
        located_rows(&before).solve_version()
    );
    assert_eq!(
        next.export_project(PROJECT).unwrap().universes,
        before.export_project(PROJECT).unwrap().universes
    );
    rt.undo().unwrap();
    assert_saved_state(&rt, &before);
    assert!(run.apply(&mut rt, 0).is_err());
}

#[test]
fn a_failed_observation_pass_does_not_leave_a_partially_annotated_run() {
    let rt = fixture();
    let mut run = start(
        &rt,
        AnalysisScope::Factory(FACTORY),
        false,
        frontier(supply(None), vec![]),
    );
    let saved = serde_json::to_value(run.report()).unwrap();
    let mut count = 0;
    let result = run.inspect_points(|snapshot, candidates, _| {
        assert!(matches!(snapshot,AnalysisSnapshot::Factory(f) if f.frame().id == FACTORY));
        assert!(!candidates);
        count += 1;
        if count == 2 {
            return Err("stop".into());
        }
        Ok(vec![PlanInspection {
            id: "demo".into(),
            title: "demo".into(),
            facts: vec![],
            notes: vec![],
        }])
    });
    assert_eq!(result.unwrap_err(), "stop");
    assert_eq!(serde_json::to_value(run.report()).unwrap(), saved);
}
