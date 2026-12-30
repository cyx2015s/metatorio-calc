//! Independent examples for per-machine EffectReceiver limits. The small farm
//! models the base speed and custom floor used by Py. No game files are needed.
use metatorio_core::expand::{expand, recipe_port_flows};
use metatorio_core::{
    Context, DualVar, GameState, IdWithQuality, LocalActivity, MiningMechanic, ModuleConfig,
    RecipeMechanic,
};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn item(name: &str, quality: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new(name, quality))
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-12 * expected.abs().max(1.),
        "{actual} != {expected}"
    );
}

fn setup(receiver: Value) -> (PrototypeStore, GameState) {
    let data = json!({
        "quality":{
            "normal":{"order":"a","level":0,"next":"rare","next_probability":1.},
            "rare":{"order":"b","level":1,"previous":"normal","previous_probability":1.}
        },
        "item":{"stock":{}, "product":{}},
        "module":{"boost":{"category":"farm","tier":1,"effect":{"speed":0.125}}},
        "recipe":{"grow":{
            "category":"farm","energy_required":1.,"allow_quality":true,
            "allow_productivity":true,"maximum_productivity":0.5,
            "ingredients":[{"type":"item","name":"stock","amount":1}],
            "results":[{"type":"item","name":"product","amount":1}]
        }},
        "assembling-machine":{"farm":{
            "crafting_speed":1.,"crafting_categories":["farm"],"module_slots":2,
            "allowed_effects":["speed","quality","productivity","consumption","pollution"],
            "energy_source":{"type":"electric","drain":"0W","emissions_per_minute":{"mist":60.}},
            "energy_usage":"1kW","effect_receiver":receiver
        }},
        "resource":{"rock":{"category":"solid","minable":{"mining_time":1., "result":"product"}}},
        "mining-drill":{"drill":{
            "resource_categories":["solid"],"mining_speed":1.,
            "uses_force_mining_productivity_bonus":true,
            "energy_source":{"type":"void"},"effect_receiver":receiver
        }}
    });
    let store = PrototypeStore::load(&data).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: 1,
        ..Default::default()
    };
    (store, game)
}

fn farm(quality: &str, modules: usize) -> RecipeMechanic {
    RecipeMechanic {
        recipe: IdWithQuality::new("grow", quality),
        machine: IdWithQuality::new("farm", "normal"),
        module_config: ModuleConfig {
            modules: vec![IdWithQuality::new("boost", "normal"); modules],
            beacons: vec![],
        },
        fuel: None,
    }
}

#[test]
fn farm_speed_floor_follows_the_receiver_after_partial_slot_fill() {
    let (store, game) = setup(json!({
        "base_effect":{"speed":-1.},
        "speed_limits":{"low":-0.9999}
    }));
    let ctx = Context::new(&store, &game);
    for (slots, speed) in [(0, 0.0001), (1, 0.125), (2, 0.25)] {
        let plant = farm("normal", slots);
        let (inputs, outputs) = recipe_port_flows(&plant, &ctx).unwrap();
        close(inputs[&item("stock", "normal")], -speed);
        close(outputs[&item("product", "normal")], speed);
        let expanded = expand([(0, &LocalActivity::recipe(plant))], &ctx);
        close(
            expanded.variables[0].flow[&item("product", "normal")],
            speed,
        );
    }
}

#[test]
fn bounded_effects_reach_production_energy_emissions_and_downgrades() {
    let (store, mut game) = setup(json!({
        "base_effect":{"speed":2.,"quality":-0.5,"productivity":1.,"consumption":-1.,"pollution":1.},
        "speed_limits":{"high":0.25},"quality_limits":{"low":-0.25},
        "consumption_limits":{"low":-0.95},"pollution_limits":{"high":0.5},
        "productivity_limits":{"high":0.2}
    }));
    game.recipe_productivity.insert("grow".into(), 0.4);
    game.mining_productivity = 0.4;
    let ctx = Context::new(&store, &game);
    let grow = LocalActivity::recipe(farm("rare", 0));
    let drill = LocalActivity::mining(MiningMechanic {
        resource: "rock".into(),
        machine: IdWithQuality::new("drill", "normal"),
        ..Default::default()
    });
    let expanded = expand([(0, &grow), (1, &drill)], &ctx);
    let made = &expanded.variables[0].flow;
    close(made[&DualVar::Electricity], -50.);
    close(
        made[&DualVar::Pollution {
            name: "mist".into(),
        }],
        0.05 * 1.5,
    );
    close(made[&item("stock", "rare")], -1.25);
    // 20% receiver cap + 40% research, finally limited to 50% by the recipe.
    close(made[&item("product", "rare")], 1.25 * 1.5 * 0.75);
    close(made[&item("product", "normal")], 1.25 * 1.5 * 0.25);
    // The drill has the same receiver but no recipe cap or lower quality.
    close(
        expanded.variables[1].flow[&item("product", "normal")],
        1.25 * 1.6,
    );
}

