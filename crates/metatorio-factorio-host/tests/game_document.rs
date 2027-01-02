//! Exercise real game readers, editing services and their native save formats
//! through the generic document host. No live Factorio editor is mounted.
use metatorio_games::Games;
use metatorio_workspace::{
    Companion, DocumentHost, GameDocumentEdit, edit_game_document, open_game_document,
    query_game_document, save_game_document,
};
use serde_json::{Value, json};

#[path = "../../../tests/support/purchases.rs"]
mod purchases;
use purchases::{DATA, LOCAL, ORBIT, ORDERS};
const FOUNDRY: &str = include_str!("../../metatorio-foundry/fixtures/brass-oriented.json");

fn host() -> DocumentHost {
    let games = ecs_app::App::new()
        .add(metatorio_bundle::bundled_games)
        .try_finish(Games::assemble)
        .unwrap();
    DocumentHost::new(games)
}

fn data(prompt: &str) -> Result<Option<Companion>, String> {
    assert!(!prompt.is_empty());
    Ok(Some(Companion {
        name: "local.dump".into(),
        bytes: DATA.into(),
    }))
}

async fn query(
    state: &DocumentHost,
    session: &str,
    job: &str,
    action: Option<&str>,
    provider: Option<&str>,
    input: &str,
) -> Result<Value, String> {
    let text = query_game_document(
        state,
        job.into(),
        session.into(),
        action.map(str::to_owned),
        provider.map(str::to_owned),
        input.into(),
    )
    .await?;
    Ok(serde_json::from_str(&text.raw).unwrap())
}

