//! Use the generic game host only. Neither production nor the LP needs a
//! dispatch branch for this transport. Legacy inputs follow the file importer.
use ecs_app::App;
use metatorio_bundle::bundled_games;
use metatorio_core::DualVar;
#[cfg(feature = "highs")]
use metatorio_extensions::select_providers;
use metatorio_factorio_catalog::preset::SelectionEdit;
#[cfg(feature = "highs")]
use metatorio_games::Request;
use metatorio_games::{Games, Source};
use metatorio_runtime::factorio;
use serde_json::{Value, json};

#[path = "../../../tests/support/purchases.rs"]
mod purchases;
use purchases::{DATA, LOCAL, ORBIT, ORDERS, input};

fn bundled() -> Games {
    App::new()
        .add(bundled_games)
        .try_finish(Games::assemble)
        .unwrap()
}

#[test]
fn a_mixed_extension_bundle_cannot_mount_an_unrelated_project_loader() {
    use metatorio_factorio_host::app::FactorioEditor;

    // Both installations expose the same labels and providers, but a
    // prepared loader may have captured private, per-host configuration.
    let mut mixed = metatorio_bundle::BUNDLED.install().unwrap();
    let other = metatorio_bundle::BUNDLED.install().unwrap();
    mixed.inspections = other.inspections;
    mixed
        .games()
        .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
        .unwrap();
    assert!(FactorioEditor::with_extensions(mixed).is_err());
}

#[test]
fn plain_lp_is_a_game_operation_without_optional_services() {
    let games = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    assert!(games.open("factorio", input(ORDERS), "{}").is_err());
    for (selection, omit, expected) in [(LOCAL, "universes", 14.), (ORBIT, "factories", 117.)] {
        let pick: Value = serde_json::from_str(selection).unwrap();
        let mut single: Value = serde_json::from_str(ORDERS).unwrap();
        single["projects"][0].as_object_mut().unwrap().remove(omit);
        let single = single.to_string();
        for (document, choice) in [(ORDERS, selection), (single.as_str(), "{}")] {
            let doc = games.open("factorio", input(document), choice).unwrap();
            let answer = doc.run(None, None, "{}").unwrap();
            let game = &answer.result;
            assert_eq!(game["scope"], pick["scope"]);
            assert_eq!(game["result"]["scope"], pick["scope"]);
            assert_eq!(game["result"]["project"], game["project"]);
            let cost = game["result"]["status"]["cost"].as_f64().unwrap();
            assert!((cost - expected).abs() < 1e-6, "{answer:?}");
            assert!(answer.provider.is_none());
            assert!(doc.run(Some("plan"), None, "{}").is_err());
        }
    }
}

#[test]
fn source_and_selection_are_checked_before_using_a_session() {
    let games = bundled();
    let mut source: Value = serde_json::from_str(ORDERS).unwrap();
    let mut copied = source["projects"][0]["factories"][0].clone();
    copied["id"] = json!(3);
    copied["external_inputs"][0]["penalty"] = json!(91);
    source["projects"][0]["factories"]
        .as_array_mut()
        .unwrap()
        .push(copied);
    let raw = source.to_string();
    let query = r#"{"scope":3}"#;
    let doc = games.open("factorio", input(&raw), query).unwrap();
    let answer = doc.run(None, None, "{}").unwrap().result;
    assert!((answer["result"]["status"]["cost"].as_f64().unwrap() - 182.).abs() < 1e-6);
    // Number 3 is already a target, and both tables contain the same row
    // numbers. Neither reuse makes the requested factory ambiguous.
    assert_eq!(answer["scope"], 3);
    assert!(
        !doc.read::<factorio::Project>()
            .unwrap()
            .notices()
            .iter()
            .any(|n| n.code == "remapped-scope" || n.code == "remapped-duplicate-id")
    );
    for bad in [
        "{}",
        r#"{"scope":3,"scope":2}"#,
        r#"{"scope":{"factory":3}}"#,
        r#"{"project":1,"factory":3}"#,
    ] {
        assert!(games.open("factorio", input(&raw), bad).is_err());
    }
    source["projects"][0]["context_id"] = json!("different-catalog");
    assert!(
        games
            .open("factorio", input(&source.to_string()), query)
            .is_err()
    );
    let missing = Source {
        document: ORDERS,
        data: None,
    };
    assert!(games.open("factorio", missing, LOCAL).is_err());
    assert!(games.open("foundry", input(ORDERS), "{}").is_err());
}

