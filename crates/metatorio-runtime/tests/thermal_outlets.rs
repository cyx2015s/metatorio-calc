//! A registered device can supply an unlisted grade or require one at its
//! inlet. Only the former supports thermal extraction. No game dump needed.
#![cfg(feature = "highs")]
#[path = "support/planner.rs"]
mod planner;

use ecs_app::App;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{Context, DualVar, Fuel, GameState, Process, Processes, Temperature};
use metatorio_data::store::{PrototypeCatalog, PrototypeStore};
use metatorio_factorio_candidates::{EnumerateOptions, enumerate_with_coverage};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic};
use metatorio_factorio_catalog::processes::{self, Mechanism};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{Diagnostic, FactoryId, ProjectId};
use metatorio_factorio_project::{AppMessage, MechanicListAction, ScopeAction};
use metatorio_games::{Games, Provider};
use metatorio_runtime::{factorio, solve::factory_candidates, *};
use metatorio_solver::LpSolver;
use planner::PlanMode;
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const MODES: [PlanMode; 2] = [PlanMode::Physical, PlanMode::Optimized];

fn t(x: f64) -> Temperature {
    Temperature::new(x).unwrap()
}
fn flow(lo: f64, hi: f64) -> DualVar {
    DualVar::fluid("steam".into(), [t(lo), t(hi)])
}
fn steam(x: f64) -> DualVar {
    flow(x, x)
}
fn item() -> DualVar {
    DualVar::item("gear".into())
}

struct Device(Vec<(DualVar, f64)>);
impl Mechanism for Device {
    type Choice = String;
    type Output = Process;
    fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<String>, String> {
        Ok(vec!["continuous".into()])
    }
    fn expand(&self, _: &PrototypeCatalog, _: &String) -> Result<Process, String> {
        Ok(Process {
            required_tile: None,
            machine: Some("bath".into()),
            watts: 0.,
            ports: self.0.clone(),
            ..Default::default()
        })
    }
}

fn raw() -> Value {
    json!({
        "planet":{"nauvis":{}},
        "quality":{"normal":{"level":0}},
        "item":{"gear":{"stack_size":10}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"}},
        "container":{"bath":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    })
}

fn turbine(d: &mut Value) {
    d["generator"] = json!({"turbine":{
        "fluid_box":{"filter":"steam"},"fluid_usage_per_tick":1./60.,"maximum_temperature":500,
        "effectivity":1,"energy_source":{"type":"electric","usage_priority":"secondary-output"},
        "collision_box":[[0,0],[1,1]]
    }});
}

fn press(d: &mut Value, burns: bool) {
    d["recipe"] = json!({"forge":{"category":"crafting","enabled":true,"energy_required":1,
        "ingredients":[],"results":[{"type":"item","name":"gear","amount":1}]}});
    d["assembling-machine"] = json!({"press":{
        "crafting_speed":1,"crafting_categories":["crafting"],"collision_box":[[0,0],[1,1]],
        "energy_usage":"150W","energy_source":{"type":"fluid","fluid_box":{"filter":"steam"},
            "burns_fluid":burns,"scale_fluid_usage":true}
    }});
}

fn runtime(
    d: &Value,
    ports: Vec<(DualVar, f64)>,
    source: Option<DualVar>,
    target: DualVar,
    amount: f64,
) -> Runtime {
    let mut app = App::new().add(factorio::install);
    if !ports.is_empty() {
        app.provide::<Provider>(processes::provider(
            "bath",
            1,
            "Bath",
            "Thermal bath",
            Device(ports),
        ));
    }
    let mut rt=Runtime::from_document(serde_json::from_value(json!({"projects":[{"id":1,"context_id":"wet",
        "settings":{"all_accessible":true,"solver":LpSolver::Highs},
        "planning":{"preserve_existing_mechanics":true,"ignore_surface_conditions":true},
        "factories":[{"id":2,"strict_source":true,"strict_sink":true,
            "external_inputs":source.map(|flow|json!({"id":3,"flow":flow,"penalty":0.})).into_iter().collect::<Vec<_>>(),
            "targets":[{"id":4,"flow":target,"amount":amount}]}]
    }]})).unwrap()).unwrap();
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let store = PrototypeStore::load_with(d, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("wet".into(), store).unwrap();
    rt
}

fn choices(rt: &Runtime) -> Vec<metatorio_core::PlanColumn> {
    factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap()
}

fn optimum(rt: &mut Runtime, method: PlanMode, expected: f64) {
    method.install(rt);
    let report = rt.auto_plan(P, F).unwrap().into_result();
    assert!((report.report.plan.unwrap().objective - expected).abs() < 1e-7);
    let SolveStatus::Solved { cost, .. } = rt.solve(P, F).unwrap().status else {
        panic!("unreplayable")
    };
    assert!((cost - expected).abs() < 1e-7, "{cost} vs {expected}");
}

fn add_bath(rt: &mut Runtime, enabled: bool) {
    let key = Processes::choices(rt.context_store_by_id("wet").unwrap())
        .next()
        .unwrap()
        .process;
    let bath = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(key.into())));
    let edit = AppMessage::edit(
        P,
        F,
        metatorio_factorio_project::ScopeAction::place(bath, None),
    );
    let id = rt.dispatch(edit).unwrap().created.mechanics[0];
    if !enabled {
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic: id,
                enabled: false,
            }),
        ))
        .unwrap();
    }
}

