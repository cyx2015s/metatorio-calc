//! A foreign crate owns both annotation types. There is no host-side
//! branch for the extra dump field, the derived component or its reader.

use ecs_app::{App, order::Node};
use metatorio_activity_io::loaders;
use metatorio_data::{
    profile,
    store::{Annotation, CatalogBuilder, PrototypeStore},
};
use metatorio_extensions::Extensions;
use metatorio_factorio_catalog::CatalogPass;
use metatorio_factorio_engine::analysis::InspectionFact;
use metatorio_factorio_host::app::{self, FactorioEditor};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};
use metatorio_runtime::factorio;
use metatorio_runtime::solve::Runtime;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

struct LoadClass(u64);
impl Annotation for LoadClass {}
struct Adjusted(u64);
impl Annotation for Adjusted {}

struct ExtraField;
impl CatalogPass for ExtraField {
    fn attach(&self, b: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let n = b.source()["assembling-machine"]["press"]["community_load_class"]
            .as_u64()
            .ok_or("missing load class")?;
        let id = b.catalog().entity("press").unwrap().id();
        b.attach(id, LoadClass(n))
    }
}

struct Derived;
impl CatalogPass for Derived {
    fn attach(&self, b: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let press = b.catalog().entity("press").unwrap();
        let rating = press.component::<LoadClass>().ok_or("pass order")?.0;
        if rating == 0 {
            return Err("invalid load class".into());
        }
        let choices = b.rules().map_or(0, |p| p.selections.len() as u64);
        b.attach(press.id(), Adjusted(rating + choices))
    }
}
impl Inspector for Derived {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let rating = point
            .catalog
            .unwrap()
            .entity("press")
            .unwrap()
            .component::<Adjusted>()
            .unwrap();
        Ok(Some(Findings {
            title: "Community".into(),
            facts: vec![InspectionFact {
                label: "class".into(),
                value: rating.0 as f64,
                unit: "x".into(),
            }],
            notes: vec![],
        }))
    }
}

// Keep the same production families as detached readers and the bundled
// runtime when varying only the annotation passes and their settings.
fn catalog_app() -> App {
    App::new()
        .add(loaders::install)
        .add(factorio::install_game)
        .add(metatorio_factorio_catalog::processes::install_service)
        .add(metatorio_factorio_catalog::processes::install_providers)
}

fn open(root: &Path) -> Arc<FactorioEditor> {
    let mut a = catalog_app()
        .add(metatorio_factorio_browser::install)
        .add(metatorio_factorio_insights::equipment)
        .add(metatorio_factorio_insights::profile_trace);
    // Intentionally reversed. A dependency orders columns, not UI panels.
    a.provide::<dyn CatalogPass>(
        Node::new(
            "community.adjust",
            Box::new(Derived) as Box<dyn CatalogPass>,
        )
        .after("community.class"),
    );
    a.provide::<dyn CatalogPass>(Node::new("community.class", Box::new(ExtraField)));
    a.provide::<dyn Inspector>(Node::new("community.adjust", Box::new(Derived)));
    let state = FactorioEditor::with_extensions(Extensions::assemble(a).unwrap()).unwrap();
    state.start(root)
}

fn dump(rating: u64) -> Vec<u8> {
    let mut raw: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/line-exchange/dump.json"
    ))
    .unwrap();
    raw["recipe"]["old"] = raw["recipe"]["smelt"].clone();
    raw["assembling-machine"]["press"]["community_load_class"] = json!(rating);
    serde_json::to_vec(&raw).unwrap()
}
fn path(file: &Path) -> String {
    file.to_string_lossy().into_owned()
}
fn rating(host: &Arc<FactorioEditor>, id: &str) -> Option<u64> {
    host.try_read(|rt| {
        rt.context_store_by_id(id)
            .and_then(|s| s.entity("press")?.component::<Adjusted>().map(|x| x.0))
    })
    .unwrap()
    .unwrap()
}
fn rules(base: &str) -> String {
    json!({"version":1,"save":"lab","force":"player","revision":"10","base_context":base,
        "selections":[{"source":"machines","choice":"efficient","machine_base_effects":[{"machine":"press","consumption":0.125}]},
        {"source":"process","choice":"fast","recipe_replacements":[{"from":"old","to":"smelt"}],
        "machine_base_effects":[{"machine":"press","speed":0.25}]}]}).to_string()
}

