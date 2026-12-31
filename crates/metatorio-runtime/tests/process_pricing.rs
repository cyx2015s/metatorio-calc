//! A third-party electric bath. Only the installed provider can fulfill this order.
#![cfg(feature = "highs")]

#[path = "../../../tests/support/heap.rs"]
mod heap;
#[allow(dead_code)] // This host installs a custom process catalog.
#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;
#[path = "../../../example/extensions/plating/provider.rs"]
mod plating;
#[path = "../../../example/extensions/plating/pricing.rs"]
mod policy;

use ecs_app::App;
use metatorio_core::{
    DualVar, IdWithQuality, LocatedMechanic, Location, ProcessKey, Processes,
    mechanic::MechanicComponents,
};
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::{
    AppDocument, AppMessage, BudgetEdit, Diagnostic, ExternalInputId, LpSolver, MechanicId,
    MechanicListAction, Runtime, RuntimeError, ScopeAction, ScopedSolution, SolveStatus, TargetId,
    UniverseSolveStatus,
    analysis::{AnalysisScope, Budget, Indicator},
    column_gen::{Algorithm, Decision, Expanded, Pricing, Round, Scan},
    factorio,
    solve::{FailureReason, PlanMethod},
};
use order::{F, P, U};
use planner::PlanMode;
use serde_json::json;
use std::sync::Arc;

const SCOPES: [AnalysisScope; 2] = [AnalysisScope::Factory(F), AnalysisScope::Universe(U)];

fn install(provider: Provider, mode: PlanMode) -> Runtime {
    mount(order(), provider, mode)
}

fn order() -> AppDocument {
    let mut project = order::project(
        "plating",
        [(
            [TargetId(4), TargetId(5)],
            DualVar::Item("plated".into()),
            1.,
        )],
        [
            (
                [ExternalInputId(6), ExternalInputId(7)],
                DualVar::Item("blank".into()),
                0.5,
            ),
            (
                [ExternalInputId(8), ExternalInputId(9)],
                DualVar::Electricity,
                0.,
            ),
        ],
    );
    project.settings.solver = LpSolver::Highs;
    project
        .settings
        .orbital_transport_costs
        .item_flow_penalty_per_sec = 0.25;
    project.planning.preserve_existing_mechanics = true;
    project.planning.ignore_surface_conditions = false;
    let budgets = vec![
        Budget {
            metric: Indicator::Machine(plating::BATH.into()),
            min: Some(1.),
            max: None,
            penalty: None,
        },
        Budget {
            metric: Indicator::Power,
            min: None,
            max: Some(1.),
            penalty: None,
        },
    ];
    let (local, universe) = crate::planner::paired(&mut project);
    local.strict_sink = true;
    local.budgets = budgets.clone();
    universe.strict_sink = true;
    universe.budgets = budgets;

    AppDocument::from_projects(vec![project])
}

fn mount(doc: AppDocument, provider: Provider, mode: PlanMode) -> Runtime {
    with_pricing(doc, provider, mode, None)
}

fn with_pricing(
    doc: AppDocument,
    provider: Provider,
    mode: PlanMode,
    policy: Option<(&str, Provider)>,
) -> Runtime {
    let data = serde_json::from_str(include_str!(
        "../../../example/extensions/plating/dump.json"
    ))
    .unwrap();
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(provider);
    let choice = policy.map(|(id, provider)| {
        app.provide::<Provider>(provider);
        id
    });
    let mut games = app.try_finish(Games::assemble).unwrap();
    if let Some(id) = choice {
        games
            .set_preference("factorio", "pricing", Preference::Provider(id.into()))
            .unwrap();
    }
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_games(games).unwrap();
    mode.install(&mut rt);
    let store = PrototypeStore::load_with(&data, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("plating".into(), store).unwrap();
    rt
}

fn rated(rack: u16) -> ProcessKey {
    ProcessKey::new(
        plating::ID,
        plating::REVISION,
        &plating::Setting { current: 4, rack },
    )
    .unwrap()
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-8 * expected.abs().max(1.),
        "{actual} != {expected}"
    );
}

