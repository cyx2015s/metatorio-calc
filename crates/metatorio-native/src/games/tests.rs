use super::*;
use ecs_app::App;
use egui::Context;
use egui::{CentralPanel, Event, RawInput, Rect, pos2, vec2};
use metatorio_games::{DirectoryImport, Document, Empty, Game, Source, Writable};
use std::{
    fs,
    sync::Mutex,
    time::{Duration, Instant},
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

// A document chosen by the picker can become an automatic save target.
// Bundle fixtures supply only the original text, never a writable path.
fn local_document(dir: &tempfile::TempDir, name: &str, text: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, text).unwrap();
    path
}

trait Surface {
    fn render(&mut self, ctx: &Context);
    fn busy(&self) -> bool;
}

impl Surface for GamesPanel {
    fn render(&mut self, ctx: &Context) {
        self.poll(ctx);
        CentralPanel::default().show(ctx, |ui| self.draw(ui));
    }
    fn busy(&self) -> bool {
        self.pending()
    }
}

impl Surface for Window {
    fn render(&mut self, ctx: &Context) {
        self.frame(ctx);
    }
    fn busy(&self) -> bool {
        self.pending()
    }
}

fn frame(panel: &mut impl Surface, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1024., 650.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| panel.render(ctx))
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

fn press(panel: &mut impl Surface, ctx: &Context, label: &str) -> egui::FullOutput {
    let pos =
        visible(&frame(panel, ctx, vec![]), label).unwrap_or_else(|| panic!("missing {label}"));
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(panel, ctx, vec![Event::PointerMoved(pos), button(true)]);
    frame(panel, ctx, vec![button(false)])
}

fn click(panel: &mut impl Surface, ctx: &Context, label: &str) {
    press(panel, ctx, label);
    let deadline = Instant::now() + Duration::from_secs(30);
    while panel.busy() {
        assert!(Instant::now() < deadline, "pending {label}");
        std::thread::sleep(Duration::from_millis(3));
        frame(panel, ctx, vec![]);
    }
    // Recompute hover geometry after a progress bar disappears.
    frame(panel, ctx, vec![]);
}

fn choose_scope(panel: &mut GamesPanel, ctx: &Context, name: &str) {
    click(panel, ctx, "请选择读取范围");
    let view = frame(panel, ctx, vec![]);
    let label = view
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text().contains(name) => Some(t.galley.text()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing scope {name}"));
    click(panel, ctx, label);
}

fn replace(panel: &mut impl Surface, ctx: &Context, before: &str, text: &str) {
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
    serde_json::from_str(&panel.answer.as_ref().unwrap().query.raw).unwrap()
}

struct Note(String, u64);
impl Document for Note {
    const GAME: &'static str = "note";
    const DATA: Option<&'static str> = Some("binary table");
    const EXAMPLE: Option<&'static str> = Some("  starter 文档\r\n9007199254740993\n");
    const DIRECTORY: Option<DirectoryImport> = Some(DirectoryImport::new("table folder", |root| {
        use std::io::Read;
        let mut bytes = Vec::new();
        root.open("data.bin")
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(|_| "missing table".to_string())?;
        Ok(bytes)
    }));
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
    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        Ok(&self.0)
    }
    fn warnings(&self) -> Vec<String> {
        vec!["Keep the attachment".into()]
    }
    fn protect_source(&self) -> bool {
        self.0.starts_with("legacy:")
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

#[cfg(feature = "workspace")]
#[test]
fn mixed_tabs_keep_history_and_file_bindings_when_the_other_game_closes() {
    use crate::{
        scenario,
        session::{Dialog, Session},
    };
    use metatorio_runtime::{AppDocument, Runtime, factorio};
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data.bin");
    fs::write(&data, [0xff, 0x00]).unwrap();
    let project = temp.path().join("smelting.metatorio");
    let note = temp.path().join("reading.txt");

    let rt = runtime();
    let ctx = Context::default();
    let mut app = App::new().add(factorio::install);
    app.provide::<Game>(Game::writable::<Note>("Note", "plain text"));
    let original = scenario::document(7);
    let mut runtime = Runtime::from_document(original.clone()).unwrap();
    runtime
        .install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    runtime
        .dispatch(scenario::cycle(7, 0)[0].1.clone())
        .unwrap();
    let session = Session::new(runtime, &ctx, rt.handle().clone()).unwrap();
    let host = session.host().state().documents().clone();
    let mut window = Window::with_projects(&ctx, session, {
        let (project, note) = (project.clone(), note.clone());
        move |prompt| {
            Some(match prompt {
                Prompt::Project(Dialog::SaveAs { .. }) => project.clone(),
                Prompt::Companion(_) => data.clone(),
                Prompt::Save => note.clone(),
                _ => panic!("unexpected file operation"),
            })
        }
    })
    .unwrap();
    click(&mut window, &ctx, "＋ 打开");
    replace(&mut window, &ctx, "{}", "7");
    click(&mut window, &ctx, "打开示例");
    click(&mut window, &ctx, "另存为…");
    assert_eq!(fs::read_to_string(&note).unwrap(), Note::EXAMPLE.unwrap());
    assert_eq!(host.tabs().unwrap().tabs.len(), 2);

    // A clean foreground document must not hide the other tab's dirty work.
    let request_exit = |window: &mut Window| {
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        let output = ctx.run(input, |ctx| window.frame(ctx));
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::CancelClose))
    };
    assert!(request_exit(&mut window));
    click(&mut window, &ctx, "返回编辑");
    click(&mut window, &ctx, "factorio · 冶炼试验线 *");
    click(&mut window, &ctx, "撤销");
    click(&mut window, &ctx, "另存项目 #1…");
    assert_eq!(
        serde_json::from_slice::<AppDocument>(&fs::read(&project).unwrap()).unwrap(),
        original
    );
    click(&mut window, &ctx, "关闭项目");

    click(&mut window, &ctx, "note · reading.txt");
    click(&mut window, &ctx, "运行");
    let result = frame(&mut window, &ctx, vec![]);
    assert!(result.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text().contains("9007199254740993"))));
    let tabs = host.tabs().unwrap();
    let [remaining] = tabs.tabs.as_slice() else {
        panic!("expected only the note")
    };
    assert_eq!(
        remaining.file.as_ref().unwrap().selection.as_deref(),
        Some("7")
    );
    click(&mut window, &ctx, "关闭文档");
    assert!(host.tabs().unwrap().tabs.is_empty());
    assert!(!request_exit(&mut window));
    assert!(
        host.tabs().is_err(),
        "documents should be frozen until the viewport closes"
    );
}

