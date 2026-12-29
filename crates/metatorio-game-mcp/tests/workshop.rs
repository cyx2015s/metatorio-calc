//! A standalone kiln game. No project workspace, LP backend, HTTP listener,
//! filesystem or built-in game is involved in this MCP installation.
use ecs_app::App;
use metatorio_game_mcp::{GameServer, GameTools};
use metatorio_games::{
    Capability, Document, Editable, Editor, Empty, Game, Games, Preference, Provider, Selected,
    Service, Slots, Source, Writable,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{CallToolRequestParams, CallToolResponse, NumberOrString},
    service::{RequestContext, serve_directly},
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

struct Order {
    pieces: u64,
    capacity: u64,
    migrated: bool,
}

impl Document for Order {
    const GAME: &'static str = "kiln";
    const DATA: Option<&'static str> = Some("Tray size");
    type Selection = Empty;
    type Solve = Empty;

    fn open(_: &Games, _: &mut Slots<'_>, source: Source<'_>, _: Empty) -> Result<Self, String> {
        // Binary companion. A UTF-8 round trip would destroy the signature.
        let Some(&[0xff, size @ 1..=255]) = source.data else {
            return Err("bad tray".into());
        };
        let pieces = source.document.parse::<u64>().map_err(|e| e.to_string())?;
        Ok(Self {
            pieces,
            capacity: u64::from(size),
            migrated: pieces.to_string() != source.document,
        })
    }

    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        Ok(json!({"loads":self.pieces.div_ceil(self.capacity)}))
    }

    fn warnings(&self) -> Vec<String> {
        if self.migrated {
            vec!["normalized order".into()]
        } else {
            vec![]
        }
    }
}

impl Writable for Order {
    fn save(&self) -> Result<String, String> {
        Ok(self.pieces.to_string())
    }
    fn selection(&self) -> Empty {
        Empty {}
    }
}

impl Editable for Order {
    type Draft<'a> = u64;
    fn propose(
        &self,
        edit: impl FnOnce(&mut u64) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut pieces = self.pieces;
        edit(&mut pieces)?;
        Ok((pieces != self.pieces).then_some(Self {
            pieces,
            capacity: self.capacity,
            migrated: false,
        }))
    }
}

struct Resize;
impl Capability for Resize {
    const GAME: &'static str = Order::GAME;
    const ID: &'static str = "resize";
    type Provider = dyn Fn(u64) -> u64 + Send + Sync;
}
impl Editor for Resize {
    type Document = Order;
    type Change = u64;
    fn edit(
        _: &Order,
        draft: &mut u64,
        selected: Selected<'_, Self>,
        pieces: u64,
    ) -> Result<(), String> {
        *draft = (selected.provider)(pieces);
        Ok(())
    }
}

fn workshop(resize: impl Fn(u64) -> u64 + Send + Sync + 'static) -> Games {
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Order>("Kiln", "Fire whole trays"));
    app.provide::<Service>(Service::editor::<Resize>("Resize", "Change the order"));
    app.provide::<Provider>(
        Provider::new::<Resize>("exact", "Exact", "Set pieces", Arc::new(resize)).preferred(),
    );
    app.try_finish(Games::assemble).unwrap()
}

// Exercise rmcp's actual route lookup and argument decoding, not direct
// Rust methods. The peer stays in memory and has no workspace to restore.
async fn call(
    service: &GameServer,
    context: &RequestContext<RoleServer>,
    name: &'static str,
    args: Value,
) -> Result<Value, ErrorData> {
    let Value::Object(arguments) = args else {
        panic!("expected named inputs")
    };
    let request = CallToolRequestParams::new(name).with_arguments(arguments);
    let CallToolResponse::Complete(reply) = service.call_tool(request, context.clone()).await?
    else {
        panic!("expected a complete reply")
    };
    assert_ne!(reply.is_error, Some(true), "{reply:?}");
    Ok(reply.structured_content.unwrap())
}

fn order(request: Value) -> Value {
    json!({"run_id":"batch", "request":request, "document":"0009", "data":{"base64":"/wQ="}})
}

fn resize() -> Value {
    order(
        json!({"game":"kiln","capability":"resize","provider":"exact","input":"9007199254740993"}),
    )
}

