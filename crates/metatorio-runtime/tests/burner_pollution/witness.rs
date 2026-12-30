//! A zero-load machine can introduce the only legal outlet for a category
//! balance. Its conversion remains necessary even if no burner is operating.
use super::*;
use metatorio_core::{LocalLocatedMechanic, LocatedMechanic};
use metatorio_runtime::{
    CleanupAction, CommandEffect, RuntimeCommand, UniverseMechanicEntry, UniverseSolveResult,
    analysis::PlanColumn,
};

const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const STANDBY: &str = "without-ash-slot";

fn installation(multiplier: f64, product: f64) -> Runtime {
    configured(multiplier, product, false)
}

fn configured(multiplier: f64, product: f64, cleanup: bool) -> Runtime {
    let mut data = raw();
    data["item"][CARBON]["fuel_emissions_multiplier"] = json!(multiplier);
    data["item"][STANDBY] = json!({"place_result":STANDBY,"stack_size":1});
    let mut spare = data["assembling-machine"][MACHINE].clone();
    spare["energy_source"]["burnt_inventory_size"] = json!(0);
    spare["collision_box"] = json!([[-3.2, -3.2], [3.2, 3.2]]);
    data["assembling-machine"][STANDBY] = spare;

    // For planning, only the machine with the ash slot is installed. Its demand
    // key requires exact balance. Force 150 kW through a non-spent S, keep
    // B_S=0 and demand at most one 75 kW machine. Only the planner can
    // introduce the spare, whose unused D permits the remaining 75/150 kW.
    let mut f = anonymous(F.0, 1., false);
    f.targets[0].amount = product;
    for (id, flow, amount) in [
        (30, supply(), 0.),
        (31, item(CARBON), -0.06),
        (32, air(), 0.2 * multiplier * product),
    ] {
        f.targets.push(FlowTarget {
            id: TargetId(id),
            flow,
            amount,
        });
    }
    // A supported side row keeps the same seed table in CG, including the
    // source columns. It also requires a compact-support solve before commit.
    let soil = |location| {
        cap(
            Indicator::Supply(Resource {
                flow: item("soil"),
                location,
            }),
            20.,
        )
    };
    if cleanup {
        // Reproduce a hand-built line with two unused machines and no side rows.
        f.budgets.clear();
        let mut spare = f.mechanics[0].clone();
        spare.id = MechanicId(27);
        assert_eq!(spare.mechanic.kind(), MechanicKind::Recipe);
        *spare.mechanic.components_mut().machine.unwrap() = STANDBY.into();
        f.mechanics.push(spare);
    } else {
        f.budgets = vec![soil(None)];
    }
    let site = Location::planet("nauvis");
    let at = |flow: &DualVar| LocatedDualVar::new(site.clone(), flow.clone());
    let u = UniverseDocument {
        id: U,
        strict_source: true,
        targets: f
            .targets
            .iter()
            .map(|r| LocatedTarget {
                id: TargetId(r.id.0 + 100),
                flow: at(&r.flow),
                amount: r.amount,
            })
            .collect(),
        external_inputs: f
            .external_inputs
            .iter()
            .map(|r| LocatedExternalInput {
                id: ExternalInputId(r.id.0 + 100),
                flow: at(&r.flow),
                penalty: r.penalty,
            })
            .collect(),
        mechanics: f
            .mechanics
            .iter()
            .map(|r| UniverseMechanicEntry {
                id: MechanicId(r.id.0 + 100),
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: site.clone(),
                    mechanic: r.mechanic.clone(),
                }),
            })
            .collect(),
        budgets: if cleanup {
            vec![]
        } else {
            vec![soil(Some(site))]
        },
        ..Default::default()
    };
    let mut p = ProjectDocument {
        id: P,
        context_id: Some("py".into()),
        factories: vec![f],
        universes: vec![u],
        ..Default::default()
    };
    p.settings.all_accessible = true;
    p.settings.solver = LpSolver::Highs;
    p.planning.preserve_existing_mechanics = false;
    p.planning.alternative_count = Some(2);
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![p],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("py".into(), PrototypeStore::load(&data).unwrap())
        .unwrap();
    rt
}