#[test]
fn exposed_commands_and_internal_capabilities_are_distinct() {
    let games = bundled();
    let ds = games.descriptors();
    let factorio = ds.iter().find(|g| g.id == "factorio").unwrap();
    let schema = &factorio.document.as_ref().unwrap().selection_schema;
    assert!(schema.pointer("/properties/scope").is_some());
    let service = |id: &str| factorio.capabilities.iter().find(|s| s.id == id).unwrap();
    assert!(service("recommend").input_schema.is_some());
    assert!(service("candidates").input_schema.is_none());
    let doc = games.open("factorio", input(ORDERS), LOCAL).unwrap();
    let view = doc.read::<factorio::Project>().unwrap();
    let rev = view.runtime().state().revision();
    let detail = doc.run(Some("browse"), None, purchases::LOOKUP).unwrap();
    assert_eq!(detail.result["result"]["stack_size"], 100.0);
    let flow = json!({"resource":{"flow":DualVar::item("se-arcosphere".into())}}).to_string();
    let recommended = doc.run(Some("recommend"), Some("catalog"), &flow).unwrap();
    assert_eq!(recommended.provider.as_deref(), Some("catalog"));
    assert!(recommended.result["result"]["entries"].is_array());
    for (capability, provider, arg) in [
        (Some("candidates"), None, "{}"),
        (Some("browse"), Some("missing"), "{}"),
        (None, Some("catalog"), "{}"),
        (None, None, r#"{"target":0}"#),
        (
            Some("browse"),
            None,
            r#"{"kind":"item","name":"bad","name":"se-arcosphere"}"#,
        ),
    ] {
        assert!(doc.run(capability, provider, arg).is_err());
    }
    assert_eq!(view.runtime().state().revision(), rev);
}

#[cfg(feature = "highs")]
#[test]
fn one_native_session_compares_optimized_and_physical_planning_without_publishing() {
    let mut games = bundled();
    let source = input(ORDERS);
    for (selection, expected, purchases) in [(LOCAL, 14., 1), (ORBIT, 117., 3)] {
        let doc = games.open("factorio", source, selection).unwrap();
        let before = doc.run(None, None, "{}").unwrap().result;
        for provider in ["physical", "optimize"] {
            let result = doc.run(Some("plan"), Some(provider), "{}").unwrap();
            let cost = result.result["result"]["report"]["plan"]["objective"]
                .as_f64()
                .unwrap();
            assert!((cost - expected).abs() < 1e-6, "{result:?}");
            let plan = &result.result["result"]["report"]["plan"];
            let method = if provider == "optimize" {
                "column-generation"
            } else {
                "enumerated"
            };
            assert_eq!(plan["method"]["kind"], method);
            assert_eq!(plan["model"]["columns"]["nonzero"], purchases);
            assert_eq!(plan["candidates_used"], 0);
            if purchases == 1 {
                assert_eq!(plan["candidates"], 0);
                assert_eq!(plan["model"]["columns"]["total"], 1);
            }
            assert_eq!(result.provider.as_deref(), Some(provider));
        }
        assert_eq!(doc.run(None, None, "{}").unwrap().result, before);
    }
    let doc = games.open("factorio", source, LOCAL).unwrap();
    games = select_providers(games, "factorio/plan=-").unwrap();
    let request = Request {
        game: "factorio".into(),
        capability: Some("plan".into()),
        provider: None,
        input: None,
        selection: None,
    };
    let denied = games.execute(input("malformed"), &request).unwrap_err();
    assert!(denied.contains("已禁用"), "{denied}");
    assert!(doc.run(Some("plan"), None, "{}").is_ok());
}

#[test]
fn service_import_passes_follow_availability_and_are_pinned_to_the_open_document() {
    use ecs_app::order::Node;
    use metatorio_data::store::{Annotation, CatalogBuilder};
    use metatorio_factorio_host::app::FactorioEditor;
    use metatorio_games::{Capability, Operation, Preference, Provider, Service};
    use std::path::Path;
    use std::sync::Arc;

    struct Receipt(u32);
    impl Annotation for Receipt {}
    struct Audit(u32);
    impl metatorio_factorio_catalog::CatalogPass for Audit {
        fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
            builder.attach_resource(Receipt(self.0))
        }
    }
    impl Capability for Audit {
        const GAME: &'static str = metatorio_factorio_catalog::ID;
        const ID: &'static str = "audit";
        type Provider = bool;
    }
    impl Operation<factorio::Project> for Audit {
        type Input = metatorio_games::Empty;
        fn invoke<'a>(
            doc: &'a factorio::Project,
            check: metatorio_games::Selected<'a, Self>,
            _: Self::Input,
        ) -> Result<impl metatorio_games::Response + 'a, String> {
            Ok(*check.provider && doc.store().resource::<Receipt>().is_some())
        }
    }
    let workspace_receipt = |games: &Games| {
        let plugins = metatorio_bundle::BUNDLED
            .with_games(games.clone(), std::iter::empty::<&Path>())
            .unwrap();
        let dump = Path::new(purchases::DIR).join("dump.json");
        let temp = tempfile::tempdir().unwrap();
        let host = FactorioEditor::with_extensions(plugins)
            .unwrap()
            .start_from_dump(temp.path(), &dump, None)
            .unwrap();
        host.try_read(|runtime| {
            let id = runtime.active_context().unwrap();
            let store = runtime.context_store_by_id(id).unwrap();
            store.resource::<Receipt>().map(|r| r.0)
        })
        .unwrap()
        .unwrap()
    };
    let rating = 17;
    let mut app = App::new().add(factorio::install_game);
    app.provide::<Service>(
        Service::command::<factorio::Project, Audit>("Audit", "Factory checks").prepare(
            move |slots| {
                slots.provide::<dyn metatorio_factorio_catalog::CatalogPass>(Node::new(
                    "receipt",
                    Box::new(Audit(rating)),
                ))
            },
        ),
    );
    let games = app.try_finish(Games::assemble).unwrap();
    let absent = |games: &Games| {
        let doc = games.open("factorio", input(ORDERS), LOCAL).unwrap();
        assert!(
            doc.read::<factorio::Project>()
                .unwrap()
                .store()
                .resource::<Receipt>()
                .is_none()
        );
        assert!(doc.run(Some("audit"), Some("first"), "{}").is_err());
        assert_eq!(workspace_receipt(games), None);
    };
    absent(&games);
    let mut implementations = App::new();
    for id in ["first", "second"] {
        implementations.provide::<Provider>(Provider::new::<Audit>(
            id,
            id,
            "Community",
            Arc::new(true),
        ));
    }
    let mut games = implementations
        .try_finish(|slots| games.extend(slots))
        .unwrap();
    let doc = games
        .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
        .unwrap();
    let receipt = doc
        .read::<factorio::Project>()
        .unwrap()
        .store()
        .resource::<Receipt>()
        .map(|r| r.0);
    assert_eq!(receipt, Some(rating));
    assert_eq!(workspace_receipt(&games), receipt);
    games
        .set_preference(
            metatorio_factorio_catalog::ID,
            "audit",
            Preference::Disabled,
        )
        .unwrap();
    absent(&games);
    assert!(doc.run(Some("audit"), None, "{}").is_err());
    for id in ["first", "second"] {
        assert_eq!(doc.run(Some("audit"), Some(id), "{}").unwrap().result, true);
    }
}

