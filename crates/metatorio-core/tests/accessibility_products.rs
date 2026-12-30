use metatorio_core::{AccessibilityOptions, Accessible, build_graph, compute_accessibility};
use metatorio_data::ItemComponent;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use serde_json::{Value, json};

fn fixture() -> Value {
    json!({
        "item": {"kit": {"place_result":"pump"},
            "fuel": {"fuel_value": "1MJ", "fuel_categories": ["chemical"], "burnt_result": "ash"},
            "ash": {"fuel_value": "1MJ", "fuel_categories": ["chemical"], "burnt_result": "slag"},
            "slag": {}, "pack": {}, "water": {},
            "locked-fuel": {"fuel_value": "1MJ", "fuel_categories": ["chemical"], "burnt_result": "locked-ash"},
            "locked-ash": {},
            "invalid-fuel": {"burnt_result": "ghost"}, "ghost": {},
            "cycle-a": {"fuel_value": "1MJ", "fuel_categories": ["chemical"], "burnt_result": "cycle-b"},
            "cycle-b": {"fuel_value": "1MJ", "fuel_categories": ["chemical"], "burnt_result": "cycle-a"}
        },
        "fluid": {"water": {}, "acid": {}},
        "offshore-pump": {"pump":{"pumping_speed":1,"energy_source":{"type":"void"}}},
        "tile": {"lake": {"fluid": "water"}, "acid-lake": {"fluid": "acid"}},
        "planet": {
            "nauvis": {"map_gen_settings": {"autoplace_settings": {"tile": {"settings": {"lake": {}}}}}},
            "remote": {"map_gen_settings": {"autoplace_settings": {"tile": {"settings": {"acid-lake": {}}}}}}
        },
        "recipe": {
            "kit": {"enabled": true, "results": [{"type":"item","name":"kit","amount":1}]},
            "fuel": {"enabled": true, "results": [{"type": "item", "name": "fuel", "amount": 1}]},
            "pack": {"enabled": true, "ingredients": [{"type": "item", "name": "ash", "amount": 1}, {"type": "fluid", "name": "water", "amount": 1}], "results": [{"type": "item", "name": "pack", "amount": 1}]}
        },
        "technology": {"advanced": {"unit": {"count": 1, "time": 1, "ingredients": [["pack", 1]]}}}
    })
}

#[test]
fn burnt_and_tile_products_propagate_into_the_recorded_set_and_technology_dependencies() {
    let store = PrototypeStore::load(&fixture()).unwrap();
    let graph = build_graph(&store);
    let result = graph.compute(&AccessibilityOptions::default());
    for node in [
        Accessible::Item("fuel".into()),
        Accessible::Item("ash".into()),
        Accessible::Item("slag".into()),
        Accessible::Fluid("water".into()),
        Accessible::Item("pack".into()),
        Accessible::Tech("advanced".into()),
    ] {
        assert!(result.accessible().contains(&node), "{node:?}");
    }
    for node in [
        Accessible::Item("water".into()),
        Accessible::Item("locked-ash".into()),
        Accessible::Item("ghost".into()),
        Accessible::Item("cycle-a".into()),
        Accessible::Fluid("acid".into()),
    ] {
        assert!(!result.is_accessible(&node), "{node:?}");
    }
    let milestones = [
        Accessible::Tech("advanced".into()),
        Accessible::Item("ash".into()),
        Accessible::Fluid("water".into()),
        Accessible::Item("fuel".into()),
    ];
    let ordered = graph.milestone_order(&milestones);
    let position = |node: &Accessible| {
        ordered
            .iter()
            .position(|candidate| candidate == node)
            .unwrap()
    };
    assert!(position(&milestones[3]) < position(&milestones[1]));
    assert!(position(&milestones[1]) < position(&milestones[0]));
    assert!(position(&milestones[2]) < position(&milestones[0]));
}