#[tokio::test]
async fn reads_reuse_a_frozen_selection_and_obey_provider_and_cancel_guards() {
    let state = host();
    // Cancelling the companion picker releases its request key.
    let canceled = open_game_document(
        &state,
        "orders".into(),
        "factorio".into(),
        ORDERS.into(),
        ORBIT.into(),
        |_| Ok(None),
    )
    .await
    .unwrap();
    assert!(canceled.is_none());
    let ticket = open_game_document(
        &state,
        "orders".into(),
        "factorio".into(),
        ORDERS.into(),
        ORBIT.into(),
        data,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(ticket.data_name.as_deref(), Some("local.dump"));
    assert!(!ticket.warnings.is_empty());
    let cost = query(&state, &ticket.session, "compute", None, None, "{}")
        .await
        .unwrap();
    assert_eq!(cost["result"]["result"]["status"]["status"], "solved");
    assert_eq!(
        cost["result"]["import_notices"][0]["code"],
        "format-upgrade"
    );
    assert!((cost["result"]["result"]["status"]["cost"].as_f64().unwrap() - 117.).abs() < 1e-6);
    // Reusing the completed task key is allowed. It conveys no document access.
    assert!(
        query(&state, "orders", "orders", None, None, "{}")
            .await
            .is_err()
    );
    assert!(
        query(
            &state,
            &ticket.session,
            "compute",
            Some("browse"),
            Some("missing"),
            "{}"
        )
        .await
        .is_err()
    );
    let item = query(
        &state,
        &ticket.session,
        "browse",
        Some("browse"),
        None,
        purchases::LOOKUP,
    )
    .await
    .unwrap();
    assert_eq!(item["result"]["result"]["stack_size"], 100.);
    state.close_tab(&ticket.stamp()).unwrap();
    assert!(
        query(&state, &ticket.session, "compute", None, None, "{}")
            .await
            .is_err()
    );
}

fn parameters(input: &str) -> GameDocumentEdit {
    GameDocumentEdit::Apply {
        capability: "parameters".into(),
        provider: None,
        input: input.into(),
    }
}

#[tokio::test]
async fn native_parameter_edits_survive_undo_redo_and_reopen_with_the_selected_order() {
    let state = host();
    for (game, source, selection, field, before, after, (input, cost_path, cost)) in [
        (
            "foundry",
            FOUNDRY,
            "{}",
            "orientation/mixer@1",
            "north",
            "mirror-east",
            (r#"{"allow_approximate":true}"#, "/result/answer/cost", 625.),
        ),
        (
            "factorio",
            ORDERS,
            ORBIT,
            "project/1/factory/5/target/6/amount",
            "2",
            "4",
            ("{}", "/result/result/status/cost", 131.),
        ),
    ] {
        let load = |document: String, selection: String| {
            open_game_document(
                &state,
                "open".into(),
                game.into(),
                document,
                selection,
                data,
            )
        };
        let form = |id: String| {
            let s = &state;
            async move {
                query(s, &id, "form", Some("parameters"), None, "{}")
                    .await
                    .unwrap()["result"]["properties"][field]["default"]
                    .clone()
            }
        };
        let edit = |id: String, change| edit_game_document(&state, "write".into(), id, change);
        let t = load(source.into(), selection.into())
            .await
            .unwrap()
            .unwrap();
        assert!(!t.modified && t.undo.is_none() && t.redo.is_none());
        assert_eq!(form(t.session.clone()).await, before);

        let change = || parameters(&json!({ (field): after }).to_string());
        let next = edit(t.session.clone(), change()).await.unwrap();
        assert!(next.modified && next.undo.is_some() && next.redo.is_none());
        assert_eq!(form(next.session.clone()).await, after);
        assert!(
            save_game_document(&state, "save".into(), t.session)
                .await
                .is_err()
        );
        let undone = edit(next.session.clone(), GameDocumentEdit::Undo {})
            .await
            .unwrap();
        assert!(!undone.modified && undone.undo.is_none() && undone.redo.is_some());
        assert_eq!(form(undone.session.clone()).await, before);
        // Stale and failed requests cannot invalidate the redo tail.
        assert!(edit(next.session.clone(), change()).await.is_err());
        assert!(
            edit(
                undone.session.clone(),
                parameters(r#"{"unregistered":"1"}"#)
            )
            .await
            .is_err()
        );
        let redone = edit(undone.session, GameDocumentEdit::Redo {})
            .await
            .unwrap();
        assert_ne!(next.session, redone.session);
        let copy = save_game_document(&state, "save".into(), redone.session.clone())
            .await
            .unwrap();
        assert_eq!(copy.warnings, t.warnings);
        state.close_tab(&redone.stamp()).unwrap();
        let opened = load(copy.document, copy.selection).await.unwrap().unwrap();
        assert!(opened.warnings.is_empty());
        assert!(!opened.modified && opened.undo.is_none());
        assert_eq!(form(opened.session.clone()).await, after);
        if game == "foundry" {
            // The native order retains its approximation requirement across save.
            assert!(
                query(&state, &opened.session, "run", None, None, "{}")
                    .await
                    .is_err()
            );
        }
        let solved = query(&state, &opened.session, "run", None, None, input)
            .await
            .unwrap();
        assert!((solved.pointer(cost_path).unwrap().as_f64().unwrap() - cost).abs() < 1e-6);
        state.close_tab(&opened.stamp()).unwrap();
    }
}

#[tokio::test]
async fn native_import_warns_before_the_first_query_without_any_registered_editor() {
    use metatorio_games::Preference;
    use metatorio_runtime::factorio;
    let minimal = ecs_app::App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let mut disabled = factorio::bundled();
    disabled
        .set_preference(
            metatorio_factorio_catalog::ID,
            "parameters",
            Preference::Disabled,
        )
        .unwrap();
    for games in [minimal, disabled] {
        let mut file: Value = serde_json::from_str(ORDERS).unwrap();
        let inputs = file["projects"][0]["factories"][0]["external_inputs"]
            .as_array_mut()
            .unwrap();
        let mut extra = inputs[0].clone();
        extra["id"] = json!(71);
        inputs.push(extra);
        let state = DocumentHost::new(games);
        let load = |document, selection| {
            open_game_document(
                &state,
                "open".into(),
                "factorio".into(),
                document,
                selection,
                data,
            )
        };
        let opened = load(file.to_string(), LOCAL.into()).await.unwrap().unwrap();
        assert!(!opened.warnings.is_empty());
        assert!(!opened.modified && opened.undo.is_none());
        assert!(
            edit_game_document(
                &state,
                "write".into(),
                opened.session.clone(),
                parameters("{}")
            )
            .await
            .is_err()
        );
        let report = query(&state, &opened.session, "solve", None, None, "{}")
            .await
            .unwrap();
        let notices = report["result"]["import_notices"].as_array().unwrap();
        assert!(
            notices
                .iter()
                .any(|notice| notice["code"] == "merged-external-price")
        );
        let copy = save_game_document(&state, "save".into(), opened.session.clone())
            .await
            .unwrap();
        state.close_tab(&opened.stamp()).unwrap();
        assert_eq!(opened.warnings, copy.warnings);
        let reopened = load(copy.document, copy.selection).await.unwrap().unwrap();
        assert!(reopened.warnings.is_empty());
        let clean = query(&state, &reopened.session, "solve", None, None, "{}")
            .await
            .unwrap();
        for answer in [report, clean] {
            let cost = answer["result"]["result"]["status"]["cost"]
                .as_f64()
                .unwrap();
            assert!((cost - 14.).abs() < 1e-6);
        }
    }
}