#[test]
fn negative_productivity_is_limited_before_research_and_floored_afterwards() {
    let (store, mut game) = setup(json!({
        "base_effect":{"productivity":-1.},"productivity_limits":{"low":-0.2}
    }));
    for (research, output) in [(0.1, 1.), (0.3, 1.1)] {
        game.recipe_productivity.insert("grow".into(), research);
        let (_, made) =
            recipe_port_flows(&farm("normal", 0), &Context::new(&store, &game)).unwrap();
        close(made[&item("product", "normal")], output);
    }
}

#[test]
fn omitted_bounds_use_existing_defaults() {
    for receiver in [
        json!({"base_effect":{"speed":-1., "quality":-0.5}}),
        json!({"base_effect":{"speed":-1., "quality":-0.5}, "speed_limits":{"high":1.}}),
    ] {
        let (store, game) = setup(receiver);
        let (_, made) = recipe_port_flows(&farm("rare", 0), &Context::new(&store, &game)).unwrap();
        close(made[&item("product", "rare")], 0.2);
        assert!(!made.contains_key(&item("product", "normal")));
    }
}

#[test]
fn zero_bounds_keep_working_power_and_research_outside_module_limits() {
    // Factorio accepts zero as either endpoint. Machine bonuses are
    // restricted before adding force research. Base working power remains.
    let (store, mut game) = setup(json!({
        "base_effect":{"speed":0.5,"consumption":-0.4,"productivity":0.5},
        "speed_limits":{"high":0.},"consumption_limits":{"low":0.},
        "productivity_limits":{"high":0.}
    }));
    game.recipe_productivity.insert("grow".into(), 0.25);
    let ctx = Context::new(&store, &game);
    let grow = LocalActivity::recipe(farm("normal", 1));
    let expanded = expand([(0, &grow)], &ctx);
    let flows = &expanded.variables[0].flow;
    close(flows[&item("stock", "normal")], -1.);
    close(flows[&item("product", "normal")], 1.25);
    close(flows[&DualVar::Electricity], -1000.);
}

#[test]
fn metered_working_power_changes_but_drain_does_not() {
    // Factorio 2.1.28, separate charged electric networks over 1200 ticks.
    // 150 kW nominal working power. The fallback for rare is intentionally
    // different from both the machine override and the normal rating.
    let base = json!({
        "quality": {
            "normal":{"level":0,"order":"a","next":"rare"},
            "rare":{"level":2,"order":"b","crafting_machine_energy_usage_multiplier":0.8}
        },
        "item":{"product":{}},
        "recipe":{"grow":{"category":"farm","energy_required":1,
            "results":[{"type":"item","name":"product","amount":1}]}},
        "module":{"boost":{"tier":1,"category":"farm","effect":{"consumption":0.3}}},
        "assembling-machine":{"farm":{
            "energy_usage":"150kW","energy_source":{"type":"electric"},
            "allowed_effects":["consumption"],"module_slots":1,
            "crafting_speed":1.,"crafting_categories":["farm"],
            "quality_affects_energy_usage":true,"energy_usage_quality_multiplier":{"rare":1.6}
        }},
        "resource":{"rock":{"category":"solid","minable":{"mining_time":1., "result":"product"}}},
        "mining-drill":{"drill":{"resource_categories":["solid"],"mining_speed":1.,
            "energy_source":{"type":"electric"},"energy_usage":"90kW",
            "effect_receiver":{"base_effect":{"consumption":0.3}}}}
    });
    for (drain, watts) in [(None, 5000.), (Some("0W"), 0.), (Some("12kW"), 12000.)] {
        for (effect, modules, factor) in [
            (0., 0, 1.),
            (0.3, 0, 1.3),
            (0., 1, 1.3),
            (-0.3, 0, 0.7),
            (0.3, 1, 1.6),
        ] {
            let mut data = base.clone();
            if let Some(value) = drain {
                data["assembling-machine"]["farm"]["energy_source"]["drain"] = json!(value);
                data["mining-drill"]["drill"]["energy_source"]["drain"] = json!(value);
            }
            data["assembling-machine"]["farm"]["effect_receiver"] =
                json!({"base_effect":{"consumption":effect}});
            for (toggle, custom, rated) in [
                (true, true, 240000.),
                (true, false, 120000.),
                (false, true, 150000.),
            ] {
                let mut raw = data.clone();
                let machine = &mut raw["assembling-machine"]["farm"];
                machine["quality_affects_energy_usage"] = json!(toggle);
                if !custom {
                    machine
                        .as_object_mut()
                        .unwrap()
                        .remove("energy_usage_quality_multiplier");
                }
                let store = PrototypeStore::load(&raw).unwrap();
                let game = GameState {
                    qualities: store.quality_order().to_vec(),
                    max_quality: 1,
                    ..Default::default()
                };
                let ctx = Context::new(&store, &game);
                let normal = farm("normal", modules);
                let mut rare = normal.clone();
                rare.machine.quality = "rare".into();
                let cases = [
                    (LocalActivity::recipe(normal), 150000. * factor + watts),
                    (LocalActivity::recipe(rare), rated * factor + watts),
                    (
                        LocalActivity::mining(MiningMechanic {
                            resource: "rock".into(),
                            machine: IdWithQuality::new("drill", "normal"),
                            ..Default::default()
                        }),
                        117000. + drain.map_or(0., |_| watts),
                    ),
                ];
                for (mechanic, expected) in cases {
                    let flow = expand([(0, &mechanic)], &ctx);
                    close(-flow.variables[0].flow[&DualVar::Electricity], expected);
                }
            }
        }
    }
}