#[test]
fn forced_overrides_and_alternative_burnt_sources_work_with_the_cached_graph() {
    let mut dump = fixture();
    dump["item"]["backup-fuel"] = dump["item"]["fuel"].clone();
    let store = PrototypeStore::load(&dump).unwrap();
    let graph = build_graph(&store);
    let mut options = AccessibilityOptions::default();
    options
        .forced_inaccessible
        .insert(Accessible::Item("fuel".into()));
    options
        .forced_accessible
        .insert(Accessible::Item("invalid-fuel".into()));
    let blocked = graph.compute(&options);
    for item in ["fuel", "ash", "slag", "pack"] {
        assert!(!blocked.is_item_accessible(item));
    }
    assert!(!blocked.is_accessible(&Accessible::Tech("advanced".into())));
    assert!(!blocked.is_item_accessible("ghost"));
    options
        .forced_accessible
        .insert(Accessible::Item("backup-fuel".into()));
    options
        .forced_accessible
        .insert(Accessible::Planet("remote".into()));
    let forced = graph.compute(&options);
    assert!(forced.is_item_accessible("slag"));
    assert!(forced.is_accessible(&Accessible::Tech("advanced".into())));
    assert!(forced.is_accessible(&Accessible::Fluid("acid".into())));
    options
        .forced_inaccessible
        .insert(Accessible::Fluid("water".into()));
    let no_water = graph.compute(&options);
    assert!(!no_water.is_item_accessible("pack"));
    assert!(!no_water.is_accessible(&Accessible::Tech("advanced".into())));
}

#[test]
fn an_unresolved_fluid_is_a_named_node_but_has_no_physical_pump() {
    let mut dump = fixture();
    dump["item"]["fuel"]["burnt_result"] = json!("untyped-ash");
    dump["tile"]["lake"]["fluid"] = json!("untyped-water");
    let store = PrototypeStore::load(&dump).unwrap();
    for all_accessible in [false, true] {
        let result = compute_accessibility(
            &store,
            &AccessibilityOptions {
                all_accessible,
                ..Default::default()
            },
        );
        assert!(result.is_item_accessible("untyped-ash"));
        assert_eq!(
            result.is_accessible(&Accessible::Fluid("untyped-water".into())),
            all_accessible,
        );
    }
}

#[test]
fn tile_outputs_follow_recursive_terrain_reachability_on_ground_and_platforms() {
    let mut dump = fixture();
    dump["tile"]["deck"] = json!({});
    dump["item"]["deck"] = json!({"place_as_tile": {"result": "deck", "condition": {"layers": {}}, "tile_condition": ["lake"]}});
    dump["item"]["acid-lake"] = json!({"place_as_tile": {"result": "acid-lake", "condition": {"layers": {}}, "tile_condition": ["deck"]}});
    let store = PrototypeStore::load(&dump).unwrap();
    assert!(
        compute_accessibility(&store, &AccessibilityOptions::default())
            .is_accessible(&Accessible::Fluid("acid".into()))
    );
    dump["tile"]["deck"]["allows_being_covered"] = json!(false);
    let blocked = PrototypeStore::load(&dump).unwrap();
    assert!(
        !compute_accessibility(&blocked, &AccessibilityOptions::default())
            .is_accessible(&Accessible::Fluid("acid".into()))
    );
    // 独立轨道地点：平台初始地格也能成为抽取来源，仍需地点解锁。
    dump["planet"] = json!({});
    dump["space-location"] = json!({"orbit": {}});
    dump["space-platform-starter-pack"] = json!({"starter": {"tiles": [{"tile": "acid-lake"}]}});
    let space = PrototypeStore::load(&dump).unwrap();
    assert!(
        !compute_accessibility(&space, &AccessibilityOptions::default())
            .is_accessible(&Accessible::Fluid("acid".into()))
    );
    let mut options = AccessibilityOptions::default();
    options
        .forced_accessible
        .insert(Accessible::Space("orbit".into()));
    assert!(
        compute_accessibility(&space, &options).is_accessible(&Accessible::Fluid("acid".into()))
    );
}

#[test]
fn recipe_grants_do_not_supply_any_of_their_item_or_fluid_reagents() {
    let store = PrototypeStore::load(&json!({
        "item":{"ore":{},"water":{},"salt":{},"slurry":{}},
        "fluid":{"ore":{},"water":{},"salt":{},"slurry":{}},
        "recipe":{
            "misleading-solid":{"enabled":true,"results":[{"type":"item","name":"water","amount":1}]},
            "wash":{"enabled":true,"ingredients":[
                {"type":"item","name":"ore","amount":1},
                {"type":"fluid","name":"water","amount":5}
            ],"results":[
                {"type":"item","name":"salt","amount":1},
                {"type":"fluid","name":"slurry","amount":5}
            ]}
        },
        "technology":{"brine":{"unit":{"count":1,"time":1,"ingredients":[["salt",1]]}}}
    })).unwrap();
    let graph = build_graph(&store);
    let water = Accessible::Fluid("water".into());
    let ore = Accessible::Item("ore".into());
    for mask in 0..4 {
        let mut options = AccessibilityOptions::default();
        if mask & 1 != 0 {
            options.forced_accessible.insert(ore.clone());
        }
        if mask & 2 != 0 {
            options.forced_accessible.insert(water.clone());
        }
        let a = graph.compute(&options);
        assert!(a.is_accessible(&Accessible::Recipe("wash".into())));
        assert!(a.is_item_accessible("water"));
        assert_eq!(a.is_accessible(&water), mask & 2 != 0);
        assert_eq!(a.is_item_accessible("salt"), mask == 3);
        assert_eq!(
            a.is_accessible(&Accessible::Fluid("slurry".into())),
            mask == 3
        );
        assert_eq!(
            a.is_accessible(&Accessible::Tech("brine".into())),
            mask == 3
        );
        assert!(!a.is_item_accessible("slurry"));
        assert!(!a.is_accessible(&Accessible::Fluid("salt".into())));
    }
}

