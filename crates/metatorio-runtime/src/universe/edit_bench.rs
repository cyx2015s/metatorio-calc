//! Isolated timings for one positive target at fixed prices and settings.
//! Only the two end-to-end measurements include dispatch and the Runtime
//! result mapping. The prepared RHS probe has no publication/validity checks
//! and measures the solver-only part of the repeated solve.
use super::*;
use crate::{
    AppDocument, AppMessage, ExternalInputId, LocatedExternalInput, LocatedTarget, ProjectSettings,
    Runtime, TableAction, TargetAction, TargetId, UniverseAction, UniverseMechanicEntry,
};
use metatorio_core::{LocalActivity, LocalLocatedMechanic, RecipeMechanic};
use metatorio_solver::{EditSession, LpSolver};
use std::time::{Duration, Instant};

const P: ProjectId = ProjectId(1);
const U: UniverseId = UniverseId(2);
const TARGET: TargetId = TargetId(3);

fn item(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn seed(product: &str, sites: &[Location]) -> AppDocument {
    let universe = UniverseDocument {
        id: U,
        strict_source: true,
        targets: vec![LocatedTarget {
            id: TARGET,
            flow: LocatedDualVar::new(Location::planet("nauvis"), DualVar::Item(item(product))),
            amount: 0.5,
        }],
        external_inputs: sites
            .iter()
            .enumerate()
            .map(|(i, site)| LocatedExternalInput {
                id: ExternalInputId(4 + i as u64),
                flow: LocatedDualVar::new(site.clone(), DualVar::Electricity),
                penalty: 1e-6,
            })
            .collect(),
        ..Default::default()
    };
    AppDocument {
        schema_version: crate::CURRENT_SCHEMA_VERSION,
        projects: vec![ProjectDocument {
            id: P,
            context_id: Some("edit-bench".into()),
            settings: ProjectSettings {
                solver: LpSolver::Highs,
                all_accessible: true,
                quality_limit: Some("normal".into()),
                ..Default::default()
            },
            universes: vec![universe],
            ..Default::default()
        }],
    }
}

fn mount(store: &PrototypeStore, document: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(document).unwrap();
    rt.install_context("edit-bench".into(), store.clone())
        .unwrap();
    rt
}

fn planned(store: &PrototypeStore) -> AppDocument {
    let sites = [
        Location::planet("nauvis"),
        Location::planet("vulcanus"),
        Location::planet("fulgora"),
        Location::planet("gleba"),
        Location::planet("aquilo"),
        Location::Space,
    ];
    let mut rt = mount(store, seed("quantum-processor", &sites));
    let plan = rt.auto_plan_universe(P, U).unwrap();
    assert!(matches!(plan.status, UniverseSolveStatus::Solved { .. }));
    let doc = rt.state().read_snapshot().export_document();
    let rows = &doc.projects[0].universes[0].mechanics;
    assert!(rows.iter().any(|r| r.enabled
        && matches!(
            r.mechanic,
            LocatedMechanic::Cargo(metatorio_core::OrbitalCargoMechanic {
                transport: metatorio_core::Transport::RocketExport,
                ..
            })
        )));
    assert!(rows.iter().any(|r| r.enabled
        && matches!(
            r.mechanic,
            LocatedMechanic::Cargo(metatorio_core::OrbitalCargoMechanic {
                transport: metatorio_core::Transport::OrbitalDrop,
                ..
            })
        )));
    doc
}

fn smelter(disabled: u64) -> AppDocument {
    let mut doc = seed("iron-plate", &[Location::planet("nauvis")]);
    let u = &mut doc.projects[0].universes[0];
    u.external_inputs.push(LocatedExternalInput {
        id: ExternalInputId(5),
        flow: LocatedDualVar::new(Location::planet("nauvis"), DualVar::Item(item("iron-ore"))),
        penalty: 1.0,
    });
    u.mechanics = (0..=disabled)
        .map(|i| UniverseMechanicEntry {
            id: MechanicId(10 + i),
            enabled: i == 0,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet(if i == 0 { "nauvis" } else { "vulcanus" }),
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    recipe: item("iron-plate"),
                    machine: item("electric-furnace"),
                    module_config: Default::default(),
                    fuel: None,
                }),
            }),
        })
        .collect();
    doc
}

