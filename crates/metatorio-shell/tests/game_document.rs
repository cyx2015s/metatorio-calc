//! A detached native game is loaded once and shares no editor identity.
//! Test the same commands as the desktop, with a host-supplied file picker.
use metatorio_shell::app::{AppState, cancel_analysis};
use metatorio_workspace::{
    Companion, GameDocumentEdit, close_game_document, edit_game_document, open_game_document,
    query_game_document, save_game_document,
};
use serde_json::{Value, json};
use std::sync::Arc;

const ORDERS: &str = include_str!("../../../example/extensions/purchases/sample.metatorio");
const DATA: &[u8] = include_bytes!("../../../example/extensions/purchases/dump.json");
const FOUNDRY: &str = include_str!("../../metatorio-foundry/fixtures/brass-oriented.json");

fn host() -> AppState {
    AppState::with_extensions(metatorio_bundle::BUNDLED.install().unwrap())
}

fn data(prompt: &str) -> Result<Option<Companion>, String> {
    assert!(!prompt.is_empty());
    Ok(Some(Companion {
        name: "local.dump".into(),
        bytes: DATA.into(),
    }))
}

async fn query(
    state: &AppState,
    session: &str,
    job: &str,
    action: Option<&str>,
    provider: Option<&str>,
    input: &str,
) -> Result<Value, String> {
    let text = query_game_document(
        state.documents(),
        job.into(),
        session.into(),
        action.map(str::to_owned),
        provider.map(str::to_owned),
        input.into(),
    )
    .await?;
    Ok(serde_json::from_str(&text.raw).unwrap())
}

