use super::*;
use metatorio_core::GameState;
use serde_json::json;

fn store() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "recipe":{"part":{"enabled":true,"ingredients":[],"results":[]}},
        "assembling-machine":{"press":{"crafting_categories":["crafting"],
            "crafting_speed":1,"energy_source":{"type":"void"}}},
        "mining-drill":{"drill":{"mining_speed":1,"energy_source":{"type":"void"}}}
    }))
    .unwrap()
}

fn family(store: &PrototypeStore) -> Family<'_> {
    Family {
        name: "part",
        machine: "press".into(),
        operation: Operation::Recipe {
            recipe: store
                .get(PrototypeGroup::Recipe, "part")
                .unwrap()
                .component()
                .unwrap(),
            machine: store.entity("press").unwrap().component().unwrap(),
        },
        qualities: 1,
        fuels: &[None],
        allowed_modules: vec![],
        beacons: vec![vec![]],
        slots: Slots::new(0, 0),
        missing_layout: false,
        omitted: None,
    }
}

#[test]
fn sites_share_only_the_unconfigured_selection() {
    let store = store();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let mut pool = SelectionPool::default();
    let fuel = Fuel::Item {
        item: "coal".into(),
    };
    let fuels = [Some(Arc::new(fuel.clone()))];
    let mut work = family(&store);
    assert!(matches!(work.selections(&ctx, None), Cow::Owned(_)));
    let first = work.selections(&ctx, Some(&mut pool))[0].clone();

    work.allowed_modules.push("speed".into());
    work.beacons[0].push(BeaconConfig {
        beacon: "tower".into(),
        ..Default::default()
    });
    work.slots = Slots::new(1, 1);
    work.fuels = &fuels;
    let choices = work.selections(&ctx, Some(&mut pool));
    let mut emitted = vec![];
    work.visit_selected(&choices, |row| {
        emitted.push(row);
        true
    });
    assert_eq!(emitted.len(), 2);
    // The configured variant must reuse the first site's allocation as well
    // as its values. A rebuilt cache entry would also compare equal.
    assert!(std::ptr::eq(
        emitted[1].components().recipe.unwrap(),
        first.components().recipe.unwrap()
    ));
    for (slots, row) in emitted.iter().enumerate() {
        let view = row.components();
        assert!(row.same_selection(&first));
        assert_eq!(view.fuel.unwrap().as_ref(), Some(&fuel));
        assert_eq!(view.modules.unwrap().modules.len(), slots);
        assert_eq!(view.modules.unwrap().beacons[0].beacon.id, "tower");
    }
    emitted[0].components_mut().recipe.unwrap().quality = "rare".into();
    assert_eq!(choices[0], first);
    assert_eq!(first.components().recipe.unwrap().quality, "normal");
    assert_eq!(first.components().fuel, Some(&None));
    assert_eq!(first.components().modules, Some(&ModuleConfig::default()));
}

#[test]
fn cache_hits_require_the_complete_device_work_and_ordered_grades() {
    let store = store();
    let mut pool = SelectionPool::default();
    let mut work = family(&store);
    let mut game = GameState {
        qualities: vec!["normal".into(), "rare".into()],
        ..Default::default()
    };
    work.qualities = 2;
    let first = work.selections(&Context::new(&store, &game), Some(&mut pool))[1].clone();

    game.qualities[1] = "epic".into();
    let ctx = Context::new(&store, &game);
    let changed = work.selections(&ctx, Some(&mut pool));
    assert_eq!(changed[1].components().recipe.unwrap().quality, "epic");
    assert_eq!(first.components().recipe.unwrap().quality, "rare");
    work.qualities = 1;
    assert_eq!(work.selections(&ctx, Some(&mut pool)).len(), 1);
    for (name, machine, grade) in [
        ("part", "press", "epic"),
        ("part", "other", "epic"),
        ("other", "other", "epic"),
    ] {
        work.name = name;
        work.machine = IdWithQuality::new(machine, grade);
        let rows = work.selections(&ctx, Some(&mut pool));
        let view = rows[0].components();
        assert_eq!(view.machine, Some(&work.machine));
        assert_eq!(view.recipe, Some(&IdWithQuality::new(name, "normal")));
    }
    // Same textual IDs in two different namespaces cannot alias.
    work.operation = Operation::Mining(store.entity("drill").unwrap().component().unwrap());
    let rows = work.selections(&ctx, Some(&mut pool));
    assert!(rows[0].components().recipe.is_none());
    assert_eq!(
        rows[0].components().resource.map(String::as_str),
        Some("other")
    );
}
