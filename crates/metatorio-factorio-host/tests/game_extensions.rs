//! Treat Factorio as one SDK client. No callback receives a runtime writer.

use ecs_app::App;
use metatorio_activity_io::loaders;
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_extensions::{Extensions, select_providers};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_host::app::{self, FactorioEditor};
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_games::{Games, Provider};
use metatorio_runtime::{Runtime, factorio, suggestion::Recommendations};
use serde_json::json;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, Weak},
};

fn local(extensions: Extensions) -> Arc<FactorioEditor> {
    let mut runtime = Runtime::from_document(metatorio_factorio_project::AppDocument::from_projects(
        serde_json::from_value(json!([{
            "context_id":"press","id":1,"scopes":[{"id":2,"strict_source":true,
                "mechanics":[{"id":3,"enabled":true,"mechanic":{"activity":{
                    "type":"recipe","recipe":{"id":"stamp","quality":"normal"},
                    "machine":{"id":"mill","quality":"normal"}
                }}}],"targets":[{"id":4,"amount":6,"flow":{"flow":DualVar::item("plate".into())}}]}]}]))
        .unwrap(),
    ))
    .unwrap();
    // A host without process providers must also freeze an empty family set.
    runtime
        .install_loader(extensions.inspections.project_loader())
        .unwrap();
    let dump = json!({
        "quality":{"normal":{"level":0}},
        "assembling-machine":{"mill":{"crafting_categories":["press"],"crafting_speed":2,
            "module_slots":3,"allowed_effects":["speed"],"energy_source":{"type":"void"},
            "collision_box":[[0,0],[1,1]]}},
        "item":{"plate":{"stack_size":100}},
        "recipe":{"stamp":{"category":"press","enabled":true,"energy_required":1,"ingredients":[],
            "results":[{"type":"item","name":"plate","amount":1}]}}
    });
    let store = PrototypeStore::load_with(&dump, |b| runtime.catalog_passes().attach(b)).unwrap();
    runtime.install_context("press".into(), store).unwrap();
    runtime.set_active_context(Some("press".into()));
    std::sync::Arc::new(
        FactorioEditor::with_extensions(extensions)
            .unwrap()
            .with_workspace(runtime)
            .unwrap(),
    )
}

