use super::*;
use metatorio_core::{IdWithQuality, Location, ModuleConfig, mechanic::BeaconConfig};
use metatorio_factorio_model::{AutoBeaconPlan, TargetExpression, TargetTerm, TargetTermId};
use serde_json::{Value, json};
fn item(quality: &str) -> DualVar {
    DualVar::item(IdWithQuality::new("sample", quality))
}

fn sample_store(energy_source: Value, effect: Value, ingredients: Value) -> PrototypeStore {
    PrototypeStore::load(&sample_data(energy_source, effect, ingredients)).unwrap()
}

fn sample_data(energy_source: Value, effect: Value, ingredients: Value) -> Value {
    json!({
        "quality": {
            "normal": {"level": 0, "order": "a", "next": "rare", "next_probability": 1.0},
            "rare": {"level": 2, "order": "b"}
        },
        "item": {"sample": {"stack_size": 50, "weight": 1000}},
        "planet": {"nauvis": {}},
        "module": {"upgrade": {"category":"boost", "tier":1, "effect":effect,
                               "stack_size":50, "weight":1000}},
        "assembling-machine": {"machine":{
            "crafting_categories":["test"], "crafting_speed":1, "module_slots":1,
            "energy_usage":"60kW", "energy_source":energy_source,
            "allowed_effects":["consumption","quality","pollution","speed","productivity"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }},
        "recipe": {"recipe":{
            "category":"test", "enabled":true, "energy_required":1,
            "allow_productivity":true, "maximum_productivity":1, "allow_quality":true, "allow_consumption":true, "allow_speed":true,
            "ingredients":ingredients, "results":[{"type":"item","name":"sample","amount":1}]
        }}
    })
}

fn check(
    energy_source: Value,
    effect: Value,
    ingredients: Value,
    target: DualVar,
    source: Option<(DualVar, f64)>,
    expected: f64,
) {
    let store = sample_store(energy_source, effect, ingredients);
    check_model(store, target, source, expected);
}

fn check_model(
    store: PrototypeStore,
    target: DualVar,
    source: Option<(DualVar, f64)>,
    expected: f64,
) {
    order(store, target, source).expect_cost(expected);
}

fn order(store: PrototypeStore, target: DualVar, source: Option<(DualVar, f64)>) -> Case {
    let mut c = Case::new(store);
    c.planning.enumerate_modules = vec!["upgrade".into()];
    c.demand(target, 1.);
    if let Some((flow, price)) = source {
        c.buy(flow, price);
    }
    c
}
#[test]
fn a_nonuniform_quality_chain_keeps_the_only_reachable_rare_route() {
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"quality":1.}),
        json!([{"type":"item","name":"raw","amount":1}]),
    );
    data["quality"]["normal"]["next"] = json!("uncommon");
    data["quality"]["normal"]["chain_probability"] = json!(0);
    data["quality"]["uncommon"] =
        json!({"level":1,"next":"rare","next_probability":1,"chain_probability":1});
    data["item"]["raw"] = json!({"stack_size":50,"weight":1000});
    // Only normal raw material is available. A single quality roll
    // reaches uncommon, whose continuation to rare is certain.
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        Some((DualVar::item("raw".into()), 1.)),
        2.,
    );
}

#[test]
fn a_drill_can_reach_the_target_only_by_combining_a_roll_and_an_offset() {
    let mut data = sample_data(json!({"type":"void"}), json!({"quality":1.}), json!([]));
    data["quality"]["normal"]["next"] = json!("uncommon");
    data["quality"]["uncommon"] = json!({"level":1,"next":"rare","chain_probability":0});
    data["recipe"] = json!({});
    data["resource"] = json!({"vein":{"minable":{"mining_time":1,"results":[
        {"type":"item","name":"sample","amount":2,"probability":0.5,
            "affected_by_quality":false,"quality_change":1}
    ]}}});
    data["mining-drill"] = json!({"drill":{
        "resource_categories":["basic-solid"],"mining_speed":1,"module_slots":1,
        "energy_source":{"type":"void"},"allowed_effects":["quality"],
        "collision_box":[[-0.5,-0.5],[0.5,0.5]]
    }});
    // One tile drilling once per second, consuming one unit of ore at price 1.
    // No roll would give only uncommon. A second roll is impossible.
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        Some((DualVar::entity("vein".into()), 1.)),
        2.,
    );
}

