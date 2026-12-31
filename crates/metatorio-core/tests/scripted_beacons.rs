//! A force may supply one built-in tower per machine. Only the player's
//! equipment has physical sockets, footprint or an electricity bill.
use metatorio_core::expand::{expand, recipe_port_flows};
use metatorio_core::mechanic::BeaconConfig;
use metatorio_core::{Context, DualVar, GameState, IdWithQuality, LocalActivity, RecipeMechanic};
use metatorio_data::{profile, store::PrototypeStore};
use serde_json::json;

fn store() -> PrototypeStore {
    let machine = |receiver| {
        json!({
            "crafting_categories":["crafting"], "crafting_speed":1, "module_slots":1,
            "allowed_effects":["speed","productivity","consumption"],
            "energy_usage":"120kW","energy_source":{"type":"electric"},
            "collision_box":[[-0.5,-0.5],[0.5,0.5]], "effect_receiver":receiver
        })
    };
    let tower = |counter| {
        json!({
            "beacon_counter":counter, "profile":[1,0.5,0.25],
            "distribution_effectivity":1, "module_slots":1, "allowed_effects":["speed"],
            "collision_box":[[-1,-1],[1,1]],
            "energy_usage":"10kW","energy_source":{"type":"electric"},"heating_energy":"12kW"
        })
    };
    let raw = serde_json::to_vec(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"in":{},"out":{}},
        "assembling-machine":{
            "plant":machine(json!({"base_effect":{"speed":0.125}})),
            "plain":machine(json!({"base_effect":{"speed":0.125}})),
            "isolated":machine(json!({"uses_beacon_effects":false})),
            "remote":machine(json!({"uses_module_effects":false}))
        },
        "module":{
            "boost":{"category":"speed","tier":1,"effect":{"speed":0.5}},
            "bonus":{"category":"special","tier":1,"hidden":true,
                "effect":{"speed":0.25,"productivity":0.5,"consumption":0.25}}
        },
        "beacon":{
            "total":tower("total"), "same":tower("same_type"),
            "invisible":{"hidden":true,"distribution_effectivity":1,"module_slots":1,
                "allowed_effects":["speed","productivity","consumption"],
                "energy_source":{"type":"void"},"energy_usage":"1W"}
        },
        "recipe":{
            "run":{"enabled":true,"energy_required":1,"allow_productivity":true,
                "ingredients":[{"type":"item","name":"in","amount":1}],
                "results":[{"type":"item","name":"out","amount":1}]},
            "category":{"enabled":true,"energy_required":1,"allow_productivity":true,
                "allowed_module_categories":["speed"],
                "results":[{"type":"item","name":"out","amount":1}]},
            "limited":{"enabled":true,"energy_required":1,"allow_productivity":false,"allow_speed":false,
                "results":[{"type":"item","name":"out","amount":1}]}
        }
    })).unwrap();
    let scripted = ["plant", "isolated", "remote"]
        .map(|machine| json!({"machine":machine, "beacon":"invisible", "module":"bonus"}));
    let rules = json!({
        "version":2, "base_context":profile::context_id(&raw),
        "save":"fixture","force":"one","revision":"1",
        "selections":[{"source":"test","choice":"upgrade",
            "reserved_modules":["bonus"], "reserved_beacons":["invisible"],
            "scripted_beacons":scripted
        }]
    });
    profile::prepare(&raw, &rules.to_string()).unwrap().store
}

fn recipe(machine: &str) -> RecipeMechanic {
    RecipeMechanic {
        recipe: IdWithQuality::from("run"),
        machine: IdWithQuality::from(machine),
        module_config: Default::default(),
        fuel: None,
    }
}