fn standby(rt: &Runtime, scope: AnalysisScope) -> MechanicId {
    let expected_site = match scope {
        AnalysisScope::Factory(_) => None,
        AnalysisScope::Universe(_) => Some(Location::planet("nauvis")),
    };
    rt.state()
        .read_scope(P, scope)
        .unwrap()
        .rows()
        .find(|r| {
            r.enabled
                && r.location == expected_site.as_ref()
                && r.local()
                    .and_then(|m| m.machine)
                    .is_some_and(|m| m.id == STANDBY)
        })
        .expect("missing zero-load outlet witness after writeback")
        .id
}

fn verify<'a>(
    product: f64,
    multiplier: f64,
    cost: f64,
    spare_load: f64,
    flows: impl Iterator<Item = (&'a DualVar, f64)>,
) {
    // Original 3x3 footprint versus 7x7 for the spare. The forced negative
    // carbon target supplies the fuel itself, so no purchases are due.
    near(cost, 9. * product);
    near(spare_load, 0.);
    let flows: std::collections::HashMap<_, _> = flows.collect();
    let read = |k: &DualVar| flows.get(k).copied().unwrap_or_default();
    near(read(&item(PRODUCT)), product);
    near(read(&item(CARBON)), -0.06);
    near(read(&air()), 0.2 * multiplier * product);
    near(read(&supply()), 0.);
    near(read(&demand()), 0.);
    let DualVar::ItemFuel { category, .. } = demand() else {
        unreachable!()
    };
    near(
        read(&DualVar::ItemFuel {
            category,
            has_burnt_result: false,
        }),
        150_000. - 75_000. * product,
    );
}

