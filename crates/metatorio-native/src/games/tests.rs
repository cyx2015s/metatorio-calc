use super::*;
use ecs_app::App;
use egui::Context;
use egui::{CentralPanel, Event, RawInput, Rect, pos2, vec2};
use metatorio_games::{Document, Empty, Game, Source, Writable};
use std::{
    fs,
    sync::Mutex,
    time::{Duration, Instant},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .unwrap()
}

fn frame(panel: &mut GamesPanel, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1024., 650.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| panel.show(ui));
    })
}

fn visible(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            let pos = t.pos + t.galley.size() * 0.5;
            s.clip_rect.contains(pos).then_some(pos)
        }
        _ => None,
    })
}

fn click(panel: &mut GamesPanel, ctx: &Context, label: &str) {
    let pos = visible(&frame(panel, ctx, vec![]), label)
        .unwrap_or_else(|| panic!("missing {label}, error: {:?}", panel.error));
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(panel, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(panel, ctx, vec![button(false)]);
    let deadline = Instant::now() + Duration::from_secs(30);
    while panel.pending() {
        assert!(Instant::now() < deadline, "pending {label}");
        std::thread::sleep(Duration::from_millis(3));
        frame(panel, ctx, vec![]);
    }
    // Recompute hover geometry after a progress bar disappears.
    frame(panel, ctx, vec![]);
}

fn replace(panel: &mut GamesPanel, ctx: &Context, before: &str, text: &str) {
    click(panel, ctx, before);
    frame(
        panel,
        ctx,
        vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            Event::Paste(text.into()),
        ],
    );
}

fn answer(panel: &GamesPanel) -> serde_json::Value {
    assert_eq!(panel.error, None);
    serde_json::from_str(panel.answer.as_ref().unwrap()).unwrap()
}

struct Note(String, u64);
impl Document for Note {
    const GAME: &'static str = "note";
    const DATA: Option<&'static str> = Some("binary table");
    type Selection = u64;
    type Solve = Empty;
    fn open(
        _: &Games,
        _: &mut ecs_app::Slots<'_>,
        source: Source<'_>,
        selection: u64,
    ) -> Result<Self, String> {
        assert_eq!(source.data, Some(&[0xff, 0x00][..]));
        Ok(Note(source.document.to_owned(), selection))
    }
    fn solve(&self, _: Empty) -> Result<impl serde::Serialize, String> {
        Ok(&self.0)
    }
    fn warnings(&self) -> Vec<String> {
        vec!["Keep the attachment".into()]
    }
}
impl Writable for Note {
    fn save(&self) -> Result<String, String> {
        Ok(self.0.clone())
    }
    fn selection(&self) -> u64 {
        self.1
    }
}

#[test]
fn third_party_text_binary_companion_and_copy_need_no_workspace_or_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lines.txt");
    let data = dir.path().join("data.bin");
    let output = dir.path().join("copy.txt");
    let original = "  first\r\nsecond  \n";
    fs::write(&file, original).unwrap();
    fs::write(&data, [0xff, 0x00]).unwrap();
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Note>("Note", "plain text"));
    let games = app.try_finish(Games::assemble).unwrap();
    let ctx = Context::default();
    let rt = runtime();
    let requests = Mutex::new(
        [
            Some(file.clone()),
            None,
            Some(file.clone()),
            Some(data.clone()),
            Some(file.clone()),
            Some(output.clone()),
            Some(output.clone()),
            Some(data),
        ]
        .into_iter(),
    );
    let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
        if let Prompt::Companion(label) = prompt {
            assert_eq!(label, "binary table");
        }
        requests.lock().unwrap().next().unwrap()
    })
    .unwrap();
    assert!(panel.host.games().unwrap().contains_document::<Note>());
    assert_eq!(panel.games.len(), 1);
    replace(&mut panel, &ctx, "{}", &u64::MAX.to_string());
    click(&mut panel, &ctx, "打开文档副本…");
    assert!(panel.ticket.is_none());
    assert_eq!(panel.error, None);
    click(&mut panel, &ctx, "打开文档副本…");
    assert_eq!(
        panel.ticket.as_ref().unwrap().data_name.as_deref(),
        Some("data.bin")
    );
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], original);
    click(&mut panel, &ctx, "准备副本");
    let saved = panel.copy.as_ref().unwrap();
    assert_eq!(saved.selection, u64::MAX.to_string());
    assert_eq!(saved.warnings, ["Keep the attachment"]);
    assert!(!output.exists());
    fs::write(&file, "changed externally").unwrap();
    click(&mut panel, &ctx, "另存新文件…");
    assert!(panel.error.as_ref().unwrap().contains("另存失败"));
    assert_eq!(fs::read_to_string(file).unwrap(), "changed externally");
    click(&mut panel, &ctx, "另存新文件…");
    assert_eq!(panel.error, None);
    assert_eq!(fs::read_to_string(output).unwrap(), original);
    click(&mut panel, &ctx, "关闭文档");
    assert!(panel.ticket.is_none());
    click(&mut panel, &ctx, "打开文档副本…");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], original);
}

