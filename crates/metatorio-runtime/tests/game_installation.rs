//! Exercise both installation orders from outside the runtime. The importer
//! and its consumer deliberately have the same names in every configuration.
use ecs_app::{App, order::Node};
use metatorio_data::store::{Annotation, CatalogBuilder, PrototypeStore};
use metatorio_games::{Capability, Game, Games, Preference, Provider, Service};
use metatorio_runtime::{
    AppDocument, FactoryId, ProjectId, Runtime, UniverseId,
    factorio::{self, CatalogPass, CatalogPasses, ProjectLoader},
    settings::{Definition, InspectionRegistry, SettingField, SettingImpact},
};
use serde_json::json;
use std::sync::Arc;

const P: ProjectId = ProjectId(1);
struct Rating(u32);
impl Annotation for Rating {}
struct Audit(u32);
impl CatalogPass for Audit {
    fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        builder.attach_resource(Rating(self.0))
    }
}
impl Capability for Audit {
    const GAME: &'static str = factorio::ID;
    const ID: &'static str = "audit";
    type Provider = dyn Fn(&PrototypeStore) -> bool + Send + Sync;
}
struct Limit;
impl SettingField for Limit {
    type Value = u64;
    const DEFINITION: Definition<u64> =
        Definition::new("audit.limit@1", "Limit", SettingImpact::Display, || 1)
            .validate(|n| *n > 0);
}

fn local(rating: u32) -> Provider {
    Provider::new::<Audit>(
        "local",
        "Local",
        "Per-host rating",
        Arc::new(move |store| store.resource::<Rating>().is_some_and(|r| r.0 == rating)),
    )
    .preferred()
    .prepare(move |slots| {
        slots.provide::<dyn CatalogPass>(Node::new("rating", Box::new(Audit(rating))))?;
        if rating == 0 {
            return Err("rating unavailable".into());
        }
        InspectionRegistry::declare::<Limit>(slots)
    })
}

fn configured(rating: u32) -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Service>(Service::new::<Audit>("Audit", "Check import"));
    app.provide::<Provider>(local(rating));
    app.try_finish(Games::assemble).unwrap()
}

#[test]
fn extending_other_games_or_adding_pure_algorithms_keeps_the_loaded_catalog() {
    let original = configured(17);
    let mut runtime = Runtime::from_document(doc()).unwrap();
    runtime.install_games(original.clone()).unwrap();
    let store = catalog(runtime.catalog_passes());
    runtime.install_context("main".into(), store).unwrap();
    let installed = runtime.context_arc(P).unwrap();

    let mut app = App::new();
    app.provide::<Game>(Game::new("loom", "Loom", "Weaving"));
    let more = app.try_finish(|slots| original.extend(slots)).unwrap();
    let mut app = App::new();
    app.provide::<Provider>(Provider::new::<Audit>(
        "second",
        "Second",
        "Read the original rating",
        Arc::new(|store| store.resource::<Rating>().is_some_and(|r| r.0 == 17)),
    ));
    let both = app.try_finish(|slots| more.extend(slots)).unwrap();

    for next in [more, both] {
        let before = runtime.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
        assert!(!runtime.games().same_instance(&next));
        runtime.install_games(next).unwrap();
        assert!(!before.current(&runtime));
        assert!(Arc::ptr_eq(&installed, &runtime.context_arc(P).unwrap()));
    }
    let selected = runtime.games().select::<Audit>(Some("second")).unwrap();
    assert!((selected.provider)(&installed));
}

#[test]
fn sibling_extensions_with_identical_ids_do_not_share_configured_imports() {
    let mut app = App::new().add(factorio::install_game);
    app.provide::<Service>(Service::new::<Audit>("Audit", "Check import"));
    let base = app.try_finish(Games::assemble).unwrap();
    let branch = |rating| {
        let mut extension = App::new();
        extension.provide::<Provider>(local(rating));
        extension.try_finish(|slots| base.extend(slots)).unwrap()
    };
    let first = branch(17);
    let second = branch(18);
    assert_eq!(first.descriptors(), second.descriptors());
    assert!(!first.same_imports::<factorio::Project>(&second));
    let mut runtime = Runtime::with_games(first.clone()).unwrap();
    let store = catalog(runtime.catalog_passes());
    runtime.install_context("main".into(), store).unwrap();
    let version = runtime.input_version();
    let error = runtime.install_games(second).unwrap_err().to_string();
    assert!(error.contains("rating"), "{error}");
    assert_eq!(runtime.input_version(), version);
    assert!(runtime.games().same_instance(&first));
    let original = runtime.context_store_by_id("main").unwrap();
    assert!((runtime.games().select::<Audit>(None).unwrap().provider)(
        original
    ));
}