#[test]
fn beacon_modules_are_received_before_their_effects_are_added() {
    use metatorio_core::BeaconConfig;

    // Measured by tests/factorio/power.py --extended. In the lab the
    // disconnected towers remained physically present. Here a dormant
    // receiver keeps the template but assigns no tower to production.
    let mut data = json!({
        "quality":{"normal":{"level":0}},
        "recipe":{"gear":{"energy_required":0.5,"results":[{"type":"item","name":"part","amount":1}]}},
        "module":{
            "fast":{"category":"speed","effect":{"speed":0.2,"consumption":0.5}},
            "eco":{"category":"efficiency","effect":{"consumption":-0.3}},
            "combined":{"category":"speed","effect":{"speed":0.3,"consumption":-0.2}}
        },
        "beacon":{"sender":{"module_slots":2,"allowed_effects":["speed","consumption"],
            "profile":[1.,0.75],"distribution_effectivity":1.,"energy_usage":"480kW",
            "energy_source":{"type":"electric"}}}
    });
    let base = json!({"crafting_speed":0.75,"crafting_categories":["crafting"],
        "energy_usage":"150kW","energy_source":{"type":"electric"}});
    for (name, effects) in [
        ("speed", json!(["speed"])),
        ("energy", json!(["consumption"])),
        ("empty", json!({})),
        ("both", json!(["speed", "consumption"])),
    ] {
        let machine = &mut data["assembling-machine"][name];
        *machine = base.clone();
        machine["allowed_effects"] = effects;
    }
    data["assembling-machine"]["omit"] = base;
    let mut restricted = data["assembling-machine"]["both"].clone();
    restricted["allowed_module_categories"] = json!({});
    data["assembling-machine"]["closed"] = restricted;
    for (name, field, restriction) in [
        ("no-speed", "allow_speed", json!(false)),
        (
            "eco-only",
            "allowed_module_categories",
            json!(["efficiency"]),
        ),
    ] {
        data["recipe"][name] = data["recipe"]["gear"].clone();
        data["recipe"][name][field] = restriction;
    }

    let store = PrototypeStore::load(&data).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let templates = |ids: &[&str]| BeaconConfig {
        beacon: "sender".into(),
        count: 1,
        share: 1.,
        modules: ids.iter().map(|&id| (id.into(), 1)).collect(),
    };
    let check = |machine: &str, recipe: &str, beacons: Vec<BeaconConfig>, work: f64, kw: f64| {
        let activity = LocalActivity::recipe(RecipeMechanic {
            recipe: recipe.into(),
            machine: machine.into(),
            module_config: ModuleConfig {
                modules: vec![],
                beacons,
            },
            fuel: None,
        });
        let expanded = expand([((), &activity)], &ctx);
        let flows = &expanded.variables[0].flow;
        close(flows[&item("part", "normal")] * 20., work);
        close(-flows[&DualVar::Electricity], kw * 1000.);
    };
    let pair = || vec![templates(&["fast", "eco"])];
    for machine in ["omit", "empty"] {
        check(machine, "gear", pair(), 30., 155.);
    }
    check("speed", "gear", pair(), 36., 710.);
    check("energy", "gear", pair(), 30., 590.);
    check("both", "gear", pair(), 36., 665.);
    check("closed", "gear", pair(), 30., 635.);
    check("both", "no-speed", pair(), 30., 590.);
    check("both", "eco-only", pair(), 30., 590.);
    check(
        "speed",
        "gear",
        vec![templates(&["fast"]), templates(&["eco"])],
        34.5,
        1171.25,
    );
    check("speed", "gear", vec![templates(&["combined"])], 30., 635.);
    check("both", "gear", vec![templates(&["combined"])], 39., 605.);
}