fn model(snapshot: &crate::solve::UniverseSnapshot) -> BalanceModel<LocatedDualVar, UniverseVarId> {
    let doc = snapshot.frame();
    assert!(doc.budgets.is_empty());
    build_universe_problem(
        &snapshot.universe_inputs(),
        doc,
        std::iter::empty(),
        &crate::auto_plan::Enumeration::Physical,
        Default::default(),
        None,
    )
    .unwrap()
    .0
}

fn timed<T>(body: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let value = body();
    (value, start.elapsed())
}

fn edit(rt: &mut Runtime, amount: f64, target: &LocatedDualVar) -> (f64, Duration) {
    let (result, elapsed) = timed(|| {
        let receipt = rt
            .dispatch(AppMessage::Universe {
                project: P,
                universe: U,
                action: UniverseAction::Table(TableAction::Target(TargetAction::SetAmount {
                    target: TARGET,
                    amount,
                })),
            })
            .unwrap();
        assert!(receipt.changed);
        rt.solve_universe(P, U).unwrap()
    });
    assert_eq!(result.revision, rt.state().revision());
    assert_eq!(result.report.solver, LpSolver::Highs);
    let UniverseSolveStatus::Solved { cost, flows, .. } = result.status else {
        panic!("runtime failed at {amount}: {:?}", result.status)
    };
    assert!(
        flows
            .iter()
            .any(|f| &f.flow == target && f.amount + 1e-7 >= amount)
    );
    (cost, elapsed)
}