// Registration names (even reserved-looking ones) never prove that the
// same configuration produced a preloaded column.
fn configured(rating: u64) -> Extensions {
    struct Adjust(u64);
    impl CatalogPass for Adjust {
        fn attach(&self, b: &mut CatalogBuilder<'_>) -> Result<(), String> {
            let id = b.catalog().entity("press").unwrap().id();
            b.attach(id, Adjusted(self.0))
        }
    }
    let mut app = catalog_app();
    app.provide::<dyn CatalogPass>(Node::new("factorio:rule-targets", Box::new(Adjust(rating))));
    app.provide::<dyn Inspector>(Node::new("community.adjust", Box::new(Derived)));
    Extensions::assemble(app).unwrap()
}

fn preloaded(store: PrototypeStore) -> Runtime {
    let mut rt = Runtime::new();
    rt.install_context("cached".into(), store).unwrap();
    rt
}

#[test]
fn a_catalog_with_processes_disabled_cannot_supply_a_standard_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("game.json");
    fs::write(&file, dump(7)).unwrap();
    let disabled =
        Extensions::assemble(App::new().add(loaders::install).add(factorio::install_game)).unwrap();
    let loader = disabled.inspections.project_loader();
    let (id, store) = app::load_context_dump_with(&file, None, loader.catalog_passes()).unwrap();
    let mut original = Runtime::with_loader(loader);
    original.install_context(id.clone(), store).unwrap();

    // The same raw bytes work when compiled by the receiving installation.
    let standard =
        || FactorioEditor::with_extensions(Extensions::assemble(catalog_app()).unwrap()).unwrap();
    let err = standard()
        .with_workspace(original)
        .err()
        .expect("the cached store has a different production installation");
    assert!(err.contains(&id) && err.contains("生产方式"), "{err}");
    standard()
        .start_from_dump(dir.path(), &file, Some(&id))
        .unwrap();
}

#[tokio::test]
async fn local_catalog_and_project_copy_use_the_session_installation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("game.json");
    let raw = dump(7);
    fs::write(&file, &raw).unwrap();
    // A version-2 copy can pin a user alias. Persist only the content ID
    // that an independent installation can rediscover on restart.
    let mut legacy: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/line-exchange/factory.metatorio"
    ))
    .unwrap();
    let alias = "借用的原型";
    legacy["projects"][0]["context_id"] = json!(alias);
    let source = dir.path().join("legacy.metatorio");
    fs::write(&source, legacy.to_string()).unwrap();
    let id = profile::context_id(&raw);
    let state = FactorioEditor::with_extensions(configured(11))
        .unwrap()
        .start_from_dump(dir.path(), &file, Some(alias))
        .unwrap();
    let copy = app::import_project_copy(&state, path(&source), Some(alias))
        .await
        .unwrap();
    let [project] = copy.projects.as_slice() else {
        panic!("expected one project")
    };
    let tabs = state.documents().read_tabs().unwrap();
    let tab = tabs
        .tabs
        .iter()
        .find(|t| t.id == project.0.to_string())
        .unwrap();
    assert!(tab.file.is_none());
    let saved = state
        .try_read(|r| {
            let press = r.context_store_by_id(&id).unwrap().entity("press").unwrap();
            assert_eq!(press.component::<Adjusted>().unwrap().0, 11);
            r.document_for_save(*project).unwrap()
        })
        .unwrap()
        .unwrap();
    let file = dir.path().join("copy.metatorio");
    fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
    let fresh = FactorioEditor::with_extensions(configured(11))
        .unwrap()
        .start(dir.path());
    let reopened = app::open_project_file(&fresh, path(&file)).await.unwrap();
    app::ensure_context_for_project_offlock(&fresh, reopened.projects[0])
        .await
        .unwrap();
    assert_eq!(rating(&fresh, &id), Some(11));
    fresh
        .try_read(|runtime| {
            let pin = runtime
                .state()
                .project_context(reopened.projects[0])
                .unwrap()
                .unwrap();
            assert_eq!(pin, id);
        })
        .unwrap()
        .unwrap();
    assert_eq!(fs::read_to_string(&source).unwrap(), legacy.to_string());
}

