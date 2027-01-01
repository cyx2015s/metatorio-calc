//! Compare the complete payload and page metadata with the old sequence
//! (serialize everything, drain the prefix, truncate the suffix).
use super::*;
use metatorio_core::Resource;
use metatorio_core::{DualVar, Location};
use metatorio_factorio_project::{FactoryId, MechanicId, ProjectId, budget::BudgetUsage};
use metatorio_runtime::{
    MechanicSolution, ResourceBalance,
    analysis::SupplyUsage,
    solve::{BoundaryFlow, BoundaryRole, ResourceTransfer},
};
use metatorio_solver::FailureReason;

fn reference(
    report: &mut PageReport,
    mut value: Value,
    pointer: &str,
    prefix: &str,
    keys: &[&str],
    page: Page,
) -> Value {
    if let Some(fields) = value.pointer_mut(pointer).and_then(Value::as_object_mut) {
        for &key in keys {
            let Some(rows) = fields.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            let total = rows.len();
            rows.drain(..page.offset.min(total));
            rows.truncate(page.limit);
            let kept = rows.len();
            if kept < total {
                fields.insert(
                    format!("{key}_hint"),
                    json!(crate::mcp::truncation_hint(total, kept)),
                );
            }
            report.record(&format!("{prefix}.{key}"), total, kept);
        }
    }
    if pointer == "/status" {
        return reference(
            report,
            value,
            "/report",
            &format!("{prefix}.report"),
            &["transfers", "supplies", "disposals", "boundary", "budgets"],
            page,
        );
    }
    value
}

fn flow(i: u64) -> DualVar {
    DualVar::custom(format!("item-{i}"))
}

const LOCAL: FactoryId = FactoryId(2);
const REMOTE: FactoryId = FactoryId(9);

fn site(scope: FactoryId, i: u64) -> Option<Location> {
    (scope == REMOTE).then(|| Location::planet(format!("planet-{i}")))
}

fn resource(scope: FactoryId, i: u64) -> Resource {
    Resource {
        location: site(scope, i),
        flow: flow(i),
        dimensions: Default::default(),
    }
}

fn sample(scope: FactoryId, n: u64) -> SolveResult {
    SolveResult {
        revision: 41,
        project: ProjectId(1),
        scope,
        status: SolveStatus::Solved {
            cost: 5.25,
            mechanics: (0..n)
                .map(|i| MechanicSolution {
                    location: site(scope, i),
                    channels: vec![],
                    fuel_draws: None,
                    mechanic: MechanicId(i + 1),
                    amount: 2.,
                    cost: 3.,
                })
                .collect(),
            flows: (0..n + 2)
                .map(|i| ResourceBalance {
                    resource: resource(scope, i),
                    amount: -1.,
                })
                .collect(),
        },
        report: SolveDiagnostics {
            context_generation: Some(7),
            supplies: (0..n + 1)
                .map(|i| SupplyUsage {
                    resource: resource(scope, i),
                    amount: 2.,
                    cost: 0.,
                })
                .collect(),
            disposals: (0..n)
                .map(|i| SupplyUsage {
                    resource: resource(scope, i),
                    amount: 1.,
                    cost: -2.,
                })
                .collect(),
            boundary: (0..n + 2)
                .map(|i| BoundaryFlow {
                    resource: resource(scope, 100 + i),
                    amount: -(i as f64),
                    role: BoundaryRole::OpenInput,
                    direct_target: None,
                })
                .collect(),
            transfers: (0..n)
                .map(|i| ResourceTransfer {
                    from_channel: Default::default(),
                    to_channel: Default::default(),
                    from: resource(scope, i),
                    to: metatorio_core::Resource {
                        flow: flow(i + 1),
                        ..resource(scope, i)
                    },
                    amount: 1.,
                    heat: Some((
                        metatorio_core::Resource {
                            flow: DualVar::fluid_heat("steam".into()),
                            ..resource(scope, i)
                        },
                        10.,
                    )),
                })
                .collect(),
            planning_notices: vec!["check".into()],
            budgets: vec![BudgetUsage {
                value: 1.,
                excess: 0.,
                charge: 0.,
                tight: true,
            }],
            conversion_witnesses: Some(2),
            ..Default::default()
        },
    }
}

