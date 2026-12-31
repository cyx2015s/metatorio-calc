//! A saved budget changes the solving path. Structural hints must still
//! describe the original material ports of the failing problem.
#![cfg(feature = "highs")]

use metatorio_core::{
    DualVar, IdWithQuality, LocalActivity, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic,
    Location, RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::{AnalysisScope, Budget, Indicator, Resource},
    solve::FailureReason,
    *,
};
use serde_json::json;

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: UniverseId = UniverseId(3);
const SCOPES: [AnalysisScope; 2] = [
    AnalysisScope::Factory(FACTORY),
    AnalysisScope::Universe(UNIVERSE),
];

fn item(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new(name, "normal"))
}

fn effluent() -> DualVar {
    DualVar::Fluid {
        name: "waste".into(),
        temperature: [15.into(); 2],
    }
}

fn at(flow: DualVar) -> LocatedDualVar {
    LocatedDualVar::new(Location::planet("nauvis"), flow)
}

fn runtime(supply: bool, keep_waste: bool, cap: Option<f64>, cargo: bool) -> Runtime {
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"ore":{"stack_size":50,"weight":1000},"part":{"stack_size":50,"weight":1000}},
        "fluid":{"waste":{"default_temperature":15,"max_temperature":15}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "surface_conditions":[{"property":"pressure","min":1}],
            "fluid_boxes":[{"production_type":"output"}],
            "energy_usage":"0J","energy_source":{"type":"void"}}},
        "recipe":{"stamp":{"category":"crafting","enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"part","amount":1},{"type":"fluid","name":"waste","amount":2}]}}
    })).unwrap();
    let mechanic = LocalActivity::recipe(RecipeMechanic {
        recipe: IdWithQuality::new("stamp", "normal"),
        machine: IdWithQuality::new("press", "normal"),
        module_config: Default::default(),
        fuel: None,
    });
    let budgets: Vec<_> = cap
        .into_iter()
        .map(|value| Budget {
            metric: Indicator::ExternalCost,
            min: None,
            max: Some(value),
            penalty: None,
        })
        .collect();
    let mut factory = FactoryDocument {
        id: FACTORY,
        strict_source: true,
        strict_sink: keep_waste,
        targets: vec![FlowTarget {
            id: TargetId(4),
            flow: item("part"),
            amount: 1.,
        }],
        mechanics: vec![MechanicEntry {
            id: MechanicId(5),
            enabled: true,
            mechanic: mechanic.clone(),
        }]
        .into(),
        budgets: budgets.clone(),
        ..Default::default()
    };
    factory.settings.planet = Some("nauvis".into());
    let mut universe = UniverseDocument {
        id: UNIVERSE,
        strict_source: true,
        strict_sink: keep_waste,
        targets: vec![LocatedTarget {
            id: TargetId(6),
            flow: at(item("part")),
            amount: 1.,
        }],
        mechanics: vec![UniverseMechanicEntry {
            id: MechanicId(7),
            enabled: true,
            mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                location: Location::planet("nauvis"),
                mechanic,
            }),
        }]
        .into(),
        budgets,
        ..Default::default()
    };
    if supply {
        factory.external_inputs.push(ExternalInput {
            id: ExternalInputId(8),
            flow: item("ore"),
            penalty: 2.,
        });
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(9),
            flow: at(item("ore")),
            penalty: 2.,
        });
    }
    if cargo {
        // Planning also considers every launch route. Supply its capacity so
        // even idle alternatives have a provider for each of their inputs.
        universe.external_inputs.push(LocatedExternalInput {
            id: ExternalInputId(10),
            flow: at(DualVar::RocketWeightCapacity),
            penalty: 1.,
        });
    }
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![factory.into(), universe.into()],
            id: PROJECT,
            context_id: Some("ctx".into()),
            settings: ProjectSettings {
                solver: LpSolver::Highs,
                all_accessible: true,
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("ctx".into(), store).unwrap();
    rt
}

fn solve(supply: bool, keep_waste: bool, cap: Option<f64>) -> [ScopedSolution; 2] {
    let rt = runtime(supply, keep_waste, cap, false);
    SCOPES.map(|scope| rt.solve(PROJECT, scope).unwrap())
}

fn expected(scope: AnalysisScope, flow: DualVar) -> Resource {
    match scope {
        AnalysisScope::Factory(_) => flow.into(),
        AnalysisScope::Universe(_) => at(flow).into(),
    }
}

fn missing(results: [ScopedSolution; 2], providers: &[DualVar], consumers: &[DualVar]) {
    for (scope, result) in SCOPES.into_iter().zip(results) {
        assert_eq!(result.scope_key(), (PROJECT, scope));
        let SolveStatus::NotSolved {
            reason: FailureReason::Infeasible,
            no_provider,
            no_consumer,
            description,
        } = &result.status
        else {
            panic!("{result:?}")
        };
        assert!(description.contains("无可行解"), "{description}");
        for (actual, wanted) in [(no_provider, providers), (no_consumer, consumers)] {
            let wanted: Vec<_> = wanted
                .iter()
                .cloned()
                .map(|flow| expected(scope, flow))
                .collect();
            assert_eq!(actual, &wanted, "{scope:?}");
        }
    }
}

#[test]
fn a_nonbinding_budget_preserves_both_directions_and_their_sites() {
    for cap in [None, Some(3.)] {
        missing(solve(false, true, cap), &[item("ore")], &[effluent()]);
        missing(solve(false, false, cap), &[item("ore")], &[]);
        missing(solve(true, true, cap), &[], &[effluent()]);
    }
}

#[test]
fn phase_one_prices_are_not_evidence_of_absent_providers() {
    // With no outlet the strict recipe must run at x=0. Relaxing the
    // balances minimizes |x−1| + 2x, so the target has a positive price,
    // even though the recipe produces it and its sole input can be bought.
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = runtime(true, true, None, true);
        mode.install(&mut rt);
        let revision = rt.state().revision();
        for scope in SCOPES {
            let diagnostic = Diagnostic::from(rt.auto_plan(PROJECT, scope).unwrap_err());
            assert_eq!(
                diagnostic.reason,
                Some(FailureReason::Infeasible),
                "{mode:?} {diagnostic:?}"
            );
            assert!(diagnostic.no_provider.is_empty(), "{mode:?} {diagnostic:?}");
            assert_eq!(
                diagnostic.no_consumer,
                [expected(scope, effluent())],
                "{mode:?} {diagnostic:?}"
            );
        }
        assert_eq!(rt.state().revision(), revision);
    }
}

#[test]
fn violating_the_purchase_cap_alone_does_not_invent_a_missing_provider() {
    // One unit of ore must be bought at price 2. Both scopes can buy
    // the material, but a purchase-cost cap of 1 forbids that transaction.
    missing(solve(true, false, Some(1.)), &[], &[]);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = runtime(true, false, Some(1.), true);
        mode.install(&mut rt);
        let revision = rt.state().revision();
        for scope in SCOPES {
            let diagnostic = Diagnostic::from(rt.auto_plan(PROJECT, scope).unwrap_err());
            assert_eq!(
                diagnostic.reason,
                Some(FailureReason::Infeasible),
                "{mode:?} {diagnostic:?}"
            );
            assert!(
                diagnostic.no_provider.is_empty() && diagnostic.no_consumer.is_empty(),
                "{mode:?} {diagnostic:?}"
            );
        }
        assert_eq!(rt.state().revision(), revision);
    }
    for result in solve(true, false, Some(2.)) {
        assert!(
            matches!(result.status, SolveStatus::Solved { .. }),
            "{result:?}"
        );
    }
}
