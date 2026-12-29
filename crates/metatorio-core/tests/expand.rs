//! 配置 → 虚拟流展开测试：物品配方、流体温度区间、调用方稳定键序。

use metatorio_core::context::{Context, GameState};
use metatorio_core::dual_var::DualVar;
use metatorio_core::expand::expand;
use metatorio_core::mechanic::{LocalActivity, RecipeMechanic};
use metatorio_core::prim_var::AIndexMap;
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn load(dump: Value) -> PrototypeStore {
    PrototypeStore::load(&dump).expect("dump 加载失败")
}

/// 动态构造含流体配方的最小 dump。
fn fluid_dump() -> Value {
    json!({
        "assembling-machine": {
            "assembling-machine-1": {
                "crafting_speed": 1.0,
                "fluid_boxes": [{"production_type":"input"}, {"production_type":"output"}],
                "energy_usage": "0J",
                "energy_source": { "type": "electric", "drain": "0J" }
            }
        },
        "fluid": {
            "water": { "default_temperature": 15.0, "max_temperature": 500.0 },
            "steam": { "default_temperature": 100.0, "max_temperature": 500.0, "heat_capacity": "1kJ" }
        },
        "recipe": {
            "iron-plate": {
                "energy_required": 1.0,
                "ingredients": [{ "type": "item", "name": "iron-ore", "amount": 1 }],
                "results": [{ "type": "item", "name": "iron-plate", "amount": 1 }]
            },
            "heat-water": {
                "energy_required": 1.0,
                "ingredients": [{ "type": "fluid", "name": "water", "amount": 10,
                                  "minimum_temperature": 15, "maximum_temperature": 500 }],
                "results": [{ "type": "fluid", "name": "steam", "amount": 10, "temperature": 165 }]
            }
        }
    })
}

fn recipe_mechanic(recipe: &str) -> LocalActivity {
    LocalActivity::recipe(RecipeMechanic {
        recipe: recipe.into(),
        machine: "assembling-machine-1".into(),
        module_config: Default::default(),
        fuel: None,
    })
}

#[test]
fn configuration_keys_do_not_require_clone() {
    struct Key;
    let store = load(fluid_dump());
    let game = GameState::default();
    let mechanic = recipe_mechanic("iron-plate");
    assert_eq!(
        expand([(Key, &mechanic)], &Context::new(&store, &game)).len(),
        1
    );
}

#[test]
fn item_recipe_expands_single_variable() {
    let store = load(fluid_dump());
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let expansion = expand(
        [("iron-plate".to_string(), recipe_mechanic("iron-plate"))]
            .iter()
            .map(|(c, m)| (c.clone(), m)),
        &ctx,
    );

    assert_eq!(expansion.len(), 1);
    let v = &expansion.variables[0];
    assert_eq!(v.config, "iron-plate");
    assert_eq!(v.flow.get(&DualVar::Item("iron-ore".into())), Some(&-1.0));
    assert_eq!(v.flow.get(&DualVar::Item("iron-plate".into())), Some(&1.0));
}

#[test]
fn stable_key_order_from_caller() {
    let store = load(fluid_dump());
    let game = GameState::default();
    let ctx = Context::new(&store, &game);

    // 调用方持久结构：AIndexMap<config ID, LocalActivity> 键序 = 稳定标识（UI 拖动不改变键序）
    let mut configs: AIndexMap<String, LocalActivity> =
        AIndexMap::with_hasher(ahash::RandomState::default());
    configs.insert("iron-plate".to_string(), recipe_mechanic("iron-plate"));
    configs.insert("heat-water".to_string(), recipe_mechanic("heat-water"));

    let a = expand(configs.iter().map(|(k, m)| (k.clone(), m)), &ctx);
    // 同一键序再次展开 → 完全一致（求解结果可缓存不重算）
    let b = expand(configs.iter().map(|(k, m)| (k.clone(), m)), &ctx);
    assert_eq!(a, b);

    // 流体区间仍是一个由调用方/求解器转换的子类型，不由 TempFlow 自动拆分。
    let configs_used: Vec<&String> = a.variables.iter().map(|v| &v.config).collect();
    assert_eq!(configs_used, vec!["iron-plate", "heat-water"]);
    assert_eq!(
        a.variables[1].flow.get(&DualVar::Fluid {
            name: "water".to_string(),
            temperature: [15, 500].map(Into::into),
        }),
        Some(&-10.0)
    );
    assert!(!a.variables[1].flow.keys().any(|key| matches!(
        key,
        DualVar::FluidHeat { filter } if filter == "water"
    )));
}