fn windows() -> impl Iterator<Item = Page> {
    [0, 1, 3, 5, 12, usize::MAX].into_iter().flat_map(|offset| {
        [1, 2, 10]
            .into_iter()
            .map(move |limit| Page { offset, limit })
    })
}

#[test]
fn recompute_and_poll_preserve_both_namespaces_and_their_order() {
    for scope in [LOCAL, REMOTE] {
        let solution = sample(scope, 3);
        let failed = SolveResult {
            status: SolveStatus::NotSolved {
                reason: FailureReason::Infeasible,
                no_provider: (0..5).map(|i| resource(scope, i)).collect(),
                no_consumer: if scope == REMOTE {
                    vec![]
                } else {
                    vec![DualVar::heat().into()]
                },
                description: "missing inputs".into(),
            },
            ..solution.clone()
        };
        for request in [&solution, &failed] {
            for page in windows() {
                let mut report = PageReport::default();
                let mut old = PageReport::default();
                for r in [&mut report, &mut old] {
                    r.record("mechanics", 4, 1);
                }
                let mut value = json!({"auto_plan":{"status":"done"}});
                value["auto_plan"]["result"] =
                    super::solution(&mut report, &solution, page, "auto_plan").unwrap();
                let actual = finish_read(report, value, Some(request), 43, page).unwrap();

                let keys = ["mechanics", "flows", "no_provider", "no_consumer"];
                let plan = reference(
                    &mut old,
                    json!(solution),
                    "/status",
                    "auto_plan",
                    &keys,
                    page,
                );
                let solve = reference(&mut old, json!(request), "/status", "solve", &keys, page);
                assert_eq!(
                    actual,
                    json!({
                        "auto_plan":{"status":"done","result":plan}, "revision":43,
                        "solve":solve,"page":old.value(page),
                    }),
                    "{scope:?} {page:?}"
                );
            }
        }
    }
}

#[test]
fn views_without_a_factory_recomputation_do_not_gain_a_null_solve() {
    let page = Page {
        offset: 1,
        limit: 2,
    };
    let value = finish_read(
        PageReport::default(),
        json!({"level":"mechanic"}),
        None,
        43,
        page,
    )
    .unwrap();
    assert!(value.get("solve").is_none());
    assert_eq!(value["page"]["totals"], json!({}));
}

#[test]
fn failed_poll_pages_all_flow_diagnostics() {
    let mut error = Diagnostic::new("failed", "unsolved");
    error.reason = Some(FailureReason::Infeasible);
    error.no_consumer = (0..3).map(|i| resource(REMOTE, i)).collect();
    error.flows = (0..5).map(|i| resource(REMOTE, i)).collect();
    error.no_provider = (0..4).map(|i| resource(REMOTE, i)).collect();
    for page in windows() {
        let (mut report, mut old) = (PageReport::default(), PageReport::default());
        let actual = plan_failure(&mut report, &error, page);
        let expected = reference(
            &mut old,
            json!(error),
            "",
            "auto_plan.diagnostic",
            &["no_provider", "no_consumer", "flows"],
            page,
        );
        assert_eq!(
            (actual, report.value(page)),
            (expected, old.value(page)),
            "{page:?}"
        );
    }
}

#[test]
#[ignore = "manual comparison of polling a shared ten-thousand-row solution"]
fn poll_pages_10k() {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let solution = Arc::new(sample(LOCAL, 10_000));
    let (mut before, mut after) = (Duration::ZERO, Duration::ZERO);
    for offset in [0, 2500, 5000, 7500, 9950, 10_000] {
        let page = Page { offset, limit: 50 };
        let (mut report, mut old) = (PageReport::default(), PageReport::default());
        let now = Instant::now();
        let expected = reference(
            &mut old,
            json!(solution.as_ref()),
            "/status",
            "auto_plan",
            &["mechanics", "flows"],
            page,
        );
        before += now.elapsed();
        let now = Instant::now();
        let actual = super::solution(&mut report, &solution, page, "auto_plan").unwrap();
        after += now.elapsed();
        assert_eq!((actual, report.value(page)), (expected, old.value(page)));
    }
    eprintln!("MCP poll 10k x 6 pages, serialize then trim {before:?}, typed pages {after:?}");
}
