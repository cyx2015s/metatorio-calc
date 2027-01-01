use super::*;
use serde_json::json;

fn register(state: &FactorioEditor, dir: &Path, locale: Option<&[u8]>) -> String {
    state.contexts.lock().unwrap().dir = dir.join("contexts");
    register_context_files(
        state,
        "demo".into(),
        None,
        Vec::new(),
        DEMO_DUMP.as_bytes(),
        locale,
        &IconSource::None,
    )
    .unwrap()
    .0
    .id
}

fn gear(index: &CatalogIndex) -> &str {
    &index
        .entries
        .iter()
        .find(|row| row.kind == "item" && row.name == "iron-gear-wheel")
        .unwrap()
        .localized_name
}

#[tokio::test]
async fn a_wharf_requires_its_planet_but_does_not_inherit_its_ore_or_atmosphere() {
    use metatorio_core::{Location, planet::surface_properties_of};

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/barge");
    let games = metatorio_bundle::with_processes(
        metatorio_runtime::factorio::bundled(),
        [dir.join("manifest.json")],
    )
    .unwrap();
    let mut runtime = Runtime::with_games(games).unwrap();
    let mut dump: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("dump.json")).unwrap()).unwrap();
    dump["planet"]["nauvis"] = json!({
        "surface_properties":{"pressure":1000},
        "map_gen_settings":{"autoplace_controls":{"iron-ore":{}}}
    });
    dump["surface-property"] = json!({"pressure":{"default_value":0}});
    dump["resource"] = json!({"iron-ore":{
        "autoplace":{"control":"iron-ore"},
        "minable":{"result":"iron-ore","mining_time":1}
    }});
    dump["item"] = json!({"iron-ore":{"stack_size":100}});
    let store = PrototypeStore::load_with(&dump, |b| runtime.catalog_passes().attach(b)).unwrap();
    runtime.install_context("barge".into(), store).unwrap();
    let state = FactorioEditor::from_runtime(runtime).unwrap();
    let store = context_store_arc(&state, "barge").await.unwrap();
    let index = desktop(&state, "barge").await.unwrap().index;
    let planet = Location::planet("nauvis");
    let place = index
        .places
        .iter()
        .find(|place| place.title == "nauvis 码头")
        .unwrap();
    assert_eq!(place.requires.as_ref(), Some(&planet));
    let dock = Location::custom(place.id.clone());
    for at in [&planet, &dock, &Location::orbit("solar-system-edge")] {
        assert!(index.locations.contains(at));
    }
    assert!(
        !index
            .locations
            .contains(&Location::planet("solar-system-edge"))
    );
    let anchor = planet.access_node(&store).unwrap().unwrap();
    assert_eq!(dock.access_node(&store).unwrap(), Some(anchor));
    let properties = |at: &Location| {
        let (planet, surface) = at.environment();
        surface_properties_of(&store, planet, surface)
    };
    assert!(
        planet
            .natural_sources(&store)
            .contains(&DualVar::entity(IdWithQuality::new("iron-ore", "normal")))
    );
    assert_eq!(properties(&planet).unwrap()["pressure"], 1000.);
    assert!(dock.natural_sources(&store).is_empty());
    assert!(properties(&dock).is_none());

    // The same wharf is an absolute delivery port on one leg and the
    // installation site on the next. Both services should be discoverable.
    let gleba = processes::list_processes(&store, &HashMap::new(), Some("gleba 码头"), 0, 40);
    let hosts = gleba
        .entries
        .iter()
        .filter_map(|entry| entry.required_site.as_ref()?.custom_id())
        .map(|id| id.id())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(hosts, std::collections::BTreeSet::from(["nauvis", "gleba"]));
}

#[tokio::test]
async fn details_and_mcp_pages_share_reads_and_agree_with_the_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let state = FactorioEditor::default();
    let id = register(
        &state,
        dir.path(),
        Some(r#"{"item/iron-gear-wheel":"[color=red]铁齿轮[/color]"}"#.as_bytes()),
    );
    let store = context_store_arc(&state, &id).await.unwrap();
    let first = Slot::for_store(&state, &id, &store).unwrap();
    let native = catalog_labels(&state, &id, &store).unwrap();
    let labels = first.locale(&state).unwrap();
    assert!(first.index.get().is_none());
    assert!(std::ptr::eq(native.names.as_ref(), labels));
    for _ in 0..100 {
        let detail = prototype_detail(
            &state,
            id.clone(),
            "item".into(),
            "iron-gear-wheel".into(),
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(detail.localized_name, labels["item/iron-gear-wheel"]);
        let again = Slot::for_store(&state, &id, &store).unwrap();
        assert!(std::ptr::eq(again.locale(&state).unwrap(), labels));
    }
    let desktop = desktop(&state, &id).await.unwrap().index;
    assert!(first.index.get().is_none());
    let (a, b) = tokio::join!(
        catalog_index_for(&state, &id),
        catalog_for_store(&state, &id, store.clone())
    );
    let a = a.unwrap();
    assert!(Arc::ptr_eq(&a, &b.unwrap()));
    assert_eq!(json!(a.as_ref()), json!(desktop));
    let mut pages = Vec::new();
    for i in 0..desktop.entries.len() {
        let page = catalog_index_for(&state, &id).await.unwrap();
        let rows = filter_index_entries(&page.entries, None, None);
        assert!(std::ptr::eq(rows[i], &a.entries[i]));
        pages.push(json!(rows[i]));
    }
    assert_eq!(json!(pages), json!(desktop.entries));
    let matches = filter_index_entries(&a.entries, Some("item"), Some("铁齿"));
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].name, "iron-gear-wheel");
    let resolve = name_resolver(matches.iter().copied(), 8);
    assert_eq!(resolve("iron gear wheel").exact[0].name, "iron-gear-wheel");
    let resolved = resolve("铁齿轮");
    assert_eq!(resolved.exact[0].name, "iron-gear-wheel");
}