#[test]
fn community_recommendations_import_recipe_notes_without_replacing_the_service() {
    use ecs_app::order::Node;
    use metatorio_data::store::{Annotation, CatalogBuilder, PrototypeGroup};
    use metatorio_factorio_recommend::suggest_for_flow;
    use metatorio_games::{Preference, Provider, Session};
    use metatorio_runtime::suggestion::Recommendations;
    use std::sync::Arc;

    struct Note(Result<String, String>);
    impl Annotation for Note {}
    struct RecipeGuide(String);
    impl metatorio_factorio_catalog::CatalogPass for RecipeGuide {
        fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
            let Some(recipe) = builder.catalog().get(PrototypeGroup::Recipe, &self.0) else {
                return Ok(());
            };
            let Some(note) = builder.source()["recipe"][self.0.as_str()].get("operator_note")
            else {
                return Ok(());
            };
            // A bad optional note concerns this recommendation alone. A duplicate
            // component is instead a structural error and must reject the import.
            let value = note
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{}.operator_note must be text", self.0));
            builder.attach(recipe.id(), Note(value))
        }
    }

    let mut app = App::new()
        .add(factorio::install)
        .add(metatorio_factorio::install_recommend);
    let recipe = "smelt".to_owned();
    app.provide::<Provider>(
        Provider::new::<Recommendations>(
            "community",
            "Community",
            "Add operator notes to the catalog suggestions",
            Arc::new(|source, flow, emit| {
                let store = source.store;
                // An invalid note rejects the entire answer, including rows
                // already emitted by this provider.
                for mut row in suggest_for_flow(store, flow) {
                    if let Some(id) = row.preset.fields.iter().find_map(|field| match field {
                        metatorio_factorio_catalog::preset::MechanicAction::Select(
                            SelectionEdit::Recipe(id),
                        ) => Some(id),
                        _ => None,
                    }) && let Some(recipe) = store.get(PrototypeGroup::Recipe, &id.id)
                        && let Some(note) = recipe.component::<Note>()
                    {
                        let text = note.0.clone()?;
                        row.note = Some(match row.note.take() {
                            Some(original) => format!("{original}\n{text}"),
                            None => text,
                        });
                    }
                    emit.push(row);
                }
                Ok(())
            }),
        )
        .prepare(move |slots| {
            slots.provide::<dyn metatorio_factorio_catalog::CatalogPass>(Node::new(
                "community.notes",
                Box::new(RecipeGuide(recipe.clone())),
            ))
        }),
    );
    let mut games = app.try_finish(Games::assemble).unwrap();
    let open = |games: &Games, note: Value| {
        let mut data: Value = serde_json::from_str(include_str!(
            "../../../example/extensions/line-exchange/dump.json"
        ))
        .unwrap();
        data["recipe"]["smelt"]["operator_note"] = note;
        let raw = serde_json::to_vec(&data).unwrap();
        let source = Source {
            document: include_str!("../../../example/extensions/line-exchange/factory.metatorio"),
            data: Some(&raw),
        };
        games.open("factorio", source, "{}").unwrap()
    };
    let flow = json!({"resource":{"flow":DualVar::item("iron-plate".into())}}).to_string();
    let note = |doc: &Session, provider: Option<&str>| {
        let reply = doc.run(Some("recommend"), provider, &flow).unwrap();
        let first = &reply.result["result"]["entries"][0]["suggestion"];
        assert_eq!(first["name"], "smelt");
        first["note"].clone()
    };
    let explicit = open(&games, json!("night shift"));
    assert!(note(&explicit, None).is_null());
    assert_eq!(note(&explicit, Some("community")), "night shift");

    let malformed = open(&games, json!(42));
    assert!(note(&malformed, None).is_null());
    assert_eq!(
        malformed.run(None, None, "{}").unwrap().result["result"]["status"]["status"],
        "solved"
    );
    let error = malformed
        .run(Some("recommend"), Some("community"), &flow)
        .unwrap_err();
    assert!(error.contains("smelt.operator_note"), "{error}");

    games
        .set_preference(
            "factorio",
            "recommend",
            Preference::Provider("community".into()),
        )
        .unwrap();
    let preferred = open(&games, json!("day shift"));
    assert_eq!(note(&preferred, None), "day shift");
    assert!(note(&preferred, Some("catalog")).is_null());

    games
        .set_preference("factorio", "recommend", Preference::Disabled)
        .unwrap();
    let disabled = open(&games, json!("off"));
    let recipe = disabled
        .read::<factorio::Project>()
        .unwrap()
        .store()
        .get(PrototypeGroup::Recipe, "smelt")
        .unwrap();
    assert!(recipe.component::<Note>().is_none());
    assert!(
        disabled
            .run(Some("recommend"), Some("community"), &flow)
            .is_err()
    );
    assert_eq!(note(&explicit, Some("community")), "night shift");
}