fn check_delivery<const N: usize>(
    rt: &Runtime,
    scope: AnalysisScope,
    solved: &ScopedSolution,
    loads: [(u16, f64); N],
    expected: f64,
) -> [MechanicId; N] {
    assert_eq!(solved.scope_key(), (P, scope));
    let site = (scope == U.into()).then(|| Location::planet("nauvis"));
    let choices = loads.map(|(rack, _)| rated(rack));
    let mut selected = [None; N];
    // At the intersection of two hard bounds a neighboring current can
    // survive publication with roundoff-sized activity. Check every load.
    let mut check = |id,
                     fields: MechanicComponents<'_>,
                     location: Option<&Location>,
                     amount,
                     unit_cost,
                     hanger: [f64; 2]| {
        let Some(i) = choices.iter().position(|key| fields.process == Some(key)) else {
            close(amount, 0.);
            return;
        };
        assert!(selected[i].replace(id).is_none());
        assert_eq!(location, site.as_ref());
        assert_eq!(fields.machine, Some(&IdWithQuality::from(plating::BATH)));
        let (rack, load) = loads[i];
        close(amount, load);
        // Each rack returns every hanger. Neither the net balance nor
        // the price of the whole order tells us the two gross flows.
        let (hangers, price) = match rack {
            0 => (2., 2.5),
            512 => (4., 3.5),
            _ => panic!("unexpected rack {rack}"),
        };
        close(unit_cost, price);
        close(hanger[0], -hangers * load);
        close(hanger[1], hangers * load);
    };
    fn hangers<K: metatorio_runtime::flow::FlowKey>(
        ports: &metatorio_factorio_output::ActivityPorts<K>,
        site: Option<&Location>,
    ) -> [f64; 2] {
        let hanger = DualVar::Item("hanger".into());
        let mut totals = [0.; 2];
        for (key, rate) in ports.iter().filter(|(k, _)| k.flow() == &hanger) {
            assert_eq!(key.location(), site);
            totals[usize::from(rate > 0.)] += rate;
        }
        totals
    }
    match solved {
        ScopedSolution::Factory(s) => {
            let SolveStatus::Solved { cost, .. } = &s.status else {
                panic!("{s:?}")
            };
            close(*cost, expected);
            let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
            let delivery = snapshot.delivery(s).unwrap();
            assert_eq!(s.report.budgets.len(), snapshot.frame().budgets.len());
            let plated = delivery
                .settlement
                .get(&DualVar::Item("plated".into()))
                .unwrap();
            close(plated.goal.unwrap(), 1.);
            close(plated.solved.unwrap(), 1.);
            let blank = delivery
                .settlement
                .get(&DualVar::Item("blank".into()))
                .unwrap();
            close(blank.exchange.purchase, 1.);
            for activity in delivery.activities.iter() {
                let m = activity.row;
                check(
                    m.mechanic,
                    activity.definition.components(),
                    None,
                    m.amount,
                    m.cost,
                    hangers(&activity.ports, None),
                );
            }
        }
        ScopedSolution::Universe(s) => {
            let UniverseSolveStatus::Solved { cost, .. } = &s.status else {
                panic!("{s:?}")
            };
            close(*cost, expected);
            let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
            let delivery = snapshot.delivery(s).unwrap();
            assert_eq!(s.report.budgets.len(), snapshot.frame().budgets.len());
            for activity in &delivery.activities {
                let m = activity.row;
                if let LocatedMechanic::Local(local) = activity.definition {
                    check(
                        m.mechanic,
                        local.mechanic.components(),
                        Some(&local.location),
                        m.amount,
                        m.cost,
                        hangers(&activity.ports, Some(&local.location)),
                    );
                } else {
                    close(m.amount, 0.);
                }
            }
        }
    };
    let report = solved.report();
    let [baths, megawatts, ..] = report.budgets.as_slice() else {
        panic!("{report:?}")
    };
    close(baths.value, 1.);
    close(megawatts.value, 1.);
    assert_eq!(report.supplies.len(), 2);
    for (flow, amount, charge) in [
        (DualVar::Item("blank".into()), 1., 0.5),
        (DualVar::Electricity, 1e6, 0.),
    ] {
        let bought = report
            .supplies
            .iter()
            .find(|p| p.resource.flow == flow)
            .unwrap();
        assert_eq!(bought.resource.location, site);
        close(bought.amount, amount);
        close(bought.cost, charge);
    }
    selected.map(|id| id.expect("the rated bath must carry the order"))
}