#[tokio::test]
async fn supplementing_a_locale_retires_untranslated_pages_even_without_a_store_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = FactorioEditor::default();
    let id = register(&state, dir.path(), None);
    let store = context_store_arc(&state, &id).await.unwrap();
    let in_flight = Slot::for_store(&state, &id, &store).unwrap();
    let old = catalog_labels(&state, &id, &store).unwrap();
    let before = desktop(&state, &id).await.unwrap();
    let untranslated = catalog_index_for(&state, &id).await.unwrap();
    assert_eq!(gear(&untranslated), "");
    assert_eq!(
        register(
            &state,
            dir.path(),
            Some(br#"{"item/iron-gear-wheel":"gear A"}"#)
        ),
        id
    );
    assert!(in_flight.locale(&state).is_err());
    assert!(
        in_flight
            .publish(&state, before.index, before.process_menu)
            .is_err()
    );
    let after = desktop(&state, &id).await.unwrap();
    assert_eq!(before.session, after.session);
    assert_eq!(before.stamp.installation, after.stamp.installation);
    assert_ne!(before.stamp.locale, after.stamp.locale);
    let new = catalog_labels(&state, &id, &store).unwrap();
    assert_eq!(old.stamp, before.stamp);
    assert_eq!(new.stamp, after.stamp);
    assert!(old.names.is_empty());
    assert_eq!(new.names["item/iron-gear-wheel"], "gear A");
    assert_eq!(gear(&after.index), "gear A");
    assert_eq!(
        stamps(&state, &state.runtime.lock().unwrap()).unwrap(),
        vec![(id.clone(), after.stamp)]
    );
    let a = catalog_for_store(&state, &id, store).await.unwrap();
    assert_eq!(gear(&a), "gear A");
    assert_eq!(gear(&untranslated), "");

    let other = FactorioEditor::default();
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(
        register(
            &other,
            elsewhere.path(),
            Some(br#"{"item/iron-gear-wheel":"gear B"}"#)
        ),
        id
    );
    assert_eq!(
        gear(&catalog_index_for(&other, &id).await.unwrap()),
        "gear B"
    );
    assert!(Arc::ptr_eq(
        &a,
        &catalog_index_for(&state, &id).await.unwrap()
    ));
}

#[tokio::test]
async fn replacement_rejects_old_store_handles_and_the_cache_retains_at_most_one_index() {
    let state = FactorioEditor::default();
    let install = |id: &str, name: &str| {
        let store = PrototypeStore::load(&json!({"item": {(name):{"stack_size": 20}}})).unwrap();
        state
            .runtime
            .lock()
            .unwrap()
            .install_context(id.into(), store)
            .unwrap();
    };
    install("id", "one");
    let store = context_store_arc(&state, "id").await.unwrap();
    let old = Arc::downgrade(&store);
    let original = catalog_index_for(&state, "id").await.unwrap();
    let worker = Slot::for_store(&state, "id", &store).unwrap();
    let before = desktop(&state, "id").await.unwrap();
    assert_eq!(before.stamp.locale, None);
    let labels = catalog_labels(&state, "id", &store).unwrap();
    install("id", "two");
    assert!(catalog_labels(&state, "id", &store).is_err());
    assert_eq!(labels.stamp, before.stamp);
    // Complete the first worker *after* the replacement. Even its locale
    // and ID still agree. Only the installation can disambiguate them.
    assert!(
        worker
            .publish(&state, before.index, before.process_menu)
            .is_err()
    );
    let after = desktop(&state, "id").await.unwrap();
    assert_eq!(before.session, after.session);
    assert_ne!(before.stamp.installation, after.stamp.installation);
    assert_eq!(before.stamp.locale, after.stamp.locale);
    assert_eq!(
        stamps(&state, &state.runtime.lock().unwrap()).unwrap(),
        vec![("id".to_owned(), after.stamp)]
    );
    assert!(catalog_for_store(&state, "id", store).await.is_err());
    assert!(old.upgrade().is_none());
    let replacement = catalog_index_for(&state, "id").await.unwrap();
    assert!(original.entries.iter().any(|row| row.name == "one"));
    assert!(replacement.entries.iter().any(|row| row.name == "two"));
    assert!(!replacement.entries.iter().any(|row| row.name == "one"));

    let released = Arc::downgrade(&replacement);
    drop(replacement);
    install("next", "three");
    catalog_index_for(&state, "next").await.unwrap();
    assert!(released.upgrade().is_none());
}

#[tokio::test]
async fn malformed_locale_is_retried_but_a_valid_empty_table_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let state = FactorioEditor::default();
    let id = register(&state, dir.path(), Some(b"{"));
    let first = catalog_index_for(&state, &id).await.unwrap();
    assert_eq!(gear(&first), "");
    let path = state.contexts.lock().unwrap().locale_path(&id);
    std::fs::write(path, b"{}").unwrap();
    let second = catalog_index_for(&state, &id).await.unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(Arc::ptr_eq(
        &second,
        &catalog_index_for(&state, &id).await.unwrap()
    ));
}
