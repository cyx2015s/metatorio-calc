//! Treat Factorio as one SDK client. No callback receives a runtime writer.
pub mod support;

use ecs_app::App;
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use metatorio_games::{Games, Provider};
use metatorio_runtime::{
    FactoryId, ProjectId, Runtime, SolveStatus, factorio, suggestion::Recommendations,
};
use metatorio_shell::{
    Host,
    activities::loaders,
    app::{self, AppState},
    extensions::{Extensions, select_providers},
};
use metatorio_workspace::{close_game_document, open_game_document, query_game_document};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, Weak},
};

fn local(extensions: Extensions) -> Arc<dyn Host> {
    let mut runtime = Runtime::from_document(metatorio_runtime::AppDocument::from_projects(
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
    support::memory(
        AppState::with_extensions(extensions)
            .with_workspace(runtime)
            .unwrap(),
    )
}

async fn check_editor(host: &Arc<dyn Host>) {
    let facts = app::editor_facts(
        host.state(),
        "press".into(),
        metatorio_runtime::prototype::EditorTarget::Device {
            kind: metatorio_runtime::MechanicKind::Recipe,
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
        .state()
        .try_read(|rt| rt.solve_snapshot_inputs(ProjectId(1), FactoryId(2)))
        .unwrap()
        .unwrap()
        .unwrap();
    let solution = metatorio_runtime::solve::solve_snapshot(&snapshot).unwrap();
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
    let games = host.state().games().unwrap();
    assert!(games.contains_document::<factorio::Project>());
    assert_eq!(games.descriptors().len(), 1);
    assert!(games.descriptors()[0].capabilities.is_empty());
    assert!(
        app::suggest(
            host.state(),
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
            host.state(),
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
            bare.state(),
            context.into(),
            "machine".into(),
            "mill".into(),
            Some("details"),
        )
        .unwrap_err();
        assert!(error.contains("factorio/browse"), "{error}");
        let error = app::suggest(bare.state(), context, DualVar::electricity(), None, 0, 50)
            .await
            .unwrap_err();
        assert!(error.contains("factorio/recommend"), "{error}");
    }
    let contract = local(
        Extensions::assemble(base().add(metatorio_runtime::suggestion::install_service)).unwrap(),
    );
    let error = app::suggest(
        contract.state(),
        "press",
        DualVar::electricity(),
        None,
        0,
        50,
    )
    .await
    .unwrap_err();
    assert!(error.contains("未安装任何实现"), "{error}");

    let installed = local(Extensions::assemble(base().add(metatorio_recommend::install)).unwrap());
    assert!(
        app::suggest(installed.state(), "", DualVar::electricity(), None, 0, 50)
            .await
            .is_err()
    );
    let none = app::suggest(
        installed.state(),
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
        installed.state(),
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
fn independent_reader_with_the_same_game_id_does_not_mount_the_editor() {
    use metatorio_games::{Document, Empty, Game, Source};

    struct Viewer(usize);
    impl ecs_app::Slot for Viewer {
        type Item = usize;
    }
    impl metatorio_games::Capability for Viewer {
        const GAME: &'static str = factorio::ID;
        const ID: &'static str = "header";
        type Provider = ();
    }
    impl Document for Viewer {
        const GAME: &'static str = factorio::ID;
        type Selection = Empty;
        type Solve = Empty;

        fn open(
            _: &Games,
            imports: &mut metatorio_games::Slots<'_>,
            source: Source<'_>,
            _: Empty,
        ) -> Result<Self, String> {
            let [header]: [usize; 1] = imports
                .take::<Viewer>()
                .try_into()
                .map_err(|_| "missing header")?;
            Ok(Self(
                source
                    .document
                    .len()
                    .checked_sub(header)
                    .ok_or("short header")?,
            ))
        }
        fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
            Ok(self.0)
        }
    }

    let mut app = App::new().add(loaders::install);
    app.provide::<Game>(Game::document::<Viewer>("Viewer", "Read-only byte count"));
    app.provide::<metatorio_games::Service>(metatorio_games::Service::new::<Viewer>(
        "Header",
        "Skip signature",
    ));
    app.provide::<Provider>(
        Provider::new::<Viewer>("text", "Text", "Text header", Arc::new(()))
            .preferred()
            .prepare(|slots| slots.provide::<Viewer>(1)),
    );
    let state = AppState::with_extensions(Extensions::assemble(app).unwrap());
    assert!(!state.has_workspace());
    let games = state.games().unwrap();
    assert!(games.contains_document::<Viewer>());
    assert!(!games.contains_document::<factorio::Project>());
    let source = Source {
        document: "sample",
        data: None,
    };
    let document = games.open(factorio::ID, source, "{}").unwrap();
    assert_eq!(document.run(None, None, "{}").unwrap().result, 5);
}

#[tokio::test]
async fn foundry_only_host_neither_restores_nor_accepts_factorio_edits() {
    let only_foundry = || {
        AppState::with_extensions(
            Extensions::assemble(
                App::new()
                    .add(loaders::install)
                    .add(metatorio_foundry::install),
            )
            .unwrap(),
        )
    };
    let host = support::memory(only_foundry());
    // Startup must not touch a previous GUI session.
    app::start_host(&host, None);
    let state = host.state();
    assert!(!state.has_workspace());
    assert!(state.try_read(|_| ()).is_err());
    assert!(only_foundry().with_workspace(Runtime::new()).is_err());
    assert!(app::load_bundled_dump(&host).await.is_err());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("valid.metatorio");
    let source = br#"{"projects":[{"id":1,"name":"factory"}]}"#;
    std::fs::write(&file, source).unwrap();
    Runtime::new().load_document_file(&file).unwrap();
    assert!(
        app::open_project_file(&host, file.to_string_lossy().into_owned())
            .await
            .is_err()
    );
    assert!(!state.has_workspace());
    assert_eq!(std::fs::read(&file).unwrap(), source);
    let new_project = metatorio_runtime::AppMessage::Application(
        metatorio_runtime::message::ApplicationAction::NewProject { name: "A".into() },
    );
    assert_eq!(
        app::dispatch(&host, new_project).await.unwrap_err().code,
        "workspace-unavailable"
    );
    assert_eq!(state.games().unwrap().descriptors()[0].id, "foundry");
    let handle = open_game_document(
        state.documents().panel(),
        "read".into(),
        "foundry".into(),
        include_str!("../../metatorio-foundry/fixtures/brass-oriented.json").into(),
        "{}".into(),
        |_| panic!("no companion file for Foundry"),
    )
    .await
    .unwrap()
    .unwrap();
    let reply = query_game_document(
        state.documents(),
        "solve".into(),
        handle.session.clone(),
        None,
        None,
        r#"{"allow_approximate":true}"#.into(),
    )
    .await
    .unwrap();
    let reply: Value = serde_json::from_str(&reply.raw).unwrap();
    assert_eq!(reply["game"], "foundry");
    let cost = reply["result"]["answer"]["cost"].as_f64().unwrap();
    assert!((cost - 625.).abs() < 1e-6, "{reply}");
    close_game_document(state.documents(), &handle.session).unwrap();
}

#[tokio::test]
async fn displayed_facts_cannot_override_editor_facts_or_physics() {
    let local_host = Arc::new(OnceLock::<Weak<dyn Host>>::new());
    let unlocked = {
        let owner = local_host.clone();
        move || {
            assert!(
                owner
                    .get()
                    .unwrap()
                    .upgrade()
                    .unwrap()
                    .state()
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
            metatorio_recommend::visit_for_flow(
                store,
                flow,
                &mut |row: metatorio_runtime::suggestion::Suggestion| {
                    saw_stamp |= row.name == "stamp";
                    if row.role == "consumer" {
                        emit.push(row);
                    }
                },
            );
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
        host.state(),
        "press".into(),
        "machine".into(),
        "mill".into(),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(detail.editor.module_slots, Some(999));
    let original = app::prototype_detail(
        host.state(),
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
            host.state(),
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
        host.state(),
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
    use metatorio_games::Game;
    use metatorio_shell::activities::{
        Failure, Mode,
        loaders::{Adapter, Loader},
    };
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
    use metatorio_shell::activities::Mode;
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