#[test]
fn embedding_checks_every_context_against_the_actual_installation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("game.json");
    fs::write(&file, dump(7)).unwrap();
    let first = configured(7);
    let passes = first.inspections.catalog_passes().clone();
    let (_, old) = app::load_context_dump_with(&file, None, &passes).unwrap();
    drop(passes);
    let err = FactorioEditor::with_extensions(configured(7))
        .unwrap()
        .with_workspace(preloaded(old.clone()))
        .err()
        .expect("identical settings do not prove pass identity");
    assert!(err.contains("factorio:rule-targets"), "{err}");
    let state = FactorioEditor::with_extensions(first)
        .unwrap()
        .with_workspace(preloaded(old.clone()))
        .unwrap();
    assert_eq!(
        state
            .try_read(|r| {
                let press = r.context_store_by_id("cached")?.entity("press")?;
                Some(press.component::<Adjusted>()?.0)
            })
            .unwrap(),
        Some(Some(7))
    );
    drop(state);

    let next = configured(11);
    let (_, active) =
        app::load_context_dump_with(&file, None, next.inspections.catalog_passes()).unwrap();
    let mut rt = preloaded(old);
    rt.install_context("new".into(), active).unwrap();
    rt.set_active_context(Some("new".into()));
    let err = FactorioEditor::with_extensions(next)
        .unwrap()
        .with_workspace(rt)
        .err()
        .unwrap();
    assert!(
        err.contains("cached")
            && err.contains("CatalogPasses")
            && err.contains("factorio:rule-targets"),
        "{err}"
    );

    let (_, bare) = app::load_context_dump(&file, None).unwrap();
    assert!(
        FactorioEditor::with_extensions(configured(7))
            .unwrap()
            .with_workspace(preloaded(bare.clone()))
            .is_err()
    );
    FactorioEditor::with_extensions(metatorio_bundle::BUNDLED.install().unwrap())
        .unwrap()
        .with_workspace(preloaded(bare))
        .unwrap();
}

#[test]
fn detached_profiles_require_a_real_trace_only_when_requested() {
    let raw = dump(7);
    let projected = profile::materialize(&raw, &rules(&profile::context_id(&raw))).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("profile.json");
    fs::write(&file, &projected).unwrap();
    let bare = PrototypeStore::load(&serde_json::from_slice(&projected).unwrap()).unwrap();
    let no_passes = Extensions::assemble(catalog_app()).unwrap();
    FactorioEditor::with_extensions(no_passes)
        .unwrap()
        .with_workspace(preloaded(bare.clone()))
        .unwrap();
    let builtin = || metatorio_bundle::BUNDLED.install().unwrap();
    assert!(
        FactorioEditor::with_extensions(builtin())
            .unwrap()
            .with_workspace(preloaded(bare))
            .is_err()
    );

    let fake = configured(7);
    let (_, untraced) =
        app::load_context_dump_with(&file, None, fake.inspections.catalog_passes()).unwrap();
    let err = FactorioEditor::with_extensions(builtin())
        .unwrap()
        .with_workspace(preloaded(untraced))
        .err()
        .expect("a matching pass name is not a trace receipt");
    assert!(err.contains("factorio:rule-targets"), "{err}");
    // A detached reader has no implicit product. A bare catalog must not
    // masquerade as an annotated one, even when loaded from the same bytes.
    let (id, detached) = app::load_context_dump(&file, None).unwrap();
    let err = FactorioEditor::with_extensions(builtin())
        .unwrap()
        .with_workspace(preloaded(detached))
        .err()
        .expect("detached projection lacks a trace");
    assert!(err.contains("factorio:rule-targets"), "{err}");

    // Independently assembled product installations may accept a real trace.
    let reader = builtin();
    let (_, traced) =
        app::load_context_dump_with(&file, Some(&id), reader.inspections.catalog_passes()).unwrap();
    FactorioEditor::with_extensions(builtin())
        .unwrap()
        .with_workspace(preloaded(traced))
        .unwrap();
    // Live hosts select the pass set themselves.
    FactorioEditor::with_extensions(builtin())
        .unwrap()
        .start_from_dump(dir.path(), &file, Some(&id))
        .unwrap();
}

