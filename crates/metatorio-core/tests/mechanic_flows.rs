use metatorio_core::IdWithQuality;
use metatorio_core::context::{Context, GameState};
use metatorio_core::dual_var::DualVar;
use metatorio_core::expand::expand;
use metatorio_core::mechanic::{
    BoilerMechanic, Fuel, GeneratorMechanic, ItemFuelMechanic, ItemLaunchMechanic, LocalActivity,
    PlantMechanic, ReactorMechanic, SpoilMechanic, TileDisposeMechanic,
};
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

fn flow(dump: Value, mechanic: LocalActivity) -> metatorio_core::prim_var::Flow {
    let store = PrototypeStore::load(&dump).expect("dump should load");
    let game = GameState {
        max_quality: store.quality_order().len().saturating_sub(1),
        ..Default::default()
    };
    flow_loaded(store, game, mechanic)
}

fn flow_with_game(
    dump: Value,
    mechanic: LocalActivity,
    game: GameState,
) -> metatorio_core::prim_var::Flow {
    let store = PrototypeStore::load(&dump).expect("dump should load");
    flow_loaded(store, game, mechanic)
}

fn flow_loaded(
    store: PrototypeStore,
    game: GameState,
    mechanic: LocalActivity,
) -> metatorio_core::prim_var::Flow {
    let ctx = Context::new(&store, &game);
    let expansion = expand([(0usize, &mechanic)], &ctx);
    assert_eq!(expansion.len(), 1, "mechanic should produce one variable");
    expansion.variables.into_iter().next().unwrap().flow
}

#[test]
fn item_fuel_preserves_burnt_result() {
    let flow = flow(
        json!({
            "item": {
                "coal": {
                    "fuel_value": "8MJ",
                    "fuel_category": "chemical",
                    "burnt_result": "ash"
                }
            }
        }),
        LocalActivity::item_fuel(ItemFuelMechanic { item: id("coal") }),
    );

    assert_eq!(flow[&DualVar::Item(id("coal"))], -1.0);
    assert_eq!(
        flow[&DualVar::ItemFuelSupply {
            category: vec!["chemical".to_string()],
            has_burnt_result: true,
        }],
        8_000_000.0
    );
    assert_eq!(flow[&DualVar::Item(id("ash"))], 1.0);
}

/// 多燃料类别物品：以完整类别集合作为**单个**供给键（一个变量），
/// 与 burner 的兼容性（两集合有重叠）由求解器的零成本转换流表达。
#[test]
fn item_fuel_keeps_multi_category_supply_key() {
    let dump = json!({
        "item": {
            "biofuel": {
                "fuel_value": "2MJ",
                "fuel_categories": ["chemical", "biological"],
                "burnt_result": "ash"
            }
        }
    });
    let store = PrototypeStore::load(&dump).expect("dump should load");
    let game = GameState {
        max_quality: store.quality_order().len().saturating_sub(1),
        ..Default::default()
    };
    let mechanic = LocalActivity::item_fuel(ItemFuelMechanic {
        item: id("biofuel"),
    });
    let flow = flow_loaded(store, game, mechanic);
    assert_eq!(flow[&DualVar::Item(id("biofuel"))], -1.0);
    assert_eq!(flow[&DualVar::Item(id("ash"))], 1.0);
    assert_eq!(
        flow[&DualVar::ItemFuelSupply {
            category: vec!["chemical".to_string(), "biological".to_string()],
            has_burnt_result: true,
        }],
        2_000_000.0
    );
    assert_eq!(flow.len(), 3, "1 消耗 + 1 燃尽产物 + 1 燃料供给流");
}

#[test]
fn spoil_changes_quality_and_consumes_the_source() {
    let flow = flow(
        json!({
            "item": {
                "fresh": {
                    "spoil_ticks": 60,
                    "spoil_result": "spoiled",
                    "spoil_quality_change": 1
                }
            },
            "quality": {
                "normal": { "type": "quality", "name": "normal", "level": 0, "next": "uncommon", "next_probability": 1.0 },
                "uncommon": { "type": "quality", "name": "uncommon", "level": 1, "next": "rare", "next_probability": 1.0 },
                "rare": { "type": "quality", "name": "rare", "level": 2, "next": "epic", "next_probability": 1.0 },
                "epic": { "type": "quality", "name": "epic", "level": 3, "next": "legendary", "next_probability": 1.0 },
                "legendary": { "type": "quality", "name": "legendary", "level": 4 }
            }
        }),
        LocalActivity::spoil(SpoilMechanic { item: id("fresh") }),
    );

    dbg!(&flow);
    assert_eq!(flow[&DualVar::Item(id("fresh"))], -1.0);
    assert_eq!(
        flow[&DualVar::Item(IdWithQuality::new("spoiled", "uncommon"))],
        1.0
    );
}

