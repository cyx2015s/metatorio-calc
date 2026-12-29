use super::*;
use metatorio_runtime::message::{ApplicationAction, HistoryAction, ProjectAction};
use serde_json::json;

struct TemporaryHost {
    state: AppState,
    dir: PathBuf,
}
impl Host for TemporaryHost {
    fn state(&self) -> &AppState {
        &self.state
    }
    fn app_data_dir(&self) -> PathBuf {
        self.dir.clone()
    }
    fn emit(&self, _: &str, _: serde_json::Value) {}
}

fn open(dir: &Path) -> Arc<dyn Host> {
    let host: Arc<dyn Host> = Arc::new(TemporaryHost {
        state: AppState::default(),
        dir: dir.to_owned(),
    });
    restore_contexts(&host);
    host
}

const RAW: &[u8] = br#"{"recipe":{"old":{"enabled":true},"new":{"enabled":false}}}"#;
fn rules(id: &str) -> String {
    json!({"version":1, "base_context":id, "save":"s1", "force":"player", "revision":"#1",
        "selections":[{"source":"test-group","choice":"switch",
            "recipe_replacements":[{"from":"old","to":"new"}]}]})
    .to_string()
}

async fn seed(host: &Arc<dyn Host>) -> String {
    let dir = host.app_data_dir().join("source");
    fs::create_dir_all(dir.join("icons/item")).unwrap();
    fs::write(dir.join("icons/item/a.png"), b"image").unwrap();
    fs::write(dir.join("item-locale.json"), br#"{"names":{"a":"A"}}"#).unwrap();
    let dump = dir.join("stock.json");
    fs::write(&dump, RAW).unwrap();
    let base = load_dump(host, dump.to_string_lossy().to_string())
        .await
        .unwrap();
    assert!(base.active && base.loaded);
    assert_eq!(base.id, context_id_of(RAW));
    base.id
}

fn registered(host: &Arc<dyn Host>, id: &str) -> PathBuf {
    host.app_data_dir().join("contexts").join(id)
}

#[tokio::test]
async fn duplicate_import_is_idempotent_and_rebinding_is_explicit_and_undoable() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let id = seed(&host).await;
    let state = host.state();
    let project = {
        let mut r = state.runtime.lock().unwrap();
        r.dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "refinery".into(),
        }))
        .unwrap()
        .created
        .projects[0]
    };
    let (a, b) = tokio::join!(
        install_profile(&host, id.clone(), rules(&id)),
        install_profile(&host, id.clone(), rules(&id)),
    );
    let a = a.unwrap();
    assert_eq!(b.unwrap().id, a.id);
    assert!(!a.active && a.loaded);
    assert_eq!(a.profile.as_ref().unwrap().replacements, 1);
    assert_eq!(a.profile.as_ref().unwrap().base_context, id);
    assert_eq!(list_contexts(state).contexts.len(), 2);
    let pinned = || {
        state
            .runtime
            .lock()
            .unwrap()
            .state()
            .project_context(project)
            .unwrap()
            .unwrap()
            .to_owned()
    };
    assert_eq!(pinned(), id);
    assert_eq!(list_contexts(state).active.as_ref(), Some(&id));
    let path = registered(&host, &a.id);
    assert_eq!(fs::read(path.join("icons/item/a.png")).unwrap(), b"image");
    assert_eq!(
        fs::read(path.join("locale.json")).unwrap(),
        fs::read(registered(&host, &id).join("locale.json")).unwrap()
    );
    assert_eq!(
        fs::read(registered(&host, &id).join("data-raw-dump.json")).unwrap(),
        RAW
    );
    let from_file = load_dump(
        &host,
        path.join("data-raw-dump.json")
            .to_string_lossy()
            .into_owned(),
    )
    .await
    .unwrap();
    assert_eq!(a.name, from_file.name);
    assert_eq!(from_file.profile, a.profile);
    assert_eq!(list_contexts(state).active.as_ref(), Some(&id));
    assert!(
        install_profile(&host, a.id.clone(), rules(&a.id))
            .await
            .unwrap_err()
            .contains("叠加")
    );
    let bind = |id: &str| AppMessage::Project {
        project,
        action: ProjectAction::SetContext {
            context: Some(id.into()),
        },
    };
    dispatch(&host, bind(&a.id)).await.unwrap();
    assert_eq!(pinned(), a.id);
    assert!(
        delete_registered_context(&host, a.id.clone())
            .await
            .unwrap_err()
            .contains("引用")
    );
    for (action, expected) in [(HistoryAction::Undo, &id), (HistoryAction::Redo, &a.id)] {
        dispatch(&host, AppMessage::History(action)).await.unwrap();
        assert_eq!(&pinned(), expected);
    }
    dispatch(&host, bind(&id)).await.unwrap();
    assert_eq!(pinned(), id);
    assert_eq!(list_contexts(state).active.as_ref(), Some(&id));
    rename_registered_context(&host, a.id.clone(), "independent".into())
        .await
        .unwrap();
    let again = install_profile(&host, id.clone(), rules(&id))
        .await
        .unwrap();
    assert_eq!(again.name, "independent");
    assert_eq!(again.id, a.id);
}

