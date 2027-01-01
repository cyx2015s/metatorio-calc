//! Rates, grade identity and heat recovery are priced against physical orders.
use super::*;
use metatorio_core::{IdWithQuality, Location};
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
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

fn order(d: &Value, target: DualVar, qty: f64) -> Case {
    let mut c = Case::new(PrototypeStore::load(d).unwrap());
    c.demand(target, qty);
    c
}
fn fed(d: &Value, flow: DualVar, target: DualVar, qty: f64) -> Case {
    let mut c = order(d, target, qty);
    c.buy(flow, 0.);
    c
}
fn meter(c: &mut Case, measure: Measure, min: Option<f64>, max: Option<f64>) {
    c.frame.budgets.push(Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "meter:test".into(),
            label: "Meter".into(),
            unit: "/s".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                dimensions: Default::default(),
                location: None,
                measure,
                factor: 1.,
            }],
        })),
        min,
        max,
        penalty: None,
    });
}
#[test]
fn fuel_capacity_spent_fluid_and_pollution_share_one_load() {
    // 600 W per machine, 100 J/unit and at most 0.6 units/s.
    let mut c = fed(&data(), fluid("oil", 15), product(), 1.);
    c.frame.strict_sink = true;
    c.demand(fluid("used", 35), 1.5);
    c.demand(DualVar::pollution("mist".into()), 20.);
    c.expect_cost(10.);
    let mut d = data();
    d["assembling-machine"]["plant"]["energy_source"]["fluid_box"] = json!({});
    d["fluid"]["kerosene"] = json!({"default_temperature":15,"fuel_value":"1kJ"});

    let mut open = fed(&d, fluid("oil", 15), product(), 1.);
    open.buy(fluid("kerosene", 15), 0.);
    open.expect_cost(1.);
    let mut d = data();
    d["assembling-machine"]["plant"]["module_slots"] = json!(1);
    d["assembling-machine"]["plant"]["allowed_effects"] = json!(["consumption"]);
    d["recipe"]["make"]["allow_consumption"] = json!(true);
    d["module"]["save"] =
        json!({"category":"a","tier":1,"stack_size":10,"effect":{"consumption":-0.5}});

    let mut efficient = fed(&d, fluid("oil", 15), product(), 1.);
    efficient.planning.enumerate_modules = vec!["save".into()];
    efficient.expect_cost(5.);
}
fn abstract_oil() -> DualVar {
    DualVar::fluid_fuel("oil".into())
}

#[test]
fn abstract_energy_is_exchangeable_only_at_an_unrestricted_inlet() {
    let blocked = fed(&data(), abstract_oil(), product(), 1.);
    for strategy in [
        &planning::Physical as &dyn planning::Planner,
        &planning::Optimize,
    ] {
        assert!(blocked.plan(strategy).is_err());
    }
    for upper in [14, 99, 100] {
        let mut d = data();
        d["assembling-machine"]["plant"]["energy_source"] = json!({
            "type":"fluid","fluid_box":{"filter":"oil"},"burns_fluid":true,"scale_fluid_usage":true,
            "minimum_input_temperature":15,"maximum_input_temperature":upper
        });

        let mut c = order(&d, product(), 1.);
        c.demand(abstract_oil(), -600.);
        if upper == 100 {
            c.expect_cost(1.);
        } else {
            for strategy in [
                &planning::Physical as &dyn planning::Planner,
                &planning::Optimize,
            ] {
                assert!(c.plan(strategy).is_err());
            }
        }
    }
}
fn source(kind: &str, lower: f64, upper: f64) -> (Value, DualVar, f64) {
    let mut d = data();
    let inlet = match kind {
        "plant" => &mut d["assembling-machine"]["plant"]["energy_source"],
        "generator" => {
            d["generator"]["motor"] = json!({
                "fluid_box":{"filter":"oil"},"burns_fluid":true,"fluid_usage_per_tick":0.01,
                "effectivity":1,"collision_box":[[0,0],[1,1]]
            });
            &mut d["generator"]["motor"]
        }
        "fusion-generator" => {
            d["fusion-generator"]["motor"] = json!({
                "input_fluid_box":{"filter":"oil"},"output_fluid_box":{"filter":"used"},
                "burns_fluid":true,"max_fluid_usage":0.01,"effectivity":1,
                "energy_source":{"type":"electric","output_flow_limit":"60W"},
                "collision_box":[[0,0],[1,1]]
            });
            &mut d["fusion-generator"]["motor"]
        }
        _ => unreachable!(),
    };
    inlet["minimum_input_temperature"] = json!(lower);
    inlet["maximum_input_temperature"] = json!(upper);
    if kind == "plant" {
        (d, product(), 1.)
    } else {
        (d, DualVar::electricity(), 60.)
    }
}