#[test]
fn tile_extract_produces_the_tiles_fluid() {
    // **地格决定产出什么流体**（原版 offshore-pump 的 fluid_box 没有 filter），
    // 机械只决定速率：pumping_speed 20/刻 × 60 = 1200/s，温度 = 流体默认温度。
    let flow = flow(
        json!({
            "tile": { "water": { "fluid": "water" } },
            "fluid": { "water": { "default_temperature": 15.0, "max_temperature": 100.0 } },
            "offshore-pump": { "offshore-pump": { "pumping_speed": 20.0 } }
        }),
        LocalActivity::from(metatorio_core::process::offshore::Choice {
            tile: "water".to_string(),
            machine: id("offshore-pump"),
        }),
    );

    assert_eq!(
        flow[&DualVar::Fluid {
            name: "water".to_string(),
            temperature: [15.into(); 2],
        }],
        1200.0
    );
}

#[test]
fn tile_dispose_consumes_the_item_without_output() {
    // 平台抛落与岩浆销毁都只消耗物品。背景地格没有普通的销毁标记。
    for tile in ["lava", "empty-space"] {
        let flow = flow(
            json!({
                "tile": { "lava": { "destroys_dropped_items": true }, "empty-space": {} },
                "item": { "stone": { "stack_size": 50 } }
            }),
            LocalActivity::tile_dispose(TileDisposeMechanic {
                tile: tile.to_string(),
                item: id("stone"),
            }),
        );

        assert_eq!(flow[&DualVar::Item(id("stone"))], -1.0);
        assert_eq!(flow.len(), 1, "销毁只消耗物品、没有产出: {flow:?}");
    }
}

#[test]
fn tile_dispose_refuses_a_tile_that_cannot_destroy_items() {
    // 普通草地没有销毁能力。
    let dump = json!({
        "tile": { "grass": {} },
        "item": { "stone": { "stack_size": 50 } }
    });
    let store = PrototypeStore::load(&dump).expect("dump should load");
    let game = GameState {
        max_quality: store.quality_order().len().saturating_sub(1),
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let mechanic = LocalActivity::tile_dispose(TileDisposeMechanic {
        tile: "grass".to_string(),
        item: id("stone"),
    });
    let expansion = expand([(0usize, &mechanic)], &ctx);
    assert_eq!(expansion.len(), 0, "不能销毁物品的地格不应产生任何变量");
}

#[test]
fn plant_is_a_per_second_cycle() {
    let flow = flow(
        json!({
            "item": { "seed": { "plant_result": "plant" } },
            "plant": {
                "plant": {
                    "growth_ticks": 60,
                    "harvest_emissions": { "pollution": 2.0 },
                    "minable": { "mining_time": 1.0, "result": "fruit", "count": 2 }
                }
            }
        }),
        LocalActivity::plant(PlantMechanic { seed: id("seed") }),
    );

    assert_eq!(flow[&DualVar::Item(id("seed"))], -1.0);
    assert_eq!(flow[&DualVar::Item(id("fruit"))], 2.0);
    assert_eq!(
        flow[&DualVar::Pollution {
            name: "pollution".to_string(),
        }],
        2.0
    );
}

#[test]
fn generator_consumes_fluid_and_produces_electricity() {
    let flow = flow(
        json!({
            "fluid": { "steam": { "default_temperature": 100.0, "fuel_value": "1MJ" } },
            "generator": {
                "steam-engine": {
                    "fluid_box": { "filter": "steam" },
                    "fluid_usage_per_tick": 1.0,
                    "maximum_temperature": 500.0,
                    "burns_fluid": true,
                    "energy_source": {}
                }
            }
        }),
        LocalActivity::generator(GeneratorMechanic {
            generator: id("steam-engine"),
            fluid: "steam".to_string(),
            temperature: Some(100.into()),
        }),
    );

    assert_eq!(
        flow[&DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [100.into(); 2],
        }],
        -60.0
    );
    assert_eq!(flow[&DualVar::Electricity], 60_000_000.0);
}

