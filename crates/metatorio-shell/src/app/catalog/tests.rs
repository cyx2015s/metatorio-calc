use super::*;
use serde_json::json;

fn register(state: &AppState, dir: &Path, locale: Option<&[u8]>) -> String {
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
async fn details_and_mcp_pages_share_reads_and_agree_with_the_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::default();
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
    let state = AppState::default();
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

    let other = AppState::default();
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
    let state = AppState::default();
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
    let state = AppState::default();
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

#[cfg(feature = "blueprint")]
#[tokio::test]
async fn blueprint_disk_content_must_match_even_after_a_successful_read() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::default();
    let id = register(&state, dir.path(), None);
    let store = context_store_arc(&state, &id).await.unwrap();
    let path = context_dump_path(&state, &id).unwrap();
    let read = || blueprint_ports(&state, &id, &store);
    let other = DEMO_DUMP.replace("iron-gear-wheel", "iron-gear-other");
    assert_ne!(other, DEMO_DUMP);
    assert_eq!(other.len(), DEMO_DUMP.len());
    for _ in 0..2 {
        // Same length and valid JSON, before the first read and again on a hot slot.
        std::fs::write(&path, &other).unwrap();
        assert!(read().unwrap_err().contains("上下文数据不匹配"));
        std::fs::remove_file(&path).unwrap();
        assert!(read().unwrap_err().contains("读取上下文数据失败"));
        std::fs::write(&path, DEMO_DUMP).unwrap();
        assert!(
            read()
                .unwrap()
                .recipe_output_stats("iron-gear-wheel")
                .is_some()
        );
    }
}

#[cfg(feature = "blueprint")]
#[tokio::test]
async fn blueprint_source_for_a_legacy_alias_is_bound_to_the_installed_store() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::default();
    let id = register(&state, dir.path(), None);
    let alias = "legacy";
    let path = {
        let mut r = state.contexts.lock().unwrap();
        let mut meta = r.meta[&id].clone();
        meta.id = alias.into();
        r.meta.insert(alias.into(), meta);
        std::fs::create_dir_all(r.store_dir(alias)).unwrap();
        r.dump_path(alias)
    };
    std::fs::write(&path, DEMO_DUMP).unwrap();
    let store = context_store_arc(&state, alias).await.unwrap();
    assert!(blueprint_ports(&state, alias, &store).is_ok());
    let other = DEMO_DUMP.replace("iron-gear-wheel", "iron-gear-other");
    std::fs::write(&path, &other).unwrap();
    assert!(
        blueprint_ports(&state, alias, &store)
            .unwrap_err()
            .contains("上下文数据不匹配")
    );

    // A host can install a detached store under the same legacy alias.
    // Do not attach our old source proof or reuse its physical tables.
    let replacement = crate::profiles::parse(other.as_bytes()).unwrap().store;
    state
        .runtime
        .lock()
        .unwrap()
        .install_context(alias.into(), replacement)
        .unwrap();
    assert!(blueprint_ports(&state, alias, &store).is_err());
    let current = context_store_arc(&state, alias).await.unwrap();
    let ports = blueprint_ports(&state, alias, &current).unwrap();
    assert!(ports.recipe_output_stats("iron-gear-other").is_some());
    assert!(ports.recipe_output_stats("iron-gear-wheel").is_none());
    // Both files are unprofiled and the legacy name is unchanged. The
    // receipt must come from this replacement store, not the old slot.
    std::fs::write(&path, DEMO_DUMP).unwrap();
    assert!(
        blueprint_ports(&state, alias, &current)
            .unwrap_err()
            .contains("上下文数据不匹配")
    );
    assert!(
        Slot::for_store(&state, alias, &current)
            .unwrap()
            .ports
            .get()
            .is_none()
    );
}

#[cfg(feature = "blueprint")]
#[test]
fn blueprint_local_workspace_without_a_cache_uses_its_own_catalog() {
    let state = AppState::default();
    let passes = state.catalog_passes().unwrap();
    let raw = DEMO_DUMP.as_bytes();
    let loaded = metatorio_data::dump::Source::new(raw)
        .parse_with(|b| passes.attach(b))
        .unwrap();
    let store = {
        let mut rt = state.runtime.lock().unwrap();
        rt.install_context("local".into(), loaded.store).unwrap();
        rt.context_arc_by_id("local").unwrap()
    };
    let ports = blueprint_ports(&state, "local", &store).unwrap();
    assert!(ports.recipe_output_stats("iron-gear-wheel").is_some());
}

