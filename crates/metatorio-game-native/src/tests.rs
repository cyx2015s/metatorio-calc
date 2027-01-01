use super::*;
use ecs_app::App;
use egui::Context;
#[path = "../tests/support/frames.rs"]
mod frames;
use frames::*;
use metatorio_games::Games;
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

fn window(
    ctx: &Context,
    games: Games,
    handle: Handle,
    pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
) -> Result<Window, String> {
    Window::new(ctx, Arc::new(DocumentHost::new(games)), handle, pick, [])
}
fn form(window: &Window) -> &GamesPanel {
    let sheets = &window.views.sheets;
    window
        .selected
        .as_ref()
        .and_then(|id| sheets.open.get(&id.id))
        .unwrap_or(&sheets.launcher)
}

fn choose_scope(panel: &mut Window, ctx: &Context, name: &str) {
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

fn answer(panel: &Window) -> serde_json::Value {
    let page = form(panel);
    assert_eq!(page.error, None);
    serde_json::from_str(&page.answer.as_ref().unwrap().query.raw).unwrap()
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
    let mut panel = window(
        &ctx,
        games,
        rt.handle().clone(),
        move |prompt| match prompt {
            Prompt::Open => Some(chosen.clone()),
            Prompt::Companion(_) => {
                prompts.fetch_add(1, Ordering::Relaxed);
                Some(index.clone())
            }
            _ => unreachable!(),
        },
    )
    .unwrap();
    if visible(&frame(&mut panel, &ctx, vec![]), "笔记").is_some() {
        click(&mut panel, &ctx, "笔记");
        click(&mut panel, &ctx, "期刊 · pages");
    }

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
    assert!(form(&panel).error.is_some() && form(&panel).ticket.is_none());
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
    let mut panel = window(
        &ctx,
        games,
        rt.handle().clone(),
        move |prompt| match prompt {
            Prompt::Open => Some(source.clone()),
            Prompt::Save(_) => saves.lock().unwrap().next(),
            Prompt::Directory(label) => {
                assert_eq!(label, "table folder");
                folders.lock().unwrap().next().unwrap()
            }
            _ => panic!("a directory selection must not fall back to a companion file"),
        },
    )
    .unwrap();
    replace(&mut panel, &ctx, "{}", "7");
    click(&mut panel, &ctx, "目录 · table folder");
    click(&mut panel, &ctx, "打开示例");
    assert!(form(&panel).ticket.is_none());
    assert_eq!(form(&panel).error, None);
    click(&mut panel, &ctx, "打开示例");
    assert!(form(&panel).ticket.is_none());
    assert!(
        form(&panel)
            .error
            .as_deref()
            .unwrap()
            .contains("missing table")
    );
    click(&mut panel, &ctx, "打开示例");
    assert_eq!(
        form(&panel).ticket.as_ref().unwrap().data_name.as_deref(),
        Some("配套表")
    );
    assert!(form(&panel).ticket.as_ref().unwrap().file.is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], Note::EXAMPLE.unwrap());
    click(&mut panel, &ctx, "预览副本");
    let copy = form(&panel).copy.as_ref().unwrap();
    assert_eq!(copy.document, Note::EXAMPLE.unwrap());
    assert_eq!(copy.selection, "7");
    click(&mut panel, &ctx, "关闭文档");
    click(&mut panel, &ctx, "打开文档…");
    assert_eq!(
        form(&panel)
            .ticket
            .as_ref()
            .unwrap()
            .file
            .as_ref()
            .unwrap()
            .name,
        "用户文档.txt"
    );
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "保存").is_none());
    assert!(visible(&view, "另存为…").is_some());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "legacy:User text");
    click(&mut panel, &ctx, "另存为…");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "知道了").is_some());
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
    let mut panel = window(&ctx, games, rt.handle().clone(), move |prompt| {
        if let Prompt::Companion(label) = prompt {
            assert_eq!(label, "binary table");
        }
        requests.lock().unwrap().next().unwrap()
    })
    .unwrap();
    replace(&mut panel, &ctx, "{}", &u64::MAX.to_string());
    click(&mut panel, &ctx, "打开文档…");
    assert!(form(&panel).ticket.is_none());
    assert_eq!(form(&panel).error, None);
    click(&mut panel, &ctx, "打开文档…");
    assert_eq!(
        form(&panel).ticket.as_ref().unwrap().data_name.as_deref(),
        Some("data.bin")
    );
    let view = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&view, "Keep the attachment").is_some());
    assert!(visible(&view, "应用修改").is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], original);
    click(&mut panel, &ctx, "预览副本");
    let saved = form(&panel).copy.as_ref().unwrap();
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
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "知道了").is_some());
    let source = form(&panel).ticket.as_ref().unwrap().file.as_ref().unwrap();
    assert!(source.error.is_some());
    assert_eq!(source.name, "lines.txt");
    click(&mut panel, &ctx, "另存为…");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "知道了").is_none());
    assert!(!panel.unsaved());
    let target = form(&panel).ticket.as_ref().unwrap().file.as_ref().unwrap();
    assert_eq!(target.name, "copy.txt");
    assert_eq!(target.selection.as_deref(), Some("18446744073709551615"));
    assert_eq!(fs::read_to_string(file).unwrap(), "changed externally");
    assert_eq!(fs::read_to_string(output).unwrap(), original);
    assert_eq!(answer(&panel)["result"], original);
    click(&mut panel, &ctx, "关闭文档");
    assert!(form(&panel).ticket.is_none());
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
    let mut panel = window(&ctx, games, rt.handle().clone(), move |prompt| {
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
    let mut panel = window(
        &ctx,
        games,
        rt.handle().clone(),
        move |prompt| match prompt {
            Prompt::Companion(_) => Some(data.clone()),
            _ => unreachable!(),
        },
    )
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
    let mut panel = window(
        &ctx,
        app.try_finish(Games::assemble).unwrap(),
        rt.handle().clone(),
        move |prompt| {
            assert!(matches!(prompt, Prompt::Save(_)));
            Some(selected.clone())
        },
    )
    .unwrap();
    click(&mut panel, &ctx, "打开示例");
    click(&mut panel, &ctx, "运行");
    let original = form(&panel).ticket.as_ref().unwrap().session.clone();
    assert_eq!(answer(&panel)["result"], "initial");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用 · rename/east").is_some());
    click(&mut panel, &ctx, "采用 · rename/north");
    assert!(form(&panel).answer.is_none());
    click(&mut panel, &ctx, "运行");
    assert_eq!(answer(&panel)["result"], "north-N");
    click(&mut panel, &ctx, "撤销");
    assert_ne!(form(&panel).ticket.as_ref().unwrap().session, original);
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
    assert!(panel.unsaved());
    click(&mut panel, &ctx, "另存为…");
    assert_eq!(fs::read_to_string(&file).unwrap(), "east-E");
    assert!(!panel.unsaved());
    // Adoption committed in memory even though an external edit blocks
    // auto-save. A preview must not clear the warning or move the save point.
    fs::write(&file, "other").unwrap();
    click(&mut panel, &ctx, "采用编号");
    assert!(visible(&frame(&mut panel, &ctx, vec![]), "采用编号").is_none());
    assert!(panel.unsaved());
    assert_eq!(fs::read_to_string(&file).unwrap(), "other");
    click(&mut panel, &ctx, "预览副本");
    assert_eq!(form(&panel).copy.as_ref().unwrap().document, "23");
    click(&mut panel, &ctx, "关闭文档");
    click(&mut panel, &ctx, "继续编辑");
    fs::write(&file, "east-E").unwrap();
    click(&mut panel, &ctx, "重试保存");
    assert!(!panel.unsaved());
    assert_eq!(fs::read_to_string(&file).unwrap(), "23");
    click(&mut panel, &ctx, "撤销");
    assert_eq!(fs::read_to_string(&file).unwrap(), "east-E");
    assert!(form(&panel).copy.is_none());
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
    let mut panel = window(
        &ctx,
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
    assert!(visible(&summary, "首项").is_some());
    assert!(visible(&summary, "18446744073709551615").is_some());
    let raw = form(&panel).answer.as_ref().unwrap().query.raw.clone();
    assert!(raw.contains("18446744073709551615"));
    click(&mut panel, &ctx, "原始 JSON");
    let preview = frame(&mut panel, &ctx, vec![]);
    assert!(visible(&preview, "首项").is_none());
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
    click(&mut panel, &ctx, "关闭文档");
    assert!(panel.host.tabs().unwrap().tabs.is_empty());
}