fn generator(cs: &[metatorio_core::PlanColumn], x: f64) -> bool {
    cs.iter().any(|m| {
        m.components().kind == MechanicKind::Generator && m.components().input == Some(&Some(t(x)))
    })
}
fn converter(cs: &[metatorio_core::PlanColumn], x: f64) -> bool {
    cs.iter().any(|m| {
        m.components().kind == MechanicKind::FluidHeat && m.components().input == Some(&Some(t(x)))
    })
}

#[test]
fn turbine_observes_actual_enabled_outlets_including_a_retained_duplicate() {
    let mut d = raw();
    turbine(&mut d);
    let make = || {
        runtime(
            &d,
            vec![(steam(165.), 1.)],
            None,
            DualVar::electricity(),
            150.,
        )
    };
    let mut rt = make();
    assert!(generator(&choices(&rt), 165.));
    assert!(converter(&choices(&rt), 165.));
    add_bath(&mut rt, false);
    assert!(!generator(&choices(&rt), 165.));
    assert!(!converter(&choices(&rt), 165.));
    add_bath(&mut rt, true);
    assert!(generator(&choices(&rt), 165.));
    assert!(converter(&choices(&rt), 165.));
    // A closed circuit is not an independent source or a controllable sink.
    let balanced = runtime(
        &d,
        vec![(steam(165.), 2.), (steam(165.), -2.), (item(), 1.)],
        None,
        item(),
        1.,
    );
    assert!(!converter(&choices(&balanced), 165.));
    assert!(!generator(&choices(&balanced), 165.));
    for method in MODES {
        // One bath and one engine: 1/s × (165−15) J = 150 W.
        optimum(&mut make(), method, 2.);
    }
}

#[test]
fn a_sink_requests_a_working_window_without_inventing_heat() {
    let mut d = raw();
    let ports = vec![(flow(122.5, 175.), -1.), (item(), 1.)];
    let bare = runtime(&d, ports.clone(), Some(steam(15.)), item(), 1.);
    let cs = choices(&bare);
    assert!(!converter(&cs, 122.5) && !converter(&cs, 175.));
    d["boiler"] = json!({"heat":{
        "mode":"heat-fluid-inside","energy_consumption":"107.5W","fluid_box":{"filter":"steam"},
        "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]]
    }});
    for method in MODES {
        let mut rt = runtime(&d, ports.clone(), Some(steam(15.)), item(), 1.);
        let cs = choices(&rt);
        for point in [122.5, 175.] {
            assert!(cs.iter().any(|m| {
                let b = m.components();
                b.kind == MechanicKind::Boiler
                    && b.input == Some(&Some(t(15.)))
                    && b.output == Some(&Some(t(point)))
            }));
        }
        // Heating to 500 and cooling cannot achieve this cost. The least
        // allowed point is directly attainable by one 107.5 W boiler.
        optimum(&mut rt, method, 2.);
    }
}

fn recipe_points(rt: &Runtime, quote: bool) -> Vec<Option<Temperature>> {
    let store = rt.context_store_by_id("wet").unwrap();
    let game = GameState::default();
    let options = EnumerateOptions {
        alternative_count: None,
        machine_preferences: vec![],
        enumerate_modules: vec![],
        enumerate_beacons: vec![],
        quality_limit: 0,
        major_quality: 0,
        planet: Some("nauvis".into()),
        surface: None,
        ignore_surface_conditions: true,
        accessibility: None,
    };
    let rows =
        enumerate_with_coverage(store, &Context::new(store, &game), &options, quote).mechanics;
    if quote {
        assert!(rows.iter().all(|r| r.kind() == MechanicKind::Recipe));
    }
    rows.iter()
        .filter(|m| m.kind() == MechanicKind::Recipe)
        .filter_map(|m| match m.references().fuel {
            Some(Fuel::Fluid { temperature, .. }) => Some(*temperature),
            _ => None,
        })
        .collect()
}