#[cfg(feature = "highs")]
#[test]
fn absent_candidates_do_not_waive_the_demand_or_forbid_zero_demand() {
    let games = bundled();
    let mut source: Value = serde_json::from_str(ORDERS).unwrap();
    for demand in [1., 0.] {
        for kind in ["factories", "universes"] {
            let scope = &mut source["projects"][0][kind][0];
            scope["external_inputs"] = json!([]);
            for target in scope["targets"].as_array_mut().unwrap() {
                target["amount"] = json!(demand);
            }
        }
        let raw = source.to_string();
        for selection in [LOCAL, ORBIT] {
            let doc = games.open("factorio", input(&raw), selection).unwrap();
            for provider in ["physical", "optimize"] {
                let result = doc.run(Some("plan"), Some(provider), "{}");
                if demand == 0. {
                    let report = result.unwrap().result;
                    assert_eq!(report["result"]["report"]["plan"]["objective"], 0.);
                    assert_eq!(report["result"]["mechanics"], json!([]));
                } else {
                    let reason = result.unwrap_err();
                    assert!(
                        reason.contains("供给")
                            || reason.contains("不可行")
                            || reason.contains("无可行解"),
                        "{reason}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_native_import_cannot_accidentally_register_a_workspace_tool() {
    use metatorio_activity_io::loaders;
    use metatorio_extensions::Extensions;
    use metatorio_games::{Capability, Provider, Service};
    use metatorio_runtime::analysis::inspection::{Findings, Inspector, PointViewV1};
    use std::{path::Path, sync::Arc};

    struct Misplaced;
    impl Capability for Misplaced {
        const GAME: &'static str = metatorio_factorio_catalog::ID;
        const ID: &'static str = "mistake";
        type Provider = ();
    }
    impl Inspector for Misplaced {
        fn inspect(&self, _: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
            Ok(None)
        }
    }
    let app = || {
        let mut app = App::new().add(factorio::install_game);
        app.provide::<Service>(Service::new::<Misplaced>("Check", "Diagnostic"));
        app.provide::<Provider>(
            Provider::new::<Misplaced>("unexpected", "Unexpected", "Wrong slot", Arc::new(()))
                .preferred()
                .prepare(|imports| {
                    imports.provide::<dyn Inspector>(ecs_app::order::Node::new(
                        "unexpected",
                        Box::new(Misplaced),
                    ))
                }),
        );
        app
    };
    let games = app().try_finish(Games::assemble).unwrap();
    let error = games
        .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
        .err()
        .unwrap();
    assert!(error.contains("Inspector"), "{error}");
    for assembly in [
        metatorio_bundle::BUNDLED.with_games(games, std::iter::empty::<&Path>()),
        Extensions::assemble(app().add(loaders::install)),
    ] {
        assert_eq!(assembly.err().as_deref(), Some(error.as_str()));
    }
}

#[test]
fn native_embedded_and_offline_projects_share_service_fields_without_an_inspector() {
    use metatorio_factorio_project::{
        AppMessage, ProjectImport,
        message::InspectionAction,
        settings::{Definition, InspectionRegistry, SettingField, SettingImpact},
    };
    use metatorio_games::{Capability, Editable, Preference, Provider, Service, Writable};
    use std::{path::Path, sync::Arc};

    struct Batch;
    const FIELD: &str = "tool.batch@1";
    impl SettingField for Batch {
        type Value = u64;
        const DEFINITION: Definition<u64> =
            Definition::new(FIELD, "Batch", SettingImpact::Display, || 42);
    }
    impl Capability for Batch {
        const GAME: &'static str = metatorio_factorio_catalog::ID;
        const ID: &'static str = "batch";
        type Provider = ();
    }
    let mut app = App::new().add(factorio::install_game);
    app.provide::<Service>(
        Service::new::<Batch>("Batch", "Inspect batches")
            .prepare(InspectionRegistry::declare::<Batch>),
    );
    app.provide::<Provider>(
        Provider::new::<Batch>("one", "One", "One line", Arc::new(())).preferred(),
    );
    let mut games = app.try_finish(Games::assemble).unwrap();

    let groups = metatorio_bundle::BUNDLED
        .with_games(games.clone(), std::iter::empty::<&Path>())
        .unwrap();
    let reader = groups.inspections.project_loader();
    assert!(
        reader
            .settings()
            .controls()
            .iter()
            .any(|c| c.field == FIELD)
    );
    let batch = |p: &factorio::Project| {
        *p.runtime()
            .state()
            .read_scope(p.id(), p.scope())
            .unwrap()
            .setting::<Batch>()
            .unwrap()
    };
    let doc = games
        .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
        .unwrap();
    let original = doc.read::<factorio::Project>().unwrap();
    assert_eq!(batch(original), 42);
    let id = 9_007_199_254_740_993_u64;
    let edited = original
        .propose(|draft| {
            draft
                .dispatch(AppMessage::Inspection {
                    project: original.id(),
                    target: Some(original.scope()),
                    field: FIELD.into(),
                    action: InspectionAction::Set {
                        json: id.to_string(),
                    },
                })
                .map_err(|e| e.to_string())?;
            assert_eq!(*draft.read().setting::<Batch>().unwrap(), id);
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert_eq!(batch(original), 42);
    let saved = edited.save().unwrap();
    games
        .set_preference(
            metatorio_factorio_catalog::ID,
            Batch::ID,
            Preference::Disabled,
        )
        .unwrap();
    let opaque = games
        .open(metatorio_factorio_catalog::ID, input(&saved), LOCAL)
        .unwrap();
    let offline = opaque.read::<factorio::Project>().unwrap();
    assert!(
        offline
            .runtime()
            .state()
            .read_scope(offline.id(), offline.scope())
            .unwrap()
            .setting::<Batch>()
            .is_err()
    );
    let resaved = opaque.save().unwrap().document;
    // The earlier loader is pinned to the installation and derives the
    // context ID and catalog from the same bytes on this path too.
    let project = reader
        .open(
            ProjectImport::parse(&resaved).unwrap(),
            DATA,
            serde_json::from_str(LOCAL).unwrap(),
        )
        .unwrap();
    assert_eq!(batch(&project), id);
    assert_eq!(project.context_id(), original.context_id());
    assert_eq!(
        project.context_id(),
        metatorio_data::profile::context_id(DATA)
    );

    let mut repeat = App::new().add(factorio::install_game);
    repeat.provide::<Service>(
        Service::new::<Batch>("Batch", "Inspect batches")
            .prepare(InspectionRegistry::declare::<Batch>),
    );
    repeat.provide::<Provider>(
        Provider::new::<Batch>("two", "Two", "Two lines", Arc::new(()))
            .prepare(InspectionRegistry::declare::<Batch>),
    );
    let duplicate = repeat.try_finish(Games::assemble).unwrap();
    assert!(
        duplicate
            .open(metatorio_factorio_catalog::ID, input(ORDERS), LOCAL)
            .is_err()
    );
    assert!(
        metatorio_bundle::BUNDLED
            .with_games(duplicate, std::iter::empty::<&Path>())
            .is_err()
    );
}