#[tokio::test]
async fn discover_read_edit_and_copy_a_native_document_without_a_workspace() {
    let mut games = workshop(|n| n);
    let service = GameServer::new(games.clone());
    let (server, _client) = tokio::io::duplex(4096);
    let session = serve_directly::<RoleServer, _, _, _, _>(service.clone(), server, None);
    let context = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
    let run = |name, args| call(&service, &context, name, args);
    let listed = service.list_tools(None, context.clone()).await.unwrap();
    assert_eq!(listed.tools.len(), 5);
    assert!(service.get_tool("dispatch").is_none());
    let menu = run("game_capabilities", json!({})).await.unwrap();
    assert_eq!(menu["games"].as_array().unwrap().len(), 1);
    let game = &menu["games"][0];
    assert_eq!(game["id"], "kiln");
    assert_eq!(game["document"]["writable"], true);
    assert_eq!(game["capabilities"][0]["editor"], true);

    let original = order(json!({"game":"kiln"}));
    let solved = run("evaluate_game", original.clone()).await.unwrap();
    assert_eq!(solved["result"]["loads"], 3);
    let form = run(
        "evaluate_game",
        order(json!({"game":"kiln", "capability":"resize"})),
    )
    .await
    .unwrap();
    assert_eq!(form["result"]["type"], "integer");
    assert_eq!(form["provider"], "exact");
    let edited = run("edit_game_copy", resize()).await.unwrap();
    assert_eq!(edited["provider"], "exact");
    assert_eq!(edited["changed"], true);
    assert_eq!(edited["saved"]["document"], "9007199254740993");
    assert_eq!(edited["source_warnings"], json!(["normalized order"]));
    assert_eq!(edited["saved"]["warnings"], json!([]));
    let copy = run("copy_game_document", original.clone()).await.unwrap();
    assert_eq!(copy["document"], "9");
    assert_eq!(copy["selection"], "{}");
    assert_eq!(copy["warnings"], edited["source_warnings"]);
    let noop = run(
        "edit_game_copy",
        order(json!({"game":"kiln","capability":"resize","input":"9"})),
    )
    .await
    .unwrap();
    assert_eq!(noop["changed"], false);
    assert_eq!(noop["source_warnings"], copy["warnings"]);
    assert_eq!(noop["saved"], copy);
    let mut reopened = order(json!({"game":"kiln","selection":edited["saved"]["selection"]}));
    reopened["document"] = edited["saved"]["document"].clone();
    let solved = run("evaluate_game", reopened).await.unwrap();
    assert_eq!(solved["result"]["loads"], 2_251_799_813_685_249_u64);

    games
        .set_preference(Order::GAME, Resize::ID, Preference::Disabled)
        .unwrap();
    let read_only = GameServer::new(games);
    assert!(
        call(&read_only, &context, "edit_game_copy", resize())
            .await
            .is_err()
    );
    assert_eq!(
        call(&read_only, &context, "copy_game_document", original)
            .await
            .unwrap(),
        copy
    );
    assert_eq!(run("edit_game_copy", resize()).await.unwrap(), edited);
}

#[tokio::test]
async fn cancellation_crosses_handler_clones_and_discards_a_finished_draft() {
    let ready = Arc::new(tokio::sync::Notify::new());
    let started = ready.clone();
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let limit = Duration::from_secs(15);
    let service = GameServer::new(workshop(move |pieces| {
        let token = metatorio_tasks::current_token().unwrap();
        started.notify_one();
        wait.lock().unwrap().recv_timeout(limit).unwrap();
        assert!(token.is_cancelled());
        pieces // Ignoring cancellation must never publish a successful reply.
    }));
    let (server, _client) = tokio::io::duplex(4096);
    let session = serve_directly::<RoleServer, _, _, _, _>(service.clone(), server, None);
    let context = RequestContext::new(NumberOrString::Number(1), session.peer().clone());
    let interactive = service.game_host().tasks().begin("batch").unwrap();
    let other = service.clone();
    let stop = async {
        tokio::time::timeout(limit, ready.notified()).await.unwrap();
        let duplicate = call(
            &other,
            &context,
            "evaluate_game",
            order(json!({"game":"kiln"})),
        )
        .await
        .unwrap_err();
        assert!(duplicate.message.contains("标识"), "{duplicate:?}");
        let stopped = call(
            &other,
            &context,
            "cancel_analysis",
            json!({"run_id":"batch"}),
        )
        .await
        .unwrap();
        assert_eq!(stopped["run_id"], "batch");
        assert!(!interactive.token().is_cancelled());
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(call(&service, &context, "edit_game_copy", resize()), stop);
    let error = result.unwrap_err();
    assert!(error.message.contains("已取消"), "{error:?}");
    assert_eq!(
        call(
            &other,
            &context,
            "copy_game_document",
            order(json!({"game":"kiln"}))
        )
        .await
        .unwrap()["document"],
        "9"
    );
}