fn ordinary(multiplier: f64, product: f64, mode: PlanMode) {
    let mut rt = installation(multiplier, product);
    mode.install(&mut rt);
    assert!(matches!(
        rt.solve_factory(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let result = rt.auto_plan(P, F).unwrap();
    // Assert the selected model directly, independent of auxiliary columns.
    assert_eq!(
        matches!(
            result.report.plan.as_ref().unwrap().method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        mode == PlanMode::Optimized
    );
    assert_eq!(result.report.conversion_witnesses, Some(1));
    verify_ordinary(&rt, result, product, multiplier);
}

fn verify_ordinary(rt: &Runtime, result: SolveResult, product: f64, multiplier: f64) {
    let SolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = result.status
    else {
        panic!("writeback cannot be solved")
    };
    let id = standby(rt, AnalysisScope::Factory(F));
    let row = mechanics.iter().find(|r| r.mechanic == id).unwrap();
    verify(
        product,
        multiplier,
        cost,
        row.amount,
        flows.iter().map(|r| (&r.flow, r.amount)),
    );
}

fn located(multiplier: f64, product: f64, mode: PlanMode) {
    let mut rt = installation(multiplier, product);
    mode.install(&mut rt);
    assert!(matches!(
        rt.solve_universe(P, U).unwrap().status,
        UniverseSolveStatus::NotSolved { .. }
    ));
    let result = rt.auto_plan_universe(P, U).unwrap();
    assert_eq!(
        matches!(
            result.report.plan.as_ref().unwrap().method,
            metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
        ),
        mode == PlanMode::Optimized
    );
    assert_eq!(result.report.conversion_witnesses, Some(1));
    verify_located(&rt, result, product, multiplier);
}

fn verify_located(rt: &Runtime, result: UniverseSolveResult, product: f64, multiplier: f64) {
    let UniverseSolveStatus::Solved {
        cost,
        flows,
        mechanics,
    } = result.status
    else {
        panic!("universe writeback cannot be solved")
    };
    let id = standby(rt, AnalysisScope::Universe(U));
    let row = mechanics.iter().find(|r| r.mechanic == id).unwrap();
    assert_eq!(row.location, Location::planet("nauvis"));
    verify(
        product,
        multiplier,
        cost,
        row.amount,
        flows
            .iter()
            .filter(|r| r.flow.location == row.location)
            .map(|r| (&r.flow.flow, r.amount)),
    );
}

#[test]
fn factory_metered_full() {
    ordinary(3.5, 1., PlanMode::Physical);
}

#[test]
fn factory_metered_cg() {
    ordinary(3.5, 1., PlanMode::Optimized);
}

#[test]
fn factory_neutral_full() {
    ordinary(1., 0., PlanMode::Physical);
}

#[test]
fn factory_neutral_cg() {
    ordinary(1., 0., PlanMode::Optimized);
}

#[test]
fn universe_metered_full() {
    located(3.5, 0., PlanMode::Physical);
}

#[test]
fn universe_metered_cg() {
    located(3.5, 0., PlanMode::Optimized);
}

#[test]
fn universe_neutral_full() {
    located(1., 1., PlanMode::Physical);
}

#[test]
fn universe_neutral_cg() {
    located(1., 1., PlanMode::Optimized);
}

// Check the actual re-solve returned by the command, preserving witness
// identity even when all the active variables belong to item conversion.
fn check_command(
    rt: &Runtime,
    target: AnalysisScope,
    effect: CommandEffect,
    multiplier: f64,
    product: f64,
    protected: Option<usize>,
) {
    let CommandEffect::Solve(solved) = effect else {
        panic!("expected a solve: {effect:?}")
    };
    assert_eq!(solved.scope_key(), (P, target));
    assert_eq!(solved.report().conversion_witnesses, protected);
    match (target, solved) {
        (AnalysisScope::Factory(F), metatorio_runtime::ScopedSolution::Factory(s)) => {
            verify_ordinary(rt, s.into_result(), product, multiplier);
        }
        (AnalysisScope::Universe(U), metatorio_runtime::ScopedSolution::Universe(s)) => {
            verify_located(rt, s.into_result(), product, multiplier);
        }
        (_, other) => panic!("expected a witness-preserving solve: {other:?}"),
    }
}

#[test]
fn candidate_frontier_exposes_the_outlet_and_its_point_replays() {
    for target in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        for multiplier in [1., 3.5] {
            let mut rt = installation(multiplier, 1.);
            let run = rt
                .analysis_task(P, target)
                .unwrap()
                .resolve()
                .unwrap()
                .analyze_run(
                    true,
                    AnalysisQuery::Frontier {
                        x: Indicator::Cost,
                        y: Indicator::Machines,
                        budgets: vec![],
                        budget: 5,
                        tolerance: 1e-6,
                    },
                    |_, _| {},
                )
                .unwrap();
            let AnalysisResult::Frontier(frontier) = &run.report().result else {
                unreachable!()
            };
            let [point] = frontier.points.as_slice() else {
                panic!("one efficient plan expected")
            };
            near(point.cost, 9.);
            near(point.y, 1.);
            let idle = point
                .mechanics
                .iter()
                .find(|r| r.amount == 0.)
                .expect("the supported point must include its zero-load outlet");
            let row = match (&idle.column, target) {
                (PlanColumn::Factory(m), AnalysisScope::Factory(_)) => m,
                (PlanColumn::Universe(LocatedMechanic::Local(m)), AnalysisScope::Universe(_)) => {
                    assert_eq!(m.location, Location::planet("nauvis"));
                    &m.mechanic
                }
                _ => panic!("wrong site or mechanism"),
            };
            assert_eq!(row.kind(), MechanicKind::Recipe);
            assert_eq!(row.components().machine.unwrap().id, STANDBY);
            assert!(run.apply(&mut rt, 0).unwrap().changed);
            let effect = rt
                .run_command(&RuntimeCommand::Recompute { project: P, target })
                .unwrap();
            check_command(&rt, target, effect, multiplier, 1., None);
        }
    }
}

#[test]
fn cleanup_without_budgets_removes_only_the_redundant_idle_row() {
    for target in [AnalysisScope::Factory(F), AnalysisScope::Universe(U)] {
        for multiplier in [1., 3.5] {
            let mut rt = configured(multiplier, 0., true);
            let spare_id = standby(&rt, target);
            let cmd = RuntimeCommand::Cleanup {
                project: P,
                target,
                action: CleanupAction::RemoveUnused,
            };
            let effect = rt.run_command(&cmd).unwrap();
            check_command(&rt, target, effect, multiplier, 0., Some(1));
            assert_eq!(standby(&rt, target), spare_id);
            assert_eq!(rt.state().read_scope(P, target).unwrap().rows().count(), 2);
            // The outlet is now the sole idle row. Cleaning again is a no-op.
            let before = rt.state().read_snapshot();
            let effect = rt.run_command(&cmd).unwrap();
            assert!(before.is_current(rt.state()));
            check_command(&rt, target, effect, multiplier, 0., Some(1));
        }
    }
}
