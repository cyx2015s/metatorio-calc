//! Compare the complete payload and page metadata with the old sequence
//! (serialize everything, drain the prefix, truncate the suffix).
use super::*;
use metatorio_core::{DualVar, LocatedDualVar, Location};
use metatorio_runtime::{
    FactoryId, FlowBalance, LocatedFlow, LocatedMechanicSolution, MechanicId, MechanicSolution,
    ProjectId, Published, SolveStatus, UniverseId, UniverseSolveStatus,
    analysis::{BudgetUsage, Resource, SupplyUsage},
    solve::{BalanceTransfer, FailureReason, ResourceTransfer},
    solve::{BoundaryFlow, BoundaryRole, SolveDiagnostics},
};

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
    DualVar::Custom {
        name: format!("item-{i}"),
    }
}

fn located(i: u64) -> LocatedDualVar {
    LocatedDualVar {
        location: Location::planet(format!("planet-{i}")),
        flow: flow(i),
    }
}

fn factory(n: u64) -> SolveResult {
    SolveResult {
        revision: 41,
        project: ProjectId(1),
        factory: FactoryId(2),
        status: SolveStatus::Solved {
            cost: 5.25,
            mechanics: (0..n)
                .map(|i| MechanicSolution {
                    channels: vec![],
                    fuel_draws: None,
                    mechanic: MechanicId(i + 1),
                    amount: 2.,
                    cost: 3.,
                })
                .collect(),
            flows: (0..n + 2)
                .map(|i| FlowBalance {
                    flow: flow(i),
                    amount: -1.,
                })
                .collect(),
        },
        report: SolveDiagnostics {
            context_generation: Some(7),
            supplies: (0..n + 1)
                .map(|i| SupplyUsage {
                    resource: Resource {
                        location: None,
                        flow: flow(i),
                    },
                    amount: 2.,
                    cost: 0.,
                })
                .collect(),
            disposals: (0..n)
                .map(|i| SupplyUsage {
                    resource: Resource {
                        location: None,
                        flow: flow(i),
                    },
                    amount: 1.,
                    cost: -2.,
                })
                .collect(),
            boundary: (0..n + 2)
                .map(|i| BoundaryFlow {
                    resource: Resource {
                        location: None,
                        flow: flow(100 + i),
                    },
                    amount: -(i as f64),
                    role: BoundaryRole::OpenInput,
                    direct_target: None,
                })
                .collect(),
            transfers: (0..n)
                .map(|i| ResourceTransfer {
                    location: None,
                    transfer: BalanceTransfer {
                        from_channel: Default::default(),
                        to_channel: Default::default(),
                        from: flow(i),
                        to: flow(i + 1),
                        amount: 1.,

                        heat: Some((
                            DualVar::FluidHeat {
                                filter: "steam".into(),
                            },
                            10.,
                        )),
                    },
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
fn factory_recompute_and_poll_preserve_both_namespaces_and_their_order() {
    let solution = factory(3);
    let failed = SolveResult {
        status: SolveStatus::NotSolved {
            reason: FailureReason::Infeasible,
            no_provider: (0..5).map(flow).collect(),
            no_consumer: vec![DualVar::Heat],
            description: "missing inputs".into(),
        },
        ..solution.clone()
    };
    let planned = ScopedSolution::Factory(Published::detached(solution.clone()));
    for request in [&solution, &failed] {
        for page in windows() {
            let mut report = PageReport::default();
            let mut old = PageReport::default();
            for r in [&mut report, &mut old] {
                r.record("mechanics", 4, 1);
            }
            let mut value = json!({"auto_plan":{"status":"done"}});
            value["auto_plan"]["result"] =
                report.scoped_solve(&planned, page, "auto_plan").unwrap();
            let current = ScopedSolution::Factory(Published::detached(request.clone()));
            let actual = report.finish_read(value, Some(current), 43, page).unwrap();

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
                "{page:?}"
            );
        }
    }
}

#[test]
fn views_without_a_factory_recomputation_do_not_gain_a_null_solve() {
    let page = Page {
        offset: 1,
        limit: 2,
    };
    let value = PageReport::default()
        .finish_read(json!({"level":"mechanic"}), None, 43, page)
        .unwrap();
    assert!(value.get("solve").is_none());
    assert_eq!(value["page"]["totals"], json!({}));
}

#[test]
fn universe_pages_include_location_and_infeasibility_windows() {
    let solved = UniverseSolveResult {
        project: ProjectId(8),
        universe: UniverseId(9),
        revision: 17,
        report: factory(1).report,
        status: UniverseSolveStatus::Solved {
            cost: 5.25,
            mechanics: (0..3)
                .map(|i| LocatedMechanicSolution {
                    location: Location::Space,
                    load: MechanicSolution {
                        channels: vec![],
                        fuel_draws: None,
                        mechanic: MechanicId(i + 1),
                        amount: 2.,
                        cost: 3.,
                    },
                })
                .collect(),
            flows: (0..5)
                .map(|i| LocatedFlow {
                    flow: located(i),
                    amount: -1.,
                })
                .collect(),
        },
    };
    let failed = UniverseSolveResult {
        status: UniverseSolveStatus::NotSolved {
            reason: FailureReason::Infeasible,
            no_provider: (0..5).map(located).collect(),
            no_consumer: Vec::new(),
            description: "missing exports".into(),
        },
        ..solved.clone()
    };
    for result in [&solved, &failed] {
        let scoped = ScopedSolution::Universe(Published::detached(result.clone()));
        for page in windows() {
            let (mut report, mut old) = (PageReport::default(), PageReport::default());
            let actual = report.scoped_solve(&scoped, page, "solve").unwrap();
            let expected = reference(
                &mut old,
                json!(result),
                "/status",
                "solve",
                &["mechanics", "flows", "no_provider", "no_consumer"],
                page,
            );
            assert_eq!(
                (actual, report.value(page)),
                (expected, old.value(page)),
                "{page:?}"
            );
        }
    }
}

#[test]
fn failed_poll_pages_all_flow_diagnostics() {
    let mut error = Diagnostic::new("failed", "unsolved");
    error.reason = Some(FailureReason::Infeasible);
    error.no_consumer = (0..3).map(flow).collect();
    error.flows = (0..5).map(flow).collect();
    error.located_no_provider = (0..4).map(located).collect();
    error.located_no_consumer = (0..2).map(located).collect();
    for page in windows() {
        let (mut report, mut old) = (PageReport::default(), PageReport::default());
        let actual = report.plan_failure(&error, page);
        let expected = reference(
            &mut old,
            json!(error),
            "",
            "auto_plan.diagnostic",
            &[
                "no_provider",
                "no_consumer",
                "flows",
                "located_no_provider",
                "located_no_consumer",
            ],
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
    let result = Published::detached(factory(10_000));
    let solution = Arc::new(ScopedSolution::Factory(result));
    let ScopedSolution::Factory(baseline) = solution.as_ref() else {
        unreachable!()
    };
    let (mut before, mut after) = (Duration::ZERO, Duration::ZERO);
    for offset in [0, 2500, 5000, 7500, 9950, 10_000] {
        let page = Page { offset, limit: 50 };
        let (mut report, mut old) = (PageReport::default(), PageReport::default());
        let now = Instant::now();
        let expected = reference(
            &mut old,
            json!(baseline),
            "/status",
            "auto_plan",
            &["mechanics", "flows"],
            page,
        );
        before += now.elapsed();
        let now = Instant::now();
        let actual = report
            .scoped_solve(solution.as_ref(), page, "auto_plan")
            .unwrap();
        after += now.elapsed();
        assert_eq!((actual, report.value(page)), (expected, old.value(page)));
    }
    eprintln!("MCP poll 10k x 6 pages, serialize then trim {before:?}, typed pages {after:?}");
}