#[test]
fn document_choices_gate_the_companion_and_bind_the_exact_file_version() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Pages(u64);
    impl Document for Pages {
        const GAME: &'static str = "pages";
        const DATA: Option<&'static str> = Some("index");
        type Selection = u64;
        type Solve = Empty;
        const SELECTION_MENU: Option<fn(&str) -> Result<Vec<(String, Self::Selection)>, String>> =
            Some(|text| {
                let mut entries = vec![("刊首".into(), 42)];
                if text == "two" {
                    entries.push(("附页".into(), u64::MAX));
                }
                Ok(entries)
            });

        fn open(
            _: &Games,
            _: &mut ecs_app::Slots<'_>,
            source: Source<'_>,
            selection: u64,
        ) -> Result<Self, String> {
            assert_eq!(source.data, Some(&b"index"[..]));
            Ok(Self(selection))
        }
        fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
            Ok(self.0)
        }
    }

    let mut app = App::new();
    app.provide::<Game>(Game::document::<Pages>("期刊", "有目录"));
    app.provide::<Game>(Game::document::<Note>("笔记", "有静态参数"));
    let games = app.try_finish(Games::assemble).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let source = local_document(&dir, "刊物.txt", "two");
    let chosen = source.clone();
    let index = local_document(&dir, "目录.txt", "index");
    let requested = Arc::new(AtomicUsize::new(0));
    let prompts = requested.clone();
    let rt = runtime();
    let ctx = Context::default();
    let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| match prompt {
        Prompt::Open => Some(chosen.clone()),
        Prompt::Companion(_) => {
            prompts.fetch_add(1, Ordering::Relaxed);
            Some(index.clone())
        }
        _ => unreachable!(),
    })
    .unwrap();
    panel.game = panel
        .games
        .iter()
        .position(|g| g.id == Pages::GAME)
        .unwrap();

    click(&mut panel, &ctx, "打开文档…");
    click(&mut panel, &ctx, "继续打开");
    click(&mut panel, &ctx, "取消选择");
    click(&mut panel, &ctx, "打开文档…");
    choose_scope(&mut panel, &ctx, "附页");
    click(&mut panel, &ctx, "期刊");
    click(&mut panel, &ctx, "笔记 · note");
    click(&mut panel, &ctx, "笔记");
    click(&mut panel, &ctx, "期刊 · pages");

    click(&mut panel, &ctx, "打开文档…");
    choose_scope(&mut panel, &ctx, "附页");
    fs::write(&source, "one").unwrap();
    click(&mut panel, &ctx, "继续打开");
    assert!(panel.error.is_some() && panel.ticket.is_none());
    assert_eq!(requested.load(Ordering::Relaxed), 0);

    // A single remaining page goes straight to the companion and opens.
    click(&mut panel, &ctx, "打开文档…");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], 42);
    click(&mut panel, &ctx, "关闭文档");

    fs::write(&source, "two").unwrap();
    click(&mut panel, &ctx, "打开文档…");
    choose_scope(&mut panel, &ctx, "附页");
    click(&mut panel, &ctx, "继续打开");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], u64::MAX);
}

#[test]
fn native_sample_and_user_document_share_an_explicit_directory_import() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("配套表");
    let source = local_document(&dir, "用户文档.txt", "legacy:User text");
    let output = dir.path().join("recovered.txt");
    let saves = Mutex::new([source.clone(), output.clone()].into_iter());
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("data.bin"), [0xff, 0x00]).unwrap();
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Note>("Note", "plain text"));
    let games = app.try_finish(Games::assemble).unwrap();
    let ctx = Context::default();
    let rt = runtime();
    let folders = Mutex::new(
        [
            None,
            Some(dir.path().to_owned()),
            Some(folder.clone()),
            Some(folder),
        ]
        .into_iter(),
    );
    let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| match prompt {
        Prompt::Open => Some(source.clone()),
        Prompt::Save => saves.lock().unwrap().next(),
        Prompt::Directory(label) => {
            assert_eq!(label, "table folder");
            folders.lock().unwrap().next().unwrap()
        }
        _ => panic!("a directory selection must not fall back to a companion file"),
    })
    .unwrap();
    replace(&mut panel, &ctx, "{}", "7");
    click(&mut panel, &ctx, "目录 · table folder");
    click(&mut panel, &ctx, "打开示例");
    assert!(panel.ticket.is_none());
    assert_eq!(panel.error, None);
    click(&mut panel, &ctx, "打开示例");
    assert!(panel.ticket.is_none());
    assert!(panel.error.as_deref().unwrap().contains("missing table"));
    click(&mut panel, &ctx, "打开示例");
    assert_eq!(
        panel.ticket.as_ref().unwrap().data_name.as_deref(),
        Some("配套表")
    );
    assert!(panel.ticket.as_ref().unwrap().file.is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], Note::EXAMPLE.unwrap());
    click(&mut panel, &ctx, "预览副本");
    let copy = panel.copy.as_ref().unwrap();
    assert_eq!(copy.document, Note::EXAMPLE.unwrap());
    assert_eq!(copy.selection, "7");
    click(&mut panel, &ctx, "关闭文档");
    click(&mut panel, &ctx, "打开文档…");
    assert_eq!(
        panel.ticket.as_ref().unwrap().file.as_ref().unwrap().name,
        "用户文档.txt"
    );
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "保存").is_none());
    assert!(visible(&view, "另存为…").is_some());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "legacy:User text");
    click(&mut panel, &ctx, "另存为…");
    assert!(panel.error.is_some());
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "保存").is_none());
    click(&mut panel, &ctx, "另存为…");
    assert_eq!(fs::read_to_string(output).unwrap(), "legacy:User text");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "保存").is_some());
    click(&mut panel, &ctx, "文件读取范围");
    let copy = press(&mut panel, &ctx, "复制读取范围");
    assert!(
        copy.platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == "7"))
    );
}