#[test]
fn physical_and_recipe_only_probes_see_the_same_operating_points() {
    let mut d = raw();
    press(&mut d, false);
    let source = &mut d["assembling-machine"]["press"]["energy_source"];
    source["minimum_input_temperature"] = json!(120);
    source["maximum_input_temperature"] = json!(300);
    // The source is absent from the vanilla temperature table. Neither
    // an excluded grade nor one beyond the inlet may become an option.
    let mut rt = runtime(
        &d,
        vec![(steam(165.), 1.), (steam(301.), 0.5)],
        None,
        item(),
        1.,
    );
    for quote in [true, false] {
        assert_eq!(
            recipe_points(&rt, quote),
            [120., 165., 300.].map(|x| Some(t(x)))
        );
    }
    add_bath(&mut rt, false);
    assert!(!choices(&rt).iter().any(|m| m.components().kind == MechanicKind::Recipe
        && matches!(m.components().references().fuel,Some(Fuel::Fluid{temperature:Some(value),..}) if *value==t(165.))));
}

#[test]
fn pumped_default_fluid_can_burn_but_does_not_supply_sensible_heat() {
    let mut d = raw();
    d["fluid"]["steam"]["fuel_value"] = json!("150J");
    d["offshore-pump"] = json!({"tap":{"pumping_speed":1./60.,
        "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]]}});
    d["tile"] = json!({"seep":{"fluid":"steam"}});
    for (burns, min, can_work) in [(true, 15, true), (true, 16, false), (false, 15, false)] {
        press(&mut d, burns);
        d["assembling-machine"]["press"]["energy_source"]["minimum_input_temperature"] = json!(min);
        for method in MODES {
            let mut rt = runtime(&d, vec![], None, item(), 1.);
            let cs = choices(&rt);
            assert!(cs.iter().any(|m| {
                m.components()
                    .process
                    .is_some_and(|key| key.provider == metatorio_core::process::offshore::ID)
            }));
            let expected = if burns {
                vec![None]
            } else {
                vec![Some(t(500.))]
            };
            for quote in [true, false] {
                assert_eq!(recipe_points(&rt, quote), expected);
            }
            if can_work {
                optimum(&mut rt, method, 2.);
            } else {
                method.install(&mut rt);
                let reason = Diagnostic::from(rt.auto_plan(P, F).unwrap_err());
                assert_eq!(
                    reason.reason,
                    Some(metatorio_solver::FailureReason::Infeasible),
                    "{reason:?}"
                );
            }
        }
    }
}

#[test]
fn minable_working_points_are_not_local_supply_without_a_harvester() {
    let mut d = raw();
    turbine(&mut d);
    let vent = |temperature: u16| {
        json!({"category":"basic-fluid",
        "minable":{"mining_time":1,"results":[{"type":"fluid","name":"steam","amount":1,"temperature":temperature}]}})
    };
    d["resource"] =
        json!({"real":vent(165),"empty":vent(170),"cancelled":vent(175),"overshoot":vent(520)});
    d["resource"]["empty"]["minable"]["results"][0]["amount"] = json!(0);
    d["resource"]["cancelled"]["minable"]["mining_time"] = json!(0);
    d["item"]["seed"] = json!({"plant_result":"reed","stack_size":1});
    d["plant"] = json!({"reed":{"growth_ticks":60,"minable":vent(180)["minable"]},
                      "orphan":{"growth_ticks":60,"minable":vent(185)["minable"]}});
    let mut rt = runtime(&d, vec![], None, DualVar::electricity(), 1.);
    let cs = choices(&rt);
    // A seed is a real harvesting route. Remove just that site while
    // retaining the same catalog and the same possible working temperatures.
    assert!(converter(&cs, 180.));
    let plant = cs
        .into_iter()
        .find(|m| m.components().kind == MechanicKind::Plant)
        .unwrap();
    let id = rt
        .factory_snapshot(P, F)
        .unwrap()
        .publish(&mut rt, &[plant])
        .unwrap()
        .created
        .mechanics[0];
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: id,
            enabled: false,
        }),
    ))
    .unwrap();
    let cs = choices(&rt);
    for point in [165., 180.] {
        assert!(generator(&cs, point), "missing operating point {point}");
        assert!(!converter(&cs, point), "false supply {point}");
    }
    for point in [170., 175., 185.] {
        assert!(!generator(&cs, point), "invalid operating point {point}");
    }
    let store = rt.context_store_by_id("wet").unwrap();
    assert!(
        !store
            .fluid_temperatures()
            .get("steam")
            .unwrap()
            .contains(&t(520.))
    );
}

#[test]
fn a_real_drill_can_operate_a_turbine_below_its_rating() {
    let mut d = raw();
    turbine(&mut d);
    d["resource"] = json!({"vent":{"category":"basic-fluid",
        "minable":{"mining_time":1,"results":[{"type":"fluid","name":"steam","amount":1,"temperature":165}]}}});
    d["mining-drill"] = json!({"drill":{"resource_categories":["basic-fluid"],"mining_speed":1,
        "output_fluid_box":{},"collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"}}});
    for method in MODES {
        let mut rt = runtime(
            &d,
            vec![],
            Some(DualVar::entity("vent".into())),
            DualVar::electricity(),
            150.,
        );
        let cs = choices(&rt);
        assert!(generator(&cs, 165.) && converter(&cs, 165.));
        optimum(&mut rt, method, 2.);
    }
}