async fn open_foundry(state: &AppState, id: &str) -> String {
    let ticket = open_game_document(
        state.documents().panel(),
        id.into(),
        "foundry".into(),
        FOUNDRY.into(),
        "{}".into(),
        |_| panic!("self-contained readers must never request a file"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(ticket.data_name.is_none());
    ticket.session
}

#[tokio::test]
async fn reads_reuse_a_frozen_selection_and_obey_provider_and_cancel_guards() {
    let state = host();
    let ticket = open_game_document(
        state.documents().panel(),
        "orders".into(),
        "factorio".into(),
        ORDERS.into(),
        r#"{"scope":{"universe":5}}"#.into(),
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
        r#"{"kind":"item","name":"se-arcosphere"}"#,
    )
    .await
    .unwrap();
    assert_eq!(item["result"]["result"]["stack_size"], 100.);
    close_game_document(state.documents(), &ticket.session).unwrap();
    assert!(
        query(&state, &ticket.session, "compute", None, None, "{}")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn canceled_or_failed_loads_never_reserve_their_key_or_publish_a_partial_document() {
    let state = host();
    let load = || {
        open_game_document(
            state.documents().panel(),
            "same".into(),
            "factorio".into(),
            ORDERS.into(),
            "{}".into(),
            |_| Ok(None),
        )
    };
    assert!(load().await.unwrap().is_none());
    assert!(
        open_game_document(
            state.documents().panel(),
            "same".into(),
            "factorio".into(),
            ORDERS.into(),
            "[]".into(),
            data
        )
        .await
        .is_err()
    );
    assert!(
        query(&state, "same", "compute", None, None, "{}")
            .await
            .is_err()
    );
    let key = open_foundry(&state, "same").await;
    assert!(
        query(&state, &key, "compute", None, None, "{}")
            .await
            .is_err(),
        "average fuel requires explicit consent"
    );
    let response = query(
        &state,
        &key,
        "compute",
        None,
        None,
        r#"{"allow_approximate":true}"#,
    )
    .await
    .unwrap();
    assert_eq!(response["game"], "foundry");
    assert_eq!(response["capability"], Value::Null);
    assert_eq!(response["provider"], Value::Null);
    #[cfg(feature = "highs")]
    {
        let provider = "scan";
        let value = query(
            &state,
            &key,
            "compute",
            Some("pricing"),
            Some(provider),
            r#"{"allow_approximate":true}"#,
        )
        .await
        .unwrap();
        assert_eq!(value["provider"], provider);
        assert_eq!(value["capability"], "pricing");
    }
}

#[tokio::test]
async fn delayed_picker_cannot_overwrite_a_newer_native_session() {
    let state = Arc::new(host());
    let (announce, waiting) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let old = state.clone();
    let pending = tokio::spawn(async move {
        open_game_document(
            old.documents().panel(),
            "slow".into(),
            "factorio".into(),
            ORDERS.into(),
            "{}".into(),
            move |label| {
                announce.send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(20))
                    .unwrap();
                data(label)
            },
        )
        .await
    });
    waiting.await.unwrap();
    let key = open_foundry(&state, "new").await;
    release.send(()).unwrap();
    assert!(pending.await.unwrap().is_err());
    cancel_analysis(&state, "slow").unwrap();
    assert!(
        query(&state, "slow", "compute", None, None, "{}")
            .await
            .is_err()
    );
    let result = query(
        &state,
        &key,
        "compute",
        None,
        None,
        &json!({"allow_approximate":true}).to_string(),
    )
    .await
    .unwrap();
    assert_eq!(result["game"], "foundry");
}

#[tokio::test]
async fn reusing_an_open_task_id_does_not_revive_closed_read_or_close_tickets() {
    let state = host();
    let a = open_foundry(&state, "a").await;
    let b = open_foundry(&state, "b").await;
    let c = open_foundry(&state, "a").await;
    for closed in [a, b] {
        assert_ne!(closed, c);
        close_game_document(state.documents(), &closed).unwrap();
        assert!(
            query(
                &state,
                &closed,
                "compute",
                None,
                None,
                r#"{"allow_approximate":true}"#
            )
            .await
            .is_err()
        );
    }
    cancel_analysis(&state, "a").unwrap();
    assert_eq!(
        query(
            &state,
            &c,
            "compute",
            None,
            None,
            r#"{"allow_approximate":true}"#
        )
        .await
        .unwrap()["game"],
        "foundry"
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
async fn two_native_formats_can_edit_undo_redo_and_reopen_without_a_workspace() {
    let state = AppState::games_only(metatorio_bundle::BUNDLED.install().unwrap().games().clone());
    assert!(!state.has_workspace());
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
            r#"{"scope":{"universe":5}}"#,
            "project/1/universe/5/target/6/amount",
            "2",
            "4",
            ("{}", "/result/result/status/cost", 131.),
        ),
    ] {
        let load = |document: String, selection: String| {
            open_game_document(
                state.documents().panel(),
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
        let edit =
            |id: String, change| edit_game_document(state.documents(), "write".into(), id, change);
        let t = load(source.into(), selection.into())
            .await
            .unwrap()
            .unwrap();
        assert!(!t.modified && !t.can_undo && !t.can_redo);
        assert_eq!(form(t.session.clone()).await, before);

        let change = || parameters(&json!({ (field): after }).to_string());
        let next = edit(t.session.clone(), change()).await.unwrap();
        assert!(next.modified && next.can_undo && !next.can_redo);
        assert_eq!(form(next.session.clone()).await, after);
        assert!(
            save_game_document(state.documents(), "save".into(), t.session)
                .await
                .is_err()
        );
        let undone = edit(next.session.clone(), GameDocumentEdit::Undo {})
            .await
            .unwrap();
        assert!(!undone.modified && !undone.can_undo && undone.can_redo);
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
        let copy = save_game_document(state.documents(), "save".into(), redone.session)
            .await
            .unwrap();
        assert_eq!(copy.warnings, t.warnings);
        let opened = load(copy.document, copy.selection).await.unwrap().unwrap();
        assert!(opened.warnings.is_empty());
        assert!(!opened.modified && !opened.can_undo);
        assert_eq!(form(opened.session.clone()).await, after);
        let solved = query(&state, &opened.session, "run", None, None, input)
            .await
            .unwrap();
        assert!((solved.pointer(cost_path).unwrap().as_f64().unwrap() - cost).abs() < 1e-6);
        close_game_document(state.documents(), &opened.session).unwrap();
    }
}

#[tokio::test]
async fn native_import_warns_before_the_first_query_without_any_registered_editor() {
    use metatorio_games::{Games, Preference};
    use metatorio_runtime::factorio;
    let minimal = ecs_app::App::new()
        .add(factorio::install_game)
        .try_finish(Games::assemble)
        .unwrap();
    let mut disabled = factorio::bundled();
    disabled
        .set_preference(factorio::ID, "parameters", Preference::Disabled)
        .unwrap();
    for games in [minimal, disabled] {
        let mut file: Value = serde_json::from_str(ORDERS).unwrap();
        let inputs = file["projects"][0]["factories"][0]["external_inputs"]
            .as_array_mut()
            .unwrap();
        let mut extra = inputs[0].clone();
        extra["id"] = json!(71);
        inputs.push(extra);
        assert!(
            games
                .descriptors()
                .first()
                .unwrap()
                .document
                .as_ref()
                .unwrap()
                .writable
        );
        let state = AppState::games_only(games);
        let load = |document, selection| {
            open_game_document(
                state.documents().panel(),
                "open".into(),
                "factorio".into(),
                document,
                selection,
                data,
            )
        };
        let opened = load(file.to_string(), "{}".into()).await.unwrap().unwrap();
        assert!(!opened.warnings.is_empty());
        assert!(!opened.modified && !opened.can_undo);
        assert!(
            edit_game_document(
                state.documents(),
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
        let copy = save_game_document(state.documents(), "save".into(), opened.session)
            .await
            .unwrap();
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