#[test]
fn a_productivity_cycle_returns_only_the_eligible_part_of_a_fluid_range() {
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"productivity":1.}),
        json!([]),
    );
    data["fluid"] = json!({"juice":{"default_temperature":25,"max_temperature":100}});
    data["assembling-machine"]["machine"]["fluid_boxes"] =
        json!([{"production_type":"output","volume":200,"pipe_connections":[]}]);
    data["recipe"]["recipe"]["results"] = json!([{
        "type":"fluid","name":"juice","amount_min":90,"amount_max":100,
        "ignored_by_productivity":10
    }]);
    let target = DualVar::fluid("juice".into(), [25.into(); 2]);

    let mut c = order(PrototypeStore::load(&data).unwrap(), target, None);
    c.game.max_quality = 0;
    c.frame.targets[0].amount = 180.;
    c.expect_cost(1.);
}
#[test]
fn zero_net_seed_can_upgrade_returned_ingredients() {
    // A normal sample cancels itself in the seed. With the module the same
    // column needs 0.25 normal and produces 0.25 rare. Four machines + one input.
    check(
        json!({"type":"void"}),
        json!({"quality":0.25}),
        json!([{"type":"item","name":"sample","amount":1}]),
        item("rare"),
        Some((item("normal"), 3.0)),
        7.0,
    );
}

#[test]
fn empty_restricted_master_can_gain_its_first_column_in_phase_one() {
    // A steady-state catalyst loop has no net input. Startup stock is outside
    // this LP. The seed disappears completely, but productivity yields 0.5/s.
    check(
        json!({"type":"void"}),
        json!({"productivity":0.5}),
        json!([{"type":"item","name":"sample","amount":1}]),
        item("normal"),
        None,
        2.0,
    );
}

#[test]
fn phase_one_must_price_the_only_source_of_rare_output() {
    // One craft per million seconds and a 1% chance of upgrading. The only
    // feasible column has reduced cost -1e-8 against the artificial variable.
    let mut data = sample_data(json!({"type":"void"}), json!({"quality":0.01}), json!([]));
    data["recipe"]["recipe"]["energy_required"] = json!(1_000_000);
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("rare"),
        None,
        1e8,
    );
}

#[test]
fn phase_two_must_retain_speed_savings_between_large_dual_prices() {
    // Both recipes consume exactly one raw per sample. A signed target
    // supplies all but 2^-20 of it, which costs 2^24 per unit, hence 16.
    // The upgrade doubles speed, saving half a machine. Its reduced cost
    // is 1 + 2 * 2^24 - 2 * (2^24 + 1) = -1, even though the dual prices
    // are much larger than the entire objective.
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"speed":1}),
        json!([{"type":"item","name":"raw","amount":1}]),
    );
    data["item"]["raw"] = json!({"stack_size":50,"weight":1000});
    let raw = DualVar::item(IdWithQuality::new("raw", "normal"));

    let mut c = order(
        PrototypeStore::load(&data).unwrap(),
        item("normal"),
        Some((raw.clone(), 2f64.powi(24))),
    );
    c.game.max_quality = 0;
    c.demand(raw, -1. + 2f64.powi(-20));
    c.expect_cost(16.5);
}
#[test]
fn small_net_return_is_not_hidden_by_the_gross_catalyst_flow() {
    // 60,000 circulate per second; only one is productivity-eligible.
    // Matching the target takes 256 machines. Gross normalization would
    // incorrectly suppress a real negative reduced cost in Phase I.
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"productivity":1./256.}),
        json!([{"type":"item","name":"sample","amount":60000}]),
    );
    data["recipe"]["recipe"]["results"][0] = json!({
        "type":"item","name":"sample","amount":60000,"ignored_by_productivity":59999
    });
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("normal"),
        None,
        256.,
    );
    data["assembling-machine"]["machine"]["energy_source"] = json!({"type":"electric"});
    check_model(
        PrototypeStore::load(&data).unwrap(),
        item("normal"),
        Some((DualVar::electricity(), 0.)),
        256.,
    );
}

#[test]