#[test]
fn file_conflicts_and_cancelled_save_as_preserve_the_document_and_its_selection() {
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
            None,
            Some(dir.path().to_owned()),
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
    click(&mut panel, &ctx, "打开文档…");
    assert!(panel.ticket.is_none());
    assert_eq!(panel.error, None);
    click(&mut panel, &ctx, "打开文档…");
    assert_eq!(
        panel.ticket.as_ref().unwrap().data_name.as_deref(),
        Some("data.bin")
    );
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], original);
    click(&mut panel, &ctx, "预览副本");
    let saved = panel.copy.as_ref().unwrap();
    assert_eq!(saved.selection, u64::MAX.to_string());
    assert_eq!(saved.warnings, ["Keep the attachment"]);
    assert!(!output.exists());
    fs::write(&file, "changed externally").unwrap();
    // Cancelling Save As must not fall back to an in-place write.
    click(&mut panel, &ctx, "另存为…");
    assert!(!panel.unsaved());
    click(&mut panel, &ctx, "保存");
    assert!(panel.unsaved());
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "重试保存").is_some());
    // A directory is not a document. Keep the original binding and error.
    click(&mut panel, &ctx, "另存为…");
    assert!(panel.error.is_some());
    let source = panel.ticket.as_ref().unwrap().file.as_ref().unwrap();
    assert!(source.error.is_some());
    assert_eq!(source.name, "lines.txt");
    click(&mut panel, &ctx, "另存为…");
    assert_eq!(panel.error, None);
    assert!(!panel.unsaved());
    let target = panel.ticket.as_ref().unwrap().file.as_ref().unwrap();
    assert_eq!(target.name, "copy.txt");
    assert_eq!(target.selection.as_deref(), Some("18446744073709551615"));
    assert_eq!(fs::read_to_string(file).unwrap(), "changed externally");
    assert_eq!(fs::read_to_string(output).unwrap(), original);
    assert_eq!(answer(&panel)["result"], original);
    click(&mut panel, &ctx, "关闭文档");
    assert!(panel.ticket.is_none());
    assert!(panel.answer.is_none() && panel.copy.is_none());
    click(&mut panel, &ctx, "打开文档…");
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
    click(&mut panel, &ctx, "打开文档…");
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "只读").is_some());
    assert!(visible(&view, "预览副本").is_none());
    assert!(visible(&view, "另存为…").is_none());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "note");
    let raw_only = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&raw_only, "复制全文").is_some());
    assert!(visible(&raw_only, "概览").is_none());
}

#[test]
fn a_public_command_keeps_the_installation_index_of_each_active_contributor() {
    use metatorio_games::{Capability, Operation, Provider, Selected, Service, select_providers};

    struct Pigments;
    impl Capability for Pigments {
        const GAME: &'static str = Note::GAME;
        const ID: &'static str = "pigments";
        const COMPOSE: bool = true;
        type Provider = &'static str;
    }
    impl Operation for Pigments {
        type Document = Note;
        type Input = Empty;
        fn supports(note: &Note, selected: Selected<'_, Self>) -> Result<(), String> {
            if note.1 == 7 && selected.id() == "red" {
                return Err("This paper cannot use red".into());
            }
            Ok(())
        }
        fn invoke<'a>(
            _: &'a Note,
            selected: Selected<'a, Self>,
            _: Empty,
        ) -> Result<impl metatorio_games::Response + 'a, String> {
            Ok(*selected.provider)
        }
    }
    let mut app = App::new();
    app.provide::<Game>(Game::document::<Note>("Note", "plain text"));
    app.provide::<Service>(Service::command::<Pigments>("Ink", "Inspect one pigment"));
    for (id, name) in [("red", "carmine"), ("green", "jade"), ("blue", "indigo")] {
        app.provide::<Provider>(Provider::new::<Pigments>(id, name, "ink", Arc::new(name)));
    }
    let games = select_providers(
        app.try_finish(Games::assemble).unwrap(),
        "note/pigments=blue+red",
    )
    .unwrap();
    assert!(games.select::<Pigments>(Some("green")).is_err());
    assert_eq!(games.descriptors()[0].capabilities[0].providers.len(), 3);

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data.bin");
    fs::write(&data, [0xff, 0x00]).unwrap();
    let rt = runtime();
    let ctx = Context::default();
    let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| match prompt {
        Prompt::Companion(_) => Some(data.clone()),
        _ => unreachable!(),
    })
    .unwrap();
    replace(&mut panel, &ctx, "{}", "7");
    click(&mut panel, &ctx, "打开示例");
    click(&mut panel, &ctx, "基础求解");
    click(&mut panel, &ctx, "Ink · pigments");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "运行").is_none());
    click(&mut panel, &ctx, "请选择实现");
    let options = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&options, "carmine · red").is_some());
    assert!(visible(&options, "jade · green").is_none());
    click(&mut panel, &ctx, "carmine · red");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "运行").is_none());
    if visible(&frame(&mut panel, &ctx, vec![]), "indigo · blue").is_none() {
        click(&mut panel, &ctx, "请选择实现");
    }
    click(&mut panel, &ctx, "indigo · blue");
    click(&mut panel, &ctx, "运行");
    let reply = answer(&panel);
    assert_eq!(reply["provider"], "blue");
    assert_eq!(reply["result"], "indigo");
}

