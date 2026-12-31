//! Exercise the same document, provider selection and JSON transport as
//! an external host. No desktop, auto-plan, file writer or background jobs.
use ecs_app::App;
use metatorio_games::{Games, Preference, Provider, Session, Source};
use metatorio_runtime::factorio::{self, Parameter, Parameters, Project};
use serde_json::{Value, json};
use std::sync::Arc;

const ORDERS: &str = include_str!("../../../example/extensions/purchases/sample.metatorio");
const DATA: &[u8] = include_bytes!("../../../example/extensions/purchases/dump.json");
const FACTORY: &str = "project/1/factory/2";
const UNIVERSE: &str = "project/1/universe/5";
const ORBIT: &str = r#"{"scope":{"universe":5}}"#;

fn open(games: &Games, document: &str, selection: &str) -> Session {
    let input = Source {
        document,
        data: Some(DATA),
    };
    games.open("factorio", input, selection).unwrap()
}

fn properties(session: &Session) -> Value {
    let schema = session.run(Some("parameters"), None, "{}").unwrap().result;
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    schema["properties"].clone()
}

fn native(session: &Session) -> &Project {
    session.read::<Project>().unwrap()
}

fn assert_cost(session: &Session, expected: f64) {
    let solved = session.run(None, None, "{}").unwrap().result;
    let cost = solved["result"]["status"]["cost"].as_f64().unwrap();
    assert!((cost - expected).abs() < 1e-6, "{solved}");
}

#[test]
fn both_scopes_share_one_atomic_form_and_keep_the_original_catalog() {
    let games = factorio::bundled();
    let mut legacy: Value = serde_json::from_str(ORDERS).unwrap();
    legacy["schema_version"] = json!(2);
    let legacy = legacy.to_string();
    for (selection, prefix, target, input, expected) in [
        ("{}", FACTORY, 3, 4, 20.0_f64),
        (ORBIT, UNIVERSE, 6, 9, 123.0_f64),
    ] {
        let source = open(&games, &legacy, selection);
        let original = source.save().unwrap();
        assert_eq!(native(&source).notices().len(), 1);
        assert_eq!(native(&source).notices()[0].code, "format-upgrade");
        assert_eq!(original.warnings, source.warnings());
        assert_eq!(original.warnings.len(), 1);
        assert!(original.warnings[0].contains("[format-upgrade]"));
        assert_eq!(
            serde_json::from_str::<Value>(&original.document).unwrap()["schema_version"],
            json!({"game":"factorio","requires":[]})
        );
        let old = native(&source).runtime().state().read_snapshot();
        let amount = format!("{prefix}/target/{target}/amount");
        let price = format!("{prefix}/external-input/{input}/penalty");
        let initial = properties(&source);
        assert_eq!(initial[&amount]["default"], "2");
        assert_eq!(initial[&price]["default"], "7");
        if prefix == UNIVERSE {
            let title = |k: &str| initial[k]["title"].as_str().unwrap();
            assert!(title(&amount).contains("space"));
            assert!(title(&format!("{prefix}/target/7/amount")).contains("nauvis"));
            assert!(title(&format!("{prefix}/target/8/amount")).contains("rare"));
        }
        let noop = json!({(&amount): "2.00", (&price): "7e0"});
        assert!(
            source
                .edited("parameters", None, &noop.to_string())
                .unwrap()
                .is_none()
        );

        // The target command succeeds first; the reducer rejects the price.
        let bad = json!({(&amount): "4", (&price): "-1"});
        let err = source
            .edited("parameters", None, &bad.to_string())
            .err()
            .unwrap();
        assert!(err.contains(&price), "{err}");
        assert!(old.is_current(native(&source).runtime().state()));
        let change = json!({(&amount): "4", (&price): "5"});
        let next = source
            .edited("parameters", None, &change.to_string())
            .unwrap()
            .unwrap();
        assert!(std::ptr::eq(native(&source).store(), native(&next).store()));
        let state = native(&next).runtime().state();
        assert!(!old.is_current(state));
        assert!(!state.history_status().can_undo);
        assert_eq!(source.save().unwrap().document, original.document);
        let after = properties(&next);
        assert_eq!(after[&amount]["default"], "4");
        assert_eq!(after[&price]["default"], "5");
        let saved = next.save().unwrap();
        assert_eq!(saved.warnings, original.warnings);
        let reopened = open(&games, &saved.document, &saved.selection);
        assert!(reopened.warnings().is_empty());
        assert!(reopened.save().unwrap().warnings.is_empty());
        assert_eq!(properties(&reopened), after);
        assert_cost(&reopened, expected);
    }
}