#[test]
fn failed_and_disabled_processes_cannot_share_an_empty_import() {
    let failed =
        factorio::processes::extend(factorio::bundled(), Err("invalid modes".into())).unwrap();
    let mut disabled = failed.clone();
    disabled
        .set_preference(factorio::ID, "processes", Preference::Disabled)
        .unwrap();
    assert!(!disabled.same_imports::<factorio::Project>(&failed));
    let mut runtime = Runtime::with_games(failed.clone()).unwrap();
    let passes = runtime.catalog_passes();
    assert_eq!(
        passes
            .check(&catalog(&CatalogPasses::default()))
            .unwrap_err(),
        "invalid modes"
    );
    assert!(PrototypeStore::load_with(&json!({"item":{"ore":{}}}), |b| passes.attach(b)).is_err());

    // An intentional empty installation works, but a hot swap to a broken
    // installation cannot keep using its catalog or publish new generations.
    runtime.install_games(disabled.clone()).unwrap();
    runtime
        .install_context("main".into(), catalog(runtime.catalog_passes()))
        .unwrap();
    let version = runtime.input_version();
    let error = runtime.install_games(failed).unwrap_err();
    assert!(error.to_string().contains("invalid modes"), "{error}");
    assert_eq!(runtime.input_version(), version);
    assert!(runtime.games().same_instance(&disabled));
}

fn catalog(passes: &CatalogPasses) -> PrototypeStore {
    PrototypeStore::load_with(&json!({"item":{"ore":{}}}), |b| passes.attach(b)).unwrap()
}

fn doc() -> AppDocument {
    serde_json::from_value(json!({"projects":[{
        "id":1,"context_id":"main","factories":[{"id":2}],"universes":[{"id":3}]
    }]}))
    .unwrap()
}

#[test]
fn installing_or_replacing_a_catalog_requires_the_prepared_imports() {
    assert!(Runtime::with_games(Games::default()).is_err());
    let mut games = configured(17);
    let mut runtime = Runtime::with_games(games.clone()).unwrap();
    let passes = runtime.catalog_passes().clone();
    runtime
        .install_context("main".into(), catalog(&passes))
        .unwrap();
    runtime.set_active_context(Some("main".into()));
    let original = runtime.context_arc_by_id("main").unwrap();
    let version = runtime.input_version();
    let other = Runtime::with_games(configured(18)).unwrap();
    for (id, incoming) in [
        ("extra", catalog(&CatalogPasses::default())),
        ("main", catalog(other.catalog_passes())),
    ] {
        let error = runtime
            .install_context(id.into(), incoming)
            .unwrap_err()
            .to_string();
        assert!(error.contains(id) && error.contains("rating"), "{error}");
        assert_eq!(runtime.input_version(), version);
        assert_eq!(runtime.active_context(), Some("main"));
        assert!(runtime.context_store_by_id("extra").is_none());
        assert!(Arc::ptr_eq(
            &original,
            &runtime.context_arc_by_id("main").unwrap()
        ));
    }
    let selected = runtime.games().select::<Audit>(None).unwrap();
    assert!((selected.provider)(&original));
    games
        .set_preference(Audit::GAME, Audit::ID, Preference::Disabled)
        .unwrap();
    let mut disabled = Runtime::with_games(games).unwrap();
    disabled
        .install_context("main".into(), catalog(&CatalogPasses::default()))
        .unwrap();
    assert!(disabled.games().select::<Audit>(None).is_err());
    assert!(disabled.state().inspection_registry().controls().is_empty());
}

