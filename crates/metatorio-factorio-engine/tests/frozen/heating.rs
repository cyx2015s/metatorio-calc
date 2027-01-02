use metatorio_core::expand::expand;
use metatorio_core::*;
use metatorio_data::store::PrototypeStore;
use serde_json::json;

#[path = "../../../../tests/support/factorio.rs"]
mod factorio;
fn fixture() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "planet": {
            "cold":{"entities_require_heating":true},
            "warm":{"entities_require_heating":false}, "default":{}
        },
        "space-location":{"deep":{}},
        "space-platform-starter-pack":{"kit":{"surface":"custom-orbit"}},
        "quality":{"normal":{"level":0,"order":"a","next":"rare"},"rare":{"level":2,"order":"b"}},
        "item":{
            "ore":{}, "product":{},
            "seed":{"plant_result":"tree"},
            "food":{"spoil_ticks":60,"spoil_result":"ore"},
            "fuel":{"fuel_value":"1MJ","fuel_categories":["chemical"]},
            "science":{},
            "satellite":{"stack_size":1,"rocket_launch_products":[{"name":"science","amount":1}]}
        },
        "lab":{"lab":{"inputs":["science"],"heating_energy":"1MW"}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J","fuel_value":"1MJ"}},
        "recipe":{"product":{"energy_required":1,"ingredients":[],"results":[{"type":"item","name":"product","amount":1}]}},
        "assembling-machine":{
            "machine":{"crafting_speed":1,"module_slots":1,"allowed_effects":["speed","consumption"],
                "energy_usage":"50kW","energy_source":{"type":"heat"},"heating_energy":"2kJ"},
            "unheated":{"crafting_speed":1,"energy_source":{"type":"void"}}
        },
        "beacon":{"beacon":{"module_slots":1,"allowed_effects":["speed","consumption"],
            "distribution_effectivity":1,"energy_usage":"480kW","energy_source":{"type":"electric"},"heating_energy":"100kW"}},
        "module":{"module":{"effect":{"speed":1,"consumption":-0.8}}},
        "resource":{"node":{"minable":{"mining_time":1,"result":"ore"}}},
        "mining-drill":{"drill":{"mining_speed":1,"energy_source":{"type":"void"},"heating_energy":"200kW"}},
        "tile":{"liquid":{"fluid":"water"},"sink":{"destroys_dropped_items":true}},
        "offshore-pump":{"pump":{"pumping_speed":1,"heating_energy":"300kW"}},
        "plant":{"tree":{"growth_ticks":60,"minable":{"mining_time":1,"result":"ore"},"heating_energy":"400kW"}},
        "generator":{"generator":{"fluid_box":{"filter":"water"},"fluid_usage_per_tick":1,"maximum_temperature":500,"heating_energy":"500kW"}},
        "boiler":{"boiler":{"energy_source":{"type":"void"},"energy_consumption":"1MW","mode":"heat-fluid-inside","fluid_box":{"filter":"water"},"heating_energy":"600kW"}},
        "reactor":{"reactor":{"neighbour_bonus":0,"energy_source":{"type":"void"},"consumption":"10MW","heating_energy":"700kW",
            "heat_buffer":{"connections":[{"position":[0,0],"direction":0}],"max_temperature":1000,"max_transfer":"10MW","specific_heat":"1MJ"}}},
        "solar-panel":{"panel":{"production":"60kW","heating_energy":"800kW"}},
        "accumulator":{"storage":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"},"heating_energy":"900kW"}},
        "rocket-silo":{"silo":{"crafting_speed":1,"energy_source":{"type":"void"},"rocket_parts_required":50,"to_be_inserted_to_rocket_inventory_size":1,"heating_energy":"1MW"}}
    })).unwrap()
}

fn environment(store: &PrototypeStore, planet: Option<&str>, surface: Option<&str>) -> GameState {
    let mut state = GameState {
        qualities: vec!["normal".into(), "rare".into()],
        max_quality: 1,
        ..Default::default()
    };
    state.bind_environment(store, planet, surface);
    state
}

fn heat(store: &PrototypeStore, state: &GameState, mechanic: &LocalActivity) -> f64 {
    let expansion = expand([(0, mechanic)], &Context::new(store, state));
    assert!(!expansion.is_empty(), "{mechanic:?} must actually expand");
    let first = expansion.variables[0]
        .flow
        .get(&DualVar::heat())
        .copied()
        .unwrap_or(0.0);
    for variable in &expansion.variables {
        near(
            variable.flow.get(&DualVar::heat()).copied().unwrap_or(0.0),
            first,
        );
    }
    first
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}

fn recipe(machine: &str) -> LocalActivity {
    LocalActivity::recipe(RecipeMechanic {
        recipe: "product".into(),
        machine: machine.into(),
        ..Default::default()
    })
}