#[test]
fn missing_catalog_dependency_is_rejected_before_any_import() {
    let mut a = App::new().add(loaders::install);
    a.provide::<dyn CatalogPass>(
        Node::new("consume", Box::new(Derived) as Box<dyn CatalogPass>).requires("missing"),
    );
    let error = Extensions::assemble(a).err().unwrap();
    assert!(
        error.contains("CatalogPass") && error.contains("missing"),
        "{error}"
    );
}

#[tokio::test]
async fn pass_failure_cannot_publish_a_partial_store_or_replace_the_active_context() {
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let file = dir.path().join("one.json");
    fs::write(&file, dump(7)).unwrap();
    let base = app::load_dump(&h, path(&file)).await.unwrap().id;
    assert_eq!(rating(&h, &base), Some(7));
    let bad = dump(0);
    let bad_id = profile::context_id(&bad);
    fs::write(&file, bad).unwrap();
    let error = app::load_dump(&h, path(&file)).await.err().unwrap();
    assert!(
        error.contains("community.adjust") && error.contains("invalid load class"),
        "{error}"
    );
    assert_eq!(rating(&h, &bad_id), None);
    assert!(!dir.path().join("contexts").join(&bad_id).exists());
    let registry = app::list_contexts(h.as_ref());
    assert_eq!(registry.active.as_ref(), Some(&base));
    assert_eq!(registry.contexts.len(), 1);
    assert_eq!(rating(&h, &base), Some(7));
}