#[test]
fn independent_proposals_show_the_provider_and_expire_after_selection_and_undo() {
    use metatorio_games::{
        Capability, Editable, Editor, Operation, Proposal, Provider, ReportView, Response,
        Selected, Service,
    };

    struct Card(String, Games);
    struct Rename;
    impl Capability for Rename {
        const GAME: &'static str = Card::GAME;
        const ID: &'static str = "rename";
        type Provider = ();
    }
    impl Document for Card {
        const GAME: &'static str = "card";
        const EXAMPLE: Option<&'static str> = Some("initial");
        type Selection = Empty;
        type Solve = Empty;
        fn open(
            games: &Games,
            _: &mut ecs_app::Slots<'_>,
            source: Source<'_>,
            _: Empty,
        ) -> Result<Self, String> {
            Ok(Self(source.document.to_owned(), games.clone()))
        }
        fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
            Ok(metatorio_games::present(&self.0, |_| {
                let mut view = ReportView::default();
                for (provider, value) in [("north", "N"), ("east", "E")] {
                    view.propose(
                        self.1.select::<Rename>(Some(provider)).unwrap(),
                        "采用",
                        &value.to_owned(),
                    );
                }
                view
            }))
        }
    }
    impl Writable for Card {
        fn save(&self) -> Result<String, String> {
            Ok(self.0.clone())
        }
        fn selection(&self) -> Empty {
            Empty {}
        }
    }
    impl Editable for Card {
        type Draft<'a> = String;
        fn propose(
            &self,
            apply: impl FnOnce(&mut String) -> Result<(), String>,
        ) -> Result<Option<Self>, String> {
            let mut next = self.0.clone();
            apply(&mut next)?;
            Ok((next != self.0).then(|| Card(next, self.1.clone())))
        }
    }
    impl Editor for Rename {
        type Document = Card;
        type Change = String;
        fn edit(
            _: &Card,
            draft: &mut String,
            selected: Selected<'_, Self>,
            change: String,
        ) -> Result<(), String> {
            *draft = format!("{}-{change}", selected.id());
            Ok(())
        }
    }
    // This operation offers a prepared version without an editor or summary.
    struct Number;
    impl Capability for Number {
        const GAME: &'static str = Card::GAME;
        const ID: &'static str = "number";
        type Provider = ();
    }
    impl Operation for Number {
        type Document = Card;
        type Input = u64;
        fn invoke<'a>(
            _: &'a Card,
            _: Selected<'a, Self>,
            number: u64,
        ) -> Result<impl Response + 'a, String> {
            Ok(number)
        }
    }
    impl Proposal for Number {
        const LABEL: &'static str = "采用编号";
        fn prepare<'a>(
            card: &'a Card,
            draft: &mut <Self::Document as Editable>::Draft<'_>,
            selected: Selected<'a, Self>,
            number: u64,
        ) -> Result<impl Response + 'a, String> {
            *draft = number.to_string();
            Self::invoke(card, selected, number)
        }
    }
    let mut app = App::new();
    app.provide::<Game>(Game::writable::<Card>("Card", "test"));
    app.provide::<Service>(Service::editor::<Rename>("Rename", "test"));
    app.provide::<Service>(Service::proposal::<Number>("Number", "test"));
    app.provide::<Provider>(
        Provider::new::<Number>("serial", "Serial", "test", Arc::new(())).preferred(),
    );
    for id in ["north", "east"] {
        app.provide::<Provider>(Provider::new::<Rename>(id, id, "test", Arc::new(())));
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("card.txt");
    let selected = file.clone();
    let rt = runtime();
    let ctx = Context::default();
    let mut panel = GamesPanel::new(
        app.try_finish(Games::assemble).unwrap(),
        rt.handle().clone(),
        move |prompt| {
            assert!(matches!(prompt, Prompt::Save));
            Some(selected.clone())
        },
    )
    .unwrap();
    click(&mut panel, &ctx, "打开示例");
    click(&mut panel, &ctx, "运行");
    let original = panel.ticket.as_ref().unwrap().session.clone();
    assert_eq!(answer(&panel)["result"], "initial");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用 · rename/east").is_some());
    click(&mut panel, &ctx, "采用 · rename/north");
    assert!(panel.answer.is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "north-N");
    click(&mut panel, &ctx, "撤销");
    assert_ne!(panel.ticket.as_ref().unwrap().session, original);
    assert!(!panel.unsaved());
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "已自动保存").is_none());
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用 · rename/east").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "initial");
    click(&mut panel, &ctx, "采用 · rename/east");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "east-E");

    click(&mut panel, &ctx, "基础求解");
    click(&mut panel, &ctx, "Number · number");
    replace(&mut panel, &ctx, "{}", "17");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], 17);
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用编号").is_some());
    replace(&mut panel, &ctx, "17", "23");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用编号").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], 23);
    // Saving the current version must preserve the exact reviewed action.
    let offer = panel.answer.as_ref().unwrap().query.actions[0].id.clone();
    assert!(panel.unsaved());
    click(&mut panel, &ctx, "另存为…");
    assert_eq!(fs::read_to_string(&file).unwrap(), "east-E");
    assert!(!panel.unsaved());
    assert_eq!(panel.answer.as_ref().unwrap().query.actions[0].id, offer);
    // Adoption committed in memory even though an external edit blocks
    // auto-save. A preview must not clear the warning or move the save point.
    fs::write(&file, "other").unwrap();
    click(&mut panel, &ctx, "采用编号");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用编号").is_none());
    assert!(panel.unsaved());
    assert_eq!(fs::read_to_string(&file).unwrap(), "other");
    click(&mut panel, &ctx, "预览副本");
    assert_eq!(panel.copy.as_ref().unwrap().document, "23");
    click(&mut panel, &ctx, "关闭文档");
    click(&mut panel, &ctx, "继续编辑");
    fs::write(&file, "east-E").unwrap();
    click(&mut panel, &ctx, "重试保存");
    assert!(!panel.unsaved());
    assert_eq!(fs::read_to_string(&file).unwrap(), "23");
    click(&mut panel, &ctx, "撤销");
    assert_eq!(fs::read_to_string(&file).unwrap(), "east-E");
    assert!(panel.copy.is_none());
    click(&mut panel, &ctx, "Number");
    click(&mut panel, &ctx, "基础求解");
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "east-E");

    // A no-op consumes the suggestions but does not destroy the redo branch.
    click(&mut panel, &ctx, "采用 · rename/east");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用 · rename/north").is_none());
    click(&mut panel, &ctx, "重做");
    assert_eq!(fs::read_to_string(&file).unwrap(), "23");
}