fn plan_and_replay(
    rt: &mut Runtime,
    scope: AnalysisScope,
    mode: PlanMode,
    rack: u16,
    cost: f64,
) -> MechanicId {
    let planned = rt.auto_plan_scope(P, scope).unwrap();
    let plan = planned.report().plan.as_ref().unwrap();
    close(plan.objective, cost);
    match mode {
        PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
        PlanMode::Optimized => assert!(
            matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
            "{plan:?}"
        ),
    }
    let loads = [(rack, 1.)];
    let [id] = check_delivery(rt, scope, &planned, loads, cost);
    let replay = rt.solve_scope(P, scope).unwrap();
    assert_eq!(check_delivery(rt, scope, &replay, loads, cost), [id]);
    id
}

fn limits(rt: &Runtime, scope: AnalysisScope, edit: impl FnOnce(&mut Vec<Budget>)) -> AppMessage {
    let before = rt.state().read_scope(P, scope).unwrap().budgets();
    let mut budgets = before.to_vec();
    edit(&mut budgets);
    AppMessage::edit(
        P,
        scope,
        ScopeAction::SetBudgets(BudgetEdit {
            expected: Some(before.to_vec()),
            budgets,
        }),
    )
}

fn disable(rt: &mut Runtime, scope: AnalysisScope, mechanic: MechanicId) {
    rt.dispatch(AppMessage::edit(
        P,
        scope,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic,
            enabled: false,
        }),
    ))
    .unwrap();
}

#[test]
fn no_mix_of_off_rated_currents_can_meet_both_limits() {
    // MW >= bath count >= 1. The cap forces equality, so even a fractional
    // mixture can only use dial 4. One blank and four hanger movements give
    // 1 tile + 0.5 per blank + (1 in + 1 out + 4) * 0.25 = 3.
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(plating::provider(1..=7, [0]), mode);
        for scope in SCOPES {
            let only_feasible = plan_and_replay(&mut rt, scope, mode, 0, 3.);
            disable(&mut rt, scope, only_feasible);
            let before = rt.state().revision();
            let error = Diagnostic::from(rt.auto_plan_scope(P, scope).unwrap_err());
            assert_eq!(error.reason, Some(FailureReason::Infeasible), "{error:?}");
            // The complete universe can list unused launch capacities as
            // structural gaps. None of the bath's actual inputs are missing.
            for key in error
                .no_provider
                .iter()
                .chain(error.located_no_provider.iter().map(|k| &k.flow))
            {
                assert!(
                    !matches!(key, DualVar::Electricity | DualVar::Item(_)),
                    "{error:?}"
                );
            }
            assert_eq!(rt.state().revision(), before);
            // At exactly 17/16 MW only the two adjacent currents can replace
            // dial 4. Half a bath of each supplies the same order and cost.
            rt.dispatch(limits(&rt, scope, |rows| rows[1].max = Some(17. / 16.)))
                .unwrap();
            let recovered = rt.auto_plan_scope(P, scope).unwrap();
            close(recovered.report().plan.as_ref().unwrap().objective, 3.);
            let replay = rt.solve_scope(P, scope).unwrap();
            close(replay.report().budgets[0].value, 1.);
            close(replay.report().budgets[1].value, 17. / 16.);
        }
    }
}

#[test]
fn equal_net_ports_still_charge_the_actual_hanger_returns() {
    // The first declaration is feasible but needs eight hanger transfers per
    // second instead of four. Only the gross throughput distinguishes them.
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(plating::provider(4..=4, [512, 0]), mode);
        for scope in SCOPES {
            let cheap = plan_and_replay(&mut rt, scope, mode, 0, 3.);
            let rows = rt.state().read_scope(P, scope).unwrap();
            let entity = rows.row_entity(rows.index(cheap).unwrap()).unwrap();
            disable(&mut rt, scope, cheap);
            let replacement = plan_and_replay(&mut rt, scope, mode, 512, 4.);
            assert_ne!(replacement, cheap);
            let rows = rt.state().read_scope(P, scope).unwrap();
            let index = rows.index(cheap).unwrap();
            assert_eq!(rows.row_entity(index), Some(entity));
            let original = rows.row(index);
            assert!(!original.enabled);
            assert_eq!(original.local().unwrap().process, Some(&rated(0)));
        }
    }
}

