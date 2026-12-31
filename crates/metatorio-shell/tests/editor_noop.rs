//! A third-party editor can dispatch several valid commands in one proposal.
//! History belongs to the final native document, not to the intermediate writes.
use ecs_app::App;
use metatorio_games::{Capability, Editor, Games, Provider, Selected, Service};
use metatorio_runtime::settings::{SettingField, fields};
use metatorio_runtime::{
    AppMessage, ScopeAction,
    factorio::{self, Project, ScopeDraft},
};
use metatorio_workspace::{
    Companion, DocumentHost,
    GameDocumentEdit::{self, Apply, Redo, Undo},
    edit_game_document, open_game_document, save_game_document,
};
use serde_json::{Value, json};
use std::sync::Arc;

struct Batch;

impl Capability for Batch {
    const GAME: &'static str = factorio::ID;
    const ID: &'static str = "batch";
    type Provider = ();
}

impl Editor for Batch {
    type Document = Project;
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

async fn check(position: usize, table: &str, id: u64) {
    let mut app = App::new();
    factorio::install_game(&mut app);
    app.provide::<Service>(Service::editor::<Batch>(
        "Batch",
        "Apply a sequence of edits",
    ));
    app.provide::<Provider>(
        Provider::new::<Batch>("standard", "Standard", "Scope edits", Arc::new(())).preferred(),
    );
    let host = DocumentHost::new(app.try_finish(Games::assemble).unwrap());
    let a = open_game_document(
        host.panel(),
        "open".into(),
        factorio::ID.into(),
        json!({"schema_version":{"game":"factorio","requires":["ordered-scopes"]}, "projects":[{"id":1, "name":"Test",
            "scopes":[{"factory":{"id":2,"name":"A","strict_source":false}},
                      {"universe":{"id":5,"name":"A","strict_source":false}}]
        }]})
        .to_string(),
        json!({"scope":{(table):id}}).to_string(),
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
    assert!(c.modified && c.can_undo && !c.can_redo);
    assert_ne!(c.session, a.session);
    let mut renamed = original.clone();
    renamed["projects"][0]["scopes"][position][table]["name"] = json!("C");
    assert_eq!(saved(&host, &c.session).await, renamed);

    let restored = edit(&c.session, Undo {}).await.unwrap();
    assert!(!restored.modified && !restored.can_undo && restored.can_redo);
    assert_ne!(restored.session, a.session);
    assert_ne!(restored.session, c.session);
    assert!(edit(&a.session, batch(&[rename("stale")])).await.is_err());

    let unchanged = edit(&restored.session, batch(&[rename("B"), rename("A")]))
        .await
        .unwrap();
    assert_eq!(saved(&host, &unchanged.session).await, original);
    assert_eq!(unchanged.session, restored.session);
    assert!(!unchanged.modified && !unchanged.can_undo && unchanged.can_redo);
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
    assert!(inherited.can_redo);
    let redone = edit(&restored.session, Redo {}).await.unwrap();
    assert_ne!(redone.session, c.session);
    assert_ne!(redone.session, restored.session);
    assert!(redone.modified && redone.can_undo && !redone.can_redo);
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
    assert!(changed.modified && changed.can_undo && !changed.can_redo);
    assert!(edit(&changed.session, Redo {}).await.is_err());
    let mut expected = original.clone();
    expected["projects"][0]["scopes"][position][table]["strict_source"] = json!(true);
    assert_eq!(saved(&host, &changed.session).await, expected);
    let undo = edit(&changed.session, Undo {}).await.unwrap();
    assert!(!undo.modified && !undo.can_undo && undo.can_redo);
    assert_eq!(saved(&host, &undo.session).await, original);
    let owned = edit(&undo.session, batch(&[rename("B"), local(), rename("A")]))
        .await
        .unwrap();
    assert!(owned.modified && !owned.can_redo);
    let localized = saved(&host, &owned.session).await;
    assert_eq!(
        localized["projects"][0]["scopes"][position][table]["overrides"][0]["field"],
        json!(key)
    );
    let inherited_again = edit(&owned.session, Undo {}).await.unwrap();
    assert_eq!(saved(&host, &inherited_again.session).await, original);
}

#[tokio::test]
async fn factory_net_noop_keeps_the_publication_and_redo() {
    check(0, "factory", 2).await;
}

#[tokio::test]
async fn universe_net_noop_keeps_the_publication_and_redo() {
    check(1, "universe", 5).await;
}
