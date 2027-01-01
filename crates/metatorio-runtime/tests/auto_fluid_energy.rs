//! A liquid power source must bind the actual fluid before pricing the machine.
//! Only opt-in cases use a game dump. Column checks select both registered planning modes.
#![cfg(feature = "highs")]

use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::{beacon::BeaconLayoutStrategy, mechanic::MechanicKind};
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::{ModuleAction, SelectionEdit, TemperatureEdit};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{
    AutoBeaconPlan, Diagnostic, ExternalInputId, FlowTarget, MechanicId, ProductionEntry,
    TargetExpression, TargetExpressionId, TargetId, TargetTerm, TargetTermId,
};
use metatorio_factorio_project::{
    AppMessage, ExternalInputAction, HistoryAction, MechanicListAction, ProjectDocument,
    ScopeAction, SettingAction, editor, settings, state,
};
use metatorio_solver::LpSolver;
#[path = "../../../tests/support/order.rs"]
mod order;
#[path = "support/planner.rs"]
mod planner;
use order::{F, P, U, install, install_store};
use planner::PlanMode;

use metatorio_core::{DualVar, Fuel, IdWithQuality, LocalActivity, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::state::read::ReadScope;
use metatorio_runtime::{solve::factory_candidates, *};
use serde_json::{Value, json};

fn at(t: impl Into<f64>) -> metatorio_core::Temperature {
    metatorio_core::Temperature::new(t.into()).unwrap()
}
fn fluid(name: &str, t: impl Into<f64>) -> DualVar {
    DualVar::fluid(name.into(), at(t).point())
}
fn product() -> DualVar {
    DualVar::item(IdWithQuality::new("product", "normal"))
}

fn data() -> Value {
    json!({
        "planet":{"nauvis":{}},
        "quality":{"normal":{"level":0}},
        "fluid":{
            "oil":{"default_temperature":15,"max_temperature":100,"fuel_value":"100J","emissions_multiplier":2.0},
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"},
            "used":{"default_temperature":25,"max_temperature":100,"heat_capacity":"1J"}
        },
        "item":{"product":{"stack_size":10}},
        "recipe":{"make":{"category":"crafting","enabled":true,"energy_required":1,"ingredients":[],
             "results":[{"type":"item","name":"product","amount":1}]}},
        "assembling-machine":{"plant":{
            "crafting_speed":1,"crafting_categories":["crafting"],"collision_box":[[0,0],[1,1]],
            "energy_usage":"600W",
            "energy_source":{
                "type":"fluid","fluid_box":{"filter":"oil"},
                "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":0.01,
                "emissions_per_minute":{"mist":60},
                "output_fluid_box":{"filter":"used"},"spent_fluid":{"name":"used","amount":0.25,"temperature":35}
            }
        }}
    })
}

fn make_runtime(data: &Value, source: DualVar, targets: &[(DualVar, f64)]) -> Runtime {
    install(data, energy_project(source, targets))
}

fn energy_project(source: DualVar, targets: &[(DualVar, f64)]) -> ProjectDocument {
    order::project(
        "energy",
        targets
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, (flow, amount))| {
                (
                    [TargetId(10 + i as u64), TargetId(20 + i as u64)],
                    flow,
                    amount,
                )
            }),
        [([ExternalInputId(30), ExternalInputId(40)], source, 0.)],
    )
}

// Negative balance at the factory, the equivalent -2x = 2r expression
// at the universe site. Neither plant has a purchasable external resource.
fn signed_project(key: DualVar, rate: f64, demand: (DualVar, f64)) -> ProjectDocument {
    let mut p = order::project(
        "energy",
        [([TargetId(10), TargetId(20)], demand.0, demand.1)],
        [],
    );
    let (local, universe) = crate::planner::paired(&mut p);
    local.targets.push(FlowTarget {
        id: TargetId(14),
        flow: key.clone().into(),
        amount: -rate,
    });
    universe.target_expressions.push(TargetExpression {
        id: TargetExpressionId(23),
        constant: 2. * rate,
        terms: vec![TargetTerm {
            id: TargetTermId(24),
            flow: Resource::new(Location::planet("nauvis"), key),
            coefficient: -2.,
        }],
    });
    p
}

fn expect_unit_cost(f: SolveStatus, u: SolveStatus) {
    expect_cost(f, u, 1.);
}

fn expect_cost(f: SolveStatus, u: SolveStatus, expected: f64) {
    let SolveStatus::Solved { cost, .. } = f else {
        panic!("{f:?}")
    };
    close(cost, expected);
    let SolveStatus::Solved { cost, .. } = u else {
        panic!("{u:?}")
    };
    close(cost, expected);
}