fn zero_expression_member_cannot_supply_electricity() {
    // The upgraded steady-state column consumes 0.25 normal and produces
    // 0.25 rare. Thus (-2 normal + rare) = 3 needs four machines.
    // A zero coefficient leaves the grid closed. Only an explicit free
    // supply can recover the same cost as a void machine.
    for sign in [1., -1.] {
        for electricity in [true, false] {
            let store = sample_store(
                if electricity {
                    json!({"type":"electric"})
                } else {
                    json!({"type":"void"})
                },
                json!({"quality":0.25}),
                json!([{"type":"item","name":"sample","amount":1}]),
            );

            let mut c = Case::new(store);
            c.planning.enumerate_modules = vec!["upgrade".into()];
            let mut terms = vec![(item("normal"), -2. * sign), (item("rare"), sign)];
            if electricity {
                terms.push((DualVar::electricity(), 0.));
            }
            c.frame.target_expressions = vec![TargetExpression {
                constant: 3. * sign,
                terms: terms
                    .iter()
                    .enumerate()
                    .map(|(i, (flow, coefficient))| TargetTerm {
                        id: TargetTermId(i as u64 + 1),
                        flow: flow.clone().into(),
                        coefficient: *coefficient,
                    })
                    .collect(),
                ..Default::default()
            }];

            if electricity {
                c.expect_infeasible();
                c.buy(DualVar::electricity(), 0.);
            }
            c.expect_cost(4.);
        }
    }
}
#[test]
fn delayed_heat_demand_participates_in_temperature_conversions() {
    // At 1000 J/tick, the empty machine requires 501 °C, the upgrade 500.5 °C.
    // Only the latter can run, and only through the 500.75 -> 500.5 conversion.
    check(
        json!({"type":"heat","min_working_temperature":500, "max_temperature":1000,
               "specific_heat":"1kJ","max_transfer":"1MW"}),
        json!({"consumption":-0.5}),
        json!([]),
        item("normal"),
        Some((DualVar::heat_at(500.75), 1e-4)),
        4.0,
    );
}

#[test]
fn explicit_pollution_target_prices_electric_modules() {
    // One emission per second, doubled by the module. Surplus items are allowed.
    check(
        json!({"type":"electric","emissions_per_minute":{"pollution":60}}),
        json!({"pollution":1}),
        json!([]),
        DualVar::pollution("pollution".into()),
        Some((DualVar::electricity(), 0.0)),
        0.5,
    );
}

#[test]
fn costly_upgrades_do_not_force_filled_slots() {
    // Empty: 1 + 60 kW * 0.0001 = 7. Filled: (1 + 240 kW * 0.0001) / 2 = 12.5.
    check(
        json!({"type":"electric","drain":"0W"}),
        json!({"speed":1,"consumption":3}),
        json!([]),
        item("normal"),
        Some((DualVar::electricity(), 1e-4)),
        7.0,
    );
}

fn mixed(types: usize, slots: usize, prepare: impl FnOnce(&mut Value)) -> Case {
    let mut data = sample_data(json!({"type":"void"}), json!({"speed":1}), json!([]));
    data["assembling-machine"]["machine"]["module_slots"] = json!(slots);
    for n in 1..types {
        let name = format!("option-{n}");
        let effect = if n == 1 {
            json!({"productivity":1})
        } else {
            json!({"speed":0.125})
        };
        data["module"][&name] =
            json!({"tier":1, "category":"boost", "effect":effect,"stack_size":50,"weight":1000});
    }
    prepare(&mut data);
    let mut c = order(PrototypeStore::load(&data).unwrap(), item("normal"), None);
    c.planning
        .enumerate_modules
        .extend((1..types).map(|n| IdWithQuality::from(format!("option-{n}"))));
    c
}

#[test]
fn the_only_optimum_mixes_modules_even_across_slot_and_catalogue_boundaries() {
    // One productivity module saturates the cap. The other slots take speed.
    for (types, slots) in [(6, 2), (6, 7), (3, 17), (3, 25)] {
        mixed(types, slots, |_| {}).expect_cost(1. / (2. * slots as f64));
    }
}