#[test]
fn even_an_inactive_catalog_must_match_before_any_task_or_settings_change() {
    let games = configured(17);
    let loader = ProjectLoader::for_games(&games).unwrap();
    let mut runtime = Runtime::from_document(doc()).unwrap();
    runtime
        .install_context("main".into(), catalog(loader.catalog_passes()))
        .unwrap();
    runtime
        .install_context("other".into(), catalog(&CatalogPasses::default()))
        .unwrap();
    runtime.set_active_context(Some("main".into()));
    let previous = runtime.games().clone();
    let before = runtime.state().checkpoint();
    let version = runtime.input_version();
    let keys = |r: &Runtime| {
        (
            r.factory_task(P, FactoryId(2))
                .unwrap()
                .numerical_key()
                .unwrap(),
            r.universe_task(P, UniverseId(3))
                .unwrap()
                .numerical_key()
                .unwrap(),
        )
    };
    let old = keys(&runtime);
    let error = runtime.install_loader(&loader).unwrap_err().to_string();
    assert!(
        error.contains("other") && error.contains("rating"),
        "{error}"
    );
    assert_eq!(before, runtime.state().checkpoint());
    assert_eq!(version, runtime.input_version());
    assert_eq!(old, keys(&runtime));
    assert!(runtime.games().same_instance(&previous));
    assert!(runtime.state().inspection_registry().controls().is_empty());

    runtime.remove_context("other");
    assert_eq!(old, keys(&runtime));
    runtime.install_loader(&loader).unwrap();
    let new = keys(&runtime);
    assert_ne!(old.0, new.0);
    assert_ne!(old.1, new.1);
    assert_eq!(runtime.state().inspection_registry().controls().len(), 1);
    // Reusing a prepared handle must not replay import hooks. Different
    // settings under identical string IDs must never reuse the old receipt.
    runtime.install_loader(&loader).unwrap();
    runtime.install_games(games.clone()).unwrap();
    let failure = runtime
        .install_games(configured(0))
        .unwrap_err()
        .to_string();
    assert!(failure.contains("rating unavailable"), "{failure}");
    assert!(runtime.install_games(configured(18)).is_err());
    assert_eq!(new, keys(&runtime));
    assert!(runtime.games().same_instance(&games));
    assert!((runtime.games().select::<Audit>(None).unwrap().provider)(
        runtime.context_store(P).unwrap()
    ));
}

#[test]
fn a_bad_field_only_in_redo_cannot_publish_new_passes_even_after_catalog_validation() {
    let loader = ProjectLoader::for_games(&configured(17)).unwrap();
    let mut runtime = Runtime::from_document(doc()).unwrap();
    runtime
        .install_context("main".into(), catalog(loader.catalog_passes()))
        .unwrap();
    let mut invalid = doc();
    invalid.projects[0]
        .universes_mut()
        .next()
        .unwrap()
        .inspection_settings = serde_json::from_value(json!({"audit.limit@1":"0"})).unwrap();
    runtime.import_projects(invalid).unwrap();
    runtime.undo().unwrap();
    let before = runtime.state().checkpoint();
    let version = runtime.input_version();
    let previous = runtime.games().clone();
    let error = runtime.install_loader(&loader).unwrap_err().to_string();
    assert!(error.contains("audit.limit@1"), "{error}");
    assert_eq!(before, runtime.state().checkpoint());
    assert_eq!(version, runtime.input_version());
    assert!(runtime.games().same_instance(&previous));
    // The old host still accepts ordinary catalogs and opaque field values.
    runtime
        .install_context("extra".into(), catalog(&CatalogPasses::default()))
        .unwrap();
    runtime.redo().unwrap();
    assert_eq!(runtime.state().project_rows().len(), 2);
}

#[test]
fn choosing_another_planner_reuses_imports_but_stales_every_captured_task() {
    let original = configured(7);
    let mut runtime = Runtime::from_document(doc()).unwrap();
    runtime.install_games(original.clone()).unwrap();
    let store = catalog(runtime.catalog_passes());
    runtime.install_context("main".into(), store).unwrap();
    let installed = runtime.context_arc(P).unwrap();
    let old = runtime.solve_snapshot_inputs(P, FactoryId(2)).unwrap();
    let mut physical = original.clone();
    physical
        .set_preference(
            factorio::ID,
            "plan",
            Preference::Provider("physical".into()),
        )
        .unwrap();
    runtime.install_games(physical).unwrap();
    let interim = runtime.universe_snapshot_inputs(P, UniverseId(3)).unwrap();
    assert!(!old.current(&runtime));
    assert_eq!(
        runtime
            .games()
            .select::<metatorio_runtime::solve::planning::Planning>(None)
            .unwrap()
            .id(),
        "physical"
    );
    runtime.install_games(original.clone()).unwrap();
    assert!(!old.current(&runtime));
    assert!(!interim.current(&runtime));
    assert!(Arc::ptr_eq(&installed, &runtime.context_arc(P).unwrap()));
    assert!((runtime.games().select::<Audit>(None).unwrap().provider)(
        &installed
    ));
    // Same registry, different import requirements. The old inspector
    // cannot disappear while a document and its history still use it.
    let mut disabled = original.clone();
    disabled
        .set_preference(Audit::GAME, Audit::ID, Preference::Disabled)
        .unwrap();
    let version = runtime.input_version();
    assert!(runtime.install_games(disabled).is_err());
    assert!(runtime.games().same_instance(&original));
    assert_eq!(version, runtime.input_version());
}
