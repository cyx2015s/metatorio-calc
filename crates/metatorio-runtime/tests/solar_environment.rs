use metatorio_core::expand::expand;
#[cfg(feature = "highs")]
use metatorio_core::expand::solar_balance_components;
use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocalActivity, SolarMechanic, solar_balance,
};
use metatorio_data::store::PrototypeStore;
#[cfg(feature = "highs")]
use metatorio_runtime::auto_plan::{EnumerateOptions, enumerate_all};
use metatorio_runtime::solve::apply_environment_to_game_state;
use serde_json::json;

#[path = "../../../tests/support/factorio.rs"]
mod factorio;

fn fixture() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "planet": {
            "home":{"solar_power_in_space":300,"surface_properties":{"solar-power":100,"day-night-cycle":25200}},
            "short-day":{"solar_power_in_space":120,"surface_properties":{"solar-power":20,"day-night-cycle":10800}},
            "defaults":{}
        },
        "space-location":{"deep":{"solar_power_in_space":50}},
        "space-platform-starter-pack":{"kit":{"surface":"custom-orbit"}},
        "surface":{"custom-orbit":{"surface_properties":{"solar-power":999,"day-night-cycle":12345,"glow":30}}},
        "surface-property":{"solar-power":{"default_value":50},"day-night-cycle":{"default_value":3600},"glow":{"default_value":10}},
        "solar-panel":{
            "panel":{"production":"60kW","collision_box":[[-1.5,-1.5],[1.5,1.5]]},
            "steady":{"production":"20kW","performance_at_day":1,"performance_at_night":1},
            "custom":{"production":"60kW","solar_coefficient_property":"glow"}
        },
        "accumulator":{
            "storage":{"energy_source":{"type":"electric","buffer_capacity":"5MJ"},"collision_box":[[-1,-1],[1,1]]},
            "sink":{"energy_source":{"type":"electric","buffer_capacity":"5MJ","output_flow_limit":"0W"}},
            "source":{"energy_source":{"type":"electric","buffer_capacity":"5MJ","input_flow_limit":"0W"}}
        },
        "quality":{"normal":{"level":0},"rare":{"level":2,"accumulator_capacity_multiplier":3}}
    })).unwrap()
}

fn game(store: &PrototypeStore, location: &str, surface: Option<&str>) -> GameState {
    let mut game = GameState::default();
    apply_environment_to_game_state(store, &mut game, Some(location), surface);
    game
}

fn panel(storage: &str) -> SolarMechanic {
    SolarMechanic {
        solar_panel: IdWithQuality::from("panel"),
        accumulator: IdWithQuality::from(storage),
    }
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < b.abs().max(1.0) * 1e-10, "{a} != {b}");
}

#[test]
fn orbit_uses_location_percentage_and_does_not_require_storage() {
    let store = fixture();
    for (location, power) in [
        ("home", 180_000.0),
        ("short-day", 72_000.0),
        ("deep", 30_000.0),
    ] {
        let state = game(&store, location, Some("custom-orbit"));
        let ctx = Context::new(&store, &state);
        for storage in ["", "missing", "storage", "sink", "source"] {
            let mechanic = panel(storage);
            let balance = solar_balance(&ctx, &mechanic).unwrap();
            assert!(balance.continuous_daylight);
            near(balance.average_power, power);
            near(balance.cycle_seconds, 0.0);
            near(balance.surplus_per_cycle, 0.0);
            near(balance.recommended_accumulators, 0.0);
            let expansion = expand([(0u32, &LocalActivity::solar(mechanic))], &ctx);
            assert_eq!(expansion.variables.len(), 1);
            near(expansion.variables[0].flow[&DualVar::electricity()], power);
            near(expansion.variables[0].cost, 9.0);
        }
    }
}

#[test]
fn a_one_way_buffer_cannot_balance_a_cycle_but_is_inert_under_steady_output() {
    let store = fixture();
    let state = game(&store, "home", None);
    let ctx = Context::new(&store, &state);
    for storage in ["sink", "source"] {
        let mut machine = panel(storage);
        assert!(solar_balance(&ctx, &machine).is_none());
        machine.solar_panel = "steady".into();
        let balance = solar_balance(&ctx, &machine).unwrap();
        assert!(!balance.continuous_daylight);
        near(balance.average_power, 20_000.);
        near(balance.recommended_accumulators, 0.);
        let expansion = expand([(0u32, &LocalActivity::solar(machine))], &ctx);
        near(
            expansion.variables[0].flow[&DualVar::electricity()],
            20_000.,
        );
    }
}