#[test]
fn boiler_output_mode_converts_fluid() {
    let flow = flow(
        json!({
            "fluid": {
                "water": { "default_temperature": 15.0, "heat_capacity": "1kJ" },
                "steam": { "default_temperature": 100.0, "heat_capacity": "1kJ" }
            },
            "boiler": {
                "boiler": {
                    "mode": "output-to-separate-pipe",
                    "target_temperature": 165.0,
                    "energy_consumption": "1MW",
                    "energy_source": { "type": "electric" },
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" }
                }
            }
        }),
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("boiler"),
            fluid: "water".to_string(),
            temperature: Some(15.into()),
            output_temperature: None,
            heat_temperature: None,
            fuel: None,
        }),
    );

    assert!(
        flow[&DualVar::Fluid {
            name: "water".to_string(),
            temperature: [15.into(); 2],
        }] < 0.0
    );
    assert!(
        flow[&DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [165.into(); 2],
        }] > 0.0
    );
}

#[test]
fn exchanger_uses_its_heat_source_threshold_independently_of_the_steam_target() {
    let flow = flow(
        json!({
            "fluid": {
                "water": {"default_temperature":15,"heat_capacity":"200J"},
                "steam": {"default_temperature":15,"max_temperature":5000,"heat_capacity":"200J"}
            },
            "boiler":{"exchanger":{
                "mode":"output-to-separate-pipe", "target_temperature":5000,
                "energy_consumption":"560MW",
                "energy_source":{"type":"heat","min_working_temperature":4999.75,
                                 "max_temperature":10000,"specific_heat":"1MJ"},
                "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"}
            }}
        }),
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("exchanger"),
            fluid: "water".into(),
            temperature: None,
            output_temperature: None,
            heat_temperature: None,
            fuel: None,
        }),
    );
    assert!((flow[&DualVar::heat_at(4999.75 + 560. / 60.)] + 560e6).abs() < 1e-6);
    assert!(!flow.contains_key(&DualVar::Heat));
    assert!(
        flow[&DualVar::Fluid {
            name: "steam".into(),
            temperature: [5000.into(); 2],
        }] > 0.
    );
}

/// heat-fluid-inside 模式：原型不换流体，把**同一种流体**从输入温度加热到
/// 指定的输出温度（连续加热，输出温度任选）。流量由功率 / (比热容 × 温差) 决定。
#[test]
fn boiler_heat_fluid_inside_raises_same_fluid_temperature() {
    let flow = flow(
        json!({
            "fluid": {
                "water": { "default_temperature": 15.0, "max_temperature": 100.0, "heat_capacity": "1kJ" }
            },
            "boiler": {
                "fluid-heater": {
                    "mode": "heat-fluid-inside",
                    "energy_consumption": "1MW",
                    "energy_source": { "type": "electric" },
                    "fluid_box": { "production_type": "input-output" }
                }
            }
        }),
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("fluid-heater"),
            fluid: "water".to_string(),
            temperature: Some(15.into()),
            output_temperature: Some(100.into()),
            heat_temperature: None,
            fuel: None,
        }),
    );

    let cold = flow[&DualVar::Fluid {
        name: "water".to_string(),
        temperature: [15.into(); 2],
    }];
    let hot = flow[&DualVar::Fluid {
        name: "water".to_string(),
        temperature: [100.into(); 2],
    }];
    assert!(cold < 0.0, "输入温度那一档应被消耗：{cold}");
    assert!(hot > 0.0, "输出温度那一档应被产出：{hot}");
    assert!(
        (cold + hot).abs() < 1e-9,
        "同流体升温不改变总量：{cold} vs {hot}"
    );
    // 1MW、比热容 1kJ/单位/℃、温差 85℃ ⇒ 1e6 / 1000 / 85 单位/秒
    assert!(
        (hot - 1_000_000.0 / 1000.0 / 85.0).abs() < 1e-6,
        "流量应由功率/比热容/温差决定：{hot}"
    );
}

/// 燃料型发电机（burns_fluid = true）：出力与温度无关，输入覆盖整个可行温度区间
/// [默认温度, 最高温度]，具体温度交给辅助转换去挑。
#[test]
fn fuel_burning_generator_consumes_a_full_temperature_interval() {
    let flow = flow(
        json!({
            "fluid": {
                "fuel-oil": { "default_temperature": 25.0, "max_temperature": 500.0, "fuel_value": "1MJ" }
            },
            "generator": {
                "fuel-turbine": {
                    "type": "generator", "name": "fuel-turbine",
                    "burns_fluid": true,
                    "fluid_usage_per_tick": 0.1,
                    "effectivity": 1,
                    "fluid_box": { "filter": "fuel-oil" }
                }
            }
        }),
        LocalActivity::generator(GeneratorMechanic {
            generator: id("fuel-turbine"),
            fluid: "fuel-oil".to_string(),
            temperature: None,
        }),
    );
    assert!(
        flow[&DualVar::Fluid {
            name: "fuel-oil".to_string(),
            temperature: [25, 500].map(Into::into),
        }] < 0.0,
        "燃料应以 [25,500] 的区间被消耗"
    );
    assert!(flow[&DualVar::Electricity] > 0.0);
}

