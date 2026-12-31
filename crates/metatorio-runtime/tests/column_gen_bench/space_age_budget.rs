//! Two independent binding limits in the full Space Age catalog.
use super::PlanMode;
use std::time::Instant;

use metatorio_core::{DualVar, IdWithQuality, LocatedDualVar, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppDocument, LpSolver, ProjectId, Runtime, UniverseId, UniverseSolveResult,
    UniverseSolveStatus, analysis::AnalysisScope, state::read::ReadContent,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const U: UniverseId = UniverseId(2);
const PACK: &str = "electromagnetic-science-pack";
const SPEED: &str = "speed-module-3";

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}
fn item(name: &str) -> DualVar {
    DualVar::Item(id(name))
}
fn at(location: Location, flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(location, flow)
}
fn fulgora(flow: DualVar) -> LocatedDualVar {
    at(Location::planet("fulgora"), flow)
}
fn orbit() -> LocatedDualVar {
    at(Location::Space, item(PACK))
}
fn nauvis() -> LocatedDualVar {
    at(Location::planet("nauvis"), item(PACK))
}

fn document(n_caps: usize) -> AppDocument {
    let fluid = |name: &str| {
        fulgora(DualVar::Fluid {
            name: name.into(),
            temperature: [15.into(); 2],
        })
    };
    let caps = [
        json!({"metric":"machines", "max":2}),
        json!({"metric":{"supply":orbit()}, "max":0.25}),
        json!({"metric":"cost","max":60.35}),
    ];
    serde_json::from_value(json!({
        "projects":[{"id":P, "context_id":"space-age",
            "settings":{
                "solver":LpSolver::Highs, "quality_limit":"normal", "major_quality":"normal",
                "all_accessible":false,
                "milestones":[
                    {"node":{"Planet":"nauvis"},"unlocked":true},
                    {"node":{"Planet":"fulgora"},"unlocked":true},
                    {"node":{"Planet":"gleba"},"unlocked":false},
                    {"node":{"Planet":"aquilo"},"unlocked":false},
                    {"node":{"Planet":"vulcanus"},"unlocked":false},
                    {"node":{"Recipe":PACK},"unlocked":true},
                    {"node":{"Entity":"electromagnetic-plant"},"unlocked":true},
                    {"node":{"Item":"electromagnetic-plant"},"unlocked":true},
                    {"node":{"Item":SPEED},"unlocked":true},
                    {"node":{"Item":"productivity-module-3"},"unlocked":true}
                ],
                "orbital_transport_costs":{
                    "rocket_export_per_kg":1, "orbital_drop_per_stack":200,
                    "orbital_drop_spoil_penalty":0, "item_flow_penalty_per_sec":0
                }
            },
            "planning":{
                "alternative_count":32, "preserve_existing_mechanics":false,
                "ignore_surface_conditions":false, "enumerate_beacons":[],
                "enumerate_modules":[id(SPEED), id("productivity-module-3")]
            },
            "universes":[{"id":U, "strict_source":true, "strict_sink":false,
                "targets":[{"id":3,"flow":nauvis(),"amount":2.5}],
                "external_inputs":[
                    {"id":4, "flow":fulgora(item("supercapacitor")), "penalty":1},
                    {"id":5, "flow":fulgora(item("accumulator")), "penalty":0},
                    {"id":6, "flow":fluid("electrolyte"), "penalty":0},
                    {"id":7, "flow":fluid("holmium-solution"), "penalty":0},
                    {"id":8, "flow":fulgora(DualVar::Electricity), "penalty":0},
                    {"id":9, "flow":fulgora(DualVar::RocketWeightCapacity), "penalty":0},
                    {"id":10,"flow":orbit(), "penalty":30},
                    {"id":11,"flow":nauvis(), "penalty":100}
                ],
                "budgets":&caps[..n_caps]
            }]
        }]
    }))
    .unwrap()
}

fn installed(store: &PrototypeStore, doc: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("space-age".into(), store.clone())
        .unwrap();
    rt
}

fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-7 * expected.abs().max(1.0),
        "{actual} != {expected}"
    );
}

