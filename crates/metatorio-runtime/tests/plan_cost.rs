//! Child of scripts/measure-plans.py. Import the complete workspace and
//! measure its sole universe with one provider per process. Read-only files.
#![cfg(all(
    feature = "highs",
    target_pointer_width = "64",
    any(windows, target_os = "linux")
))]

#[path = "support/plan_meter.rs"]
mod meter;
#[path = "support/planner.rs"]
mod planner;

use metatorio_core::{AIndexMap, DualVar, LocatedDualVar};
use metatorio_data::dump::Source;
use metatorio_runtime::{
    LpSolver, ProjectId, ProjectImport, Runtime, UniverseDocument, UniverseId, UniverseSolveResult,
    UniverseSolveStatus, analysis::AnalysisScope,
};
use meter::measure;
use planner::PlanMode;
use serde_json::{Value, json};
use std::env;
use std::time::Instant;

fn selection(rt: &Runtime, context: &str) -> (ProjectId, UniverseId) {
    let view = rt.state().read_snapshot();
    let mut selected = None;
    for (project, _) in view.projects() {
        for (scope, _) in view.scopes(project) {
            if let AnalysisScope::Universe(id) = scope {
                assert!(
                    selected.replace((project, id)).is_none(),
                    "expected exactly one universe across all projects"
                );
            }
        }
    }
    let (project, id) = selected.expect("no universe in workspace");
    if let Some(binding) = view.project_context(project).unwrap() {
        assert_eq!(binding, context, "file requires a different catalog");
    }
    (project, id)
}