async fn check_editor(host: &Arc<FactorioEditor>) {
    let facts = app::editor_facts(
        host.as_ref(),
        "press".into(),
        metatorio_factorio_catalog::prototype::EditorTarget::Device {
            kind: metatorio_core::mechanic::MechanicKind::Recipe,
            fluid: None,
        },
        "mill".into(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(facts.module_slots, Some(3));
    let index = app::catalog_index(host, "press".into())
        .await
        .unwrap()
        .index;
    assert!(
        index
            .entries
            .iter()
            .any(|e| e.name == "mill" && e.module_slots == Some(3))
    );
    let snapshot = host
        .try_read(|rt| rt.factory_snapshot(ProjectId(1), FactoryId(2)))
        .unwrap()
        .unwrap()
        .unwrap();
    let solution = snapshot.solve().unwrap();
    let SolveStatus::Solved { cost, .. } = solution.status else {
        panic!("{:?}", solution.status)
    };
    assert!((cost - 3.).abs() < 1e-8, "{cost}");
}

#[tokio::test]
async fn no_extra_service_is_required_for_manual_edits_or_solving() {
    let minimal =
        Extensions::assemble(App::new().add(loaders::install).add(factorio::install_game)).unwrap();
    let host = local(minimal);
    let games = host.games().unwrap();
    assert!(games.contains_document::<factorio::Project>());
    assert_eq!(games.descriptors().len(), 1);
    assert!(games.descriptors()[0].capabilities.is_empty());
    assert!(
        app::suggest(
            host.as_ref(),
            "press",
            DualVar::item("plate".into()),
            None,
            0,
            50
        )
        .await
        .is_err()
    );
    assert!(
        app::prototype_detail(
            host.as_ref(),
            "press".into(),
            "machine".into(),
            "mill".into(),
            None,
        )
        .is_err()
    );
    check_editor(&host).await;
}

#[tokio::test]
async fn unavailable_recommendations_and_an_empty_catalog_match_are_distinct() {
    let base = || App::new().add(loaders::install).add(factorio::install);
    let bare = local(Extensions::assemble(base()).unwrap());
    for context in ["press", ""] {
        let error = app::prototype_detail(
            bare.as_ref(),
            context.into(),
            "machine".into(),
            "mill".into(),
            Some("details"),
        )
        .unwrap_err();
        assert!(error.contains("factorio/browse"), "{error}");
        let error = app::suggest(bare.as_ref(), context, DualVar::electricity(), None, 0, 50)
            .await
            .unwrap_err();
        assert!(error.contains("factorio/recommend"), "{error}");
    }
    let contract = local(
        Extensions::assemble(base().add(metatorio_runtime::suggestion::install_service)).unwrap(),
    );
    let error = app::suggest(
        contract.as_ref(),
        "press",
        DualVar::electricity(),
        None,
        0,
        50,
    )
    .await
    .unwrap_err();
    assert!(error.contains("未安装任何实现"), "{error}");

    let installed =
        local(Extensions::assemble(base().add(metatorio_factorio::install_recommend)).unwrap());
    assert!(
        app::suggest(installed.as_ref(), "", DualVar::electricity(), None, 0, 50)
            .await
            .is_err()
    );
    let none = app::suggest(
        installed.as_ref(),
        "press",
        DualVar::electricity(),
        None,
        0,
        50,
    )
    .await
    .unwrap()
    .into_suggestions();
    assert!(none.is_empty());
    let hits = app::suggest(
        installed.as_ref(),
        "press",
        DualVar::item("plate".into()),
        None,
        0,
        50,
    )
    .await
    .unwrap()
    .into_suggestions();
    assert_eq!(hits[0].name, "stamp");
}

#[test]
fn the_reader_type_determines_which_editor_can_mount() {
    use metatorio_games::{Document, Empty, Game, Source};

    struct Viewer(usize);
    impl Document for Viewer {
        const GAME: &'static str = metatorio_factorio_catalog::ID;
        type Selection = Empty;
        type Solve = Empty;

        fn open(
            _: &Games,
            _: &mut metatorio_games::Slots<'_>,
            source: Source<'_>,
            _: Empty,
        ) -> Result<Self, String> {
            Ok(Self(source.document.len()))
        }

        fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
            Ok(self.0)
        }
    }

    let mut app = App::new().add(loaders::install);
    app.provide::<Game>(Game::document::<Viewer>("Viewer", "Read-only byte count"));
    let extensions = Extensions::assemble(app).unwrap();
    let source = Source {
        document: "sample",
        data: None,
    };
    let reader = extensions
        .games()
        .open(metatorio_factorio_catalog::ID, source, "{}")
        .unwrap();
    assert_eq!(reader.run(None, None, "{}").unwrap().result, 6);
    assert!(FactorioEditor::with_extensions(extensions).is_err());
}

#[tokio::test]
async fn displayed_facts_cannot_override_editor_facts_or_physics() {
    let local_host = Arc::new(OnceLock::<Weak<FactorioEditor>>::new());
    let unlocked = {
        let owner = local_host.clone();
        move || {
            assert!(
                owner
                    .get()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .try_read(|_| ())
                    .unwrap()
                    .is_some()
            )
        }
    };
    let unlocked2 = unlocked.clone();
    let mut app = App::new().add(metatorio_bundle::bundled_games);
    app.provide::<Provider>(
        Provider::new::<metatorio_runtime::factorio::browse::Browser>(
            "alternate",
            "Third-party inspector",
            "Synthetic facts",
            Arc::new(move |p| {
                unlocked();
                let mut detail = metatorio_factorio_browser::details(p)?.unwrap();
                detail.editor.module_slots = Some(999);
                Ok(Some(detail))
            }),
        ),
    );
    app.provide::<Provider>(Provider::new::<Recommendations>(
        "consumers",
        "Consumers only",
        "Filter catalog",
        Arc::new(move |store, flow, emit| {
            unlocked2();
            let mut saw_stamp = false;
            metatorio_factorio_recommend::visit_for_flow(
                store,
                flow,
                &mut |row: metatorio_factorio_catalog::preset::Suggestion| {
                    saw_stamp |= row.name == "stamp";
                    if row.role == "consumer" {
                        emit.push(row);
                    }
                },
            )?;
            assert!(saw_stamp);
            Ok(())
        }),
    ));
    let games = select_providers(
        app.try_finish(Games::assemble).unwrap(),
        "factorio/browse=alternate, factorio/recommend=consumers",
    )
    .unwrap();
    let host = local(
        metatorio_bundle::BUNDLED
            .with_games(games, Vec::<PathBuf>::new())
            .unwrap(),
    );
    local_host.set(Arc::downgrade(&host)).unwrap();
    let detail = app::prototype_detail(
        host.as_ref(),
        "press".into(),
        "machine".into(),
        "mill".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(detail.editor.module_slots, Some(999));
    let original = app::prototype_detail(
        host.as_ref(),
        "press".into(),
        "machine".into(),
        "mill".into(),
        Some("details"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(original.editor.module_slots, Some(3));
    assert!(
        app::suggest(
            host.as_ref(),
            "press",
            DualVar::item("plate".into()),
            None,
            0,
            50
        )
        .await
        .unwrap()
        .into_suggestions()
        .is_empty()
    );
    let catalog = app::suggest(
        host.as_ref(),
        "press",
        DualVar::item("plate".into()),
        Some("catalog"),
        0,
        50,
    )
    .await
    .unwrap()
    .into_suggestions();
    assert_eq!(catalog[0].name, "stamp");
    check_editor(&host).await;
}

#[test]
fn installation_config_is_local_atomic_and_strict() {
    let base = App::new()
        .add(metatorio_bundle::bundled_games)
        .try_finish(Games::assemble)
        .unwrap();
    let name = |g: &Games| g.resolve("factorio", "plan", None).unwrap().to_owned();
    let changed =
        select_providers(base.clone(), "factorio/plan=physical, factorio/network=-").unwrap();
    assert_eq!(name(&changed), "physical");
    assert!(
        changed
            .resolve("factorio", "network", Some("attribution"))
            .is_err()
    );
    for bad in [
        "factorio/plan=-,factorio/plan=optimize",
        "factorio/network=",
        "factorio/plan=optimize,other/network=-",
        "factorio/plan=missing",
        "plan=physical",
        "factorio/plan=physical,",
        "factorio/plan=physical,factorio/Plan=-",
    ] {
        assert!(select_providers(base.clone(), bad).is_err(), "{bad}");
    }
    assert_eq!(name(&base), "optimize");
    assert!(base.resolve("factorio", "network", None).is_ok());
}

#[test]
fn embedded_hosts_bind_only_adapters_of_installed_games() {
    use metatorio_activity_io::{
        Failure, Mode,
        loaders::{Adapter, Loader},
    };
    use metatorio_games::Game;
    let readers = |extensions: &Extensions| {
        extensions
            .loaders()
            .descriptors()
            .into_iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    };
    let first = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let just_factorio = metatorio_bundle::BUNDLED
        .with_games(first, Vec::<PathBuf>::new())
        .unwrap();
    assert_eq!(readers(&just_factorio), ["catalog"]);
    let mut app = App::new().add(loaders::install);
    app.provide::<Game>(
        Game::new("loom", "Loom", "Weaving").with_adapters(|games, _, slots| {
            assert_eq!(games.descriptors()[0].id, "loom");
            slots.provide::<Adapter>(Adapter::new(
                "loom",
                Loader::new("Loom", "Text parser", |_text| {
                    Err(Failure::new("loom-parse", "expected a weaving order"))
                })
                .with_example("Sample", "weave"),
            ))
        }),
    );
    let loom = Extensions::assemble(app).unwrap();
    assert_eq!(readers(&loom), ["catalog", "loom"]);
    assert!(loom.loaders().startup_example().is_none());
    assert_eq!(
        loom.loaders()
            .evaluate("loom", String::new(), Mode::Preview, false)
            .unwrap_err()
            .code,
        "loom-parse"
    );
    let other = Extensions::assemble(
        App::new()
            .add(loaders::install)
            .add(metatorio_foundry::install),
    )
    .unwrap();
    assert_eq!(readers(&other), ["catalog", "foundry"]);
    assert_eq!(other.games().descriptors().len(), 1);
    assert!(other.loaders().startup_example().is_none());
    assert_eq!(readers(&just_factorio), ["catalog"]);
}

#[cfg(feature = "highs")]
#[test]
fn pricing_policy_applies_to_the_real_host_loader() {
    use metatorio_activity_io::Mode;
    let installation = App::new()
        .add(metatorio_bundle::bundled_games)
        .try_finish(Games::assemble)
        .unwrap();
    let disabled = select_providers(installation.clone(), "foundry/pricing=-").unwrap();
    let host = |games| {
        metatorio_bundle::BUNDLED
            .with_games(games, Vec::<PathBuf>::new())
            .unwrap()
    };
    let source = include_str!("../../metatorio-foundry/fixtures/brass.json");
    let attempt =
        |ext: &Extensions, mode| ext.loaders().evaluate("foundry", source.into(), mode, true);
    let disabled = host(disabled);
    let ordinary = attempt(&disabled, Mode::Full(None)).unwrap();
    let denied = attempt(&disabled, Mode::ColumnGeneration).unwrap_err();
    assert_eq!(denied.code, "service-unavailable");
    let result = attempt(&host(installation), Mode::ColumnGeneration).unwrap();
    assert_eq!(result.revision(), ordinary.revision());
}