#[tokio::test]
async fn restart_never_selects_a_save_specific_profile_even_if_it_is_the_only_cache() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let id = seed(&host).await;
    let a = install_profile(&host, id.clone(), rules(&id))
        .await
        .unwrap();
    let file = registered(&host, &a.id).join("context.json");
    let mut meta = read_manifest(&file).unwrap();
    meta.created_at += 500;
    write_manifest(&file, &meta).unwrap();
    let staging = registered(&host, "staging-abandoned");
    fs::create_dir_all(&staging).unwrap();
    fs::copy(&file, staging.join("context.json")).unwrap();
    fs::write(staging.join("data-raw-dump.json"), RAW).unwrap();
    let restarted = open(dir.path());
    let list = list_contexts(restarted.state());
    assert_eq!(list.contexts.len(), 2);
    assert_eq!(list.active.as_ref(), Some(&id));
    assert!(!list.contexts.iter().find(|c| c.id == a.id).unwrap().loaded);
    // A standalone projected dump is sufficient to recover the rules without its base.
    let standalone = tempfile::tempdir().unwrap();
    let reader = open(standalone.path());
    let path = registered(&host, &a.id).join("data-raw-dump.json");
    let info = load_dump(&reader, path.to_string_lossy().into_owned())
        .await
        .unwrap();
    assert_eq!(info.profile, a.profile);
    let only = open(standalone.path());
    let list = list_contexts(only.state());
    assert_eq!(list.active, None);
    assert_eq!(list.contexts.len(), 1);
    ensure_context_loaded_offlock(only.state(), &a.id)
        .await
        .unwrap();
    let runtime = only.state().runtime.lock().unwrap();
    let store = runtime.context_store_by_id(&a.id).unwrap();
    assert_eq!(store.recipe_replacement("old"), Some("new"));
    assert_eq!(runtime.active_context(), None);
}

#[tokio::test]
async fn cache_content_and_manifest_are_checked_before_install_and_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let id = seed(&host).await;
    let raw = registered(&host, &id).join("data-raw-dump.json");
    fs::write(&raw, b"{}").unwrap();
    assert!(
        install_profile(&host, id.clone(), rules(&id))
            .await
            .unwrap_err()
            .contains("不匹配")
    );
    assert_eq!(list_contexts(host.state()).contexts.len(), 1);
    fs::write(&raw, RAW).unwrap();
    let a = install_profile(&host, id.clone(), rules(&id))
        .await
        .unwrap();
    let variant = registered(&host, &a.id);
    let file = variant.join("context.json");
    let mut meta = read_manifest(&file).unwrap();
    meta.profile = None;
    meta.created_at += 500;
    write_manifest(&file, &meta).unwrap();
    let restarted = open(dir.path());
    assert_eq!(list_contexts(restarted.state()).active, None);
    assert!(
        ensure_context_loaded_offlock(restarted.state(), &a.id)
            .await
            .unwrap_err()
            .contains("清单不匹配")
    );
    assert!(
        install_profile(&restarted, id.clone(), rules(&id))
            .await
            .unwrap_err()
            .contains("清单不匹配")
    );
    fs::write(variant.join("data-raw-dump.json"), RAW).unwrap();
    assert!(
        ensure_context_loaded_offlock(restarted.state(), &a.id)
            .await
            .unwrap_err()
            .contains("不匹配")
    );
    assert!(
        install_profile(&restarted, id.clone(), rules(&id))
            .await
            .unwrap_err()
            .contains("未覆盖")
    );
    assert_eq!(fs::read(variant.join("data-raw-dump.json")).unwrap(), RAW);
    assert!(
        restarted
            .state()
            .runtime
            .lock()
            .unwrap()
            .context_store_by_id(&a.id)
            .is_none()
    );
}