#[test]
fn both_quality_bonuses_count_in_a_beaconed_mix() {
    let mut c = mixed(3, 16, |data| {
        data["assembling-machine"]["machine"]["quality_affects_module_slots"] = json!(true);
        data["quality"]["normal"]["crafting_machine_module_slots_bonus"] = json!(1);
        data["quality"]["normal"]["beacon_module_slots_bonus"] = json!(1);
        data["beacon"]["tower"] = json!({
            "module_slots":24,"quality_affects_module_slots":true,"distribution_effectivity":1,
            "energy_source":{"type":"void"},"energy_usage":"0W","allowed_effects":["speed"],
            "collision_box":[[-0.5,-0.5],[0.5,0.5]]
        });
    });
    c.planning.enumerate_beacons.push(AutoBeaconPlan {
        module_config: ModuleConfig {
            beacons: vec![BeaconConfig {
                beacon: "tower".into(),
                modules: vec![("upgrade".into(), 25)],
                count: 1,
                share: 1.,
            }],
            ..Default::default()
        },
        ..Default::default()
    });
    // Machine and tower each cost 1. One productivity and sixteen speed
    // modules plus 25 in the tower give (1+16+25)*2=84 items/s.

    c.expect_cost(1. / 42.);
}
#[test]
fn leaving_four_of_thirty_two_slots_empty_is_strictly_better() {
    let mut data = sample_data(
        json!({"type":"void"}),
        json!({"speed":-1./64., "productivity":1./8.}),
        json!([]),
    );
    data["assembling-machine"]["machine"]["module_slots"] = json!(32);
    data["recipe"]["recipe"]["maximum_productivity"] = json!(8);
    // (1 - x/64) * (1 + x/8) has its unique maximum 81/32 at x = 28.
    // Both 24 modules and a full machine yield only 5/2 per second.

    order(PrototypeStore::load(&data).unwrap(), item("normal"), None).expect_cost(32. / 81.);
}
fn check_transport(
    with_local_recipe: bool,
    target: Resource,
    amount: f64,
    expression: bool,
    source: Option<(Resource, f64)>,
    expected: f64,
) {
    let store = if with_local_recipe {
        sample_store(
            json!({"type":"void"}),
            json!({}),
            json!([{"type":"item","name":"sample","amount":1}]),
        )
    } else {
        PrototypeStore::load(&json!({
            "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
            "item":{"sample":{"stack_size":50,"weight":1000}}
        }))
        .unwrap()
    };

    let mut c = Case::new(store);
    c.costs.orbital_drop_per_stack = 50.;
    c.costs.rocket_export_per_kg = 3.;
    c.frame.discover_sites = true;
    if let Some((flow, penalty)) = source {
        c.buy(flow, penalty);
    }
    if expression {
        c.frame.target_expressions.push(TargetExpression {
            constant: -2.0 * amount,
            terms: vec![TargetTerm {
                flow: target,
                coefficient: -2.0,
                ..Default::default()
            }],
            ..Default::default()
        });
    } else {
        c.demand(target, amount);
    }
    c.expect_cost(expected);
}
#[test]
fn cargo_only_seed_without_local_machines() {
    check_transport(
        false,
        Resource::new(Location::planet("nauvis"), item("normal")),
        1.,
        false,
        Some((Resource::new(Location::space(), item("normal")), 3.)),
        4.,
    );
}

#[test]
fn signed_space_targets_can_force_a_drop_into_surplus() {
    for expression in [false, true] {
        check_transport(
            true,
            Resource::new(Location::space(), item("normal")),
            -1.,
            expression,
            None,
            1.,
        );
    }
}

#[test]
fn signed_planet_targets_can_force_export_into_surplus() {
    let here = |flow| Resource::new(Location::planet("nauvis"), flow);
    check_transport(
        true,
        here(item("normal")),
        -1.,
        false,
        Some((here(DualVar::rocket_weight()), 0.002)),
        5.,
    );
}

#[test]
fn signed_weight_capacity_target_prices_unmentioned_cargo() {
    let here = |flow| Resource::new(Location::planet("nauvis"), flow);
    // An external sample at 0.5 is cheaper than dropping one back for 1.
    check_transport(
        true,
        here(DualVar::rocket_weight()),
        -1000.,
        false,
        Some((here(item("normal")), 0.5)),
        3.5,
    );
}

#[test]
fn preserving_disabled_mechanic_excludes_it_from_pricing() {
    use metatorio_core::{LocalActivity, RecipeMechanic};
    let mut data = sample_data(json!({"type":"void"}), json!({"speed":1}), json!([]));
    data["module"]["equivalent"] = data["module"]["upgrade"].clone();
    let store = PrototypeStore::load(&data).unwrap();

    let mut c = order(store, item("normal"), None);
    c.planning.preserve_existing_mechanics = true;
    let config = ModuleConfig {
        modules: c.planning.enumerate_modules.clone(),
        ..Default::default()
    };
    c.frame.mechanics = vec![ProductionEntry {
        id: MechanicId(8),
        enabled: false,
        mechanic: LocalActivity::recipe(RecipeMechanic {
            recipe: IdWithQuality::new("recipe", "normal"),
            machine: IdWithQuality::new("machine", "normal"),
            module_config: config,
            fuel: None,
        })
        .into(),
    }]
    .into();

    c.expect_cost(1.);
    c.planning.enumerate_modules.insert(0, "equivalent".into());
    c.expect_cost(0.5);
}