// A plausible edit to the DTO, not a failed mass balance. At 1/s the two
// modes draw the same power and blanks, but a 50/50 mix uses 3 hangers/s
// instead of 3.5 and violates the 0.25 allowance for the first rack.
fn check_edited_mix(rt: &Runtime, replay: &ScopedSolution, ids: [MechanicId; 2]) {
    use metatorio_runtime::{MechanicSolution, Published};
    let shift = |m: &mut MechanicSolution| {
        if ids.contains(&m.mechanic) {
            m.amount = 0.5;
        }
    };
    let v = replay.revision();
    let redisplayed = replay.clone().at_revision(v + 1).at_revision(v);
    match (replay, redisplayed) {
        (ScopedSolution::Factory(point), ScopedSolution::Factory(cache)) => {
            let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
            let mut edited = point.clone().into_result();
            let SolveStatus::Solved { mechanics, .. } = &mut edited.status else {
                unreachable!()
            };
            mechanics.iter_mut().for_each(shift);
            snapshot
                .frame()
                .settlement(&edited, &snapshot.store)
                .unwrap();
            assert!(snapshot.delivery(&Published::detached(edited)).is_err());
            assert!(snapshot.delivery(&cache).is_err());
        }
        (ScopedSolution::Universe(point), ScopedSolution::Universe(cache)) => {
            let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
            let mut edited = point.clone().into_result();
            let UniverseSolveStatus::Solved { mechanics, .. } = &mut edited.status else {
                unreachable!()
            };
            mechanics.iter_mut().for_each(|m| shift(&mut m.load));
            snapshot
                .frame()
                .settlement(&edited, &snapshot.store, snapshot.resolve_accessibility())
                .unwrap();
            assert!(snapshot.delivery(&Published::detached(edited)).is_err());
            assert!(snapshot.delivery(&cache).is_err());
        }
        _ => unreachable!(),
    }
}

#[test]
fn a_limit_on_one_native_choice_survives_reordering_and_refuses_a_missing_mode() {
    use metatorio_runtime::{
        ProjectImport,
        analysis::{AnalysisQuery, AnalysisResult, LinearIndicator},
    };
    // Both racks have the same host, power and material balance. At 1/s
    // assign 1/4 to rack 0, 3/4 to rack 512. Increasing the quota by one
    // moves cost from four to three per unit. No derived recipe is needed.
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        // Start with a strictly worse unmetered witness. An optimal plan
        // still needs the other unmetered rack when the quota is binding.
        let mut rt = install(plating::provider(4..=4, [1024, 0, 512]), mode);
        let save = |rt: &Runtime| serde_json::to_value(rt.document_for_save(P).unwrap()).unwrap();
        let unmetered = save(&rt);
        for scope in SCOPES {
            let mut indicator = LinearIndicator::parse(include_str!(
                "../../../example/extensions/plating/limit.json"
            ))
            .unwrap();
            if scope == U.into() {
                indicator.terms[0].location = Some(Location::planet("nauvis"));
            }
            let limit = Budget {
                metric: Indicator::Linear(Box::new(indicator)),
                min: None,
                max: Some(0.25),
                penalty: None,
            };
            rt.dispatch(limits(&rt, scope, |rows| rows.push(limit)))
                .unwrap();
        }
        // Even with empty workshops the budget requires a provider key.
        let metered = save(&rt);
        let load = |file: &serde_json::Value| {
            ProjectImport::parse(&file.to_string())
                .unwrap()
                .into_document()
                .unwrap()
        };
        for header in [unmetered["schema_version"].clone(), json!(2)] {
            let mut wrong = metered.clone();
            wrong["schema_version"] = header;
            assert!(ProjectImport::parse(&wrong.to_string()).is_err());
        }
        let mut unavailable = mount(load(&metered), plating::provider(4..=4, [512]), mode);
        let before = unavailable.state().read_snapshot();
        let loads = [(0, 0.25), (512, 0.75)];
        let saved = SCOPES.map(|scope| {
            assert!(unavailable.auto_plan_scope(P, scope).is_err());
            assert!(before.is_current(unavailable.state()));
            let solution = rt.auto_plan_scope(P, scope).unwrap();
            let plan = solution.report().plan.as_ref().unwrap();
            close(plan.objective, 3.75);
            close(solution.report().budgets[2].value, 0.25);
            check_delivery(&rt, scope, &solution, loads, 3.75)
        });
        let mut restored = mount(
            load(&save(&rt)),
            plating::provider(4..=4, [0, 512, 1024]),
            mode,
        );
        for (scope, ids) in SCOPES.into_iter().zip(saved) {
            let replay = restored.solve_scope(P, scope).unwrap();
            assert_eq!(check_delivery(&restored, scope, &replay, loads, 3.75), ids);
            check_edited_mix(&restored, &replay, ids);
            let prices = restored
                .analysis_snapshot(P, scope)
                .unwrap()
                .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
                .unwrap();
            let AnalysisResult::RecipeLoss(prices) = prices.result else {
                panic!()
            };
            close(prices.cost, 3.75);
            close(prices.dual_cost, prices.cost);
            close(prices.budgets[2].usage.value, 0.25);
            close(prices.budgets[2].max_price.unwrap(), -1.);
            let more = limits(&restored, scope, |b| b[2].max = Some(0.5));
            restored.dispatch(more).unwrap();
            match &replay {
                ScopedSolution::Factory(old) => assert!(
                    restored
                        .solve_snapshot_inputs(P, F)
                        .unwrap()
                        .delivery(old)
                        .is_err()
                ),
                ScopedSolution::Universe(old) => assert!(
                    restored
                        .universe_snapshot_inputs(P, U)
                        .unwrap()
                        .delivery(old)
                        .is_err()
                ),
            }
            let new = restored.auto_plan_scope(P, scope).unwrap();
            close(new.report().plan.as_ref().unwrap().objective, 3.5);
            close(new.report().budgets[2].value, 0.5);
            check_delivery(&restored, scope, &new, [(0, 0.5), (512, 0.5)], 3.5);
        }
    }
}