#[test]
fn a_deposit_its_products_and_the_required_fluid_keep_their_own_namespaces() {
    let store = PrototypeStore::load(&json!({
        "planet":{"nauvis":{"map_gen_settings":{"autoplace_controls":{"field":{}}}}},
        "resource":{
            "spring":{"autoplace":{"control":"field"},"minable":{
                "mining_time":1,"required_fluid":"acid","fluid_amount":10,
                "results":[{"type":"fluid","name":"oil","amount":1}]
            }},
            "patch":{"autoplace":{"control":"field"},"minable":{"mining_time":1,"result":"ore"}}
        },
        "asteroid-chunk":{"chunk":{"minable":{"mining_time":1,"results":[
            {"type":"item","name":"rock","amount":2},
            {"type":"item","name":"dust","amount":3,"probability":0}
        ]}}},
        "container":{"oil":{"inventory_size":2},"ore":{"inventory_size":1}},
        "item":{"acid":{},"spring":{},"patch":{},"ore":{},"oil":{},"rock":{},"dust":{}},
        "fluid":{"acid":{},"ore":{},"oil":{},"rock":{},"dust":{}}
    }))
    .unwrap();
    let graph = build_graph(&store);
    let mut options = AccessibilityOptions::default();
    options.forced_accessible.extend([
        Accessible::Item("acid".into()),
        Accessible::Entity("chunk".into()),
    ]);
    let dry = graph.compute(&options);
    for deposit in ["spring", "patch"] {
        assert!(dry.is_accessible(&Accessible::Entity(deposit.into())));
        assert!(!dry.is_item_accessible(deposit));
    }
    assert!(!dry.is_item_accessible("dust"));
    for solid in ["ore", "rock"] {
        assert!(dry.is_item_accessible(solid));
        assert!(!dry.is_accessible(&Accessible::Fluid(solid.into())));
    }
    assert!(!dry.is_accessible(&Accessible::Entity("ore".into())));
    let oil = Accessible::Fluid("oil".into());
    assert!(!dry.is_accessible(&oil));
    options
        .forced_accessible
        .insert(Accessible::Fluid("acid".into()));
    let wet = graph.compute(&options);
    assert!(wet.is_accessible(&oil));
    assert!(!wet.is_item_accessible("oil"));
    assert!(!wet.is_accessible(&Accessible::Entity("oil".into())));
    options
        .forced_inaccessible
        .insert(Accessible::Entity("patch".into()));
    assert!(!graph.compute(&options).is_item_accessible("ore"));
}

#[test]
fn real_assets_expose_burnt_fuel_products_and_nauvis_water() {
    for raw in [
        include_str!("../../../assets/data-raw-dump.json"),
        include_str!("../../../assets/data-raw-dump-heavily-modded.json"),
    ] {
        let store = PrototypeStore::load(&serde_json::from_str(raw).unwrap()).unwrap();
        let graph = build_graph(&store);
        let mut options = AccessibilityOptions::default();
        let mut products = Vec::new();
        for record in store.group(PrototypeGroup::Item) {
            let item = record.component::<ItemComponent>().unwrap();
            if item.fuel_value().amount > 0.0
                && !item.fuel_categories.is_empty()
                && !item.burnt_result.is_empty()
            {
                options
                    .forced_accessible
                    .insert(Accessible::Item(record.name.clone()));
                products.push(item.burnt_result.clone());
            }
        }
        assert!(!products.is_empty());
        let result = graph.compute(&options);
        for product in products {
            assert!(result.is_item_accessible(&product), "{product}");
        }
        assert!(result.is_accessible(&Accessible::Fluid("water".into())));
    }
}
