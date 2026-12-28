//! A third-party annotation. No change to the schema, code generator,
//! solver, or a global list of components.
use metatorio_data::{
    ItemComponent, RecipeComponent,
    item_weight::ItemWeight,
    store::{
        Annotation, FluidTemperatures, MissingBeaconSlots, PrototypeGroup as G, PrototypeStore,
        SciencePack,
    },
};
use serde_json::json;

struct WaterUse(u64);
impl Annotation for WaterUse {}

#[test]
fn generated_insertion_obeys_plural_field_precedence() {
    let value = json!({
        "icon": "unused.png", "icon_size": 32,
        "icons": [{"icon":"layer.png", "icon_size":64}],
        "dark_background_icon":"unused-dark.png", "dark_background_icon_size":16,
        "dark_background_icons":[{"icon":"night.png","icon_size":32}]
    });
    let store = PrototypeStore::load(&json!({"item":{"example":value}})).unwrap();
    let record = store.item("example").unwrap();
    let icon = record.component_required::<metatorio_data::IconComponent>();
    let item = record.component_required::<ItemComponent>();
    assert_eq!(icon.icons.len(), 1);
    assert!(icon.icon.is_none() && icon.icon_size.is_none());
    assert_eq!(item.dark_background_icons.len(), 1);
    assert!(item.dark_background_icon.is_none() && item.dark_background_icon_size.is_none());
}

#[test]
fn typed_pass_is_atomic_and_identity_is_local() {
    let dump = json!({"item":{"sample":{"stack_size":10}},
                    "recipe":{"sample":{"ingredients":[{"type":"fluid","name":"water","amount":3}]}},
                    "assembling-machine":{"sample":{}}});
    let original = PrototypeStore::load(&dump).unwrap();
    let other = original.item("sample").unwrap().id();
    let store = PrototypeStore::load_with(&dump, |pass| {
        assert!(pass.attach(other, WaterUse(999)).is_err());
        let rows: Vec<_> = pass
            .catalog()
            .query::<RecipeComponent>()
            .map(|(record, recipe)| {
                let sum = recipe
                    .ingredients
                    .iter()
                    .filter_map(|ingredient| match ingredient {
                        metatorio_data::types::Ingredient::Fluid(f) if f.name == "water" => {
                            Some(f.amount as u64)
                        }
                        _ => None,
                    })
                    .sum();
                (record.id(), WaterUse(sum))
            })
            .collect();
        for (id, number) in rows {
            pass.attach(id, number)?;
        }
        Ok(())
    })
    .unwrap();
    assert!(store.record(other).is_none());
    let recipe = store.get(G::Recipe, "sample").unwrap();
    let item = store.item("sample").unwrap();
    let machine = store.entity("sample").unwrap();
    assert_ne!(recipe.id(), item.id());
    assert_ne!(recipe.id(), machine.id());
    assert!(machine.component::<WaterUse>().is_none());
    assert!(item.component::<WaterUse>().is_none());
    assert!(item.component::<ItemComponent>().is_some());
    assert_eq!(store.query::<WaterUse>().count(), 1);
    assert_eq!(recipe.component_required::<WaterUse>().0, 3);
    let clone = store.clone();
    assert!(std::ptr::eq(
        recipe.component_required::<WaterUse>(),
        clone
            .record(recipe.id())
            .unwrap()
            .component_required::<WaterUse>()
    ));
    assert_eq!(original.query::<WaterUse>().count(), 0);
    let failed = PrototypeStore::load_with(&dump, |pass| {
        let id = pass.catalog().item("sample").unwrap().id();
        pass.attach(id, WaterUse(1))?;
        pass.attach(id, WaterUse(2))
    });
    assert!(failed.unwrap_err().to_string().contains("重复"));
}

#[test]
fn annotations_feed_later_passes_and_share_their_values_with_point_reads() {
    struct WaterCost(u64);
    impl Annotation for WaterCost {}

    let dump = json!({"recipe":{"wash":{}, "dry":{}}, "item":{"wash":{}}});
    let store = PrototypeStore::load_with(&dump, |pass| {
        let wash = pass.catalog().get(G::Recipe, "wash").unwrap().id();
        pass.attach(wash, WaterUse(3))?;

        // A second extension knows the component type but no prototype names.
        let costs: Vec<_> = pass
            .catalog()
            .query::<WaterUse>()
            .map(|(recipe, usage)| {
                assert!(std::ptr::eq(usage, recipe.component_required::<WaterUse>()));
                (recipe.id(), WaterCost(usage.0 * 5))
            })
            .collect();
        for (id, cost) in costs {
            pass.attach(id, cost)?;
        }
        Ok(())
    })
    .unwrap();
    let wash = store.get(G::Recipe, "wash").unwrap();
    let mut costs = store.query::<WaterCost>();
    let (row, cost) = costs.next().unwrap();
    assert_eq!(row.id(), wash.id());
    assert_eq!(cost.0, 15);
    assert!(std::ptr::eq(cost, wash.component_required::<WaterCost>()));
    assert!(costs.next().is_none());
    assert_eq!(store.query::<RecipeComponent>().count(), 2);
}