#[test]
fn reactor_outputs_heat() {
    let flow = flow(
        json!({
            "item": {
                "fuel": { "fuel_value": "1MJ", "fuel_category": "chemical" }
            },
            "reactor": {
                "reactor": {
                    "consumption": "1MW",
                    "neighbour_bonus": 1.0,
                    "energy_source": {
                        "type": "burner",
                        "fuel_categories": ["chemical"],
                        "effectivity": 1.0
                    },
                    "heat_buffer": {
                        "connections": [{"position": [0, 0], "direction": 0}],
                        "max_transfer": "10MW",
                        "max_temperature": 1000.0,
                        "specific_heat": "1MJ"
                    }
                }
            }
        }),
        LocalActivity::reactor(ReactorMechanic {
            reactor: id("reactor"),
            neighbours: Some(2),
            fuel: Some(Fuel::Item { item: id("fuel") }),
        }),
    );

    assert!((flow[&DualVar::Item(id("fuel"))] + 1.0).abs() < 1e-12);
    assert!((flow[&DualVar::heat_at(1000.)] - 3_000_000.0).abs() < 1e-6);
    assert!(!flow.contains_key(&DualVar::Heat));
}

#[test]
fn reactor_quality_uses_default_multiplier() {
    let game = GameState {
        qualities: vec!["normal".to_string(), "quality".to_string()],
        max_quality: 1,
        ..Default::default()
    };
    let flow = flow_with_game(
        json!({
            "quality": {
                "normal": { "level": 0, "next": "quality", "next_probability": 1.0 },
                "quality": { "level": 1, "default_multiplier": 2.0 }
            },
            "item": {
                "fuel": { "fuel_value": "1MJ", "fuel_category": "chemical" }
            },
            "reactor": {
                "reactor": {
                    "consumption": "1MW",
                    "energy_source": {
                        "type": "burner",
                        "fuel_categories": ["chemical"],
                        "effectivity": 1.0
                    },
                    "heat_buffer": {
                        "connections": [{"position": [0, 0], "direction": 0}],
                        "max_transfer": "10MW",
                        "max_temperature": 1000.0,
                        "specific_heat": "1MJ"
                    }
                }
            }
        }),
        LocalActivity::reactor(ReactorMechanic {
            reactor: IdWithQuality::new("reactor", "quality"),
            neighbours: Some(0),
            fuel: Some(Fuel::Item {
                item: IdWithQuality::new("fuel", "quality"),
            }),
        }),
        game,
    );

    assert!((flow[&DualVar::Item(IdWithQuality::new("fuel", "quality"))] + 2.0).abs() < 1e-12);
    assert!((flow[&DualVar::heat_at(1000.)] - 2_000_000.0).abs() < 1e-6);
}

#[test]
fn item_launch_uses_rocket_silo_capacity() {
    let flow = flow(
        json!({
            "item": {
                "satellite": {
                    "stack_size": 1,
                    "rocket_launch_products": [
                        { "type": "item", "name": "science", "amount": 100 }
                    ]
                }
            },
            "rocket-silo": {
                "silo": {
                    "launch_to_space_platforms": false,
                    "to_be_inserted_to_rocket_inventory_size": 10
                }
            }
        }),
        LocalActivity::item_launch(ItemLaunchMechanic {
            item: id("satellite"),
            launch: metatorio_core::LaunchChoice::Slots,
        }),
    );

    assert_eq!(flow[&DualVar::Item(id("satellite"))], -10.0);
    assert_eq!(flow[&DualVar::RocketSlotCapacity], -10.0);
    assert_eq!(flow[&DualVar::Item(id("science"))], 1000.0);
}