fn measure(label: &str, store: &PrototypeStore, doc: AppDocument) -> Vec<f64> {
    const WARMUP: usize = 5;
    const SAMPLES: usize = 30;
    let target = doc.projects[0].universes[0].targets[0].flow.clone();
    // Identical independent edit sessions, each sees the same RHS sequence.
    // One has an additional reader holding the mechanism array. A third
    // runtime measures projection cost with no solve template of its own.
    let projection_control = mount(store, doc.clone());
    let mut plain = mount(store, doc.clone());
    let mut shared = mount(store, doc);
    let rows = |rt: &Runtime| {
        rt.state()
            .read_snapshot()
            .scope(P, crate::analysis::AnalysisScope::Universe(U))
            .unwrap()
            .universe_frame()
            .unwrap()
            .mechanics
    };
    let pin = rows(&shared);
    let rebuilt_session = EditSession::default();
    let rhs_session = EditSession::default();
    let template = {
        let snapshot = plain.universe_snapshot_inputs(P, U).unwrap();
        let problem = model(&snapshot);
        assert_eq!(problem.target.len(), 1);
        assert_eq!(problem.target[0].coefficients.get(&target), Some(&1.0));
        let mut prepared = None;
        let first = problem.solve_and_prepare(Some(&rhs_session), |_| {}, Some(&mut prepared));
        assert!(first.get_cost().unwrap().is_finite());
        prepared.unwrap()
    };
    // The worker reports dimensions after sparse assembly, before LP parsing.
    // Independent phases omit setup and mapping. Do not sum their medians.
    let mut times = std::collections::BTreeMap::<_, Vec<Duration>>::new();
    let mut costs = vec![];
    for i in 0..WARMUP + SAMPLES {
        let amount = 0.6 + (i % 11) as f64 * 0.05;
        let mut live = || edit(&mut plain, amount, &target);
        let mut kept = || edit(&mut shared, amount, &target);
        let ((cost, normal), (kept_cost, pinned)) = if i % 2 == 0 {
            (live(), kept())
        } else {
            let hold = kept();
            (live(), hold)
        };
        let view = projection_control.state().read_snapshot();
        let read = || {
            view.scope(P, crate::analysis::AnalysisScope::Universe(U))
                .unwrap()
                .universe_frame()
                .unwrap()
        };
        let (cold, projection) = timed(read);
        let (hot, reuse) = timed(read);
        assert!(cold.mechanics.same_storage(&hot.mechanics));
        assert!(pin.same_storage(&rows(&shared)));
        assert!(!pin.same_storage(&cold.mechanics));
        let snapshot = plain.universe_snapshot_inputs(P, U).unwrap();
        snapshot.resolve_accessibility();
        let (problem, expansion) = timed(|| model(&snapshot));
        assert_eq!(problem.target[0].constant, amount);
        let start = Instant::now();
        let mut built = None;
        let result = problem.solve_for_edit(Some(&rebuilt_session), |size| {
            built = Some((start.elapsed(), size));
        });
        let solved = start.elapsed();
        let (assembly, size) = built.unwrap();
        let (replayed, rhs) = timed(|| template.resolve(&[amount], &rhs_session).unwrap());
        for solution in [&result, &replayed] {
            assert!(solution.get_sum_of(&target).unwrap() + 1e-7 >= amount);
        }
        for other in [
            kept_cost,
            result.get_cost().unwrap(),
            replayed.get_cost().unwrap(),
        ] {
            assert!(
                (other - cost).abs() <= 1e-8 * cost.abs().max(1.0),
                "{label}, {amount}: {cost} vs {other}"
            );
        }
        costs.push(cost);
        if i == WARMUP {
            eprintln!(
                "[{label}] rows={} enabled={} vars={} constraints={} n={SAMPLES} warmup={WARMUP}",
                pin.len(),
                pin.iter().filter(|r| r.enabled).count(),
                size.variables,
                size.constraints
            );
        }
        if i >= WARMUP {
            for (name, elapsed) in [
                ("edit+solve", normal),
                ("edit+solve (pinned rows)", pinned),
                ("project tables", projection),
                ("project tables (pinned rows)", reuse),
                ("expand to BalanceModel", expansion),
                ("assemble to progress", assembly),
                ("parse + solve + decode", solved - assembly),
                ("prepared RHS + decode", rhs),
            ] {
                times.entry(name).or_default().push(elapsed);
            }
        }
    }
    for (name, mut samples) in times {
        samples.sort_unstable();
        let us = |p: usize| samples[(p * SAMPLES).div_ceil(100) - 1].as_secs_f64() * 1e6;
        eprintln!(
            "[{label}] {name:>29} p50={:.2} us p95={:.2} us",
            us(50),
            us(95)
        );
    }
    costs
}

#[test]
#[ignore = "release timings for repeated Space Age universe target edits"]
fn universe_rhs_timings() {
    let raw = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump.json"
    ))
    .unwrap();
    let store = PrototypeStore::load(&serde_json::from_slice(&raw).unwrap()).unwrap();
    drop(raw);
    let _ = measure("Nauvis quantum", &store, planned(&store));

    // The disabled rows are the only reason Vulcanus contributes sources.
    // Check the entire source table, column count and all sampled costs.
    let control = |n| {
        let rt = mount(&store, smelter(n));
        let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
        let problem = model(&snapshot);
        assert_eq!(
            problem
                .sources
                .keys()
                .any(|f| f.location == Location::planet("vulcanus")),
            n > 0
        );
        (problem.sources, problem.flows.len())
    };
    let _ = control(0);
    assert_eq!(control(1), control(10_000));
    let one = measure("smelter + 1 disabled", &store, smelter(1));
    let many = measure("smelter + 10000 disabled", &store, smelter(10_000));
    for (a, b) in one.into_iter().zip(many) {
        assert!((a - b).abs() <= 1e-8 * a.abs().max(1.0));
    }
}