/// Require a manual witness, one matching candidate, and matching solved
/// and replayed costs in both locations under either planning strategy.
fn check_column(dump: &Value, project: ProjectDocument, expected: LocalActivity, cost: f64) {
    let mut manual = project.clone();
    let (factory, universe) = crate::planner::paired(&mut manual);
    factory.mechanics.push(ProductionEntry {
        id: MechanicId(63),
        mechanic: expected.clone().into(),
        ..Default::default()
    });
    universe.mechanics.push(ProductionEntry {
        id: MechanicId(69),
        mechanic: PlanColumn::placed(expected.clone(), Some(Location::planet("nauvis"))),
        ..Default::default()
    });
    let rt = install(dump, manual);
    expect_cost(
        rt.solve(P, F).unwrap().into_result().status,
        rt.solve(P, U).unwrap().into_result().status,
        cost,
    );
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(dump, project.clone());
        mode.install(&mut rt);
        let candidates = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
        assert_eq!(
            candidates.iter().filter(|m| m.activity == expected).count(),
            1,
            "{expected:?}"
        );
        expect_cost(
            rt.auto_plan(P, F).unwrap().into_result().status,
            rt.auto_plan(P, U).unwrap().into_result().status,
            cost,
        );
        expect_cost(
            rt.solve(P, F).unwrap().into_result().status,
            rt.solve(P, U).unwrap().into_result().status,
            cost,
        );
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            assert!(scope.rows().any(|m| m.content == expected.components()));
        }
    }
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} vs {expected}");
}

fn factory_scope(rt: &Runtime) -> ReadScope<'_> {
    rt.state().read_scope(P, F).unwrap()
}

fn universe_scope(rt: &Runtime) -> ReadScope<'_> {
    rt.state().read_scope(P, U).unwrap()
}
fn check_both(rt: &mut Runtime, expected: Fuel, cost: f64) {
    let f = rt.auto_plan(P, F).unwrap();
    let SolveStatus::Solved { cost: actual, .. } = f.status else {
        panic!("{f:?}")
    };
    close(actual, cost);
    let u = rt.auto_plan(P, U).unwrap();
    let SolveStatus::Solved { cost: actual, .. } = u.status else {
        panic!("{u:?}")
    };
    close(actual, cost);
    let factory = factory_scope(rt);
    let universe = universe_scope(rt);
    assert_eq!(factory.len(), 1);
    assert_eq!(universe.len(), 1);
    let machine = factory.row(0).content;
    assert_eq!(machine.references().fuel, Some(&expected));
    let located = universe.row(0);
    assert_eq!(located.location, Some(&Location::planet("nauvis")));
    assert_eq!(located.content, machine);
    let SolveStatus::Solved { cost: actual, .. } = rt.solve(P, F).unwrap().status else {
        panic!("factory replay failed")
    };
    close(actual, cost);
    let SolveStatus::Solved { cost: actual, .. } = rt.solve(P, U).unwrap().status else {
        panic!("universe replay failed")
    };
    close(actual, cost);
}

fn another_source(rt: &mut Runtime, key: DualVar) {
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::ExternalInput(ExternalInputAction::Add {
            id: Some(ExternalInputId(31)),
            resource: key.clone().into(),
            penalty: 0.,
        }),
    ))
    .unwrap();
    rt.dispatch(AppMessage::edit(
        P,
        U,
        ScopeAction::ExternalInput(ExternalInputAction::add(
            Resource::new(Location::planet("nauvis"), key),
            0.,
        )),
    ))
    .unwrap();
}

fn preserve_existing(rt: &mut Runtime) {
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<settings::fields::PreserveExistingMechanics>(true),
    })
    .unwrap();
}

#[path = "auto_fluid_energy/abstract_inputs.rs"]
mod abstract_inputs;
#[path = "auto_fluid_energy/boilers.rs"]
mod boilers;
#[path = "auto_fluid_energy/chemical_locks.rs"]
mod chemical_locks;
#[path = "auto_fluid_energy/cooling.rs"]
mod cooling;
#[path = "auto_fluid_energy/devices.rs"]
mod devices;
#[cfg(feature = "highs")]
#[path = "auto_fluid_energy/dumps.rs"]
mod dumps;
#[path = "auto_fluid_energy/fractional.rs"]
mod fractional;
#[path = "auto_fluid_energy/generator_points.rs"]
mod generator_points;
#[path = "auto_fluid_energy/inlet_bounds.rs"]
mod inlet_bounds;
#[path = "auto_fluid_energy/metric_grades.rs"]
mod metric_grades;
#[path = "auto_fluid_energy/selection.rs"]
mod selection;
#[path = "auto_fluid_energy/thermal.rs"]
mod thermal;
#[path = "auto_fluid_energy/working.rs"]
mod working;