#[test]
fn a_harvested_payload_and_its_launch_returns_balance_at_the_correct_grades() {
    let store = PrototypeStore::load(&json!({
        "quality": {"normal":{"level":0,"next":"uncommon"},
            "uncommon":{"level":1,"next":"rare"},"rare":{"level":2}},
        "item": {
            "seed":{"plant_result":"tree"},
            "pod":{"stack_size":1,"rocket_launch_products":[
                {"name":"sample","amount":2,"quality_change":1,"affected_by_quality":false},
                {"name":"husk","amount":1,"quality_max":"normal"}
            ]}
        },
        "plant":{"tree":{"growth_ticks":60,"minable":{"results":[
            {"type":"item","name":"pod","amount":1,"quality_min":"uncommon"}
        ]}}},
        "rocket-silo":{"silo":{"launch_to_space_platforms":false,"to_be_inserted_to_rocket_inventory_size":1}}
    })).unwrap();
    let game = GameState {
        qualities: store.quality_order().to_vec(),
        max_quality: 2,
        ..Default::default()
    };
    let seed = IdWithQuality::new("seed", "rare");
    let pod = IdWithQuality::new("pod", "uncommon");
    let plant = LocalActivity::plant(PlantMechanic { seed: seed.clone() });
    let launch = LocalActivity::item_launch(ItemLaunchMechanic {
        item: pod.clone(),
        launch: metatorio_core::LaunchChoice::Slots,
    });
    let plan = expand([(0, &plant), (1, &launch)], &Context::new(&store, &game));
    let [grow, send] = plan.variables.as_slice() else {
        panic!("expected one harvest and one launch")
    };
    assert_eq!(grow.flow[&DualVar::Item(seed)], -1.);
    assert_eq!(grow.flow[&DualVar::Item(pod.clone())], 1.);
    assert_eq!(send.flow[&DualVar::Item(pod)], -1.);
    assert_eq!(
        send.flow[&DualVar::Item(IdWithQuality::new("sample", "rare"))],
        2.
    );
    assert_eq!(send.flow[&DualVar::Item(id("husk"))], 1.);
}

#[test]
fn weighted_launch_uses_resolved_weight_and_whole_items_at_every_quality() {
    for quality in ["normal", "legendary"] {
        let dump = json!({
            "utility-constants":{"default":{"default_item_weight":500,"default_rocket_lift_weight":1200}},
            "item":{"raw":{"weight":1000},"payload":{"stack_size":10,"rocket_launch_products":[{"name":"science","amount":2}]}},
            "recipe":{"payload":{"allow_productivity":true,"ingredients":[{"type":"item","name":"raw","amount":1}],"results":[{"type":"item","name":"payload","amount":1}]}},
            "rocket-silo":{"silo":{"launch_to_space_platforms":true,"lift_weight":1200}}
        });
        let result = flow(
            dump,
            LocalActivity::item_launch(ItemLaunchMechanic {
                item: IdWithQuality::new("payload", quality),
                launch: metatorio_core::LaunchChoice::Weight,
            }),
        );
        // Intermediate 500 > simple 120: no rounding, only 2 whole items fit.
        assert_eq!(
            result[&DualVar::Item(IdWithQuality::new("payload", quality))],
            -2.0
        );
        assert_eq!(result[&DualVar::RocketWeightCapacity], -1200.0);
        assert_eq!(
            result[&DualVar::Item(IdWithQuality::new("science", quality))],
            4.0
        );
    }
}

/// 回归：组装机为 rocket-silo 时，配方产物转化为火箭发射载荷（虚拟物品）。
/// 此前 expand_recipe 只按普通机器展开，导致 ItemLaunch 消耗的容量无来源。
#[test]
fn recipe_in_rocket_silo_produces_launch_capacity() {
    let flow = flow(
        json!({
            "item": {
                "rocket-part": { "type": "item", "name": "rocket-part", "stack_size": 10 },
                "space-part": { "type": "item", "name": "space-part", "stack_size": 10 }
            },
            "recipe": {
                "rocket-part": {
                    "type": "recipe", "name": "rocket-part",
                    "energy_required": 1, "enabled": true,
                    "ingredients": [{ "type": "item", "name": "rocket-part", "amount": 5 }],
                    "results": [{ "type": "item", "name": "space-part", "amount": 1 }]
                }
            },
            "rocket-silo": {
                "silo": {
                    "type": "rocket-silo", "name": "silo",
                    "energy_usage": "1MW",
                    "energy_source": { "type": "electric", "drain": "0J" },
                    "crafting_speed": 1, "crafting_categories": ["crafting"],
                    "launch_to_space_platforms": false,
                    "rocket_parts_required": 5,
                    "to_be_inserted_to_rocket_inventory_size": 10
                }
            }
        }),
        LocalActivity::recipe(metatorio_core::RecipeMechanic {
            recipe: IdWithQuality::new("rocket-part", "normal"),
            machine: IdWithQuality::new("silo", "normal"),
            module_config: Default::default(),
            fuel: None,
        }),
    );
    // 每次合成产出 整枚火箭容量(10) / rocket_parts_required(5) = 2.
    assert_eq!(flow[&DualVar::RocketSlotCapacity], 2.0);
    assert!(
        !flow.contains_key(&DualVar::Item(id("space-part"))),
        "rocket parts are consumed by the silo, not available as output items"
    );
    assert_eq!(flow[&DualVar::Item(id("rocket-part"))], -5.0);
}