#[test]
fn the_small_nonzero_demand_above_a_device_allowance_survives_late_admission() {
    use metatorio_runtime::analysis::{LinearIndicator, LinearTerm, Measure};
    // The rated bath is the only feasible point. Its demand after the
    // allowance is tiny. The initial 3/4-speed point exceeds it by 1/16 MW.
    let excess = 2f64.powi(-31);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = install(plating::provider(3..=4, [0]), mode);
        for scope in SCOPES {
            let term = |measure, factor| LinearTerm {
                location: (scope == U.into()).then(|| Location::planet("nauvis")),
                measure,
                factor,
            };
            let net = LinearIndicator {
                version: 1,
                id: "plating:excess".into(),
                label: "Demand above the per-bath allowance".into(),
                unit: "MW".into(),
                assumptions: vec![],
                terms: vec![
                    term(Measure::NetInput(DualVar::Electricity), 1.),
                    term(Measure::Machine(plating::BATH.into()), -(1. - excess)),
                ],
            };
            rt.dispatch(limits(&rt, scope, |rows| {
                rows.push(Budget {
                    metric: Indicator::Linear(Box::new(net)),
                    min: None,
                    max: Some(0.01),
                    penalty: None,
                })
            }))
            .unwrap();
            let solved = rt.auto_plan_scope(P, scope).unwrap();
            let plan = solved.report().plan.as_ref().unwrap();
            if mode == PlanMode::Optimized {
                assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
                    "{plan:?}"
                );
            }
            close(plan.objective, 3.);
            assert_eq!(solved.report().budgets[2].value, excess);
            let replay = rt.solve_scope(P, scope).unwrap();
            assert_eq!(replay.report().budgets[2].value, excess);
        }
    }
}

#[test]
fn a_mod_can_prioritize_one_typed_setting_without_owning_the_prices() {
    // Trial, independent expanded scan and the built-in pricer must all
    // produce the same feasible order. Deliberately remove the favorite
    // before re-planning, so the custom policy also has to finish its search.
    for (id, policy) in [
        (policy::POLICY, policy::provider().unwrap()),
        (
            "audit",
            Provider::new::<Pricing>(
                "audit",
                "Audit",
                "Audit the expanded columns",
                Arc::new(Expanded),
            ),
        ),
    ] {
        let mut rt = with_pricing(
            order(),
            plating::provider(1..=7, [512, 0]),
            PlanMode::Optimized,
            Some((id, policy)),
        );
        for scope in SCOPES {
            let solved = rt.auto_plan_scope(P, scope).unwrap();
            let summary = solved.report().plan.as_ref().unwrap();
            let PlanMethod::ColumnGeneration {
                pricing,
                added_columns,
                ..
            } = &summary.method
            else {
                panic!("{summary:?}");
            };
            assert_eq!(pricing, id);
            assert!(*added_columns > 0 && summary.candidates < 14);
            let [cheap] = check_delivery(&rt, scope, &solved, [(0, 1.)], 3.);
            disable(&mut rt, scope, cheap);
            plan_and_replay(&mut rt, scope, PlanMode::Optimized, 512, 4.);
        }
    }
}