#[cfg(feature = "blueprint")]
#[tokio::test]
async fn blueprint_disabled_service_never_attempts_the_disk_fallback() {
    use metatorio_blueprint::plugin::Layout;
    use metatorio_games::{Capability, Preference};
    let mut games = AppState::default().games().unwrap();
    games
        .set_preference(Layout::GAME, Layout::ID, Preference::Disabled)
        .unwrap();
    let installation = metatorio_bundle::BUNDLED
        .with_games(games, std::iter::empty::<PathBuf>())
        .unwrap();
    let state = AppState::with_extensions(installation);
    let dir = tempfile::tempdir().unwrap();
    let id = register(&state, dir.path(), None);
    let store = context_store_arc(&state, &id).await.unwrap();
    assert!(
        store
            .resource::<metatorio_blueprint::FluidPortRegistry>()
            .is_none()
    );
    std::fs::remove_file(context_dump_path(&state, &id).unwrap()).unwrap();
    let error = blueprint_ports(&state, &id, &store).unwrap_err();
    assert!(error.contains("已禁用"), "{error}");
}

#[cfg(feature = "blueprint")]
#[tokio::test]
async fn blueprint_readers_share_their_physical_tables_even_after_slot_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::default();
    state.contexts.lock().unwrap().dir = dir.path().join("contexts");
    let raw = br#"{"recipe":{"cycle":{
        "ingredients":[{"type":"item","name":"part","amount":1}],
        "results":[{"type":"item","name":"part","amount":2}]
    }}}"#;
    let id = register_context_files(
        &state,
        "cycle".into(),
        None,
        vec![],
        raw,
        None,
        &IconSource::None,
    )
    .unwrap()
    .0
    .id;
    let store = context_store_arc(&state, &id).await.unwrap();
    let read = || blueprint_ports(&state, &id, &store).unwrap();
    let (a, b) = std::thread::scope(|s| {
        let worker = s.spawn(read);
        (read(), worker.join().unwrap())
    });
    let first = a.recipe_catalysts("cycle");
    assert_eq!(first, ["part"]);
    let mounted = store
        .resource::<metatorio_blueprint::FluidPortRegistry>()
        .unwrap();
    assert!(std::ptr::eq(first, mounted.recipe_catalysts("cycle")));
    assert!(std::ptr::eq(first, b.recipe_catalysts("cycle")));
    assert!(std::ptr::eq(first, read().recipe_catalysts("cycle")));

    let slot = Arc::downgrade(&Slot::for_store(&state, &id, &store).unwrap());
    let other = register(&state, dir.path(), None);
    let next = context_store_arc(&state, &other).await.unwrap();
    blueprint_ports(&state, &other, &next).unwrap();
    assert!(slot.upgrade().is_none());
    // The pinned store owns the immutable geometry, even after the *slot*
    // has disappeared. No second cache should be populated in the new slot.
    let fresh = read();
    assert_eq!(fresh.recipe_catalysts("cycle"), first);
    assert!(std::ptr::eq(first, fresh.recipe_catalysts("cycle")));
    assert!(
        Slot::for_store(&state, &id, &store)
            .unwrap()
            .ports
            .get()
            .is_none()
    );
}

#[cfg(feature = "blueprint")]
#[tokio::test]
#[ignore = "reports the time spent reading, parsing and indexing the real vanilla dump"]
async fn blueprint_ports_real_dump_costs() {
    use std::time::Instant;
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::default();
    state.contexts.lock().unwrap().dir = dir.path().join("contexts");
    let stock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let id = register_context_files(
        &state,
        "stock".into(),
        None,
        vec![],
        &std::fs::read(stock).unwrap(),
        None,
        &IconSource::None,
    )
    .unwrap()
    .0
    .id;
    let store = context_store_arc(&state, &id).await.unwrap();
    let path = context_dump_path(&state, &id).unwrap();

    let start = Instant::now();
    let bytes = std::fs::read(&path).unwrap();
    metatorio_data::profile::check_binding(&id, &bytes).unwrap();
    let verified = Instant::now();
    let dump = serde_json::from_slice(&bytes).unwrap();
    let parsed = Instant::now();
    let raw = metatorio_blueprint::FluidPortRegistry::from_raw_dump(&dump);
    raw.check_profile(Some(&store)).unwrap();
    let built = Instant::now();
    drop((dump, bytes));
    let released = Instant::now();

    let read = || blueprint_ports(&state, &id, &store).unwrap();
    let first = read();
    let cold = released.elapsed();
    let machine = "assembling-machine-2";
    let sample = first.ports_for(machine);
    assert!(!sample.is_empty());
    assert_eq!(sample.len(), raw.ports_for(machine).len());
    let mut warm = std::array::from_fn::<_, 7, _>(|_| {
        let start = Instant::now();
        let next = read();
        let elapsed = start.elapsed();
        assert!(std::ptr::eq(sample, next.ports_for(machine)));
        elapsed
    });
    warm.sort();
    eprintln!(
        "read+hash {:?}, JSON {:?}, ports {:?}, release JSON+bytes {:?}, cold {:?}, warm median {:?}",
        verified - start,
        parsed - verified,
        built - parsed,
        released - built,
        cold,
        warm[3]
    );
}
