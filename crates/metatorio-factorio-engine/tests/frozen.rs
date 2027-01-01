//! An algorithm consumer with no editor, file loader or session.
#![cfg(feature = "highs")]

use ecs_app::App;
use metatorio_core::{AccessibilityOptions, DualVar, GameState, Resource, compute_accessibility};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_candidates::{self as candidates, FactoryInputs};
use metatorio_factorio_engine::{self as engine, SolveStatus, column_gen, planning};
use metatorio_factorio_model::{
    ExternalInput, FactoryFrame, FactoryId, FactoryRules, FlowTarget, MechanicId, ProductionEntry,
    ProjectId,
};
use metatorio_games::{Game, Games};
use metatorio_solver::{EditSession, LpSolver};

#[test]
fn plan_reprice_and_deliver_without_an_editor() {
    let games = App::new()
        .add(|app: &mut App| {
            app.provide::<Game>(Game::new(
                metatorio_factorio_catalog::ID,
                "Factorio",
                "Batch",
            ))
        })
        .add(candidates::install_services)
        .add(candidates::install_providers)
        .add(column_gen::install_pricing_service)
        .add(column_gen::install_pricing_providers)
        .try_finish(Games::assemble)
        .unwrap();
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
    let access = compute_accessibility(
        &store,
        &AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    let rules = FactoryRules {
        planning: &Default::default(),
        major_quality: "normal",
        costs: Default::default(),
        solver: LpSolver::Highs,
    };
    let ore = Resource::from(DualVar::item("ore".into()));
    let plate = Resource::from(DualVar::item("plate".into()));
    let mut frame = FactoryFrame {
        id: FactoryId(1),
        strict_source: true,
        strict_sink: true,
        ..Default::default()
    };
    frame.targets.push(FlowTarget {
        flow: plate.clone(),
        amount: 4.,
        ..Default::default()
    });
    frame.external_inputs.push(ExternalInput {
        flow: ore.clone(),
        penalty: 7.,
        ..Default::default()
    });

    let bind = |frame| {
        FactoryInputs::bind(
            ProjectId(1),
            &games,
            &store,
            rules,
            frame,
            &access,
            GameState::catalog(&store),
        )
    };
    let (rows, priced) = planning::run_with(&bind(&frame), &planning::Optimize, |_| {}).unwrap();
    let (_, physical) = planning::run_with(&bind(&frame), &planning::Physical, |_| {}).unwrap();
    assert!(matches!(
        priced.plan.method,
        engine::PlanMethod::ColumnGeneration { .. }
    ));
    assert!((priced.plan.objective - physical.plan.objective).abs() < 1e-8);
    let planned = frame.planned(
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
    let (initial, template) = engine::prepare(&bind(&planned), &session).unwrap();
    let check = |frame, point: &engine::SolveResult, n: f64| {
        let SolveStatus::Solved { cost, .. } = &point.status else {
            panic!("no production")
        };
        assert!((cost - priced.plan.objective * n / 4.).abs() < 1e-7);
        let solution = engine::delivery::replay(&bind(frame), "press", point).unwrap();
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
        &engine::solve(&bind(&changed), None).unwrap(),
        10.,
    );
    check(&planned, &initial, 4.);
}