#[tokio::test]
async fn offlock_read_cannot_resurrect_an_unregistered_context() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let id = seed(&host).await;
    let pending = Loaded::read(
        &registered(&host, &id).join("data-raw-dump.json"),
        Some(&id),
        &host.state().catalog_passes().unwrap(),
    )
    .unwrap();
    delete_registered_context(&host, id.clone()).await.unwrap();
    let state = host.state();
    let mut runtime = state.runtime.lock().unwrap();
    assert!(pending.install(state, &mut runtime).is_err());
    assert!(runtime.context_store_by_id(&id).is_none());
    assert_eq!(runtime.active_context(), None);
}

#[tokio::test]
async fn guarded_offline_rebind_loads_the_destination_once_and_refuses_stale_or_missing_data() {
    let dir = tempfile::tempdir().unwrap();
    let seeded = open(dir.path());
    let id = seed(&seeded).await;
    let variant = install_profile(&seeded, id.clone(), rules(&id))
        .await
        .unwrap();
    let host = open(dir.path());
    let state = host.state();
    let project = ProjectId(1);
    let expected = {
        let mut runtime = state.runtime.lock().unwrap();
        *runtime = Runtime::from_document(
            serde_json::from_value(json!({
                "projects":[{"id":1,"context_id":"missing-mod"}]
            }))
            .unwrap(),
        )
        .unwrap();
        runtime.edit_guard(project).unwrap()
    };
    let bind = |id: &str| AppMessage::Project {
        project,
        action: ProjectAction::SetContext {
            context: Some(id.into()),
        },
    };
    let first = dispatch_edit(&host, Some(expected.clone()), bind(&variant.id))
        .await
        .unwrap();
    assert!(first.changed);
    let now = || state.runtime.lock().unwrap().edit_guard(project).unwrap();
    let current = now();
    assert_eq!(
        dispatch_edit(&host, Some(expected), bind(&id))
            .await
            .unwrap_err()
            .code,
        "stale-edit"
    );
    assert_eq!(
        dispatch_edit(&host, Some(current.clone()), bind("missing-mod"))
            .await
            .unwrap_err()
            .code,
        "context-unavailable"
    );
    assert_eq!(current, now());
    let mut runtime = state.runtime.lock().unwrap();
    assert_eq!(
        runtime.state().project_context(project).unwrap(),
        Some(variant.id.as_str())
    );
    runtime.remove_context(&id);
    assert!(commit_edit(&mut runtime, Some(&current), bind(&id)).is_err());
    assert_eq!(
        runtime.state().project_context(project).unwrap(),
        Some(variant.id.as_str())
    );
}

#[tokio::test]
async fn selecting_a_manifest_or_an_empty_model_cannot_switch_game_data() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let id = seed(&host).await;
    let manifest = fs::read(registered(&host, &id).join("context.json")).unwrap();
    let path = dir.path().join("wrong.json");
    for raw in [
        manifest.as_slice(),
        rules(&id).as_bytes(),
        b"null",
        b"{}",
        b"[]",
        br#"{"item":{},"name":"line"}"#,
    ] {
        fs::write(&path, raw).unwrap();
        let error = load_dump(&host, path.to_string_lossy().into_owned())
            .await
            .unwrap_err();
        assert!(error.contains("Factorio"), "{error}");
        let list = list_contexts(host.state());
        assert_eq!(list.active.as_ref(), Some(&id));
        assert_eq!(list.contexts.len(), 1);
        assert!(!registered(&host, &context_id_of(raw)).exists());
    }
}