#[test]
fn a_surface_override_is_not_a_platform_and_a_platform_need_not_use_the_builtin_name() {
    use metatorio_core::planet::{BuildSite, implicit_source_flows};
    let store = PrototypeStore::load(&json!({
        "planet":{"ice":{"entities_require_heating":true, "solar_power_in_space":300,
            "map_gen_settings":{"autoplace_controls":{"rocks":{}}}}},
        "resource":{"ore":{"autoplace":{"control":"rocks"},"minable":{"result":"rock","mining_time":1}}},
        "item":{"rock":{}},
        "surface":{
            "orbit":{"surface_properties":{"solar-power":20,"day-night-cycle":10800}},
            "plain":{"surface_properties":{"solar-power":20,"day-night-cycle":10800}}
        },
        "space-platform-starter-pack":{"custom":{"surface":"plain","tiles":[{"tile":"plating","position":[0,0]}]}},
        "tile":{"plating":{},"empty-space":{}}
    })).unwrap();
    // Deliberately misleading names and identical property maps.
    let ground = game(&store, "ice", Some("orbit"));
    assert!(ground.entities_require_heating);
    assert!(!ground.solar_continuous_daylight);
    near(ground.solar_power_multiplier, 0.2);
    near(ground.day_night_cycle, 10_800.);
    let space = game(&store, "ice", Some("plain"));
    assert!(!space.entities_require_heating);
    assert!(space.solar_continuous_daylight);
    near(space.solar_power_multiplier, 3.);
    let ore = DualVar::entity("ore".into());
    for (name, platform) in [("orbit", false), ("plain", true)] {
        let site = BuildSite::new(&store, Some("ice"), Some(name), false);
        assert_eq!(site.allows_ground(), !platform);
        assert_eq!(site.permits_tile("plating"), platform);
        assert_eq!(
            implicit_source_flows(&store, "ice", Some(name)).contains(&ore),
            !platform
        );
    }
}

#[test]
fn ground_keeps_ticks_and_uses_storage_quality_and_property_defaults() {
    let store = fixture();
    for (location, power, cycle) in [
        ("home", 42_000.0, 420.0),
        ("short-day", 8_400.0, 180.0),
        ("defaults", 21_000.0, 60.0),
    ] {
        let state = game(&store, location, None);
        let ctx = Context::new(&store, &state);
        let mechanic = panel("storage");
        let balance = solar_balance(&ctx, &mechanic).unwrap();
        assert!(!balance.continuous_daylight);
        near(balance.average_power, power);
        near(balance.cycle_seconds, cycle);
        assert!(balance.recommended_accumulators > 0.0);
        let mut rare = mechanic.clone();
        rare.accumulator.quality = "rare".into();
        let rare_balance = solar_balance(&ctx, &rare).unwrap();
        near(rare_balance.accumulator_capacity, 15_000_000.0);
        near(
            rare_balance.recommended_accumulators,
            balance.recommended_accumulators / 3.0,
        );
        let expansion = expand([(0u32, &LocalActivity::solar(rare))], &ctx);
        near(expansion.variables[0].flow[&DualVar::electricity()], power);
        near(
            expansion.variables[0].cost,
            9.0 + 4.0 * rare_balance.recommended_accumulators,
        );
        assert!(solar_balance(&ctx, &panel("")).is_none());
        assert!(
            expand([(0u32, &LocalActivity::solar(panel("missing")))], &ctx)
                .variables
                .is_empty()
        );
    }
}

#[test]
fn custom_property_overrides_orbit_coefficient_and_environment_switch_resets_state() {
    let store = fixture();
    let mut state = game(&store, "home", Some("custom-orbit"));
    let mut mechanic = panel("");
    mechanic.solar_panel.id = "custom".into();
    near(
        solar_balance(&Context::new(&store, &state), &mechanic)
            .unwrap()
            .average_power,
        180_000.0,
    );
    apply_environment_to_game_state(&store, &mut state, Some("short-day"), None);
    assert!(!state.solar_continuous_daylight);
    assert!(!state.surface_properties.contains_key("glow"));
    mechanic.accumulator.id = "storage".into();
    near(
        solar_balance(&Context::new(&store, &state), &mechanic)
            .unwrap()
            .average_power,
        42_000.0,
    );
}