/// 配方 + 品质插件：品质效果把产出拆分为多品质流（normal + 升级品质），
/// 配方机制卡应显示这些流量（回归：带品质插件的配方流量不显示）。
#[test]
fn recipe_with_quality_module_produces_multi_quality_flow() {
    let dump = json!({
        "item": {
            "iron-ore": { "type": "item", "name": "iron-ore", "stack_size": 50 },
            "iron-plate": { "type": "item", "name": "iron-plate", "stack_size": 100 },
            "quality-module": {
                "type": "item", "name": "quality-module",
                "category": "quality"
            }
        },
        "quality": {
            "normal": { "type": "quality", "name": "normal", "level": 0, "next": "uncommon", "next_probability": 1.0 },
            "uncommon": { "type": "quality", "name": "uncommon", "level": 1 }
        },
        "recipe": {
            "iron-plate": {
                "type": "recipe", "name": "iron-plate",
                "category": "smelting",
                "energy_required": 1,
                "ingredients": [{ "type": "item", "name": "iron-ore", "amount": 1 }],
                "results": [{ "type": "item", "name": "iron-plate", "amount": 1 }]
            }
        },
        "assembling-machine": {
            "assembling-machine-1": {
                "type": "assembling-machine", "name": "assembling-machine-1",
                "crafting_categories": ["smelting"], "crafting_speed": 1, "module_slots": 1,
                "energy_usage": "90kW",
                "energy_source": { "type": "electric", "drain": "0J" },
                "allowed_effects": ["speed", "productivity", "quality", "consumption", "pollution"]
            }
        },
        "module": {
            "quality-module": {
                "type": "module", "name": "quality-module",
                "category": "quality",
                "effect": { "quality": 0.5, "speed": -0.05, "consumption": 0.3 }
            }
        }
    });
    let mechanic = LocalActivity::recipe(metatorio_core::RecipeMechanic {
        recipe: IdWithQuality::new("iron-plate", "normal"),
        machine: IdWithQuality::new("assembling-machine-1", "normal"),
        module_config: metatorio_core::ModuleConfig {
            modules: vec![IdWithQuality::new("quality-module", "normal")],
            beacons: vec![],
        },
        fuel: None,
    });
    let store = PrototypeStore::load(&dump).expect("dump should load");
    let game = GameState {
        qualities: vec!["normal".to_string(), "uncommon".to_string()],
        max_quality: 1,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let expansion = expand([(0usize, &mechanic)], &ctx);
    assert_eq!(expansion.len(), 1, "mechanic should produce one variable");
    let flow = &expansion.variables[0].flow;
    // 品质插件生效：产出含 normal 与 uncommon 两种品质的铁板流。
    let normal = flow
        .get(&DualVar::Item(IdWithQuality::new("iron-plate", "normal")))
        .copied()
        .unwrap_or(0.0);
    let uncommon = flow
        .get(&DualVar::Item(IdWithQuality::new("iron-plate", "uncommon")))
        .copied()
        .unwrap_or(0.0);
    assert!(
        normal > 0.0 && uncommon > 0.0,
        "品质插件应把产出拆分为多品质流：normal={normal} uncommon={uncommon}, flow={flow:?}"
    );
    // 品质分布各占一半（next_probability=1.0，quality=0.5 直接升级一级）。
    assert!(
        (normal - uncommon).abs() < 1e-9,
        "normal 与 uncommon 产出应相等：normal={normal} uncommon={uncommon}"
    );
    // 原料仍是 normal 铁矿石（配方品质 normal 输入）。
    assert!(
        flow.get(&DualVar::Item(IdWithQuality::new("iron-ore", "normal")))
            .is_some(),
        "应消耗 normal 铁矿石"
    );
}
