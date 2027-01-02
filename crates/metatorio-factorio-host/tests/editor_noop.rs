//! A third-party editor can dispatch several valid commands in one proposal.
//! History belongs to the final native document, not to the intermediate writes.
use ecs_app::App;
use metatorio_factorio_project::settings::{SettingField, fields};
use metatorio_factorio_project::{AppMessage, ScopeAction};
use metatorio_games::{Capability, Editor, Games, Provider, Selected, Service};
use metatorio_runtime::factorio::{self, Project, ScopeDraft};
use metatorio_workspace::{
    Companion, DocumentHost,
    GameDocumentEdit::{self, Apply, Redo, Undo},
    edit_game_document, open_game_document, save_game_document,
};
use serde_json::{Value, json};
use std::sync::Arc;

struct Batch;

impl Capability for Batch {
    const GAME: &'static str = metatorio_factorio_catalog::ID;
    const ID: &'static str = "batch";
    type Provider = ();
}

impl Editor<Project> for Batch {
    type Change = Vec<ScopeAction>;

    fn edit(
        doc: &Project,
        draft: &mut ScopeDraft<'_>,
        _: Selected<'_, Self>,
        actions: Self::Change,
    ) -> Result<(), String> {
        for action in actions {
            draft
                .dispatch(AppMessage::edit(doc.id(), doc.scope(), action))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn batch(actions: &[ScopeAction]) -> GameDocumentEdit {
    Apply {
        capability: Batch::ID.into(),
        provider: None,
        input: serde_json::to_string(actions).unwrap(),
    }
}

fn rename(name: &str) -> ScopeAction {
    ScopeAction::SetName { name: name.into() }
}

async fn saved(host: &DocumentHost, ticket: &str) -> Value {
    let saved = save_game_document(host, "save".into(), ticket.into())
        .await
        .unwrap();
    serde_json::from_str(&saved.document).unwrap()
}

async fn check(position: usize, id: u64) {
    let mut app = App::new();
    factorio::install_game(&mut app);
    app.provide::<Service>(Service::editor::<Project, Batch>(
        "Batch",
        "Apply a sequence of edits",
    ));
    app.provide::<Provider>(
        Provider::new::<Batch>("standard", "Standard", "Scope edits", Arc::new(())).preferred(),
    );
    let host = DocumentHost::new(app.try_finish(Games::assemble).unwrap());
    let a = open_game_document(
        &host,
        "open".into(),
        metatorio_factorio_catalog::ID.into(),
        json!({"schema_version":{"game":"factorio","requires":["ordered-scopes","unified-factories"]}, "projects":[{"id":1, "name":"Test",
            "scopes":[{"id":2,"name":"A"},
                      {"id":5,"name":"A","discover_sites":true}]
        }]})
        .to_string(),
        json!({"scope":id}).to_string(),
        |_| {
            Ok(Some(Companion {
                name: "dump.json".into(),
                bytes: include_bytes!("../../../example/extensions/purchases/dump.json").to_vec(),
            }))
        },
    )
    .await
    .unwrap()
    .unwrap();
    let original = saved(&host, &a.session).await;
    let edit =
        |ticket: &str, action| edit_game_document(&host, "batch".into(), ticket.into(), action);
    let c = edit(&a.session, batch(&[rename("C")])).await.unwrap();
    assert!(c.modified && c.undo.is_some() && c.redo.is_none());
    assert_ne!(c.session, a.session);
    let mut renamed = original.clone();
    renamed["projects"][0]["scopes"][position]["name"] = json!("C");
    assert_eq!(saved(&host, &c.session).await, renamed);

    let restored = edit(&c.session, Undo {}).await.unwrap();
    assert!(!restored.modified && restored.undo.is_none() && restored.redo.is_some());
    assert_ne!(restored.session, a.session);
    assert_ne!(restored.session, c.session);
    assert!(edit(&a.session, batch(&[rename("stale")])).await.is_err());

    let unchanged = edit(&restored.session, batch(&[rename("B"), rename("A")]))
        .await
        .unwrap();
    assert_eq!(saved(&host, &unchanged.session).await, original);
    assert_eq!(unchanged.session, restored.session);
    assert!(!unchanged.modified && unchanged.undo.is_none() && unchanged.redo.is_some());
    // Equal effective values can have different inheritance behaviour.
    let key = fields::TimeScale::KEY;
    let local = || ScopeAction::LocalizeSettings { fields: vec![key] };
    let inherited = edit(
        &restored.session,
        batch(&[local(), ScopeAction::InheritSettings { fields: vec![key] }]),
    )
    .await
    .unwrap();
    assert_eq!(inherited.session, restored.session);
    assert!(inherited.redo.is_some());
    let redone = edit(&restored.session, Redo {}).await.unwrap();
    assert_ne!(redone.session, c.session);
    assert_ne!(redone.session, restored.session);
    assert!(redone.modified && redone.undo.is_some() && redone.redo.is_none());
    assert_eq!(saved(&host, &redone.session).await, renamed);

    // The same title round trip with one other field changed is a single
    // real edit. It must replace the redo branch, even in an empty factory.
    let base = edit(&redone.session, Undo {}).await.unwrap();
    let changed = edit(
        &base.session,
        batch(&[
            rename("B"),
            ScopeAction::SetStrictSource { strict: true },
            rename("A"),
        ]),
    )
    .await
    .unwrap();
    assert_ne!(changed.session, base.session);
    assert!(changed.modified && changed.undo.is_some() && changed.redo.is_none());
    assert!(edit(&changed.session, Redo {}).await.is_err());
    let mut expected = original.clone();
    expected["projects"][0]["scopes"][position]["strict_source"] = json!(true);
    assert_eq!(saved(&host, &changed.session).await, expected);
    let undo = edit(&changed.session, Undo {}).await.unwrap();
    assert!(!undo.modified && undo.undo.is_none() && undo.redo.is_some());
    assert_eq!(saved(&host, &undo.session).await, original);
    let owned = edit(&undo.session, batch(&[rename("B"), local(), rename("A")]))
        .await
        .unwrap();
    assert!(owned.modified && owned.redo.is_none());
    let localized = saved(&host, &owned.session).await;
    assert_eq!(
        localized["projects"][0]["scopes"][position]["overrides"][0]["field"],
        json!(key)
    );
    let inherited_again = edit(&owned.session, Undo {}).await.unwrap();
    assert_eq!(saved(&host, &inherited_again.session).await, original);
}

#[tokio::test]
async fn factory_net_noop_keeps_the_publication_and_redo() {
    check(0, 2).await;
}

#[tokio::test]
async fn second_factory_net_noop_keeps_the_publication_and_redo() {
    check(1, 5).await;
}