#[cfg(feature = "highs")]
#[test]
fn orbit_enumeration_works_without_any_accumulator_prototype() {
    let store = PrototypeStore::load(&json!({
        "planet":{"home":{"solar_power_in_space":300}},
        "solar-panel":{"panel":{"production":"60kW"}},
        "quality":{"normal":{"level":0}}
    }))
    .unwrap();
    let state = game(&store, "home", Some("space-platform"));
    let ctx = Context::new(&store, &state);
    let options = EnumerateOptions {
        heat_temperatures: Vec::new(),
        ignore_surface_conditions: false,
        planet: Some("home".into()),
        surface: Some("space-platform".into()),
        alternative_count: Some(1),
        machine_preferences: Vec::new(),
        enumerate_modules: Vec::new(),
        enumerate_beacons: Vec::new(),
        quality_limit: 0,
        major_quality: 0,
        accessibility: None,
    };
    let candidates = enumerate_all(&store, &ctx, &options);
    let solar: Vec<_> = candidates
        .iter()
        .map(LocalActivity::components)
        .filter(|s| s.accumulator.is_some())
        .collect();
    assert_eq!(solar.len(), 1);
    assert!(solar[0].accumulator.unwrap().id.is_empty());
    near(
        solar_balance_components(&ctx, solar[0])
            .unwrap()
            .average_power,
        180_000.0,
    );
}

#[test]
fn real_assets_match_ground_and_orbit_power() {
    let store = &*factorio::VANILLA;
    let mechanic = SolarMechanic {
        solar_panel: IdWithQuality::from("solar-panel"),
        accumulator: IdWithQuality::from("accumulator"),
    };
    for (location, ground, orbit, cycle) in [
        ("nauvis", 42_000.0, 180_000.0, 420.0),
        ("fulgora", 8_400.0, 72_000.0, 180.0),
        ("vulcanus", 168_000.0, 360_000.0, 90.0),
    ] {
        let state = game(store, location, None);
        let balance = solar_balance(&Context::new(store, &state), &mechanic).unwrap();
        near(balance.average_power, ground);
        near(balance.cycle_seconds, cycle);
        let state = game(store, location, Some("space-platform"));
        let balance = solar_balance(&Context::new(store, &state), &mechanic).unwrap();
        near(balance.average_power, orbit);
        near(balance.recommended_accumulators, 0.0);
    }
}

// Raw nameplate power still ranks viable alternatives. Neither an unavailable
// storage pair nor a panel whose local coefficient is zero can fill a slot.
#[cfg(feature = "highs")]
#[test]
fn unusable_panels_dont_displace_working_choices_before_the_user_limit() {
    let store = PrototypeStore::load(&json!({
        "planet":{"home":{"surface_properties":{"glow":0,"day-night-cycle":25200}}},
        "surface-property":{"glow":{"default_value":1}},
        "solar-panel":{
            "peaky":{"production":"1MW","performance_at_day":1,"performance_at_night":0},
            "dark":{"production":"2MW","performance_at_day":1,"performance_at_night":1,
                    "solar_coefficient_property":"glow"},
            "steady":{"production":"60W","performance_at_day":1,"performance_at_night":1},
            "small":{"production":"50W","performance_at_day":1,"performance_at_night":1}
        },
        "quality":{"normal":{"level":0}}
    }))
    .unwrap();
    let state = game(&store, "home", None);
    let ctx = Context::new(&store, &state);
    for alternative_count in [1, 2] {
        let options = EnumerateOptions {
            heat_temperatures: Vec::new(),
            ignore_surface_conditions: false,
            planet: Some("home".into()),
            surface: None,
            alternative_count: Some(alternative_count),
            machine_preferences: Vec::new(),
            enumerate_modules: Vec::new(),
            enumerate_beacons: Vec::new(),
            quality_limit: 0,
            major_quality: 0,
            accessibility: None,
        };
        let names: Vec<_> = enumerate_all(&store, &ctx, &options)
            .into_iter()
            .filter_map(|m| {
                let panel = m.components();
                assert!(panel.accumulator?.id.is_empty());
                assert!(solar_balance_components(&ctx, panel).unwrap().average_power > 0.);
                Some(panel.machine.unwrap().id.clone())
            })
            .collect();
        assert_eq!(names, ["steady", "small"][..alternative_count]);
    }
}