#[test]
fn redistributing_a_target_keeps_the_same_lp_but_changes_the_document() {
    let games = factorio::bundled();
    let mut file: Value = serde_json::from_str(ORDERS).unwrap();
    let targets = file["projects"][0]["factories"][0]["targets"]
        .as_array_mut()
        .unwrap();
    let mut extra = targets[0].clone();
    extra["id"] = json!(20);
    extra["amount"] = json!(3);
    targets.push(extra);
    let before = open(&games, &file.to_string(), "{}");
    let swap = r#"{
        "project/1/factory/2/target/3/amount":"3",
        "project/1/factory/2/target/20/amount":"2"
    }"#;
    let after = before.edited("parameters", None, swap).unwrap().unwrap();
    let copy = after.save().unwrap();
    let reopened = open(&games, &copy.document, &copy.selection);
    let fields = properties(&reopened);
    assert_eq!(
        fields["project/1/factory/2/target/3/amount"]["default"],
        "3"
    );
    assert_eq!(
        fields["project/1/factory/2/target/20/amount"]["default"],
        "2"
    );
    for session in [&before, &reopened] {
        assert_cost(session, 35.);
    }
}

#[test]
fn field_identity_and_numeric_syntax_are_checked_even_without_a_form_read() {
    let games = factorio::bundled();
    let mut file: Value = serde_json::from_str(ORDERS).unwrap();
    let peer = &mut file["projects"][0]["universes"][0];
    peer["id"] = json!(2);
    peer["targets"][0]["id"] = json!(3);
    let input = file.to_string();
    let source = open(&games, &input, "{}");
    let peer = open(&games, &input, r#"{"scope":{"universe":2}}"#);
    let repaired = peer.save().unwrap().selection;
    let original = source.save().unwrap().document;
    let key = "project/1/factory/2/target/3/amount";
    let strict = "project/1/factory/2/strict-sink";
    for invalid in [
        json!({(key): "3", "project/1/universe/2/target/3/amount": "5"}),
        json!({(key): "3", "project/1/factory/2/target/03/amount": "5"}),
        json!({"project/+1/factory/2/target/3/amount": "5"}),
        json!({"project/2/factory/2/target/3/amount": "3"}),
        json!({"project/1/factory/2/external-input/3/penalty": "3"}),
        json!({(key): "NaN"}),
        json!({(key): "1e-900"}),
        json!({(key): 4}),
        json!({(strict): "true"}),
        json!({(key): null}),
    ] {
        assert!(
            source
                .edited("parameters", None, &invalid.to_string())
                .is_err(),
            "{invalid}"
        );
    }
    let duplicate = format!(r#"{{"{key}":"1","{key}":"1"}}"#);
    assert!(source.edited("parameters", None, &duplicate).is_err());
    assert_eq!(source.save().unwrap().document, original);
    let before = properties(&source);
    let toggle = !before[strict]["default"].as_bool().unwrap();
    let edit = json!({(strict): toggle, (key): "-2"});
    let after = source
        .edited("parameters", None, &edit.to_string())
        .unwrap()
        .unwrap();
    assert_eq!(properties(&after)[strict]["default"], toggle);
    assert_eq!(properties(&after)[key]["default"], "-2");
    let saved = after.save().unwrap();
    let peer = open(&games, &saved.document, &repaired);
    assert_cost(&peer, 2. * 7. + 6. * 0.5 + 100.);
}

#[test]
fn the_writer_keeps_offline_projects_and_surfaces_their_price_repairs() {
    let games = factorio::bundled();
    let mut file: Value = serde_json::from_str(ORDERS).unwrap();
    file["schema_version"] = json!({"game":"factorio","requires":["extension-records"]});
    file["projects"][0]["id"] = json!(u64::MAX);
    file["projects"][0]["factories"][0]["id"] = json!(u64::MAX - 1);
    let duplicate = json!({"id":54, "flow":"Electricity", "penalty":17});
    file["projects"].as_array_mut().unwrap().push(json!({
        "id":50, "name":"另一组原型", "context_id":"offline",
        "inspection_settings":{"example.float@1":"9007199254740993"},
        "factories":[{"id":51, "name":"离线工厂", "external_inputs":[
            {"id":53,"flow":"Electricity","penalty":9}, duplicate
        ]}]
    }));
    let pick = json!({"project":u64::MAX, "scope":{"factory":u64::MAX-1}});
    let source = open(&games, &file.to_string(), &pick.to_string());
    let saved = source.save().unwrap();
    assert_eq!(source.warnings(), saved.warnings);
    assert_eq!(
        source.run(Some("parameters"), None, "{}").unwrap().warnings,
        saved.warnings
    );
    let selection: Value = serde_json::from_str(&saved.selection).unwrap();
    assert_ne!(selection["project"], pick["project"]);
    assert_ne!(selection["scope"], pick["scope"]);
    assert!(saved.warnings.iter().any(|w| w.contains("remapped-scope")));
    assert!(
        saved
            .warnings
            .iter()
            .any(|w| w.contains("#50") && w.contains("merged-external-price"))
    );
    let key = format!(
        "project/{}/factory/{}/target/3/amount",
        selection["project"], selection["scope"]["factory"]
    );
    let changed = source
        .edited("parameters", None, &json!({(&key):"3"}).to_string())
        .unwrap()
        .unwrap();
    let copy = changed.save().unwrap();
    assert_eq!(saved.warnings, copy.warnings);
    let exported: Value = serde_json::from_str(&copy.document).unwrap();
    assert_eq!(
        exported["schema_version"],
        json!({"game":"factorio","requires":["extension-records"]})
    );
    let projects = exported["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["universes"][0]["targets"][0]["amount"], 2.);
    assert_eq!(projects[1]["context_id"], "offline");
    assert_eq!(
        projects[1]["inspection_settings"]["example.float@1"],
        "9007199254740993"
    );
    let inputs = projects[1]["factories"][0]["external_inputs"]
        .as_array()
        .unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0]["id"], 53);
    assert_eq!(inputs[0]["penalty"], 17.);
    let reopened = open(&games, &copy.document, &copy.selection);
    assert_eq!(properties(&reopened)[key]["default"], "3");
    assert!(reopened.save().unwrap().warnings.is_empty());
}

#[test]
fn a_host_can_replace_disable_or_omit_the_editor_without_losing_the_writer() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let games = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let plain = open(&games, ORDERS, "{}");
    assert!(plain.save().is_ok());
    assert!(plain.edited("parameters", None, "{}").is_err());
    let mut app = App::new().add(factorio::install);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    app.provide::<Provider>(Provider::new::<Parameters>(
        "quotes",
        "报价",
        "仅编辑外供",
        Arc::new(move |p| {
            observed.fetch_add(1, Ordering::Relaxed);
            matches!(p, Parameter::ExternalInput(..)).then(|| p.title())
        }),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(
            "factorio",
            "parameters",
            Preference::Provider("quotes".into()),
        )
        .unwrap();
    let quotes = open(&games, ORDERS, "{}");
    let fields = properties(&quotes);
    assert_eq!(
        fields["project/1/factory/2/external-input/4/penalty"]["default"],
        "7"
    );
    assert!(fields.get("project/1/factory/2/target/3/amount").is_none());
    let target = r#"{"project/1/factory/2/target/3/amount":"4"}"#;
    let price = r#"{"project/1/factory/2/external-input/4/penalty":"0"}"#;
    assert!(quotes.edited("parameters", None, target).is_err());
    assert!(quotes.edited("parameters", None, price).unwrap().is_some());

    // A direct quote for the last input checks just that field.
    // Other sites and qualities keep their prices.
    let orbit = open(&games, ORDERS, ORBIT);
    calls.store(0, Ordering::Relaxed);
    let changed = orbit
        .edited(
            "parameters",
            None,
            r#"{"project/1/universe/5/external-input/11/penalty":"8"}"#,
        )
        .unwrap()
        .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let saved = changed.save().unwrap();
    let reopened = open(&games, &saved.document, &saved.selection);
    assert_cost(&reopened, 2. * 7. + 6. * 0.5 + 8.);
    games
        .set_preference("factorio", "parameters", Preference::Disabled)
        .unwrap();
    let blocked = open(&games, ORDERS, "{}");
    assert!(blocked.save().is_ok());
    assert!(blocked.run(Some("parameters"), None, "{}").is_err());
    assert!(
        blocked
            .edited("parameters", Some("standard"), target)
            .is_err()
    );
    assert!(
        quotes
            .edited("parameters", Some("standard"), target)
            .unwrap()
            .is_some()
    );
}

// This capability lives outside metatorio-runtime. It neither re-parses the
// project nor needs the built-in parameters service or a workspace.
mod shifts {
    use super::*;
    use metatorio_games::{Capability, Editable, Editor, Service};
    use metatorio_runtime::{
        AppMessage, FactoryAction, ProjectId, RuntimeError, ScopeAction, TableAction, TargetAction,
        UniverseAction, analysis::AnalysisScope,
    };

    struct Shift;
    impl Capability for Shift {
        const GAME: &'static str = factorio::ID;
        const ID: &'static str = "shift";
        type Provider = dyn Fn(f64) -> f64 + Send + Sync;
    }
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct Change {
        name: String,
        batches: f64,
    }
    impl Editor for Shift {
        type Document = Project;
        type Change = Change;
        fn edit(
            source: &Project,
            draft: &mut factorio::ScopeDraft<'_>,
            rate: metatorio_games::Selected<'_, Self>,
            change: Change,
        ) -> Result<(), String> {
            let project = source.id();
            let scope = source.scope();
            draft
                .dispatch(AppMessage::edit(
                    project,
                    scope,
                    ScopeAction::SetName {
                        name: change.name.clone(),
                    },
                ))
                .map_err(|e| e.to_string())?;
            // Even after a successful first edit a later failure rolls
            // back the whole proposal.
            if draft.read().name() != change.name {
                return Err("unexpected pending name".into());
            }
            let target = draft.read().target_id(0).ok_or("no order")?;
            let amount = (rate.provider)(change.batches);
            let action =
                match scope {
                    AnalysisScope::Factory(factory) => AppMessage::Factory {
                        project,
                        factory,
                        action: FactoryAction::Table(TableAction::Target(
                            TargetAction::SetAmount { target, amount },
                        )),
                    },
                    AnalysisScope::Universe(universe) => AppMessage::Universe {
                        project,
                        universe,
                        action: UniverseAction::Table(TableAction::Target(
                            TargetAction::SetAmount { target, amount },
                        )),
                    },
                };
            draft.dispatch(action).map_err(|e| e.to_string())?;
            Ok(())
        }
    }

    fn installation() -> Games {
        let mut app = App::new().add(factorio::install_game);
        app.provide::<Service>(Service::editor::<Shift>(
            "班次",
            "把一个班次的首个订单折算为每秒的目标",
        ));
        app.provide::<Provider>(
            Provider::new::<Shift>(
                "hour",
                "小时",
                "每小时一个班次",
                Arc::new(|batches| batches / 3600.),
            )
            .preferred(),
        );
        app.try_finish(Games::assemble).unwrap()
    }

    #[test]
    fn an_external_editor_keeps_the_catalog_and_uses_the_selected_world() {
        let games = installation();
        for (selection, table, peer) in [
            ("{}", "factories", "universes"),
            (ORBIT, "universes", "factories"),
        ] {
            let source = open(&games, ORDERS, selection);
            let before = source.save().unwrap().document;
            let state = native(&source).runtime().state().checkpoint();
            let edit = r#"{"name":"shift A","batches":14400}"#;
            let next = source.edited("shift", None, edit).unwrap().unwrap();
            assert_eq!(native(&source).runtime().state().checkpoint(), state);
            assert!(std::ptr::eq(native(&source).store(), native(&next).store()));
            assert_eq!(source.save().unwrap().document, before);
            assert!(next.edited("shift", None, edit).unwrap().is_none());
            let saved = next.save().unwrap();
            let reopened = open(&games, &saved.document, &saved.selection);
            let file: Value = serde_json::from_str(&reopened.save().unwrap().document).unwrap();
            let p = &file["projects"][0];
            assert_eq!(p[table][0]["name"], "shift A");
            assert_eq!(p[table][0]["targets"][0]["amount"], 4.);
            let original: Value = serde_json::from_str(&before).unwrap();
            assert_eq!(p[peer], original["projects"][0][peer]);
            let expected = if peer == "universes" { 28. } else { 131. };
            let answer = reopened.run(None, None, "{}").unwrap().result;
            assert_eq!(answer["result"]["status"]["cost"].as_f64(), Some(expected));
        }
    }

    #[test]
    fn a_late_or_ignored_failure_cannot_publish_a_partial_proposal() {
        use metatorio_runtime::{
            ApplicationAction, CleanupAction, HistoryAction, ProjectAction, SettingAction,
            SolveAction, TargetId, TimeScale, UniverseId, settings::fields,
        };
        let games = installation();
        let source = open(&games, ORDERS, "{}");
        let doc = native(&source);
        let (project, scope) = (doc.id(), doc.scope());
        let before = doc.runtime().state().checkpoint();
        let rename = |p, s| {
            AppMessage::edit(
                p,
                s,
                ScopeAction::SetName {
                    name: "pending".into(),
                },
            )
        };
        let AnalysisScope::Factory(factory) = scope else {
            panic!()
        };
        let missing = AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Table(TableAction::Target(TargetAction::Remove {
                target: TargetId(404),
            })),
        };
        let setting = |target| AppMessage::Settings {
            project,
            target,
            action: SettingAction::replace::<fields::TimeScale>(TimeScale::Hours),
        };
        for bad in [
            missing.clone(),
            setting(None),
            setting(Some(AnalysisScope::Universe(UniverseId(factory.0)))),
            setting(Some(AnalysisScope::Universe(UniverseId(5)))),
            rename(ProjectId(901), scope),
            rename(project, AnalysisScope::Universe(UniverseId(factory.0))),
            rename(project, AnalysisScope::Universe(UniverseId(5))),
            AppMessage::History(HistoryAction::Undo),
            AppMessage::Project {
                project,
                action: ProjectAction::RemoveScope { target: scope },
            },
            AppMessage::Application(ApplicationAction::SaveProject { project }),
            AppMessage::edit(project, scope, ScopeAction::Solve(SolveAction::Recompute)),
            AppMessage::edit(
                project,
                scope,
                ScopeAction::Cleanup(CleanupAction::RemoveUnused),
            ),
        ] {
            let result = doc.propose(|draft| {
                draft.dispatch(rename(project, scope)).unwrap();
                draft.dispatch(setting(Some(scope))).unwrap();
                assert_eq!(
                    draft.read().setting::<fields::TimeScale>().unwrap(),
                    &TimeScale::Hours
                );
                let e = draft.dispatch(bad.clone()).unwrap_err();
                if bad == missing {
                    assert_eq!(e, RuntimeError::TargetNotFound(TargetId(404)));
                }
                assert!(draft.dispatch(rename(project, scope)).is_err());
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(doc.runtime().state().checkpoint(), before);
        }
    }
}

#[test]
fn notes_belong_to_the_current_draft_and_scope_even_when_file_ids_are_equal() {
    use metatorio_games::Editable;
    use metatorio_runtime::{
        AppMessage, ScopeAction,
        analysis::AnalysisScope,
        state::{DisplayAnnotation, RowAnnotation, read::ReadSnapshot},
    };
    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
    struct Status(bool);
    impl DisplayAnnotation for Status {
        const KEY: &'static str = "demo.checked@1";
    }
    let text=json!({"projects":[{"id":1,
        "factories":[{"id":2,"mechanics":[{"id":3,"mechanic":{"type":"generator","temperature":165}}]}],
        "universes":[{"id":2,"mechanics":[{"id":3,"mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"a"}}}]}]
    }]}).to_string();
    let game = App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let document = open(&game, &text, "{}");
    let doc = native(&document);
    // IDs above are file identities. Import may remap them when they collide.
    let p = doc.id();
    let f = doc.scope();
    let u = AnalysisScope::Universe(
        doc.runtime()
            .state()
            .read_project(p)
            .unwrap()
            .universes()
            .next()
            .unwrap()
            .0,
    );
    let entity = |s: &ReadSnapshot, scope| s.scope(p, scope).unwrap().row_entity(0).unwrap();
    let source = doc.runtime().state().read_snapshot();
    let rename = || {
        AppMessage::edit(
            p,
            f,
            ScopeAction::SetName {
                name: "changed".into(),
            },
        )
    };
    let mark = |base: &ReadSnapshot| {
        Some(RowAnnotation {
            value: Status(true),
            links: vec![Some(entity(base, u))],
        })
    };
    // Old source, earlier draft snapshot, wrong owner in a fresh snapshot.
    for rejected in 0..3 {
        let result = doc.propose(|draft| {
            let initial = draft.snapshot();
            let fresh;
            let (base, scope) = match rejected {
                0 => (&source, f),
                1 => {
                    draft.dispatch(rename()).unwrap();
                    (&initial, f)
                }
                _ => {
                    draft.dispatch(rename()).unwrap();
                    fresh = draft.snapshot();
                    (&fresh, u)
                }
            };
            assert!(
                draft
                    .set_row_annotation(base, entity(base, scope), mark(base))
                    .is_err()
            );
            assert!(draft.dispatch(rename()).is_err());
            Ok(()) // An editor that swallowed an error cannot publish prior work.
        });
        assert!(result.is_err());
        assert!(source.is_current(doc.runtime().state()));
    }
    let apply = |draft: &mut factorio::ScopeDraft<'_>| {
        let base = draft.snapshot();
        draft
            .set_row_annotation(&base, entity(&base, f), mark(&base))
            .map_err(|e| e.to_string())
    };
    let updated = doc.propose(apply).unwrap().unwrap();
    let current = updated.runtime().state().read_snapshot();
    assert_eq!(
        current
            .row_annotation::<Status>(entity(&current, f))
            .unwrap(),
        mark(&current)
    );
    assert!(
        current
            .row_annotation::<Status>(entity(&current, u))
            .unwrap()
            .is_none()
    );
    assert!(
        source
            .row_annotation::<Status>(entity(&source, f))
            .unwrap()
            .is_none()
    );
    assert!(updated.propose(apply).unwrap().is_none());
}
