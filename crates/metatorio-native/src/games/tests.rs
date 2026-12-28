use super::*;
use ecs_app::App;
use egui::Context;
use egui::{CentralPanel, Event, RawInput, Rect, pos2, vec2};
use metatorio_shell::games::{Document, Empty, Game, Source, Writable};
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
        _: &mut metatorio_games::Slots<'_>,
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
    assert!(!panel.host.has_workspace());
    assert_eq!(panel.games.len(), 1);
    panel.selection = u64::MAX.to_string();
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
    panel.selection = "7".into();
    click(&mut panel, &ctx, "打开文档副本…");
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "只读").is_some());
    assert!(visible(&view, "准备副本").is_none());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "note");
}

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
                metatorio_shell::games::Preference::Disabled,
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
        panel.input = r#"{"allow_approximate":true}"#.into();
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
    let services = &panel.games[panel.game].capabilities;
    panel.operation = services.iter().position(|s| s.id == "parameters");
    assert!(panel.service().unwrap().editor);
    const KEY: &str = "orientation/mixer@1";
    click(&mut panel, &ctx, "读取当前字段与可选值");
    assert_eq!(
        answer(&panel)["result"]["properties"][KEY]["default"],
        "north"
    );
    panel.input = r#"{"orientation/mixer@1":"mirror-east"}"#.into();
    click(&mut panel, &ctx, "应用修改");
    let changed = panel.ticket.as_ref().unwrap().session.clone();
    assert_ne!(first, changed);
    assert!(panel.unsaved());
    assert!(panel.answer.is_none());
    click(&mut panel, &ctx, "撤销");
    assert!(!panel.unsaved());
    let restored = panel.ticket.as_ref().unwrap().session.clone();
    assert_ne!(first, restored);
    panel.input = r#"{"target":"wrong"}"#.into();
    click(&mut panel, &ctx, "应用修改");
    assert!(panel.error.is_some());
    assert!(panel.draft());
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
        panel.input = r#"{"allow_approximate":true}"#.into();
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