/// 流体燃料/流体热机制：热值流体 → FluidFuel 抽象能量；高温流体 → FluidHeat。
#[test]
fn fluid_fuel_and_fluid_heat_mechanics_expand() {
    use metatorio_core::mechanic::{FluidFuelMechanic, FluidHeatMechanic};

    let mut dump = fluid_dump();
    // 给 steam 加燃料值，方便验证 FluidFuel
    dump["fluid"]["steam"]["fuel_value"] = json!("4MJ");
    let store = load(dump);
    let game = GameState::default();
    let ctx = Context::new(&store, &game);

    let fuel = LocalActivity::fluid_fuel(FluidFuelMechanic {
        fluid: "steam".to_string(),
    });
    let heat = LocalActivity::fluid_heat(FluidHeatMechanic {
        fluid: "steam".to_string(),
        temperature: Some(500.into()),
    });
    let expansion = expand(
        [("fuel".to_string(), &fuel), ("heat".to_string(), &heat)].into_iter(),
        &ctx,
    );
    assert_eq!(expansion.len(), 2);

    let fuel_var = expansion
        .variables
        .iter()
        .find(|v| v.config == "fuel")
        .expect("fluid-fuel 机制应展开");
    // 燃料只看热值：消耗覆盖**整个可行温度区间**的该流体（default..max），
    // 而不是钉在某个温度点上。
    assert_eq!(
        fuel_var.flow.get(&DualVar::Fluid {
            name: "steam".to_string(),
            temperature: [100, 500].map(Into::into),
        }),
        Some(&-1.0)
    );
    // steam: 4MJ/单位 → 4e6 J/s（数值单位 J/s，与 energy.rs 一致）
    assert_eq!(
        fuel_var.flow.get(&DualVar::FluidFuel {
            filter: "steam".to_string(),
        }),
        Some(&4e6)
    );

    let heat_var = expansion
        .variables
        .iter()
        .find(|v| v.config == "heat")
        .expect("fluid-heat 机制应展开");
    // heat_capacity 默认 1kJ/单位/℃：500-100=400℃ → 400_000 J/s
    assert_eq!(
        heat_var.flow.get(&DualVar::FluidHeat {
            filter: "steam".to_string(),
        }),
        Some(&400_000.0)
    );
    // 温度不高于默认温度时（None → steam 默认 100℃）不产热
    let cold = LocalActivity::fluid_heat(FluidHeatMechanic {
        fluid: "water".to_string(),
        temperature: None,
    });
    let expansion = expand([("cold".to_string(), &cold)].into_iter(), &ctx);
    assert_eq!(expansion.len(), 0);
}

/// Real K2SE catalyst. Keep gross output for ports and net supply for the balance.
#[test]
fn vitamelange_extract_recovers_one_catalyst_outside_the_productivity_bonus() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/data-raw-dump-heavily-modded.json"
    ))
    .unwrap();
    let store = load(serde_json::from_slice(&bytes).unwrap());
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let id = "se-vitamelange-extract";
    let row = RecipeMechanic {
        recipe: id.into(),
        machine: "kr-advanced-chemical-plant".into(),
        ..Default::default()
    };
    let extract = DualVar::Item(id.into());
    let (inputs, products) = metatorio_core::expand::recipe_port_flows(&row, &ctx).unwrap();
    let mechanic = LocalActivity::recipe(row);
    let column = expand([((), &mechanic)], &ctx);
    // Per 15 s, speed 8. Uniform [4, 8] less one catalyst leaves 5 eligible
    // units on average. Receiver adds 25% even without a module.
    let rate = 8.0 / 15.0;
    let close = |x: f64, y: f64| assert!((x - y).abs() < 1e-12, "{x} != {y}");
    close(inputs[&extract], -rate);
    close(products[&extract], (6. + 0.25 * 5.) * rate);
    close(column.variables[0].flow[&extract], 10. / 3.);
    close(
        column.variables[0].flow[&DualVar::Item("se-vitamelange-spice".into())],
        -10. * rate,
    );
}

#[test]
fn conversion_ports_keep_fractional_bounds_on_both_sides_of_zero() {
    use metatorio_core::mechanic::{FluidFuelMechanic, FluidHeatMechanic};
    let data = load(json!({
        "fluid": {
            "cold":{"default_temperature":-10.9,"max_temperature":-5.5,"fuel_value":"1MJ","heat_capacity":"3J"},
            "thin":{"default_temperature":15.2,"max_temperature":15.9,"fuel_value":"1MJ"},
            "flat":{"default_temperature":1,"max_temperature":10,"heat_capacity":"0J"}
        }
    }));
    let game = GameState::default();
    let ctx = Context::new(&data, &game);
    let fuel = |name: &str| LocalActivity::fluid_fuel(FluidFuelMechanic { fluid: name.into() });
    let heat = |name: &str| {
        LocalActivity::fluid_heat(FluidHeatMechanic {
            fluid: name.into(),
            temperature: Some((-5).into()),
        })
    };
    let valid = fuel("cold");
    let too_warm = heat("cold");
    let narrow = fuel("thin");
    let no_heat = LocalActivity::fluid_heat(FluidHeatMechanic {
        fluid: "flat".into(),
        temperature: Some(10.into()),
    });
    let result = expand(
        [
            ("fuel", &valid),
            ("hot", &too_warm),
            ("thin", &narrow),
            ("flat", &no_heat),
        ],
        &ctx,
    );
    let valid = &result
        .variables
        .iter()
        .find(|v| v.config == "fuel")
        .unwrap()
        .flow;
    assert_eq!(
        valid.get(&DualVar::Fluid {
            name: "cold".into(),
            temperature: metatorio_core::Temperature::range([-10.9, -5.5]).unwrap()
        }),
        Some(&-1.)
    );
    let narrow = result
        .variables
        .iter()
        .find(|v| v.config == "thin")
        .unwrap();
    assert_eq!(
        narrow.flow.get(&DualVar::Fluid {
            name: "thin".into(),
            temperature: metatorio_core::Temperature::range([15.2, 15.9]).unwrap(),
        }),
        Some(&-1.)
    );
    assert_eq!(result.len(), 2);
}