// Fulgora EM plant: one craft in ten seconds at speed 2, with five +50%
// modules. 0.7 crafts/s x 1.5 innate productivity = 1.05 packs/s. Each
// plant occupies 4x4. Each 1 kg pack costs 1 to export, 1 to drop (200/stack).
// The three options cost (16 + 0.7) / 1.05 + 2, 30 + 1, and 100 per pack.
fn verify(rt: &Runtime, result: &UniverseSolveResult, n_caps: usize) -> f64 {
    let (plants, export, dropped, from_space, local_buy, optimum) = match n_caps {
        0 => (2.5 / 1.05, 2.5, 2.5, 0., 0., 940. / 21.),
        1 => (2., 2.1, 2.5, 0.4, 0., 50.),
        2 | 3 => (2., 2.1, 2.35, 0.25, 0.15, 60.35),
        _ => unreachable!(),
    };
    let UniverseSolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = &result.status
    else {
        panic!("{result:?}")
    };
    assert_eq!(result.report.solver, LpSolver::Highs);
    near(*cost, optimum);
    let rows = rt
        .state()
        .read_scope(P, AnalysisScope::Universe(U))
        .unwrap();
    assert_eq!(
        rows.budgets(),
        document(n_caps).projects[0]
            .universes()
            .next()
            .unwrap()
            .budgets
            .as_slice()
    );
    assert_eq!(result.report.budgets.len(), n_caps);
    for (usage, cap) in result.report.budgets.iter().zip([2., 0.25, 60.35]) {
        near(usage.value, cap);
        near(usage.charge, 0.);
        near(usage.excess, 0.);
        assert!(usage.tight, "{usage:?}");
    }

    // Recover the purchases independently of the objective and budget rows.
    // LocatedFlow is net production by physical activities, excluding purchases.
    let net = |key: LocatedDualVar| {
        flows
            .iter()
            .filter(|v| v.flow == key)
            .map(|v| v.amount)
            .sum::<f64>()
    };
    near(net(fulgora(item(PACK))), 0.);
    near(-net(fulgora(item("supercapacitor"))), 0.7 * plants);
    near(-net(fulgora(DualVar::RocketWeightCapacity)), 1000. * export);
    near(-net(orbit()), from_space);
    near(2.5 - net(nauvis()), local_buy);

    assert_eq!(
        rows.len(),
        3,
        "caps={n_caps}; rows={:?}; solution={mechanics:?}",
        rows.rows().map(|row| row.editor_row()).collect::<Vec<_>>()
    );
    assert_eq!(mechanics.len(), 3);
    let mut seen = [false; 3];
    for row in rows.rows() {
        assert!(row.enabled);
        let used = mechanics.iter().find(|m| m.mechanic == row.id).unwrap();
        assert_eq!(Some(&used.location), row.location);
        let (slot, amount, unit_cost) = match row.content {
            ReadContent::Local(r) => {
                assert_eq!(used.location, Location::planet("fulgora"));
                assert_eq!(r.machine, Some(&id("electromagnetic-plant")));
                assert_eq!(r.recipe, Some(&id(PACK)));
                let modules = r.modules.unwrap();
                assert_eq!(modules.modules, vec![id(SPEED); 5]);
                assert!(modules.beacons.is_empty());
                (0, plants, 16.)
            }
            ReadContent::Cargo(metatorio_core::Transport::RocketExport, item) => {
                assert_eq!(used.location, Location::planet("fulgora"));
                assert_eq!(item, &id(PACK));
                (1, export, 1.)
            }
            ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, item) => {
                assert_eq!(used.location, Location::planet("nauvis"));
                assert_eq!(item, &id(PACK));
                (2, dropped, 1.)
            }
        };
        near(used.amount, amount);
        near(used.cost, unit_cost);
        seen[slot] = true;
    }
    assert!(seen.into_iter().all(|yes| yes));
    *cost
}

// Same prepare/plan/publish/solve sequence as Runtime::auto_plan_universe.
// Keep the pre-publication report to separate master columns from writeback LP variables.
fn timed(store: &PrototypeStore, mode: PlanMode) -> (f64, usize) {
    let physical = mode == PlanMode::Physical;
    let label = if physical { "full" } else { "default" };
    let mut rt = installed(store, document(2));
    mode.install(&mut rt);
    let start = Instant::now();
    let snapshot = rt.universe_task(P, U).unwrap().resolve().unwrap();
    let prepared = start.elapsed();
    let mut matrices = vec![];
    let (rows, report) = snapshot
        .plan(|e| {
            if let (Some(cols), Some(constraints)) = (e.variables, e.constraints) {
                matrices.push((cols, constraints));
            }
        })
        .unwrap();
    let planned = start.elapsed();
    assert_eq!(report.plan.model.solver, LpSolver::Highs);
    assert_eq!(report.plan.candidates_used, 3);
    assert!(
        report.planning_notices.is_empty(),
        "{:?}",
        report.planning_notices
    );
    assert_eq!(report.conversion_witnesses, 0);
    let [(first_cols, constraints)] = matrices[..] else {
        panic!("{label} expected one LP build, possible fallback: {matrices:?}");
    };
    let columns = report.plan.model.columns.total;
    if physical {
        assert_eq!(
            report.plan.method,
            metatorio_runtime::solve::PlanMethod::Enumerated
        );
        assert_eq!(columns, first_cols);
    } else {
        let metatorio_runtime::solve::PlanMethod::ColumnGeneration { added_columns, .. } =
            report.plan.method
        else {
            panic!("not CG: {report:?}")
        };
        assert!(columns > first_cols, "no delayed columns: {report:?}");
        assert_eq!(columns - first_cols, added_columns);
    }
    assert!(snapshot.publish(&mut rt, rows).unwrap().changed);
    let result = rt.solve_universe(P, U).unwrap();
    let elapsed = start.elapsed();
    let cost = verify(&rt, &result, 2);
    assert_eq!(rt.state().revision(), 1);
    eprintln!(
        "{label}: prepare={prepared:?} plan={:?} publish+solve={:?} total={elapsed:?} \
         first_matrix={first_cols}x{constraints} (cols x rows) final_cols={columns} added={} \
         {}={} used={} writeback_vars={} cost={cost:.10} budgets={:?}",
        planned - prepared,
        elapsed - planned,
        columns - first_cols,
        "physical_candidates",
        report.plan.candidates,
        report.plan.candidates_used,
        result.report.columns.unwrap().total,
        result.report.budgets,
    );

    // Discard live caches. Check the exact emitted rows and caps in a fresh session.
    let file = serde_json::to_vec(&rt.state().read_snapshot().export_document()).unwrap();
    let fresh = installed(store, serde_json::from_slice(&file).unwrap());
    near(
        verify(&fresh, &fresh.solve_universe(P, U).unwrap(), 2),
        cost,
    );
    (cost, columns)
}

