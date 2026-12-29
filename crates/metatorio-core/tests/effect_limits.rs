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
fn invalid_explicit_limits_identify_the_machine_and_effect() {
    for (prototype, field, values) in [
        ("assembling-machine", "quality_limits", json!({"high":-0.1})),
        ("assembling-machine", "speed_limits", json!({"low":-1.0})),
        (
            "mining-drill",
            "productivity_limits",
            json!({"low":2., "high":1.}),
        ),
        ("mining-drill", "consumption_limits", json!({"high":1001.})),
    ] {
        let mut data = json!({});
        data[prototype]["broken"]["effect_receiver"][field] = values;
        let Err(errors) = PrototypeStore::load(&data) else {
            panic!("invalid limits accepted")
        };
        let (kind, name, reason) = &errors.failures[0];
        assert_eq!(kind, prototype);
        assert_eq!(name, "broken");
        assert!(reason.contains(field), "{reason}");
    }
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