#[test]
fn fractional_inlet_bounds_hold_across_prime_movers() {
    for kind in ["plant", "generator", "fusion-generator"] {
        let (d, flow, amount) = source(kind, 15.5, 16.9);
        fed(&d, fluid("oil", 15), flow.clone(), amount).expect_infeasible();
        for grade in [15.5, 16., 16.9] {
            fed(&d, fluid("oil", grade), flow.clone(), amount).expect_cost(if kind == "plant" {
                10.
            } else {
                1.
            });
        }
    }
}
fn cycle(returned: f64) -> Value {
    json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "fluid":{"f":{"default_temperature":0,"max_temperature":1,"heat_capacity":"1kJ"}},
        "item":{"product":{"stack_size":1}},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"},
            "fluid_boxes":[{"production_type":"input"},{"production_type":"output"}]
        }},
        "recipe":{"cycle":{
            "enabled":true,"category":"crafting","energy_required":1,
            "ingredients":[{"type":"fluid","name":"f","amount":1,"temperature":0.875}],
            "results":[{"type":"fluid","name":"f","amount":1,"temperature":returned},
                       {"type":"item","name":"product","amount":1}]
        }}
    })
}

#[test]
fn a_cooler_return_cannot_cover_a_hot_inlet() {
    order(&cycle(0.875), product(), 1.).expect_cost(1.);
    order(&cycle(0.125), product(), 1.).expect_infeasible();
}
fn hot_output() -> Value {
    let mut d = data();
    d["recipe"]["heat"] = json!({"category":"warm","enabled":true,"energy_required":1,
        "ingredients":[],"results":[{"type":"fluid","name":"steam","temperature":165,"amount":1}]});
    d["assembling-machine"]["warmer"] = json!({
        "crafting_speed":1,"crafting_categories":["warm"],"collision_box":[[0,0],[1,1]],
        "fluid_boxes":[{"production_type":"output"}],"energy_source":{"type":"void"}
    });
    d
}
#[test]
fn local_recipe_can_supply_both_heat_extraction_and_an_explicit_inlet() {
    for standalone in [true, false] {
        let mut d = hot_output();
        let target = if standalone {
            (DualVar::fluid_heat("steam".into()), 150.)
        } else {
            d["assembling-machine"]["plant"]["energy_source"] = json!({
                "type":"fluid","fluid_box":{"filter":"steam"},"burns_fluid":false,
                "scale_fluid_usage":true,"minimum_input_temperature":120,"maximum_input_temperature":300,
            });
            (product(), 1.)
        };

        order(&d, target.0, target.1).expect_cost(if standalone { 1. } else { 5. });
    }
}
#[test]
fn a_productivity_module_can_be_the_only_source_of_a_thermal_grade() {
    let mut d = hot_output();
    d["assembling-machine"]["warmer"]["module_slots"] = json!(1);
    d["assembling-machine"]["warmer"]["allowed_effects"] = json!(["productivity"]);
    d["assembling-machine"]["warmer"]["fluid_boxes"] =
        json!([{"production_type":"input"},{"production_type":"output"}]);
    d["recipe"]["heat"]["allow_productivity"] = json!(true);
    d["recipe"]["heat"]["maximum_productivity"] = json!(1.);
    d["recipe"]["heat"]["ingredients"] =
        json!([{"type":"fluid","name":"steam","temperature":165,"amount":1}]);
    d["module"]["boost"] =
        json!({"category":"a","tier":1,"stack_size":10,"effect":{"productivity":0.5}});

    let mut c = order(&d, DualVar::fluid_heat("steam".into()), 150.);
    c.planning.enumerate_modules = vec!["boost".into()];
    c.expect_cost(2.);
}
fn turbine(fusion: bool) -> Value {
    let mut d = json!({
        "planet": {"nauvis":{}}, "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"},
            "used":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"}
        }
    });
    if fusion {
        d["fusion-generator"] = json!({"engine": {
            "input_fluid_box":{"filter":"steam"},"output_fluid_box":{"filter":"used"},
            "max_fluid_usage":1./60., "effectivity":1,
            "energy_source":{"type":"electric","output_flow_limit":"1kW"},
            "collision_box":[[0,0],[1,1]]
        }});
    } else {
        d["generator"] = json!({"engine": {
            "fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60.,
            "maximum_temperature":500, "effectivity":1,
            "energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }});
    }
    d
}
fn open_engine(burns: bool) -> Value {
    let mut d = turbine(false);
    d["fluid"]["steam"]["fuel_value"] = json!("105J");
    let g = &mut d["generator"]["engine"];
    g["fluid_box"] = json!({});
    g["max_power_output"] = json!("1kW");
    g["burns_fluid"] = json!(burns);
    g["destroy_non_fuel_fluid"] = json!(false);
    d
}

#[test]
fn local_steam_absent_from_the_dump_has_distinct_thermal_and_fusion_power() {
    for fusion in [false, true] {
        let dump = turbine(fusion);
        let want = if fusion { 120. } else { 105. };
        let mut c = order(&dump, DualVar::electricity(), want);
        c.demand(fluid("steam", 120), -1.);
        c.expect_cost(1.);
    }
    for burns in [true, false] {
        let mut d = open_engine(burns);
        d["generator"]["engine"]["minimum_input_temperature"] = json!(110.5);
        fed(&d, fluid("steam", 120), DualVar::electricity(), 105.).expect_cost(1.);
    }
}
fn fixture() -> Value {
    json!({
        "quality":{"normal":{"level":0}},"planet":{"nauvis":{}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":200,"heat_capacity":"1J"},
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1J"}},
        "boiler":{"unit":{
            "mode":"output-to-separate-pipe","target_temperature":250,
            "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
            "energy_consumption":"100W","energy_source":{"type":"void"},
            "collision_box":[[0,0],[1,1]]
        }}
    })
}

#[test]
fn separate_outlet_keeps_its_product_and_prices_the_actual_inlet() {
    for (filter, product, outlet, rate) in [
        (true, "steam", 250, 1.),
        (false, "steam", 250, 1.),
        (false, "water", 200, 2.),
    ] {
        let mut d = fixture();
        let unit = &mut d["boiler"]["unit"];
        if !filter {
            unit["fluid_box"] = json!({});
        }
        if product == "water" {
            unit["output_fluid_box"] = json!({});
        }
        unit["minimum_input_temperature"] = json!(130);
        unit["maximum_input_temperature"] = json!(175);

        fed(&d, fluid("water", 150), fluid(product, outlet), rate).expect_cost(1.);
    }
}
#[test]
fn narrow_inlets_and_fractional_outlets_replay_the_same_physical_grade() {
    for (mode, lo, hi, target) in [
        ("output-to-separate-pipe", 15.5, 15.9, 250.),
        ("heat-fluid-inside", 15.4, 16.9, 250.),
        ("output-to-separate-pipe", 15., 200., 250.5),
    ] {
        let mut d = fixture();
        let unit = &mut d["boiler"]["unit"];
        unit["mode"] = json!(mode);
        let inside = mode == "heat-fluid-inside";
        if inside {
            unit["output_fluid_box"] = json!({});
        }
        unit["minimum_input_temperature"] = json!(lo);
        unit["maximum_input_temperature"] = json!(hi);
        unit["target_temperature"] = json!(target);
        let top = if inside { hi } else { target };
        // Both carriers have 1 J/(unit K). Match one unit per second
        // with one boiler. Narrowing the interval to integers loses a port.
        unit["energy_consumption"] = json!(format!("{}W", top - lo));

        fed(
            &d,
            fluid("water", lo),
            fluid(if inside { "water" } else { "steam" }, top),
            1.,
        )
        .expect_cost(1.);
    }
}
#[test]
fn inside_heaters_can_serve_an_interval_at_its_economical_endpoint() {
    let mut d = fixture();
    d["boiler"]["unit"]["mode"] = json!("heat-fluid-inside");
    d["boiler"]["unit"]["output_fluid_box"] = json!({});
    let interval = |lo, hi| DualVar::fluid("water".into(), [lo, hi].map(Into::into));

    fed(&d, fluid("water", 15), interval(115, 160), 1.).expect_cost(1.);
    let c = fed(&d, interval(15, 115), fluid("water", 200), 1.);
    for strategy in [
        &planning::Physical as &dyn planning::Planner,
        &planning::Optimize,
    ] {
        assert!(c.plan(strategy).is_err());
    }
}
#[test]
fn a_meter_can_require_an_intermediate_grade_or_forbid_using_one() {
    let mut d = fixture();
    d["boiler"]["unit"]["mode"] = json!("heat-fluid-inside");
    d["boiler"]["unit"]["output_fluid_box"] = json!({});
    d["boiler"]["unit"]["energy_consumption"] = json!("185W");
    d["recipe"]["observe"] = json!({"ingredients":[{"type":"fluid","name":"water","temperature":100,"amount":1}],"results":[]});

    let mut c = fed(&d, fluid("water", 15), fluid("water", 200), 1.);
    c.frame.strict_sink = true;
    meter(
        &mut c,
        Measure::NetInput(fluid("water", 100)),
        None,
        Some(0.),
    );
    c.expect_cost(1.);
    c.frame.budgets.clear();
    meter(
        &mut c,
        Measure::NetOutput(fluid("water", 115)),
        Some(1.),
        None,
    );
    for strategy in [
        &planning::Physical as &dyn planning::Planner,
        &planning::Optimize,
    ] {
        let (rows, report) = c.plan(strategy).unwrap();
        assert_eq!(rows.len(), 2);
        assert!((report.plan.objective - 1.).abs() < 1e-7);
    }
}

#[test]
fn a_metered_inlet_can_cool_a_hotter_supply_but_never_upgrade_it() {
    let mut d = data();
    d["fluid"]["water"] =
        json!({"default_temperature":15,"max_temperature":200,"heat_capacity":"1J"});
    d["assembling-machine"]["plant"]["energy_source"] = json!({
        "type":"fluid","fluid_box":{"filter":"water"},"scale_fluid_usage":true
    });

    for grade in [110, 200] {
        let mut c = order(&d, product(), 1.);
        c.buy(fluid("water", grade), 1.);
        meter(
            &mut c,
            Measure::NetInput(fluid("water", 115)),
            Some(6.),
            None,
        );
        if grade == 200 {
            c.expect_cost(7.)
        } else {
            c.expect_infeasible()
        }
    }
}
const LOCK: f64 = 35.75;

fn oil_inlet(generator: bool) -> Value {
    let mut d = data();
    d["fluid"] = json!({"oil":{"default_temperature":15,"max_temperature":100,
        "fuel_value":"60kJ","heat_capacity":"1kJ"}});
    if generator {
        d["assembling-machine"] = json!({});
        d["recipe"] = json!({});
        d["generator"] = json!({"engine":{
            "fluid_box":{"filter":"oil"},"minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
            "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1.,
            "max_power_output":"60kW","energy_source":{"type":"electric","usage_priority":"secondary-output"},
            "collision_box":[[0,0],[1,1]]
        }});
    } else {
        d["assembling-machine"]["plant"]["energy_usage"] = json!("60kW");
        d["assembling-machine"]["plant"]["energy_source"] = json!({
            "type":"fluid","fluid_box":{"filter":"oil"},
            "minimum_input_temperature":34.2,"maximum_input_temperature":35.9,
            "burns_fluid":true,"scale_fluid_usage":true,"fluid_usage_per_tick":1.
        });
    }
    d
}

#[test]
fn a_lock_preserves_the_actual_burn_grade_and_spent_credit() {
    for generator in [false, true] {
        let d = oil_inlet(generator);
        for supply in [34.125, LOCK, 100.] {
            let mut c = if generator {
                order(&d, DualVar::electricity(), 60_000.)
            } else {
                order(&d, product(), 1.)
            };
            c.buy(fluid("oil", supply), 2.);
            if supply < 34.2 {
                c.expect_infeasible();
                continue;
            }
            c.expect_cost(3.);
            meter(
                &mut c,
                Measure::NetInput(fluid("oil", LOCK)),
                Some(1.),
                None,
            );
            c.expect_cost(3.);
        }
    }
    let mut d = oil_inlet(false);
    let source = &mut d["assembling-machine"]["plant"]["energy_source"];
    source["output_fluid_box"] = json!({"filter":"oil"});
    source["spent_fluid"] = json!({"name":"oil","temperature":LOCK,"amount":0.25});

    let mut c = order(&d, product(), 1.);
    c.buy(fluid("oil", LOCK), 2.);
    meter(
        &mut c,
        Measure::NetOutput(fluid("oil", LOCK)),
        None,
        Some(0.),
    );
    c.expect_cost(2.5);
}

#[test]
fn a_closed_cooling_path_cannot_invent_or_hide_heat() {
    let mut d = oil_inlet(false);
    let recoverable = (100. - LOCK) * 1000.;
    for power in [64_000., recoverable, 66_000.] {
        let mut c = order(&d, product(), 1.);
        c.frame.strict_sink = true;
        c.demand(fluid("oil", 100), -1.);
        c.demand(DualVar::fluid_heat("oil".into()), power);
        if power == recoverable {
            c.expect_cost(1.);
        } else {
            c.expect_infeasible();
        }
    }
    d["assembling-machine"]["plant"]["energy_source"]["maximum_input_temperature"] = json!(100.);
    let mut c = order(&d, product(), 1.);
    c.frame.strict_sink = true;
    c.buy(fluid("oil", 100), 2.);
    c.demand(DualVar::fluid_heat("oil".into()), recoverable);
    c.frame.budgets.push(Budget {
        metric: Indicator::Cost,
        min: None,
        max: Some(3.1),
        penalty: None,
    });
    c.expect_cost(3.);
}
fn carriers() -> Value {
    json!({
        "planet":{"nauvis":{}, "remote":{}},
        "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"},
            "brine":{"default_temperature":25,"max_temperature":125,"heat_capacity":"100J"}
        }
    })
}

fn heat(filter: &str) -> DualVar {
    DualVar::fluid_heat(filter.into())
}

#[test]
fn cooling_credit_is_specific_to_carrier_and_site() {
    let home = Location::planet("nauvis");
    for (filter, site, ok) in [
        ("steam", "nauvis", true),
        ("", "nauvis", true),
        ("brine", "nauvis", false),
        ("", "remote", false),
    ] {
        let mut c = Case::new(PrototypeStore::load(&carriers()).unwrap());
        c.frame.discover_sites = true;
        c.frame.strict_sink = true;
        c.demand(Resource::new(home.clone(), fluid("steam", 500)), -1.);
        c.demand(Resource::new(home.clone(), fluid("steam", 165)), 1.);
        c.demand(Resource::new(Location::planet(site), heat(filter)), 67_000.);
        if ok {
            c.expect_cost(0.);
        } else {
            c.expect_infeasible();
        }
    }
}

fn preserved(mut c: Case, row: metatorio_core::LocalActivity) {
    c.planning.preserve_existing_mechanics = true;
    for (enabled, cost) in [(true, 1.), (false, 2.)] {
        c.frame.mechanics = vec![ProductionEntry {
            id: MechanicId(1),
            enabled,
            mechanic: row.clone().into(),
        }]
        .into();
        c.expect_cost(cost);
    }
}
use metatorio_core::{BoilerMechanic, GeneratorMechanic, LocalActivity};
#[test]
fn fixed_turbine_inlet_is_the_same_choice_when_implicit() {
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}},
        "generator":{"engine":{"fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60.,
         "minimum_input_temperature":165,"maximum_input_temperature":165,
         "maximum_temperature":165,"effectivity":1,
         "energy_source":{"type":"electric","usage_priority":"secondary-output"},
         "collision_box":[[0,0],[1,1]]}}
    });
    d["generator"]["backup"] = d["generator"]["engine"].clone();
    d["generator"]["backup"]["fluid_usage_per_tick"] = json!(0.5 / 60.);

    preserved(
        fed(&d, fluid("steam", 165), DualVar::electricity(), 150.),
        LocalActivity::generator(GeneratorMechanic {
            generator: "engine".into(),
            fluid: String::new(),
            temperature: Some(at(165)),
        }),
    );
}