#[test]
fn read_only_documents_can_warn_and_solve_but_have_no_copy_action() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lines.txt");
    let data = dir.path().join("data.bin");
    fs::write(&file, "note").unwrap();
    fs::write(&data, [0xff, 0x00]).unwrap();
    let mut app = App::new();
    app.provide::<Game>(Game::document::<Note>("Note", "plain text"));
    let games = app.try_finish(Games::assemble).unwrap();
    let rt = runtime();
    let ctx = Context::default();
    let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
        Some(match prompt {
            Prompt::Open => file.clone(),
            Prompt::Companion(_) => data.clone(),
            _ => panic!("read-only document requested an output path"),
        })
    })
    .unwrap();
    replace(&mut panel, &ctx, "{}", "7");
    click(&mut panel, &ctx, "打开文档副本…");
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "只读").is_some());
    assert!(visible(&view, "准备副本").is_none());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "note");
}

#[cfg(feature = "workspace")]
mod bundled_plugins {
    use super::*;
    fn foundry_panel(rt: &tokio::runtime::Runtime, disable_editor: bool) -> GamesPanel {
        let mut games = App::new()
            .add(metatorio_shell::extensions::bundled_games)
            .try_finish(Games::assemble)
            .unwrap();
        if disable_editor {
            games
                .set_preference(
                    "foundry",
                    "parameters",
                    metatorio_games::Preference::Disabled,
                )
                .unwrap();
        }
        let order = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../metatorio-foundry/fixtures/brass-oriented.json");
        let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
            assert!(matches!(prompt, Prompt::Open));
            Some(order.clone())
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "foundry").unwrap();
        panel
    }

    #[test]
    fn disabling_the_editor_preserves_the_writer_and_base_solve() {
        let rt = runtime();
        let ctx = Context::default();
        let mut panel = foundry_panel(&rt, true);
        click(&mut panel, &ctx, "打开文档副本…");
        panel.operation = panel.games[panel.game]
            .capabilities
            .iter()
            .position(|s| s.id == "parameters");
        let service = panel.service().unwrap();
        assert!(service.editor && service.unavailable.is_some());
        let view = frame(&mut panel, &ctx, vec![]);
        assert!(visible(&view, "应用修改").is_none());
        assert!(visible(&view, "读取当前字段与可选值").is_none());
        click(&mut panel, &ctx, "准备副本");
        let document = &panel.copy.as_ref().unwrap().document;
        let json: serde_json::Value = serde_json::from_str(document).unwrap();
        assert_eq!(json["machines"][0]["footprint"]["orientation"], "north");
        if metatorio_solver::LpSolver::default().is_available() {
            panel.operation = None;
            panel.reset_input();
            click(&mut panel, &ctx, "使用完整 JSON");
            replace(&mut panel, &ctx, "{}", r#"{"allow_approximate":true}"#);
            click(&mut panel, &ctx, "运行");
            let cost = answer(&panel)["result"]["answer"]["cost"].as_f64().unwrap();
            assert!((cost - 625.).abs() < 1e-5);
        }
    }

    #[test]
    fn foundry_editor_publishes_geometry_with_unchanged_lp_and_preserves_rejected_draft() {
        let rt = runtime();
        let ctx = Context::default();
        let mut panel = foundry_panel(&rt, false);
        click(&mut panel, &ctx, "打开文档副本…");
        let first = panel.ticket.as_ref().unwrap().session.clone();
        click(&mut panel, &ctx, "运行");
        assert!(
            panel
                .error
                .as_ref()
                .unwrap()
                .contains("approximation-not-authorized")
        );
        click(&mut panel, &ctx, "基础求解");
        click(&mut panel, &ctx, "调整参数 · parameters");
        assert!(panel.service().unwrap().editor);
        const KEY: &str = "orientation/mixer@1";
        assert!(panel.input.is_form());
        assert_eq!(panel.input.text().unwrap(), "{}");
        assert_eq!(
            answer(&panel)["result"]["properties"][KEY]["default"],
            "north"
        );
        click(&mut panel, &ctx, "朝北");
        click(&mut panel, &ctx, "镜像后朝东");
        assert_eq!(
            panel.input.text().unwrap(),
            r#"{"orientation/mixer@1":"mirror-east"}"#
        );
        click(&mut panel, &ctx, "应用修改");
        let changed = panel.ticket.as_ref().unwrap().session.clone();
        assert_ne!(first, changed);
        assert!(panel.unsaved());
        // A fresh form, never the stale schema, is published under the new ticket.
        assert_eq!(
            answer(&panel)["result"]["properties"][KEY]["default"],
            "mirror-east"
        );
        assert_eq!(panel.input.text().unwrap(), "{}");
        click(&mut panel, &ctx, "撤销");
        assert!(!panel.unsaved());
        let restored = panel.ticket.as_ref().unwrap().session.clone();
        assert_ne!(first, restored);
        assert_eq!(
            answer(&panel)["result"]["properties"][KEY]["default"],
            "north"
        );
        replace(&mut panel, &ctx, "100", "wrong");
        click(&mut panel, &ctx, "应用修改");
        assert!(panel.error.is_some());
        assert!(panel.draft());
        click(&mut panel, &ctx, "使用完整 JSON");
        click(&mut panel, &ctx, "读取当前字段与可选值");
        assert!(panel.input.is_form());
        assert_eq!(panel.input.text().unwrap(), r#"{"target":"wrong"}"#);
        click(&mut panel, &ctx, "重做");
        assert_eq!(panel.ticket.as_ref().unwrap().session, restored);
        click(&mut panel, &ctx, "放弃草稿");
        click(&mut panel, &ctx, "重做");
        assert_ne!(panel.ticket.as_ref().unwrap().session, changed);
        click(&mut panel, &ctx, "准备副本");
        let copy = panel.copy.as_ref().unwrap();
        let json: serde_json::Value = serde_json::from_str(&copy.document).unwrap();
        assert_eq!(
            json["machines"][0]["footprint"]["orientation"],
            "mirror-east"
        );
        assert!(panel.unsaved());
        if metatorio_solver::LpSolver::default().is_available() {
            panel.operation = None;
            panel.reset_input();
            click(&mut panel, &ctx, "否");
            click(&mut panel, &ctx, "是");
            assert_eq!(panel.input.text().unwrap(), r#"{"allow_approximate":true}"#);
            click(&mut panel, &ctx, "运行");
            let json = answer(&panel);
            let answer = &json["result"]["answer"];
            assert!((answer["cost"].as_f64().unwrap() - 625.).abs() < 1e-5);
            assert_eq!(
                answer["equipment"][0]["layout"]["orientation"],
                "mirror-east"
            );
        }
    }

    #[test]
    fn a_late_form_submission_keeps_the_draft_and_cannot_overwrite_another_ticket() {
        let rt = runtime();
        let ctx = Context::default();
        let mut panel = foundry_panel(&rt, false);
        click(&mut panel, &ctx, "打开文档副本…");
        let ticket = panel.ticket.as_ref().unwrap().session.clone();
        panel.operation = panel.games[panel.game]
            .capabilities
            .iter()
            .position(|s| s.id == "parameters");
        panel.reset_input();
        click(&mut panel, &ctx, "读取当前字段与可选值");
        let early = panel.query("{}".into());
        replace(&mut panel, &ctx, "100", "110");
        // A toolbar command can be queued before the last keystroke is
        // processed in the same frame. Never let it replace a dirty form.
        panel.start(&ctx, early);
        assert!(!panel.pending());
        assert!(panel.draft());
        let next = rt
            .block_on(metatorio_games::host::edit_game_document(
                &panel.host,
                "other".into(),
                ticket.clone(),
                GameDocumentEdit::Apply {
                    capability: "parameters".into(),
                    provider: None,
                    input: r#"{"target":"120"}"#.into(),
                },
            ))
            .unwrap();
        click(&mut panel, &ctx, "应用修改");
        assert!(panel.error.is_some());
        assert!(panel.draft());
        assert_eq!(panel.ticket.as_ref().unwrap().session, ticket);
        assert_eq!(panel.input.text().unwrap(), r#"{"target":"110"}"#);
        click(&mut panel, &ctx, "关闭文档");
        click(&mut panel, &ctx, "继续编辑");
        assert_eq!(panel.input.text().unwrap(), r#"{"target":"110"}"#);
        let copy = rt
            .block_on(metatorio_games::host::save_game_document(
                &panel.host,
                "check".into(),
                next.session,
            ))
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&copy.document).unwrap();
        assert_eq!(value["target_per_second"].as_f64(), Some(120.));
    }

    #[test]
    fn registered_review_uses_the_chosen_scope_and_reloads_choices_after_an_edit() {
        let rt = runtime();
        let ctx = Context::default();
        let games = App::new()
            .add(metatorio_shell::extensions::bundled_games)
            .try_finish(Games::assemble)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scope.metatorio");
        let dump = dir.path().join("dump.json");
        fs::write(&file,serde_json::json!({
        "schema_version":2, "projects":[{"id":1, "factories":[{"id":2}],
            "universes":[{"id":5, "mechanics":[
                {"id":6, "enabled":false, "mechanic":{"type":"rocket-export","location":{"kind":"planet","name":"nauvis"}}}
            ]}]
        }]
    }).to_string()).unwrap();
        fs::write(
            &dump,
            include_bytes!("../../../../example/extensions/purchases/dump.json"),
        )
        .unwrap();
        let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
            Some(match prompt {
                Prompt::Open => file.clone(),
                Prompt::Companion(_) => dump.clone(),
                Prompt::Save => panic!("never save automatically"),
            })
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "factorio").unwrap();
        replace(&mut panel, &ctx, "JSON 值", r#"{"universe":5}"#);
        assert_eq!(
            panel.selection[panel.game].text().unwrap(),
            r#"{"scope":{"universe":5}}"#
        );
        click(&mut panel, &ctx, "打开文档副本…");
        panel.operation = panel.games[panel.game]
            .capabilities
            .iter()
            .position(|s| s.id == "review");
        panel.reset_input();
        click(&mut panel, &ctx, "读取当前字段与可选值");
        let rows =
            |panel: &GamesPanel| answer(panel)["result"]["properties"]["row"]["oneOf"].clone();
        assert_eq!(rows(&panel)[0]["const"], "project/1/universe/5/row/6");
        click(&mut panel, &ctx, "继承项目");
        click(&mut panel, &ctx, "仅启用行");
        assert_eq!(
            panel.input.text().unwrap(),
            r#"{"include-disabled":"exclude"}"#
        );
        click(&mut panel, &ctx, "应用修改");
        assert!(answer(&panel)["result"]["properties"].get("row").is_none());
        click(&mut panel, &ctx, "撤销");
        assert_eq!(rows(&panel)[0]["const"], "project/1/universe/5/row/6");
        click(&mut panel, &ctx, "使用完整 JSON");
        replace(
            &mut panel,
            &ctx,
            "{}",
            r#"{"row":"project/1/universe/5/row/6","status":"pending"}"#,
        );
        click(&mut panel, &ctx, "使用表单");
        assert!(!panel.input.is_form());
        click(&mut panel, &ctx, "应用修改");
        click(&mut panel, &ctx, "读取当前字段与可选值");
        assert!(
            rows(&panel)[0]["title"]
                .as_str()
                .unwrap()
                .contains("待复核")
        );
    }
}