// The audit uses published activity totals (including conversions) and the
// actual positive boundary trades. Target equations replace material rows.
// Keep the summands so the driver and offline readers can recompute each
// residual, including direct orders split across several document rows.
fn ledger(rt: &Runtime, result: &UniverseSolveResult, doc: &UniverseDocument) -> Value {
    let UniverseSolveStatus::Solved {
        cost,
        mechanics,
        flows,
    } = &result.status
    else {
        panic!("universe replay failed: {:?}", result.status);
    };
    let report = &result.report;
    assert_eq!(report.solver, LpSolver::Highs);
    assert!(doc.strict_source, "planner omitted strict supply");
    assert_eq!(report.budgets.len(), doc.budgets.len());

    #[derive(Default)]
    struct Row {
        physical: f64,
        bought: f64,
        sold: f64,
        demand: Vec<f64>,
        expression: bool,
        terms: Vec<f64>,
    }
    let mut rows = AIndexMap::<LocatedDualVar, Row>::default();
    for flow in flows {
        assert!(
            rows.insert(
                flow.flow.clone(),
                Row {
                    physical: flow.amount,
                    ..Default::default()
                }
            )
            .is_none()
        );
    }
    for (supply, trades) in [(true, &report.supplies), (false, &report.disposals)] {
        for trade in trades {
            let r = &trade.resource;
            let port = match &r.flow {
                DualVar::Heat if supply => DualVar::HeatSupply,
                x => x.clone(),
            };
            let key = LocatedDualVar::new(r.location.clone().unwrap(), port);
            let row = rows.entry(key).or_default();
            if supply {
                row.bought += trade.amount;
            } else {
                row.sold += trade.amount;
            }
        }
    }
    for t in &doc.targets {
        rows.entry(t.flow.clone())
            .or_default()
            .demand
            .push(t.amount);
    }
    let mut equations = Vec::new();
    for t in &doc.target_expressions {
        let mut terms = Vec::new();
        for term in t.active_terms() {
            rows.entry(term.flow.clone()).or_default().expression = true;
            terms.push((rows.get_index_of(&term.flow).unwrap(), term.coefficient));
        }
        equations.push((terms, t.constant));
    }
    // Only public columns with recoverable individual loads count towards
    // roundoff. Stock recipes, imports and conversion legs can cancel by
    // many GW. The published net alone gives no measure of this volume.
    // Re-expand after all timings, from the actual World of each answer.
    let input = rt
        .universe_snapshot_inputs(result.project, result.universe)
        .unwrap();
    let game = input.base_game_state();
    let scope = rt
        .state()
        .read_scope(
            result.project,
            metatorio_runtime::analysis::AnalysisScope::Universe(result.universe),
        )
        .unwrap();
    let mut previews = metatorio_runtime::editor::PreviewRows::new(
        &input.store,
        &game,
        &input.selected.settings.orbital_transport_costs,
    );
    let mut record = |key: &LocatedDualVar, amount: f64| {
        // Public launch previews and burner emissions can project private
        // allocation rows differently. No guessed volumes for those ports.
        if amount == 0.
            || key.flow.internal()
            || matches!(
                key.flow,
                DualVar::RocketSlotCapacity
                    | DualVar::RocketWeightCapacity
                    | DualVar::Pollution { .. }
            )
        {
            return;
        }
        assert!(amount.is_finite());
        rows.get_mut(key)
            .expect("active port missing in solve report")
            .terms
            .push(amount);
    };
    for m in mechanics.iter().filter(|m| m.amount != 0.) {
        let preview =
            previews.row(scope.row(scope.index(m.mechanic).expect("active production row")));
        let flow = preview.expansion.flows.unwrap_or_else(|| {
            panic!(
                "active production row has no column: {:?}",
                preview.expansion.error
            )
        });
        for (location, key, coefficient) in flow {
            let port = LocatedDualVar::new(location.expect("universe port"), key);
            record(&port, m.amount * coefficient);
        }
    }
    for edge in &report.transfers {
        let at = |flow| LocatedDualVar::new(edge.location.clone().unwrap(), flow);
        record(&at(edge.from.clone()), -edge.amount);
        record(&at(edge.to.clone()), edge.amount);
        if edge.released_heat_watts != 0. {
            let DualVar::Fluid { name, .. } = &edge.from else {
                panic!("cooling transfer without fluid");
            };
            record(
                &at(DualVar::FluidHeat {
                    filter: name.clone(),
                }),
                edge.released_heat_watts,
            );
        }
    }
    let mut observed = Vec::with_capacity(rows.len());
    let rows: Vec<_> = rows
        .into_iter()
        .map(|(key, row)| {
            let rule = if !row.demand.is_empty() {
                "target"
            } else if row.expression {
                "expression"
            } else if matches!(key.flow, DualVar::Pollution { .. }) {
                "indicator"
            } else if doc.strict_sink || key.flow.requires_energy_use() {
                "equal"
            } else {
                "surplus"
            };
            observed.push(row.terms);
            json!([key, rule, row.physical, row.bought, row.sold, row.demand])
        })
        .collect();
    let budgets: Vec<_> = doc
        .budgets
        .iter()
        .zip(&report.budgets)
        .map(|(b, u)| (b.min, b.max, b.penalty, u.value, u.charge))
        .collect();
    json!({
        "columns": report.columns.unwrap(),
        "objective": cost,
        "machines": mechanics.iter().map(|m| (m.amount, m.cost)).collect::<Vec<_>>(),
        "purchases": report.supplies.iter().map(|s| s.cost).collect::<Vec<_>>(),
        "disposals": report.disposals.iter().map(|s| s.cost).collect::<Vec<_>>(),
        "budgets": budgets,
        "balances": rows,
        "observed_terms": observed,
        "equations": equations,
    })
}