#[test]
fn implicit_boiler_endpoints_reuse_the_explicit_candidate() {
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{"water":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"}},
        "boiler":{"heater":{"mode":"heat-fluid-inside","energy_consumption":"85W",
          "fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
          "collision_box":[[0,0],[1,1]]}}
    });
    d["boiler"]["backup"] = d["boiler"]["heater"].clone();
    d["boiler"]["backup"]["energy_consumption"] = json!("42.5W");
    for (name, temperature, output_temperature) in [
        ("", Some(at(15)), Some(at(100))),
        ("water", None, None),
        ("", None, None),
    ] {
        preserved(
            fed(&d, fluid("water", 15), fluid("water", 100), 1.),
            LocalActivity::boiler(BoilerMechanic {
                boiler: "heater".into(),
                fluid: name.into(),
                temperature,
                output_temperature,
                ..Default::default()
            }),
        );
    }
}

#[test]
fn inactive_boiler_settings_cannot_reintroduce_a_disabled_operation() {
    // Heat-fluid-inside exposes a configurable outlet. After changing to
    // this separate-pipe boiler the old setting is retained, but the outlet
    // is fixed at 165 °C. Likewise a former heat grade has no effect here.
    let mut d = json!({"planet":{"nauvis":{}},"quality":{"normal":{"level":0}},
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":100,"heat_capacity":"1J"},
            "steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}
        },
        "boiler":{"heater":{"mode":"output-to-separate-pipe","energy_consumption":"150W",
          "fluid_box":{"filter":"water"},"output_fluid_box":{"filter":"steam"},
          "target_temperature":165,"maximum_input_temperature":15,
          "energy_source":{"type":"void"},"collision_box":[[0,0],[1,1]]}}
    });
    d["boiler"]["backup"] = d["boiler"]["heater"].clone();
    d["boiler"]["backup"]["energy_consumption"] = json!("75W");
    for (output_temperature, heat_temperature) in [
        (Some(at(90)), None),
        (None, Some(400.)),
        (Some(at(90)), Some(400.)),
    ] {
        preserved(
            fed(&d, fluid("water", 15), fluid("steam", 165), 1.),
            LocalActivity::boiler(BoilerMechanic {
                boiler: "heater".into(),
                fluid: "water".into(),
                output_temperature,
                heat_temperature,
                ..Default::default()
            }),
        );
    }
}