#[test]
fn space_age_universe_hard_budget() {
    super::column_generation_session(compare_plans);
}

fn compare_plans() {
    let store = super::load_real_store();

    // Independent controls through the actual synchronous host entry point.
    // Each added cap must raise the optimum, not merely touch a redundant row.
    let mut previous = 0.;
    for n_caps in 0..=2 {
        let mut rt = installed(&store, document(n_caps));
        let t = Instant::now();
        let plan = rt.auto_plan_universe(P, U).unwrap();
        let elapsed = t.elapsed();
        assert!(
            plan.report.planning_notices.is_empty(),
            "{:?}",
            plan.report.planning_notices
        );
        let cost = verify(&rt, &plan, n_caps);
        assert!(cost > previous);
        previous = cost;
        eprintln!(
            "Runtime default: caps={n_caps} cost={cost:.10} elapsed={elapsed:?} total={} considered={} used={}",
            plan.report.plan.as_ref().unwrap().model.columns.total,
            plan.report.plan.as_ref().unwrap().candidates,
            plan.report.plan.as_ref().unwrap().candidates_used
        );
        if n_caps == 2 {
            assert!(
                matches!(
                    plan.report.plan.as_ref().unwrap().method,
                    metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
                ),
                "default took full fallback: {:?}",
                plan.report
            );
        }
    }
    // All three prices have to be present during feasibility repair:
    // the two trade legs, the machine load and external purchases are
    // different classes of delayed or seed columns. Test both sides.
    let mut tight = installed(&store, document(3));
    let plan = tight.auto_plan_universe(P, U).unwrap();
    near(verify(&tight, &plan, 3), previous);
    assert!(
        matches!(
            plan.report.plan.as_ref().unwrap().method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        "{:?}",
        plan.report
    );
    let mut low = document(3);
    low.projects[0].universes_mut().next().unwrap().budgets[2].max = Some(60.34);
    let mut rt = installed(&store, low);
    let rev = rt.state().revision();
    let error = metatorio_runtime::Diagnostic::from(rt.auto_plan_universe(P, U).unwrap_err());
    assert_eq!(
        error.reason,
        Some(metatorio_runtime::solve::FailureReason::Infeasible),
        "{error:?}"
    );
    assert_eq!(rt.state().revision(), rev);
    // Replacing 0.1 orbital purchases and drops at 31 by local purchases
    // at 100 provides a feasible witness costing 60.35 + 0.1 * 69. The
    // lower bound proves optimality, but does not force this particular
    // shipment mix. The committed physical plan must meet it as well.
    let mut floor = document(3);
    let spend = &mut floor.projects[0].universes_mut().next().unwrap().budgets[2];
    spend.min = Some(67.25);
    spend.max = None;
    let mut rt = installed(&store, floor);
    let plan = rt.auto_plan_universe(P, U).unwrap();
    let record = plan.report.plan.as_ref().unwrap();
    assert!(
        matches!(
            record.method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        "{record:?} {:?}",
        plan.report.planning_notices
    );
    near(record.objective, 67.25);
    for result in [plan, rt.solve_universe(P, U).unwrap()] {
        let UniverseSolveStatus::Solved { cost, .. } = &result.status else {
            panic!("{result:?}");
        };
        near(*cost, 67.25);
        near(result.report.budgets[2].value, 67.25);
    }
    // The flag alone cannot make a zero-load recycling plant necessary.
    // No active hand-built configuration is present in this empty table.
    let mut preserve = document(0);
    preserve.projects[0].planning.preserve_existing_mechanics = true;
    let mut rt = installed(&store, preserve);
    let plan = rt.auto_plan_universe(P, U).unwrap();
    verify(&rt, &plan, 0);
    assert_eq!(plan.report.plan.as_ref().unwrap().candidates_used, 3);
    let (full, full_cols) = timed(&store, PlanMode::Physical);
    let (cg, cg_cols) = timed(&store, PlanMode::Optimized);
    near(full, cg);
    near(cg, previous);
    assert!(cg_cols < full_cols);
    pricing::compare(&store, full);
}

#[path = "space_age_budget/pricing.rs"]
mod pricing;
