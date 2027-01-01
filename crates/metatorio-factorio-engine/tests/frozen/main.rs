//! An algorithm consumer with no editor, file loader or session.
#![cfg(feature = "highs")]

use metatorio_core::{AccessibilityOptions, DualVar, GameState, Resource, compute_accessibility};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_candidates::FactoryInputs;
use metatorio_factorio_engine::{self as engine, SolveStatus, column_gen, planning};
use metatorio_factorio_model::{
    ExternalInput, FactoryFrame, FactoryId, FactoryRules, FlowTarget, MechanicId, ProductionEntry,
    ProjectId,
};
use metatorio_games::Games;
use metatorio_solver::{EditSession, LpSolver};

use metatorio_core::{Accessibility, PlanColumn};
use metatorio_factorio_model::{
    Diagnostic, ExternalInputId, OrbitalTransportCosts, PlanningPreferences, RuntimeError, TargetId,
};
use std::sync::LazyLock;

mod budgets;
mod fluid_energy;
mod heating;
mod pricing;
mod sites;

mod services;
static SERVICES: LazyLock<Games> = LazyLock::new(services::games);

/// One physical order. All locations, including an unbound home, share the same frame.
struct Case {
    store: PrototypeStore,
    access: Accessibility,
    game: GameState,
    frame: FactoryFrame,
    planning: PlanningPreferences,
    costs: OrbitalTransportCosts,
}

impl Case {
    fn new(store: PrototypeStore) -> Self {
        let mut game = GameState::catalog(&store);
        game.max_quality = game.qualities.len() - 1;
        let access = compute_accessibility(
            &store,
            &AccessibilityOptions {
                all_accessible: true,
                ..Default::default()
            },
        );
        Self {
            store,
            game,
            access,
            frame: FactoryFrame {
                id: FactoryId(1),
                strict_source: true,
                ..Default::default()
            },
            planning: Default::default(),
            costs: Default::default(),
        }
    }

    fn bind<'a>(&'a self, frame: &'a FactoryFrame) -> FactoryInputs<'a> {
        FactoryInputs::bind(
            ProjectId(1),
            &SERVICES,
            &self.store,
            FactoryRules {
                planning: &self.planning,
                major_quality: "normal",
                costs: self.costs,
                solver: LpSolver::Highs,
            },
            frame,
            &self.access,
            self.game.clone(),
        )
    }

    fn demand(&mut self, flow: impl Into<Resource>, amount: f64) {
        let id = TargetId(self.frame.targets.len() as u64 + 1);
        self.frame.targets.push(FlowTarget {
            id,
            flow: flow.into(),
            amount,
        });
    }
    fn buy(&mut self, flow: impl Into<Resource>, penalty: f64) {
        let id = ExternalInputId(self.frame.external_inputs.len() as u64 + 1);
        self.frame.external_inputs.push(ExternalInput {
            id,
            flow: flow.into(),
            penalty,
        });
    }

    fn plan(
        &self,
        strategy: &dyn planning::Planner,
    ) -> Result<(Vec<PlanColumn>, planning::AutoPlanReport), RuntimeError> {
        planning::run_with(&self.bind(&self.frame), strategy, |_| {})
    }

    fn expect_cost(&self, expected: f64) {
        for strategy in [
            &planning::Physical as &dyn planning::Planner,
            &planning::Optimize,
        ] {
            let (_, report) = self.plan(strategy).unwrap();
            let actual = report.plan.objective;
            assert!(
                (actual - expected).abs() < 1e-7,
                "{:?}: expected {expected}, got {actual}",
                report.plan.method
            );
        }
    }
    fn expect_infeasible(&self) {
        for strategy in [
            &planning::Physical as &dyn planning::Planner,
            &planning::Optimize,
        ] {
            let err = Diagnostic::from(self.plan(strategy).unwrap_err());
            assert_eq!(
                err.reason,
                Some(metatorio_solver::FailureReason::Infeasible),
                "{err:?}"
            );
        }
    }
}

#[test]
fn plan_reprice_and_deliver_without_an_editor() {
    let store = PrototypeStore::load(&serde_json::json!({
        "quality":{"normal":{"level":0}},
        "item":{"ore":{"stack_size":50},"plate":{"stack_size":100}},
        "recipe":{"press":{
            "category":"crafting","enabled":true,"energy_required":2,
            "ingredients":[{"type":"item","name":"ore","amount":3}],
            "results":[{"type":"item","name":"plate","amount":2}]
        }},
        "assembling-machine":{"press":{"crafting_categories":["crafting"],"crafting_speed":1,
             "energy_source":{"type":"void"},"collision_box":[[-0.45,-0.45],[0.45,0.45]]}}
    }))
    .unwrap();
    let ore = Resource::from(DualVar::item("ore".into()));
    let plate = Resource::from(DualVar::item("plate".into()));

    let mut order = Case::new(store);
    order.frame.strict_sink = true;
    order.demand(plate.clone(), 4.);
    order.buy(ore.clone(), 7.);
    let (rows, priced) = order.plan(&planning::Optimize).unwrap();
    let (_, physical) = order.plan(&planning::Physical).unwrap();
    assert!(matches!(
        priced.plan.method,
        engine::PlanMethod::ColumnGeneration { .. }
    ));
    assert!((priced.plan.objective - physical.plan.objective).abs() < 1e-8);
    let planned = order.frame.planned(
        rows.into_iter()
            .enumerate()
            .map(|(i, mechanic)| ProductionEntry {
                id: MechanicId(1 + i as u64),
                enabled: true,
                mechanic,
            })
            .collect::<Vec<_>>()
            .into(),
        false,
    );
    let session = EditSession::default();
    let (initial, template) = engine::prepare(&order.bind(&planned), &session).unwrap();
    let check = |frame, point: &engine::SolveResult, n: f64| {
        let SolveStatus::Solved { cost, .. } = &point.status else {
            panic!("no production")
        };
        assert!((cost - priced.plan.objective * n / 4.).abs() < 1e-7);
        let solution = engine::delivery::replay(&order.bind(frame), "press", point).unwrap();
        let flows = solution.settlement;
        assert!((flows.get(&ore).unwrap().exchange.purchase - 1.5 * n).abs() < 1e-7);
        assert!((flows.get(&plate).unwrap().goal.unwrap() - n).abs() < 1e-7);
    };
    check(&planned, &initial, 4.);
    let mut changed = planned.clone();
    changed.targets[0].amount = 10.;
    let update = template
        .unwrap()
        .resolve(&[10.], &session)
        .unwrap()
        .unwrap();
    check(&changed, &update, 10.);
    check(
        &changed,
        &engine::solve(&order.bind(&changed), None).unwrap(),
        10.,
    );
    check(&planned, &initial, 4.);
}
