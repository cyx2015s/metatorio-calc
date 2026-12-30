//! A liquid power source must bind the actual fluid before pricing the machine.
//! Only opt-in cases use a game dump. Column checks select both registered planning modes.
#![cfg(feature = "highs")]

#[path = "support/planner.rs"]
mod planner;
use planner::PlanMode;

use metatorio_core::{
    DualVar, Fuel, IdWithQuality, LocalActivity, LocatedDualVar, LocatedMechanic, Location,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    analysis::AnalysisScope, document::LocatedExternalInput, solve::factory_candidates,
    state::read::ReadScope, *,
};
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);

fn at(t: impl Into<f64>) -> metatorio_core::Temperature {
    metatorio_core::Temperature::new(t.into()).unwrap()
}
fn fluid(name: &str, t: impl Into<f64>) -> DualVar {
    DualVar::Fluid {
        name: name.into(),
        temperature: at(t).point(),
    }
}
fn product() -> DualVar {
    DualVar::Item(IdWithQuality::new("product", "normal"))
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
    let mut f = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    let mut u = UniverseDocument {
        id: U,
        strict_source: true,
        ..Default::default()
    };
    f.settings.planet = Some("nauvis".into());
    let located = |x| LocatedDualVar::new(Location::planet("nauvis"), x);
    for (i, (flow, amount)) in targets.iter().enumerate() {
        f.targets.push(FlowTarget {
            id: TargetId(i as u64 + 10),
            flow: flow.clone(),
            amount: *amount,
        });
        u.targets.push(LocatedTarget {
            id: TargetId(i as u64 + 20),
            flow: located(flow.clone()),
            amount: *amount,
        });
    }
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(30),
        flow: source.clone(),
        penalty: 0.,
    });
    u.external_inputs.push(LocatedExternalInput {
        id: ExternalInputId(40),
        flow: located(source),
        penalty: 0.,
    });
    let mut project = ProjectDocument {
        id: P,
        context_id: Some("energy".into()),
        factories: vec![f],
        universes: vec![u],
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.planning.preserve_existing_mechanics = false;
    project
}

// Negative balance at the factory, the equivalent -2x = 2r expression
// at the universe site. Neither plant has a purchasable external resource.
fn signed_project(key: DualVar, rate: f64, demand: (DualVar, f64)) -> ProjectDocument {
    let mut p = energy_project(key.clone(), &[demand]);
    p.settings.solver = LpSolver::Highs;
    p.factories[0].external_inputs.clear();
    p.universes[0].external_inputs.clear();
    p.factories[0].targets.push(FlowTarget {
        id: TargetId(14),
        flow: key.clone(),
        amount: -rate,
    });
    p.universes[0].target_expressions.push(TargetExpression {
        id: TargetExpressionId(23),
        constant: 2. * rate,
        terms: vec![TargetTerm {
            id: TargetTermId(24),
            flow: LocatedDualVar::new(Location::planet("nauvis"), key),
            coefficient: -2.,
        }],
    });
    p
}

fn expect_unit_cost(f: SolveStatus, u: UniverseSolveStatus) {
    expect_cost(f, u, 1.);
}

fn expect_cost(f: SolveStatus, u: UniverseSolveStatus, expected: f64) {
    let SolveStatus::Solved { cost, .. } = f else {
        panic!("{f:?}")
    };
    close(cost, expected);
    let UniverseSolveStatus::Solved { cost, .. } = u else {
        panic!("{u:?}")
    };
    close(cost, expected);
}

/// Require a manual witness, one matching candidate, and matching solved
/// and replayed costs in both locations under either planning strategy.
fn check_column(dump: &Value, project: ProjectDocument, expected: LocalActivity, cost: f64) {
    use metatorio_core::LocalLocatedMechanic;
    let mut manual = project.clone();
    manual.factories[0].mechanics.push(MechanicEntry {
        id: MechanicId(63),
        mechanic: expected.clone(),
        ..Default::default()
    });
    manual.universes[0].mechanics.push(UniverseMechanicEntry {
        id: MechanicId(69),
        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet("nauvis"),
            mechanic: expected.clone(),
        }),
        ..Default::default()
    });
    let rt = install(dump, manual);
    expect_cost(
        rt.solve_factory(P, F).unwrap().status,
        rt.solve_universe(P, U).unwrap().status,
        cost,
    );
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        let mut rt = install(dump, project.clone());
        mode.install(&mut rt);
        let candidates = factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
        assert_eq!(
            candidates.iter().filter(|m| **m == expected).count(),
            1,
            "{expected:?}"
        );
        expect_cost(
            rt.auto_plan(P, F).unwrap().status,
            rt.auto_plan_universe(P, U).unwrap().status,
            cost,
        );
        expect_cost(
            rt.solve_factory(P, F).unwrap().status,
            rt.solve_universe(P, U).unwrap().status,
            cost,
        );
        for scope in [factory_scope(&rt), universe_scope(&rt)] {
            assert!(
                scope
                    .rows()
                    .any(|m| m.local() == Some(expected.components()))
            );
        }
    }
}

fn install(data: &Value, project: ProjectDocument) -> Runtime {
    install_store(PrototypeStore::load(data).unwrap(), project)
}

fn install_store(store: PrototypeStore, project: ProjectDocument) -> Runtime {
    let mut runtime = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    runtime.install_context("energy".into(), store).unwrap();
    runtime
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} vs {expected}");
}

fn factory_scope(rt: &Runtime) -> ReadScope<'_> {
    rt.state().read_scope(P, AnalysisScope::Factory(F)).unwrap()
}

fn universe_scope(rt: &Runtime) -> ReadScope<'_> {
    rt.state()
        .read_scope(P, AnalysisScope::Universe(U))
        .unwrap()
}
fn check_both(rt: &mut Runtime, expected: Fuel, cost: f64) {
    let f = rt.auto_plan(P, F).unwrap();
    let SolveStatus::Solved { cost: actual, .. } = f.status else {
        panic!("{f:?}")
    };
    close(actual, cost);
    let u = rt.auto_plan_universe(P, U).unwrap();
    let UniverseSolveStatus::Solved { cost: actual, .. } = u.status else {
        panic!("{u:?}")
    };
    close(actual, cost);
    let factory = factory_scope(rt);
    let universe = universe_scope(rt);
    assert_eq!(factory.len(), 1);
    assert_eq!(universe.len(), 1);
    let machine = factory.row(0).local().unwrap();
    assert_eq!(machine.references().fuel, Some(&expected));
    let located = universe.row(0);
    assert_eq!(located.location, Some(&Location::planet("nauvis")));
    assert_eq!(located.local(), Some(machine));
    let SolveStatus::Solved { cost: actual, .. } = rt.solve_factory(P, F).unwrap().status else {
        panic!("factory replay failed")
    };
    close(actual, cost);
    let UniverseSolveStatus::Solved { cost: actual, .. } = rt.solve_universe(P, U).unwrap().status
    else {
        panic!("universe replay failed")
    };
    close(actual, cost);
}

fn another_source(rt: &mut Runtime, key: DualVar) {
    rt.dispatch(AppMessage::Factory {
        project: P,
        factory: F,
        action: FactoryAction::Table(TableAction::ExternalInput(ExternalInputAction::Add {
            id: Some(ExternalInputId(31)),
            flow: key.clone(),
            penalty: 0.,
        })),
    })
    .unwrap();
    rt.dispatch(AppMessage::Universe {
        project: P,
        universe: U,
        action: UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
            LocatedDualVar::new(Location::planet("nauvis"), key),
            0.,
        ))),
    })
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