#[tokio::test]
async fn import_projection_restart_and_detached_analysis_share_the_checked_columns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("game.json");
    let raw = dump(7);
    fs::write(&file, &raw).unwrap();
    let h = open(root);
    let base = app::load_dump(&h, path(&file)).await.unwrap().id;
    let input = rules(&base);
    let projected = app::install_profile(&h, base.clone(), input.clone())
        .await
        .unwrap()
        .id;
    assert_eq!(rating(&h, &base), Some(7));
    assert_eq!(rating(&h, &projected), Some(9));
    let data = root
        .join("contexts")
        .join(&projected)
        .join("data-raw-dump.json");
    assert_eq!(
        fs::read(&data).unwrap(),
        profile::materialize(&raw, &input).unwrap()
    );
    // A detached reader with no such plugin has the exact same projected
    // prototypes and file ID, but does not invent another plugin's column.
    let (id, plain) = app::load_context_dump(&data, Some(&projected)).unwrap();
    assert_eq!(id, projected);
    assert_eq!(plain.recipe_replacement("old"), Some("smelt"));
    assert!(
        plain
            .entity("press")
            .unwrap()
            .component::<Adjusted>()
            .is_none()
    );
    drop(h);

    let h = open(root);
    let cached = app::list_contexts(&h);
    assert!(cached.active.is_none() && cached.contexts.iter().all(|c| !c.loaded));
    let frame = app::sync_document(&h, None).await.unwrap();
    assert_eq!(frame.active_context.as_ref(), Some(&base));
    assert_eq!(rating(&h, &base), Some(7));
    assert_eq!(rating(&h, &projected), None);
    assert!(
        app::prototype_detail(
            h.as_ref(),
            projected.clone(),
            "entity".into(),
            "press".into(),
            None,
        )
        .unwrap()
        .is_some()
    );
    assert_eq!(rating(&h, &projected), Some(9));
    drop(h);

    let h = open(root);
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../example/extensions/line-exchange/factory.metatorio"
    ))
    .unwrap();
    doc["schema_version"] = json!({"game":"factorio","requires":["extension-records"]});
    let p = &mut doc["projects"][0];
    p["context_id"] = json!(projected);
    p["inspection_settings"] = json!({"equipment.details@1":"true"});
    let source = root.join("project.metatorio");
    fs::write(&source, serde_json::to_vec(&doc).unwrap()).unwrap();
    app::import_project_copy(&h, path(&source), None)
        .await
        .unwrap();
    let query = include_str!("../../../example/extensions/purchases/factory.json");
    let result = app::analyze_factory(&h, "live".into(), serde_json::from_str(query).unwrap())
        .await
        .unwrap();
    assert_eq!(rating(&h, &projected), Some(9));

    // A detached Rust consumer can bypass FactorioEditor entirely. The installed
    // trace is reusable, while the same annotation type from a different
    // configured pass must not be interpreted as that pass's output.
    let req = metatorio_runtime::analysis::AnalysisRequest::parse(query).unwrap();
    assert!(!req.candidates);
    let task = h
        .try_read(|rt| rt.factory_task(req.project, req.scope))
        .unwrap()
        .unwrap()
        .unwrap();
    let mut run = task
        .resolve()
        .unwrap()
        .analyze_run(false, req.query, |_, _| {})
        .unwrap();
    metatorio_bundle::BUNDLED
        .install()
        .unwrap()
        .inspections
        .inspect_run(&mut run)
        .unwrap();
    let before = serde_json::to_value(run.report()).unwrap();
    let error = configured(11)
        .inspections
        .inspect_run(&mut run)
        .unwrap_err();
    assert!(
        error.contains("CatalogPasses") && error.contains("factorio:rule-targets"),
        "{error}"
    );
    assert_eq!(serde_json::to_value(run.report()).unwrap(), before);

    let offline = app::offline::analyze(metatorio_bundle::BUNDLED, &source, &data, query)
        .unwrap()
        .result
        .report;
    let point =
        |report| serde_json::to_value(report).unwrap()["result"]["frontier"]["points"][0].clone();
    let local = point(result.report);
    let file = point(offline);
    assert_eq!(local["cost"], file["cost"]);
    fn stats<'a>(p: &'a Value, id: &str) -> &'a Value {
        p["inspections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap()
    }
    assert_eq!(stats(&local, "community.adjust")["facts"][0]["value"], 9.);
    for id in ["factory:equipment", "factorio:rule-targets"] {
        assert_eq!(stats(&local, id), stats(&file, id));
    }
    assert_eq!(
        stats(&local, "factory:equipment")["facts"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let groups = stats(&file, "factorio:rule-targets")["facts"]
        .as_array()
        .unwrap();
    assert_eq!(groups.len(), 3);
    assert!(groups.iter().all(|fact| fact["value"] == 1.));
    assert_eq!(groups[1]["label"], "machines · efficient");
    assert_eq!(groups[2]["label"], "process · fast");
}

#[test]
fn embedding_keeps_the_original_catalog_installation_for_subsequent_loads() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("press.json");
    fs::write(&file, dump(7)).unwrap();
    let extensions = configured(41);
    let loader = extensions.inspections.project_loader();
    let (id, store) = app::load_context_dump_with(&file, None, loader.catalog_passes()).unwrap();
    let mut runtime = Runtime::with_loader(loader);
    runtime.install_context(id.clone(), store.clone()).unwrap();
    runtime.set_active_context(Some(id.clone()));
    let state = FactorioEditor::from_runtime(runtime).unwrap();
    let other = dump(9);
    fs::write(&file, &other).unwrap();
    let state = state.start_from_dump(dir.path(), &file, None).unwrap();
    state
        .try_read(|r| {
            for key in [&id, &profile::context_id(&other)] {
                let catalog = r.context_store_by_id(key).unwrap();
                loader.catalog_passes().check(catalog).unwrap();
                assert_eq!(
                    catalog
                        .entity("press")
                        .unwrap()
                        .component::<Adjusted>()
                        .unwrap()
                        .0,
                    41
                );
            }
        })
        .unwrap()
        .unwrap();
}