fn check(ctx: &Context, row: RecipeMechanic, speed: f64, yield_per_craft: f64, kw: f64, cost: f64) {
    let (input, output) = recipe_port_flows(&row, ctx).unwrap();
    let key = DualVar::item(IdWithQuality::from("out"));
    if row.recipe.id == "run" {
        assert_eq!(input[&DualVar::item(IdWithQuality::from("in"))], -speed);
    }
    assert_eq!(output[&key], speed * yield_per_craft);
    let columns = expand([(0, &LocalActivity::recipe(row))], ctx);
    let column = &columns.variables[0];
    assert_eq!(column.flow[&key], speed * yield_per_craft);
    // The 1/30 default drain and the tick-to-second conversion round in
    // different places than the reference calculation in whole kilowatts.
    let actual = column.flow[&DualVar::electricity()];
    let expected = -kw * 1000.;
    assert!(
        actual.to_bits().abs_diff(expected.to_bits()) <= 2,
        "{actual} W vs {expected} W"
    );
    assert_eq!(column.cost, cost);
}

#[test]
fn script_tower_counts_for_total_profiles_but_owns_no_player_slots() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    check(&ctx, recipe("plain"), 1.125, 1., 124., 1.);
    check(&ctx, recipe("plant"), 1.375, 1.5, 154., 1.);

    let mut row = recipe("plant");
    row.module_config.modules.push("boost".into());
    row.module_config.beacons.push(BeaconConfig {
        beacon: "total".into(),
        modules: vec![("boost".into(), 1)],
        count: 1,
        share: 1.,
    });
    // One physical tower and one virtual tower. The physical one contributes
    // 0.5 * profile[2] = 0.25 for total, or 0.5 * profile[1] for same_type.
    check(&ctx, row.clone(), 2.125, 1.5, 164., 5.);
    row.module_config.beacons[0].beacon = "same".into();
    check(&ctx, row.clone(), 2.375, 1.5, 164., 5.);
    row.module_config.beacons[0].beacon = "total".into();
    row.machine = "plain".into();
    check(&ctx, row, 2.125, 1., 134., 5.);
}

#[test]
fn receiver_and_recipe_restrictions_apply_before_the_intrinsic_effect() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let mut row = recipe("isolated");
    row.module_config.modules.push("boost".into());
    check(&ctx, row.clone(), 1.5, 1., 124., 1.);
    row.machine = "remote".into();
    check(&ctx, row, 1.25, 1.5, 154., 1.);

    // A scripted bonus can be blocked by a recipe, unlike a base effect.
    // Rejection removes its consumption penalty. The 4 kW drain remains.
    let mut row = recipe("plant");
    row.recipe = "limited".into();
    check(&ctx, row.clone(), 1.125, 1., 124., 1.);
    // Category alone now excludes the special module. The script tower
    // still attenuates a connected tower that transmits speed modules.
    row.recipe = "category".into();
    check(&ctx, row.clone(), 1.125, 1., 124., 1.);
    row.module_config.beacons.push(BeaconConfig {
        beacon: "total".into(),
        count: 1,
        share: 1.,
        modules: vec![("boost".into(), 1)],
    });
    check(&ctx, row, 1.375, 1., 134., 5.);
}

#[test]
fn dormant_towers_change_neither_flows_nor_cost() {
    let store = store();
    let game = GameState {
        entities_require_heating: true,
        ..Default::default()
    };
    let ctx = Context::new(&store, &game);
    let column = |row| {
        expand([((), &LocalActivity::recipe(row))], &ctx)
            .variables
            .remove(0)
    };
    let mut row = recipe("isolated");
    row.module_config.modules.push("boost".into());
    let clean = column(row.clone());
    row.module_config.beacons.push(BeaconConfig {
        beacon: "total".into(),
        share: 2.,
        ..Default::default()
    });
    assert_eq!(column(row.clone()), clean);
    // Restore reception. Even an empty 2x2 tower shared by two machines
    // now costs each receiver two tiles, 5 kW of power and 6 kW of heating.
    row.machine = "plain".into();
    check(&ctx, row.clone(), 1.625, 1., 129., 3.);
    assert_eq!(column(row).flow[&DualVar::heat()], -6000.);
}