#[tokio::test]
async fn adding_a_missing_locale_and_reimporting_after_delete_both_refresh_labels() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let state = host.state();
    let id = context_id_of(RAW);
    let add = |locale: Option<&[u8]>| {
        import(state, "test".to_owned(), RAW, locale, &IconSource::None).unwrap();
        let name = prototype_detail(state, id.clone(), "recipe".into(), "old".into(), None)
            .unwrap()
            .unwrap()
            .localized_name;
        (!name.is_empty()).then_some(name)
    };
    assert_eq!(add(None), None);
    assert_eq!(
        add(Some(br#"{"recipe/old":"from A"}"#)).as_deref(),
        Some("from A")
    );
    let store = context_store_arc(state, &id).await.unwrap();
    let in_flight = catalog::Slot::for_store(state, &id, &store).unwrap();
    let retired = Arc::downgrade(&catalog_index_for(state, &id).await.unwrap());
    delete_registered_context(&host, id.clone()).await.unwrap();
    assert!(state.contexts.lock().unwrap().catalog.is_none());
    assert_eq!(
        add(Some(br#"{"recipe/old":"from B"}"#)).as_deref(),
        Some("from B")
    );
    assert!(in_flight.locale(state).is_err());
    assert!(catalog_for_store(state, &id, store).await.is_err());
    drop(in_flight);
    assert!(retired.upgrade().is_none());
    let current = catalog_index_for(state, &id).await.unwrap();
    assert!(
        current
            .entries
            .iter()
            .any(|e| e.name == "old" && e.localized_name == "from B")
    );
}

#[test]
fn independent_game_invocations_never_consume_a_previous_dump() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let a = game_export_dir(&host).unwrap();
    let script = a.path().join("script-output");
    fs::create_dir_all(&script).unwrap();
    fs::write(script.join("data-raw-dump.json"), RAW).unwrap();
    let b = game_export_dir(&host).unwrap();
    assert_ne!(a.path(), b.path());
    assert!(!b.path().join("script-output").exists());
    drop(b);
    assert_eq!(fs::read(script.join("data-raw-dump.json")).unwrap(), RAW);
    drop(a);
    assert!(!script.exists());
}

#[cfg(feature = "blueprint")]
#[tokio::test]
async fn blueprint_rejects_a_different_profile_installed_under_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let host = open(dir.path());
    let state = host.state();
    let base = seed(&host).await;
    let first = install_profile(&host, base.clone(), rules(&base))
        .await
        .unwrap()
        .id;
    let store = context_store_arc(state, &first).await.unwrap();
    assert!(catalog::blueprint_ports(state, &first, &store).is_ok());

    // The file and its digest are unchanged, only the runtime projection differs.
    // Load the correct passes, but deliberately give the new projection
    // the old cache key. The source proof must still reject the old bytes.
    let passes = state.catalog_passes().unwrap();
    let newer = profile::prepare_with(RAW, &rules(&base).replace("#1", "#2"), |b| passes.attach(b))
        .unwrap();
    assert_ne!(store.profile_id(), newer.store.profile_id());
    state
        .runtime
        .lock()
        .unwrap()
        .install_context(first.clone(), newer.store)
        .unwrap();
    let replacement = context_store_arc(state, &first).await.unwrap();
    assert!(catalog::blueprint_ports(state, &first, &store).is_err());
    assert!(
        catalog::blueprint_ports(state, &first, &replacement)
            .unwrap_err()
            .contains("规则档不同")
    );
}

#[tokio::test]
async fn script_lookups_require_the_registered_catalog_even_after_a_same_id_reinstall() {
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("profile.json");
    fs::write(
        &spec,
        json!({"api":1, "kind":"factorio-profile", "title":"Gate",
        "id":"gate","script":"gate.lua"})
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("gate.lua"),
        r#"
local input, api = ...
return api.array(), function()
    local r = api.lookup("recipe", "new")
    assert(not r.enabled)
    return {selections=api.array{{source="test",choice="on",enabled_recipes=api.array{"new"}}}}
end
"#,
    )
    .unwrap();
    let source = crate::profiles::ProfileSource::new(RAW.to_owned());
    let base = source.id();
    let input = json!({"version":1,"base_context":base,"save":"s","revision":"1","force":"player",
        "providers":[{"id":"gate","version":"1","payload":{}}]})
    .to_string();
    let compilers = crate::extensions::Extensions::profiles([spec]).unwrap();
    let expected = compilers
        .preview(&source, &input, vec![])
        .unwrap()
        .into_rules()
        .unwrap();
    let open_compiler = || {
        let mut state = AppState::default();
        state.compilers = Ok(compilers.clone());
        let host: Arc<dyn Host> = Arc::new(TemporaryHost {
            state,
            dir: dir.path().to_owned(),
        });
        restore_contexts(&host);
        host
    };
    let first = open_compiler();
    assert!(preview_profile(first.state(), base, &input, vec![]).is_err());
    assert_eq!(seed(&first).await, base);
    for host in [first, open_compiler()] {
        let state = host.state();
        let view = preview_profile(state, base, &input, vec![]).unwrap();
        assert_eq!(view.into_rules().unwrap(), expected);
        // Even matching values do not authorize an unverified replacement.
        state
            .runtime
            .lock()
            .unwrap()
            .install_context(
                base.to_owned(),
                PrototypeStore::load(&serde_json::from_slice(RAW).unwrap()).unwrap(),
            )
            .unwrap();
        let error = preview_profile(state, base, &input, vec![]).unwrap_err();
        assert!(error.contains("来源"), "{error}");
    }
}
