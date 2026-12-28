//! A detached native game is loaded once and shares no editor identity.
//! Test the same commands as the desktop, with a host-supplied file picker.
use metatorio_shell::{
    app::{
        AppState, Companion, cancel_analysis, close_game_document, open_game_document,
        query_game_document,
    },
    extensions::Extensions,
};
use serde_json::{Value, json};
use std::sync::Arc;

const ORDERS: &str = include_str!("../../../example/extensions/purchases/sample.metatorio");
const DATA: &[u8] = include_bytes!("../../../example/extensions/purchases/dump.json");
const FOUNDRY: &str = include_str!("../../metatorio-foundry/fixtures/brass-oriented.json");

fn host() -> AppState {
    AppState::with_extensions(Extensions::bundled().unwrap())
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
        state,
        job.into(),
        session.into(),
        action.map(str::to_owned),
        provider.map(str::to_owned),
        input.into(),
    )
    .await?;
    Ok(serde_json::from_str(&text).unwrap())
}

async fn open_foundry(state: &AppState, id: &str) -> String {
    let ticket = open_game_document(
        state,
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
        &state,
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
    let cost = query(&state, &ticket.session, "compute", None, None, "{}")
        .await
        .unwrap();
    assert_eq!(cost["result"]["result"]["status"]["status"], "solved");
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
    close_game_document(&state, &ticket.session).unwrap();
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
            &state,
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
            &state,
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
            &old,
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
        close_game_document(&state, &closed).unwrap();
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