#[test]
fn omitting_the_only_feasible_setting_or_reusing_an_offer_cannot_modify_the_order() {
    #[derive(Clone, Copy)]
    enum Broken {
        OmitRated,
        HideOffer,
        Duplicate,
    }
    impl Algorithm for Broken {
        fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
            let key = rated(0);
            let mut improving = None;
            for i in 0..round.family_count() {
                match self {
                    Self::OmitRated => round.probe(i, |p| p.process() != Some(&key), |_| {})?,
                    Self::HideOffer | Self::Duplicate => {
                        round.scan(i, Scan::Compiled, |offer| {
                            if offer.process() == Some(&key) {
                                improving = Some(offer);
                            }
                        })?
                    }
                }
            }
            if let Self::Duplicate = self {
                let offer = improving.expect("the rated setting improves feasibility");
                return Ok(Decision::Admit(vec![offer, offer]));
            }
            Ok(Decision::NoImprovement)
        }
    }
    for policy in [Broken::OmitRated, Broken::HideOffer, Broken::Duplicate] {
        let mut rt = with_pricing(
            order(),
            plating::provider(1..=7, [0]),
            PlanMode::Optimized,
            Some((
                "broken",
                Provider::new::<Pricing>(
                    "broken",
                    "Broken",
                    "Try to falsify the certificate",
                    Arc::new(policy),
                ),
            )),
        );
        let before = rt.state().read_snapshot();
        for scope in SCOPES {
            let result = rt.auto_plan_scope(P, scope);
            assert!(
                matches!(result, Err(RuntimeError::InvalidValue(_))),
                "{result:?}"
            );
            assert!(before.is_current(rt.state()));
        }
        let mut games = rt.games().clone();
        games
            .set_preference("factorio", "pricing", Preference::Default)
            .unwrap();
        rt.install_games(games).unwrap();
        for scope in SCOPES {
            plan_and_replay(&mut rt, scope, PlanMode::Optimized, 0, 3.);
        }
    }
}

/// Run this test alone with --ignored --nocapture --test-threads=1. Each
/// stage measures the Rust heap above its own starting level, excluding HiGHS.
#[test]
#[ignore = "7 currents × METATORIO_PLATING_RACKS (8192 by default)"]
fn plating_scale() {
    let racks: u16 = std::env::var("METATORIO_PLATING_RACKS").map_or(8192, |v| v.parse().unwrap());
    assert!(racks > 0);
    let mode = match std::env::var("METATORIO_PLATING_PLAN").as_deref() {
        Ok("physical") => PlanMode::Physical,
        Ok("optimized") | Err(std::env::VarError::NotPresent) => PlanMode::Optimized,
        _ => panic!("METATORIO_PLATING_PLAN must be physical or optimized"),
    };
    heap::enable(true);
    let (mut rt, elapsed, memory) =
        heap::measure(|| install(plating::provider(1..=7, (0..racks).rev()), mode));
    let store = rt.context_store_by_id("plating").unwrap();
    let points = Processes::modes(store)
        .filter(|(key, _)| key.provider == plating::ID)
        .count();
    assert_eq!(points, 7 * usize::from(racks));
    eprintln!(
        "plating mode={mode:?} points={points} install {elapsed:?} {}",
        json!(memory)
    );
    for scope in SCOPES {
        let (plan, elapsed, memory) = heap::measure(|| rt.auto_plan_scope(P, scope).unwrap());
        let summary = plan.report().plan.as_ref().unwrap();
        eprintln!(
            "{scope:?} plan {elapsed:?} {} {}",
            json!(memory),
            json!(summary)
        );
        close(summary.objective, 3.);
        let selected = check_delivery(&rt, scope, &plan, [(0, 1.)], 3.);
        let (replay, elapsed, memory) = heap::measure(|| rt.solve_scope(P, scope).unwrap());
        eprintln!("{scope:?} replay {elapsed:?} {}", json!(memory));
        assert_eq!(check_delivery(&rt, scope, &replay, [(0, 1.)], 3.), selected);
    }
    heap::enable(false);
}