#[test]
fn derivations_attach_to_the_right_namespace_and_keep_partial_evidence() {
    let store=PrototypeStore::load(&json!({
        "lab":{"lab":{"inputs":["science","absent"]}},
        "item":{"science":{"weight":145,"stack_size":1}},
        "fluid":{"science":{"default_temperature":22,"max_temperature":300}},
        "recipe":{"science":{"ingredients":[{"type":"fluid","name":"missing","amount":1,"temperature":77}]}},
        "beacon":{"empty":{"module_slots":0},"legacy":{}}
    })).unwrap();
    let item = store.item("science").unwrap();
    let fluid = store.get(G::Fluid, "science").unwrap();
    assert!(std::ptr::eq(
        item.component_required::<ItemWeight>(),
        store.item_weight("science").unwrap()
    ));
    assert_eq!(store.science_pack_names().collect::<Vec<_>>(), ["science"]);
    assert!(item.component::<SciencePack>().is_some());
    assert!(fluid.component::<SciencePack>().is_none());
    assert_eq!(
        fluid.component_required::<FluidTemperatures>().0,
        [22, 300].map(metatorio_data::Temperature::from)
    );
    assert_eq!(store.temperatures("missing"), Some(&[77.into()][..]));
    assert_eq!(
        store
            .get(G::Recipe, "science")
            .unwrap()
            .recipe_inlets()
            .unwrap(),
        &[[77.into(); 2]]
    );
    assert!(item.recipe_inlets().is_err());
    assert!(fluid.recipe_inlets().is_err());
    assert!(store.get(G::Fluid, "missing").is_none());
    assert_eq!(store.query::<FluidTemperatures>().count(), 1);
    assert_eq!(store.group(G::Fluid).count(), 1);
    assert!(!store.beacon_slots_missing("empty"));
    assert!(
        store
            .entity("legacy")
            .unwrap()
            .component::<MissingBeaconSlots>()
            .is_some()
    );
    assert_eq!(store.len(), 6);
}

#[test]
fn catalog_resources_are_separate_from_sparse_rows_even_without_prototypes() {
    // Not Clone: a second pass and a cloned store borrow the one value.
    struct Rating(u64);
    impl Annotation for Rating {}
    struct Note;
    impl Annotation for Note {}
    for (data, count) in [
        (json!({}), 0),
        (json!({"item":{"gear":{"stack_size":50}}}), 1),
    ] {
        let store = PrototypeStore::load_with(&data, |b| {
            assert!(b.catalog().resource::<Rating>().is_none());
            b.attach_resource(Rating(12))?;
            b.attach_resource(Note)?;
            assert!(b.attach_resource(Rating(99)).is_err());
            let rating = b.catalog().resource::<Rating>().unwrap().0;
            assert_eq!(rating, 12);
            if let Some(gear) = b.catalog().item("gear") {
                b.attach(gear.id(), Rating(rating + 1))?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(store.len(), count);
        assert_eq!(store.is_empty(), count == 0);
        assert_eq!(store.groups().map(|(_, n)| n).sum::<usize>(), count);
        assert!(store.resource::<Note>().is_some());
        assert_eq!(store.query::<Note>().count(), 0);
        assert!(std::ptr::eq(
            store.resource::<Rating>().unwrap(),
            store.clone().resource::<Rating>().unwrap()
        ));
        let rows: Vec<_> = store
            .query::<Rating>()
            .map(|(r, v)| (r.name.clone(), v.0))
            .collect();
        assert_eq!(rows.len(), count);
        if count > 0 {
            assert_eq!(rows, [("gear".into(), 13)]);
        }
        assert!(
            PrototypeStore::load(&data)
                .unwrap()
                .resource::<Rating>()
                .is_none()
        );
    }
}

#[test]
fn unlocks_belong_to_the_actual_recipe_and_live_granting_entities() {
    use metatorio_data::{profile, store::RecipeUnlocks};
    let data = json!({
        "recipe": {"alpha":{"enabled":false},"beta":{"enabled":false}},
        "item": {"alpha":{}},
        "technology": {
            "alpha":{"effects":[{"type":"unlock-recipe","recipe":"alpha"}]},
            "later":{"effects":[{"type":"unlock-recipe","recipe":"removed"},
                                {"type":"unlock-recipe","recipe":"beta"}]}
        },
        "assembling-machine": {"alpha":{"fixed_recipe":"alpha"}, "other":{}}
    });
    let count = |catalog: &metatorio_data::store::PrototypeCatalog| {
        assert!(catalog.get(G::Recipe, "removed").is_none());
        assert!(
            catalog
                .item("alpha")
                .unwrap()
                .recipe_unlocks()
                .next()
                .is_none()
        );
        catalog.query::<RecipeUnlocks>().count()
    };
    let original = PrototypeStore::load_with(&data, |build| {
        assert_eq!(count(build.catalog()), 2);
        Ok(())
    })
    .unwrap();
    let alpha = original.get(G::Recipe, "alpha").unwrap();
    let sources: Vec<_> = alpha.recipe_unlocks().map(|r| r.id()).collect();
    assert_eq!(
        sources,
        [
            original.get(G::Technology, "alpha").unwrap().id(),
            original.entity("alpha").unwrap().id()
        ]
    );

    let raw = serde_json::to_vec(&data).unwrap();
    let rules = json!({"version":2,"base_context":profile::context_id(&raw),"save":"test","force":"a","revision":"1",
        "selections":[{"source":"sample","choice":"compact",
            "machine_replacements":[{"from":"alpha","to":"other"}],
            "recipe_substitutions":[{"from":"beta","to":"alpha"}]}]});
    let projected = profile::prepare(&raw, &rules.to_string()).unwrap().store;
    assert_eq!(count(&projected), 1);
    let alpha = projected.get(G::Recipe, "alpha").unwrap();
    let mut live = alpha.recipe_unlocks();
    assert_eq!(live.len(), 1);
    assert_eq!(
        live.next().unwrap().id(),
        projected.get(G::Technology, "alpha").unwrap().id()
    );
    assert!(projected.record(sources[0]).is_none());
}