#[test]
fn summary_is_opt_in_and_never_replaces_the_exact_query_receipt() {
    use metatorio_games::{AssetKey, Assets, ReportView, Response, present};
    struct Series;
    impl Document for Series {
        const GAME: &'static str = "series";
        const EXAMPLE: Option<&'static str> = Some("measurements");
        type Selection = Empty;
        type Solve = Empty;
        fn open(
            _: &Games,
            _: &mut ecs_app::Slots<'_>,
            _: Source<'_>,
            _: Empty,
        ) -> Result<Self, String> {
            Ok(Self)
        }
        fn assets(&self) -> Option<Assets> {
            Some(Assets::new(|key| {
                if *key != AssetKey::new("meter", u64::MAX - 1) {
                    return Ok(None);
                }
                let mut bytes = vec![];
                {
                    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
                    encoder.set_color(png::ColorType::Rgba);
                    encoder
                        .write_header()
                        .unwrap()
                        .write_image_data(&[255, 0, 0, 128, 0, 0, 255, 255])
                        .unwrap();
                }
                Ok(Some(bytes))
            }))
        }
        fn solve(&self, _: Empty) -> Result<impl Response, String> {
            let values = (0..25).map(|i| u64::MAX - i).collect::<Vec<_>>();
            Ok(present((values, "温度".repeat(6000)), |(values, _)| {
                let mut view = ReportView::default();
                view.fact("首项", values[0]);
                view.notes.push("<b>原始读数</b>".into());
                view.table_with_icons(
                    "仪表",
                    ["编号", "单位"],
                    values,
                    |v| [v.to_string(), "°C".into()],
                    |&v| (v == u64::MAX - 1).then(|| AssetKey::new("meter", v)),
                );
                view
            }))
        }
    }
    let mut app = App::new();
    app.provide::<Game>(Game::document::<Series>("Series", "readings"));
    let rt = runtime();
    let ctx = Context::default();
    let mut panel = GamesPanel::new(
        app.try_finish(Games::assemble).unwrap(),
        rt.handle().clone(),
        |_| unreachable!(),
    )
    .unwrap();
    click(&mut panel, &ctx, "打开示例");
    click(&mut panel, &ctx, "运行");
    let deadline = Instant::now() + Duration::from_secs(5);
    let summary = loop {
        let frame = frame(&mut panel, &ctx, vec![]);
        if frame
            .shapes
            .iter()
            .any(|s| s.shape.texture_id() != egui::TextureId::default())
        {
            break frame;
        }
        assert!(Instant::now() < deadline, "missing report icon");
        std::thread::sleep(Duration::from_millis(2));
    };
    for text in [
        "概览",
        "首项",
        "18446744073709551615",
        "<b>原始读数</b>",
        "仪表",
        "显示 20 / 25 行",
        "单位",
        "°C",
    ] {
        assert!(visible(&summary, text).is_some(), "missing {text}");
    }
    let image = |output: &egui::FullOutput| {
        let mut images = output
            .shapes
            .iter()
            .filter(|s| s.shape.texture_id() != egui::TextureId::default());
        let icon = images.next().expect("one illustrated row");
        assert!(images.next().is_none());
        let rect = icon.shape.visual_bounding_rect();
        assert!(icon.clip_rect.contains(rect.center()));
        (icon.shape.texture_id(), rect)
    };
    let (id, rect) = image(&summary);
    let label = visible(&summary, "18446744073709551614").unwrap();
    assert!(rect.right() < label.x && (rect.center().y - label.y).abs() < 2.);
    assert!((rect.width() / rect.height() - 2.).abs() < 0.01);
    let next = frame(&mut panel, &ctx, vec![]);
    assert_eq!(image(&next).0, id);
    assert!(!next.textures_delta.set.iter().any(|(key, _)| *key == id));
    let raw = panel.answer.as_ref().unwrap().query.raw.clone();
    assert!(raw.contains("18446744073709551615"));
    assert!(raw.len() > 12_000);
    click(&mut panel, &ctx, "原始 JSON");
    let preview = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&preview, "首项").is_none());
    assert!(visible(&preview, "仅显示开头，复制可获取完整原文。").is_some());
    frame(
        &mut panel,
        &ctx,
        vec![
            Event::PointerMoved(pos2(740., 320.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -400.),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let scrolled = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&scrolled, "仅显示开头，复制可获取完整原文。").is_none());
    let copied = press(&mut panel, &ctx, "复制全文");
    assert!(
        copied
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == &raw))
    );
    click(&mut panel, &ctx, "运行");
    let replaced = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&replaced, "首项").is_some());
    // Repeating a report on the same session reuses the published asset.
    assert_eq!(image(&replaced).0, id);
    click(&mut panel, &ctx, "关闭文档");
    assert!(panel.answer.is_none());
    assert!(ctx.tex_manager().read().meta(id).is_none());
}