#[test]
#[ignore = "release only; use scripts/measure-plans.py for bounded and audited trials"]
fn plan_cost() {
    assert!(!cfg!(debug_assertions), "use --release");
    let mode = match env::var("PLAN_PROVIDER").unwrap().as_str() {
        "optimize" => PlanMode::Optimized,
        "physical" => PlanMode::Physical,
        _ => panic!("invalid provider"),
    };
    let dump = env::var_os("PLAN_DUMP").unwrap();
    let file = env::var_os("PLAN_FILE").unwrap();
    let count = env::var("PLAN_ALLOC").unwrap() == "1";
    let mut stages = Vec::with_capacity(16);
    let mut progress = Vec::with_capacity(256);
    meter::start(count, env::var("PLAN_LIMIT").unwrap().parse().unwrap());

    let (mut rt, context) = measure(&mut stages, "catalog", || {
        let mut rt = Runtime::new();
        mode.install(&mut rt);
        let bytes = std::fs::read(dump).unwrap();
        let source = Source::new(&bytes);
        let context = source.id().to_owned();
        let store = source
            .parse_with(|b| rt.catalog_passes().attach(b))
            .unwrap()
            .store;
        rt.install_context(context.clone(), store).unwrap();
        rt.set_active_context(Some(context.clone()));
        (rt, context)
    });
    let (project, universe) = measure(&mut stages, "import", || {
        rt.load_document_file(file).unwrap();
        selection(&rt, &context)
    });
    let original = rt.state().read_snapshot();
    // Same task, single-use publish and numerical replay as auto_plan_universe.
    let snapshot = measure(&mut stages, "snapshot", || {
        rt.analysis_task(project, universe.into())
            .unwrap()
            .resolve()
            .unwrap()
    });
    let plan = measure(&mut stages, "search", || {
        let start = Instant::now();
        snapshot
            .prepare_auto_plan(|event| {
                progress.push((start.elapsed().as_nanos() as u64, event));
            })
            .unwrap()
    });
    let report = measure(&mut stages, "publish", || {
        plan.publish(&mut rt).unwrap().report
    });
    assert_eq!(report.plan.model.solver, LpSolver::Highs);
    let cold = measure(&mut stages, "replay", || {
        rt.solve_universe(project, universe).unwrap()
    });
    let warm = measure(&mut stages, "repeat", || {
        rt.solve_universe(project, universe).unwrap()
    });

    let (saved, encoded) = measure(&mut stages, "save", || {
        let saved = rt.document_for_save(project).unwrap();
        let encoded = serde_json::to_string(&saved).unwrap();
        (saved, encoded)
    });
    let (fresh, p, u) = measure(&mut stages, "reopen", || {
        let mut fresh = Runtime::new();
        mode.install(&mut fresh);
        fresh
            .install_context(context.clone(), rt.context_store(project).unwrap().clone())
            .unwrap();
        fresh.set_active_context(Some(context.clone()));
        fresh
            .import_project_file(ProjectImport::parse(&encoded).unwrap())
            .unwrap();
        let (p, u) = selection(&fresh, &context);
        (fresh, p, u)
    });
    let reloaded = measure(&mut stages, "fresh_replay", || {
        fresh.solve_universe(p, u).unwrap()
    });

    // Keep serialization, cross-checks and diagnostic allocations outside
    // the measured runs. Drop the first answer separately to isolate the
    // net Rust memory retained by the first solve (template + edit caches).
    let doc = &saved.projects[0].universes[0];
    let before = original.document_for_save(project).unwrap();
    let src = &before.projects[0].universes[0];
    assert_eq!(src.targets, doc.targets);
    assert_eq!(src.target_expressions, doc.target_expressions);
    assert_eq!(src.budgets, doc.budgets);
    assert_eq!(src.external_inputs, doc.external_inputs);
    assert_eq!(src.strict_sink, doc.strict_sink);
    let replay = ledger(&rt, &cold, doc);
    measure(&mut stages, "drop_answer", || drop(cold));
    let point = json!({
        "stages": stages,
        "progress": progress,
        "plan": report,
        "replay": replay,
        "repeat": ledger(&rt, &warm, doc),
        "fresh_replay": ledger(&fresh, &reloaded, doc),
        "saved_bytes": encoded.len(),
        "rows": doc.mechanics.len(),
        "context": context,
    });
    println!("PLAN_COST_JSON {point}");
}
