use super::*;
use metatorio_core::{Accessible, IdWithQuality};
use serde_json::json;

#[test]
fn a_strict_sink_disposes_the_coproduct_at_its_actual_quality() {
    let dump = json!({
        "quality":{"normal":{"level":0, "next":"legendary"}, "legendary":{"level":5}},
        "tile":{"lava":{"destroys_dropped_items":true}},
        "planet":{"nauvis":{"map_gen_settings":{
            "autoplace_settings":{"tile":{"settings":{"lava":{}}}}
        }}},
        "item":{
            "ore":{"stack_size":10,"weight":1000}, "gear":{"stack_size":10,"weight":1000},
            "slag":{"stack_size":10,"weight":1000}
        },
        "recipe":{"gear":{"enabled":true, "energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1},{"type":"item","name":"slag","amount":2}]
        }},
        "assembling-machine":{"press":{
            "crafting_speed":1, "crafting_categories":["crafting"], "collision_box":[[0,0],[1,1]],
            "energy_usage":"0W", "energy_source":{"type":"void"}
        }}
    });
    let ore = DualVar::item(IdWithQuality::new("ore", "legendary"));
    let gear = DualVar::item(IdWithQuality::new("gear", "legendary"));

    let mut c = Case::new(PrototypeStore::load(&dump).unwrap());
    c.frame.environment.location = Some(metatorio_core::Location::planet("nauvis"));
    c.frame.strict_sink = true;
    c.demand(gear, 1.);
    c.buy(ore, 2.);
    c.expect_cost(2. + 1. + 2. / 16.);
}

#[test]
fn a_recipe_ban_still_allows_imports_but_a_plant_ban_stops_growth() {
    // Nauvis tree loop with a shorter growing time. Replanting uses two
    // of four wood, so a steady 2 wood/s needs no purchases.
    let data = json!({
        "quality":{"normal":{"level":0}}, "planet":{"nauvis":{}},
        "item":{"wood":{"stack_size":100},
            "seed":{"stack_size":100,"plant_result":"tree","default_import_location":"nauvis"}},
        "plant":{"tree":{"growth_ticks":60,"minable":{"mining_time":0.5,
            "results":[{"type":"item","name":"wood","amount":4}]}}},
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["crafting"],
            "collision_box":[[0,0],[1,1]],"energy_source":{"type":"void"}}},
        "recipe":{"seed":{"enabled":true,"energy_required":2,
            "ingredients":[{"type":"item","name":"wood","amount":2}],
            "results":[{"type":"item","name":"seed","amount":1}]}}
    });
    let seed = DualVar::item("seed".into());
    let wood = DualVar::item("wood".into());

    let mut c = Case::new(PrototypeStore::load(&data).unwrap());
    c.frame.environment.location = Some(metatorio_core::Location::planet("nauvis"));
    c.demand(wood.clone(), 2.);
    c.buy(wood, 100.);
    c.buy(seed, 50.);
    let mut access = AccessibilityOptions {
        forced_accessible: [Accessible::entity("press".into())].into_iter().collect(),
        ..Default::default()
    };
    for (ban, plant, seed) in [
        (None, true, true),
        (Some(Accessible::recipe("seed".into())), true, false),
        (Some(Accessible::entity("tree".into())), false, false),
    ] {
        if let Some(ban) = ban {
            access.forced_inaccessible.insert(ban);
        }
        c.access = compute_accessibility(&c.store, &access);
        for planner in [
            &planning::Optimize as &dyn planning::Planner,
            &planning::Physical,
        ] {
            let (rows, _) = c.plan(planner).unwrap();
            let planted = rows
                .iter()
                .any(|row| row.activity.kind() == metatorio_core::mechanic::MechanicKind::Plant);
            assert_eq!(planted, plant);
            let made_seed = rows
                .iter()
                .any(|row| row.activity.kind() == metatorio_core::mechanic::MechanicKind::Recipe);
            assert_eq!(made_seed, seed);
        }
    }
}