// Run with the same game-only feature set and opt-in process manifest as
// the minimal CLI. Neither the workspace nor a local Factorio install is used.
#[cfg(all(feature = "games", feature = "highs"))]
#[test]
#[ignore = "requires bundle/factorio-lua, bundle/insights and the sorter manifest"]
fn review_and_adopt_a_sorter_plan_without_a_project_workspace() {
    let rt = runtime();
    let games = metatorio_bundle::configured_games().unwrap();
    for scope in ["地面车间", "带地点的相同需求"] {
        let ctx = Context::default();
        let dir = tempfile::tempdir().unwrap();
        let source = local_document(
            &dir,
            "sample.metatorio",
            include_str!("../../../../example/extensions/sorter/sample.metatorio"),
        );
        let data = local_document(
            &dir,
            "dump.json",
            include_str!("../../../../example/extensions/sorter/dump.json"),
        );
        let mut panel = GamesPanel::new(games.clone(), rt.handle().clone(), move |prompt| {
            Some(match prompt {
                Prompt::Open => source.clone(),
                Prompt::Companion(_) => data.clone(),
                _ => panic!("adoption must not prompt for a new destination"),
            })
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "factorio").unwrap();
        click(&mut panel, &ctx, "打开文档…");
        choose_scope(&mut panel, &ctx, scope);
        click(&mut panel, &ctx, "继续打开");
        let service = |id: &str| {
            panel.games[panel.game]
                .capabilities
                .iter()
                .find(|s| s.id == id)
                .unwrap()
        };
        let plan = service("plan").clone();
        let startup = service("startup").clone();
        let planner = plan.providers.iter().find(|p| p.id == "physical").unwrap();
        click(&mut panel, &ctx, "基础求解");
        click(&mut panel, &ctx, &format!("{} · {}", plan.label, plan.id));
        click(
            &mut panel,
            &ctx,
            &format!("默认 · {}", plan.default_provider.unwrap()),
        );
        click(
            &mut panel,
            &ctx,
            &format!("{} · {}", planner.label, planner.id),
        );
        click(&mut panel, &ctx, "运行");
        let result = answer(&panel);
        assert_eq!(result["provider"], planner.id);
        let cost = result["result"]["result"]["report"]["plan"]["objective"]
            .as_f64()
            .unwrap();
        assert!((cost - 10.).abs() < 1e-8);
        assert!(!panel.unsaved());
        let adopt = panel
            .answer
            .as_ref()
            .unwrap()
            .query
            .actions
            .first()
            .unwrap()
            .label
            .clone();
        click(&mut panel, &ctx, &adopt);
        assert!(!panel.unsaved());
        assert!(panel.ticket.as_ref().unwrap().can_undo);
        click(&mut panel, &ctx, "运行");
        assert_eq!(answer(&panel)["provider"], planner.id);
        assert!(panel.answer.as_ref().unwrap().query.actions.is_empty());
        click(&mut panel, &ctx, "撤销");
        assert!(!panel.unsaved());
        click(&mut panel, &ctx, "重做");
        click(&mut panel, &ctx, &plan.label);
        click(
            &mut panel,
            &ctx,
            &format!("{} · {}", startup.label, startup.id),
        );
        click(&mut panel, &ctx, "运行");
        let checked = answer(&panel);
        let point = &checked["result"]["result"];
        assert_eq!(point["active"], 3);
        assert_eq!(point["blocked"], 3);
        let returned: f64 = point["missing"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["resource"]["flow"]["Item"]["id"] == "die")
            .map(|m| m["returned"].as_f64().unwrap())
            .sum();
        assert!((returned - 12.).abs() < 1e-8);
    }
}

#[cfg(all(feature = "dsp", feature = "highs"))]
mod installed_game {
    use super::*;

    // Keep installations and their derived data out of the repository.
    #[test]
    #[ignore = "requires METATORIO_DSP_ROOT and a matching METATORIO_DSP_CATALOG file"]
    fn installed_dsp_example_matches_prebuilt_data_through_the_native_panel() {
        let root = PathBuf::from(std::env::var_os("METATORIO_DSP_ROOT").unwrap());
        let file = PathBuf::from(std::env::var_os("METATORIO_DSP_CATALOG").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let original_order = include_str!("../../../metatorio-dsp/examples/iron.json");
        let source = local_document(&dir, "iron.json", original_order);
        let rt = runtime();
        let ctx = Context::default();
        let games = metatorio_bundle::configured_games().unwrap();
        let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
            Some(match prompt {
                Prompt::Open => source.clone(),
                Prompt::Directory(_) => root.clone(),
                Prompt::Companion(_) => file.clone(),
                _ => panic!("unexpected save"),
            })
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "dsp").unwrap();
        let descriptor = panel.games[panel.game].document.as_ref().unwrap();
        let folder = format!("目录 · {}", descriptor.data_directory.as_ref().unwrap());
        let open_iron = |panel: &mut GamesPanel| {
            click(panel, &ctx, "打开文档…");
            click(panel, &ctx, "生产规划");
            click(panel, &ctx, "基础求解");
            click(panel, &ctx, "运行");
        };
        click(&mut panel, &ctx, "新建项目");
        let starter = answer(&panel);
        assert_eq!(starter["result"]["automatic"], true);
        assert_eq!(starter["result"]["column_generation"], true);
        assert!(
            starter["result"]["balances"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["item"] == 1101 && row["target"] == 3. && row["product"] == 3.)
        );
        let purchase_hint = |panel: &GamesPanel, item: &str| {
            let query = &panel.answer.as_ref().unwrap().query;
            let problem = query.problem.as_ref().unwrap();
            problem
                .hints
                .iter()
                .find(|h| h.initial.get("item").is_some_and(|id| id == item))
                .unwrap()
                .label
                .clone()
        };
        click(&mut panel, &ctx, "已有产线 · 0");
        let iron_hint = purchase_hint(&panel, "1101");
        assert!(visible(&frame(&mut panel, &ctx, vec![]), &iron_hint).is_some());
        click(&mut panel, &ctx, "自动规划");
        assert!(visible(&frame(&mut panel, &ctx, vec![]), &iron_hint).is_none());
        assert_eq!(
            answer(&panel)["result"]["balances"],
            starter["result"]["balances"]
        );

        // Follow the actual failed plan's suggestion. A prefilled purchase
        // is not an order until the player confirms it.
        click(&mut panel, &ctx, "编辑");
        replace(&mut panel, &ctx, "3", "5");
        replace(&mut panel, &ctx, "按名称或编号筛选", "6006");
        click(&mut panel, &ctx, "铁块");
        click(&mut panel, &ctx, "宇宙矩阵");
        click(&mut panel, &ctx, "应用本行");
        let hint = purchase_hint(&panel, "1208");
        let session = panel.ticket.as_ref().unwrap().session.clone();
        click(&mut panel, &ctx, &hint);
        assert_eq!(panel.ticket.as_ref().unwrap().session, session);
        click(&mut panel, &ctx, "确认添加");
        let plan = answer(&panel);
        let balances = plan["result"]["balances"].as_array().unwrap();
        assert!(
            balances
                .iter()
                .any(|b| b["item"] == 6006 && b["target"] == 5.)
        );
        let photons = balances.iter().find(|b| b["item"] == 1208).unwrap();
        assert!((photons["purchase"].as_f64().unwrap() - 5.).abs() < 1e-8);
        click(&mut panel, &ctx, "关闭文档");
        click(&mut panel, &ctx, "放弃修改并关闭");
        open_iron(&mut panel);
        let from_file = answer(&panel);
        let preview = frame(&mut panel, &ctx, vec![]);
        assert!(visible(&preview, "等效设备").is_some());
        assert!(visible(&preview, "生产线").is_some());
        assert!(visible(&preview, "电弧熔炉").is_some());
        let result = &from_file["result"];
        assert_eq!(result["lines"].as_array().unwrap().len(), 2);
        assert_eq!(result["active_machines"], 4.0);
        assert!(
            result["balances"].as_array().unwrap().iter().any(|row| {
                row["item"] == 1101 && row["product"] == 3.0 && row["target"] == 3.0
            })
        );
        click(&mut panel, &ctx, "关闭文档");
        click(&mut panel, &ctx, &folder);
        open_iron(&mut panel);
        assert_eq!(answer(&panel), from_file);
        assert!(visible(&frame(&mut panel, &ctx, vec![]), "生产线").is_some());
        click(&mut panel, &ctx, "未指定");
        click(&mut panel, &ctx, "columns");
        assert!(panel.answer.is_none());
        assert_eq!(panel.input.text().unwrap(), r#"{"method":"columns"}"#);
        click(&mut panel, &ctx, "还原全部输入");
        click(&mut panel, &ctx, "使用完整 JSON");
        replace(&mut panel, &ctx, "{}", r#"{"automatic":true}"#);
        click(&mut panel, &ctx, "运行");
        let original = panel.ticket.as_ref().unwrap().session.clone();
        assert_eq!(answer(&panel)["result"]["active_machines"], 1.5);
        click(&mut panel, &ctx, "采纳方案 · 追加 2 条产线");
        assert!(panel.ticket.as_ref().unwrap().modified);
        assert!(
            panel
                .ticket
                .as_ref()
                .unwrap()
                .file
                .as_ref()
                .unwrap()
                .protected
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("iron.json")).unwrap(),
            original_order
        );
        assert_ne!(panel.ticket.as_ref().unwrap().session, original);
        click(&mut panel, &ctx, "运行");
        assert_eq!(answer(&panel)["result"]["active_machines"], 1.5);
        click(&mut panel, &ctx, "撤销");
        click(&mut panel, &ctx, "运行");
        assert_eq!(answer(&panel), from_file);
        click(&mut panel, &ctx, "重做");
        click(&mut panel, &ctx, "运行");
        assert_eq!(answer(&panel)["result"]["active_machines"], 1.5);
    }
}

#[cfg(feature = "workspace")]
mod bundled_plugins {
    use super::*;
    fn foundry_panel(
        rt: &tokio::runtime::Runtime,
        disable_editor: bool,
    ) -> (tempfile::TempDir, GamesPanel) {
        let mut games = App::new()
            .add(metatorio_bundle::bundled_games)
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
        let dir = tempfile::tempdir().unwrap();
        let order = local_document(
            &dir,
            "brass.json",
            include_str!("../../../metatorio-foundry/fixtures/brass-oriented.json"),
        );
        let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
            assert!(matches!(prompt, Prompt::Open));
            Some(order.clone())
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "foundry").unwrap();
        (dir, panel)
    }

    #[test]
    fn disabling_the_editor_preserves_the_writer_and_base_solve() {
        let rt = runtime();
        let ctx = Context::default();
        let (_dir, mut panel) = foundry_panel(&rt, true);
        click(&mut panel, &ctx, "打开文档…");
        panel.operation = panel.games[panel.game]
            .capabilities
            .iter()
            .position(|s| s.id == "parameters");
        let service = panel.service().unwrap();
        assert!(service.is_editor() && service.unavailable.is_some());
        let view = frame(&mut panel, &ctx, vec![]);
        assert!(visible(&view, "应用修改").is_none());
        assert!(visible(&view, "读取当前字段与可选值").is_none());
        click(&mut panel, &ctx, "预览副本");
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
    #[cfg(any(feature = "highs", feature = "microlp"))]
    fn worksheet_keeps_an_infeasible_edit_and_consent_only_in_the_open_project() {
        let rt = runtime();
        let ctx = Context::default();
        let (dir, mut panel) = foundry_panel(&rt, false);
        click(&mut panel, &ctx, "打开文档…");
        assert!(panel.answer.is_none() && panel.error.is_none());
        click(&mut panel, &ctx, "同意并求解");
        let initial = answer(&panel)["result"]["answer"]["cost"].as_f64().unwrap();
        assert!((initial - 625.).abs() < 1e-5);

        // The order is valid but the selected mixer would need 1500 SU,
        // beyond the network's 1000 SU. The failed solve cannot roll it back.
        // Hide the previous report's identical mixer label before picking
        // that machine from the order's drop-down.
        click(&mut panel, &ctx, "原始 JSON");
        click(&mut panel, &ctx, "编辑");
        replace(&mut panel, &ctx, "100", "200");
        click(&mut panel, &ctx, "自动");
        click(&mut panel, &ctx, "mixer@1");
        click(&mut panel, &ctx, "应用本行");
        assert!(panel.error.is_some() && panel.answer.is_none());
        assert!(panel.ticket.as_ref().unwrap().can_undo);
        assert!(!panel.unsaved());
        let saved_order = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(dir.path().join("brass.json")).unwrap()).unwrap()
        };
        let saved = saved_order();
        assert_eq!(saved["selected_machine"], "mixer@1");
        assert_eq!(saved["target_per_second"], 200.);
        click(&mut panel, &ctx, "撤销");
        assert_eq!(answer(&panel)["result"]["answer"]["cost"], initial);
        click(&mut panel, &ctx, "重做");
        assert!(panel.error.is_some() && panel.answer.is_none());
        click(&mut panel, &ctx, "编辑");
        replace(&mut panel, &ctx, "200", "50");
        click(&mut panel, &ctx, "应用本行");
        let reduced = answer(&panel)["result"]["answer"]["cost"].as_f64().unwrap();
        assert!((reduced - 375.).abs() < 1e-5);

        // Extend a draft into one transaction across two groups. A rejected
        // copper price must not publish the target or discard either draft.
        let before = saved_order();
        let session = panel.ticket.as_ref().unwrap().session.clone();
        click(&mut panel, &ctx, "编辑");
        replace(&mut panel, &ctx, "50", "80");
        click(&mut panel, &ctx, "一起修改");
        click(&mut panel, &ctx, "编辑");
        replace(&mut panel, &ctx, "0", "-1");
        click(&mut panel, &ctx, "应用全部");
        assert!(panel.error.is_some() && panel.unsaved());
        assert_eq!(panel.ticket.as_ref().unwrap().session, session);
        assert_eq!(saved_order(), before);
        replace(&mut panel, &ctx, "-1", "2");
        click(&mut panel, &ctx, "应用全部");
        let cost = answer(&panel)["result"]["answer"]["cost"].as_f64().unwrap();
        // 40 batches/s, each using one copper and 15 mixer seconds.
        assert!((cost - 40. * (15. + 2.)).abs() < 1e-5);
        let changed = saved_order();
        assert_eq!(changed["target_per_second"], 80.);
        assert_eq!(changed["supplies"][0]["cost_per_unit"], 2.);
        click(&mut panel, &ctx, "撤销");
        assert_eq!(saved_order(), before);
        assert_eq!(answer(&panel)["result"]["answer"]["cost"], reduced);

        click(&mut panel, &ctx, "关闭文档");
        click(&mut panel, &ctx, "打开文档…");
        assert!(panel.answer.is_none() && panel.error.is_none());
        assert!(visible(&frame(&mut panel, &ctx, vec![]), "同意并求解").is_some());
        click(&mut panel, &ctx, "同意并求解");
        assert_eq!(answer(&panel)["result"]["answer"]["cost"], reduced);
    }

    #[test]
    fn foundry_editor_publishes_geometry_with_unchanged_lp_and_preserves_rejected_draft() {
        let rt = runtime();
        let ctx = Context::default();
        let (dir, mut panel) = foundry_panel(&rt, false);
        click(&mut panel, &ctx, "打开文档…");
        let first = panel.ticket.as_ref().unwrap().session.clone();
        click(&mut panel, &ctx, "混料订单");
        click(&mut panel, &ctx, "基础求解");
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
        assert!(panel.service().unwrap().is_editor());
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
        assert!(!panel.unsaved());
        let saved = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(dir.path().join("brass.json")).unwrap()).unwrap()
        };
        assert_eq!(
            saved()["machines"][0]["footprint"]["orientation"],
            "mirror-east"
        );
        // A fresh form, never the stale schema, is published under the new ticket.
        assert_eq!(
            answer(&panel)["result"]["properties"][KEY]["default"],
            "mirror-east"
        );
        assert_eq!(panel.input.text().unwrap(), "{}");
        click(&mut panel, &ctx, "撤销");
        assert!(!panel.unsaved());
        assert_eq!(saved()["machines"][0]["footprint"]["orientation"], "north");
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
        click(&mut panel, &ctx, "另存为…");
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
        click(&mut panel, &ctx, "预览副本");
        let copy = panel.copy.as_ref().unwrap();
        let json: serde_json::Value = serde_json::from_str(&copy.document).unwrap();
        assert_eq!(saved(), json);
        assert_eq!(
            json["machines"][0]["footprint"]["orientation"],
            "mirror-east"
        );
        assert!(!panel.unsaved());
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
        let (_dir, mut panel) = foundry_panel(&rt, false);
        click(&mut panel, &ctx, "打开文档…");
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
            .block_on(metatorio_workspace::edit_game_document(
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
            .block_on(metatorio_workspace::save_game_document(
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
            .add(metatorio_bundle::bundled_games)
            .try_finish(Games::assemble)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scope.metatorio");
        let dump = dir.path().join("dump.json");
        use metatorio_core::{
            LocalActivity, Location, PlanColumn, ProcessMechanic, process::orbital_export,
        };
        use metatorio_runtime::{AppDocument, MechanicId, ProductionEntry};
        let mut document: AppDocument = serde_json::from_str(include_str!(
            "../../../../example/extensions/purchases/sample.metatorio"
        ))
        .unwrap();
        let orbital = &mut document.projects[0].scopes[1];
        let scope_name = orbital.name.clone();
        let export = LocalActivity::process(ProcessMechanic {
            process: orbital_export(),
            item: Some("se-arcosphere".into()),
            peer: Some(Location::space()),
            ..Default::default()
        });
        orbital.mechanics.push(ProductionEntry {
            id: MechanicId(6),
            enabled: false,
            mechanic: PlanColumn::placed(export, Some(Location::planet("nauvis"))),
        });
        fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();
        fs::write(
            &dump,
            include_bytes!("../../../../example/extensions/purchases/dump.json"),
        )
        .unwrap();
        let mut panel = GamesPanel::new(games, rt.handle().clone(), move |prompt| {
            Some(match prompt {
                Prompt::Open => file.clone(),
                Prompt::Companion(_) => dump.clone(),
                Prompt::Directory(_) => panic!("this reader has no directory import"),
                _ => panic!("never save automatically"),
            })
        })
        .unwrap();
        panel.game = panel.games.iter().position(|g| g.id == "factorio").unwrap();
        click(&mut panel, &ctx, "打开文档…");
        choose_scope(&mut panel, &ctx, &scope_name);
        click(&mut panel, &ctx, "继续打开");
        panel.operation = panel.games[panel.game]
            .capabilities
            .iter()
            .position(|s| s.id == "review");
        panel.reset_input();
        click(&mut panel, &ctx, "读取当前字段与可选值");
        let rows =
            |panel: &GamesPanel| answer(panel)["result"]["properties"]["row"]["oneOf"].clone();
        assert_eq!(rows(&panel)[0]["const"], "project/1/factory/5/row/6");
        click(&mut panel, &ctx, "继承项目");
        click(&mut panel, &ctx, "仅启用行");
        assert_eq!(
            panel.input.text().unwrap(),
            r#"{"include-disabled":"exclude"}"#
        );
        click(&mut panel, &ctx, "应用修改");
        assert!(answer(&panel)["result"]["properties"].get("row").is_none());
        click(&mut panel, &ctx, "撤销");
        assert_eq!(rows(&panel)[0]["const"], "project/1/factory/5/row/6");
        click(&mut panel, &ctx, "使用完整 JSON");
        replace(
            &mut panel,
            &ctx,
            "{}",
            r#"{"row":"project/1/factory/5/row/6","status":"pending"}"#,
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