#[test]
fn environment_flag_comes_from_planet_and_resets_on_every_switch() {
    let store = fixture();
    let mut state = GameState::default();
    for (planet, surface, expected) in [
        (Some("cold"), None, true),
        (Some("cold"), Some("space-platform"), false),
        (Some("cold"), None, true),
        (Some("warm"), None, false),
        (Some("cold"), Some("custom-orbit"), false),
        (Some("default"), None, false),
        (Some("deep"), None, false),
        (Some("missing"), None, false),
        (None, None, false),
    ] {
        state.bind_environment(&store, planet, surface);
        assert_eq!(
            state.entities_require_heating, expected,
            "{planet:?}/{surface:?}"
        );
    }
}

fn cases_reactor() -> LocalActivity {
    LocalActivity::reactor(ReactorMechanic {
        reactor: "reactor".into(),
        ..Default::default()
    })
}

#[test]
fn heating_counts_shared_beacons_but_ignores_speed_efficiency_and_quality_bonuses() {
    let store = fixture();
    let state = environment(&store, Some("cold"), None);
    let mut r = recipe("machine");
    assert_eq!(r.kind(), metatorio_core::mechanic::MechanicKind::Recipe);
    r.components_mut().machine.unwrap().quality = "rare".into();
    let modules = r.modules_mut().unwrap();
    modules.modules = vec!["module".into()];
    modules.beacons = vec![BeaconConfig {
        beacon: IdWithQuality::new("beacon", "rare"),
        count: 8,
        share: 8.,
        modules: vec![],
    }];
    // 机器供暖120kW + 8/8座信标100kW；工作热耗另受节能插件影响。
    let cold = heat(&store, &state, &r);
    let mut warm = state.clone();
    warm.entities_require_heating = false;
    near(cold - heat(&store, &warm, &r), -220_000.);
    r.modules_mut().unwrap().beacons[0].count = 0;
    near(
        heat(&store, &state, &r) - heat(&store, &warm, &r),
        -120_000.,
    );
    let mining = LocalActivity::mining(MiningMechanic {
        resource: "node".into(),
        machine: IdWithQuality::new("drill", "rare"),
        module_config: ModuleConfig {
            modules: vec![],
            beacons: vec![BeaconConfig {
                beacon: "beacon".into(),
                count: 8,
                share: 4.,
                modules: vec![],
            }],
        },
        fuel: None,
    });
    near(heat(&store, &state, &mining), -400_000.);
}

#[test]
fn solar_heats_the_actual_fractional_bank_and_respects_storage_quality() {
    let store = fixture();
    let state = environment(&store, Some("cold"), None);
    for quality in ["normal", "rare"] {
        let solar = SolarMechanic {
            solar_panel: "panel".into(),
            accumulator: IdWithQuality::new("storage", quality),
        };
        let balance = solar_balance(&Context::new(&store, &state), &solar).unwrap();
        let expected = -800_000. - 900_000. * balance.recommended_accumulators;
        near(heat(&store, &state, &LocalActivity::solar(solar)), expected);
    }
    let orbit = environment(&store, Some("cold"), Some("space-platform"));
    near(
        heat(
            &store,
            &orbit,
            &LocalActivity::solar(SolarMechanic {
                solar_panel: "panel".into(),
                accumulator: "missing".into(),
            }),
        ),
        0.,
    );
}

#[test]
fn real_aquilo_consumes_heating_but_its_orbit_and_nauvis_do_not() {
    let store = &*factorio::VANILLA;
    let mechanic = LocalActivity::recipe(RecipeMechanic {
        recipe: "iron-gear-wheel".into(),
        machine: "assembling-machine-2".into(),
        ..Default::default()
    });
    for (planet, surface, expected) in [
        ("aquilo", None, -100_000.),
        ("aquilo", Some("space-platform"), 0.),
        ("nauvis", None, 0.),
    ] {
        near(
            heat(store, &environment(store, Some(planet), surface), &mechanic),
            expected,
        );
    }
}

#[test]
fn orders_balance_heating_against_net_reactor_output() {
    use super::{Case, MechanicId, ProductionEntry, SolveStatus, engine};
    for (planet, surface, required_heat, reactor_heat) in [
        ("cold", None, 170_000., 9_300_000.),
        ("warm", None, 50_000., 10_000_000.),
        ("cold", Some("space-platform"), 50_000., 10_000_000.),
    ] {
        let mut c = Case::new(fixture());
        c.frame.environment.location = Some(metatorio_core::Location::planet(planet));
        c.frame.environment.surface = surface.map(str::to_owned);
        c.game = environment(&c.store, Some(planet), surface);
        c.demand(DualVar::item("product".into()), 1.);
        c.frame.mechanics = vec![
            ProductionEntry {
                id: MechanicId(1),
                enabled: true,
                mechanic: recipe("machine").into(),
            },
            ProductionEntry {
                id: MechanicId(2),
                enabled: true,
                mechanic: cases_reactor().into(),
            },
        ]
        .into();
        let r = engine::solve(&c.bind(&c.frame), None).unwrap();
        let SolveStatus::Solved { cost, .. } = r.status else {
            panic!("{r:?}")
        };
        near(cost, 16. * (1. + required_heat / reactor_heat));
    }
}
