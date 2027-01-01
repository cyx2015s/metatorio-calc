mod support;
use egui::{Context, Event, FullOutput, ImeEvent, RawInput, Rect, Shape, Vec2};
use metatorio_core::PlanColumn;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{LocalActivity, Temperature};
use metatorio_factorio_catalog::preset::{
    MechanicAction, ModuleAction, NewMechanic, TemperatureEdit,
};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_host::app;
use metatorio_factorio_model::{Diagnostic, FactoryId, MechanicId, ProductionEntry, ProjectId};
use metatorio_factorio_native::{
    editor::{Editor, Intent},
    project::{Scope, View},
    scenario,
    session::Session,
};
use metatorio_factorio_project::state::read::{ReadScope, ReadSnapshot};
use metatorio_factorio_project::{
    AppDocument, AppMessage, ApplicationAction, ExternalInputAction, FactoryDocument,
    HistoryAction, MechanicListAction, PlanningAction, ProjectAction, ProjectDocument,
    RuntimeState, ScopeAction, SettingAction, TargetAction,
};
use metatorio_runtime::*;
use metatorio_solver::LpSolver;
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[path = "workbench/exchange.rs"]
mod exchange;
#[path = "workbench/fuel.rs"]
mod fuel;
#[path = "workbench/production.rs"]
mod production;
#[path = "workbench/review.rs"]
mod review;
#[path = "workbench/settings.rs"]
mod settings;

fn published(session: &Session) -> ReadSnapshot {
    // Pin the displayed frame before checking it. Even after the command
    // receipt, a preview may briefly own the runtime lock. Retry only the
    // test's cross-check, never advance the UI to conceal a stale frame.
    let shown = session.snapshot();
    assert_eq!(shown.revision(), session.revision());
    let host = session.host();
    let start = Instant::now();
    loop {
        if let Some(current) = host.try_read(|r| shown.is_current(r.state())).unwrap() {
            assert!(current, "the committed document has not reached the editor");
            return shown.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "runtime stayed busy"
        );
        std::thread::yield_now();
    }
}

fn assert_boiler(rows: ReadScope<'_>, index: usize, temperature: impl Into<Temperature>) {
    let row = rows.row(index);
    assert_eq!(row.id, MechanicId(10));
    let local = row.content;
    assert_eq!(local.kind, MechanicKind::Boiler);
    assert_eq!(local.input, Some(&Some(temperature.into())));
}

fn run_worker(workers: &tokio::runtime::Runtime) {
    workers.block_on(async {
        let start = Instant::now();
        while workers.metrics().num_alive_tasks() != 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            tokio::task::yield_now().await;
        }
    });
}

fn input(events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(
            Default::default(),
            Vec2::new(1024., 650.),
        )),
        events,
        ..Default::default()
    }
}

fn text(output: &FullOutput, key: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|s| {
        if let Shape::Text(t) = &s.shape
            && t.galley.text() == key
        {
            let pos = t.pos + t.galley.size() * 0.5;
            return s.clip_rect.contains(pos).then_some(pos);
        }
        None
    })
}

struct Frame {
    ctx: Context,
    view: View,
    editor: Editor,
    action: Option<Intent>,
}
impl Frame {
    fn new(runtime: &Runtime) -> Self {
        let ctx = Context::default();
        metatorio_game_native::configure(&ctx);
        let mut f = Self {
            ctx,
            view: View::capture(runtime),
            editor: Editor::default(),
            action: None,
        };
        f.events(vec![]);
        f
    }
    fn events(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(input(events), |ctx| {
            if let Some(a) = self.editor.show(ctx, &self.view) {
                assert!(self.action.is_none());
                self.action = Some(a);
            }
        })
    }
    fn click(&mut self, label: &str) {
        click(|events| self.events(events), label);
    }
    fn type_in(&mut self, label: &str, value: &str) {
        self.click(label);
        self.events(replace_text(value));
    }
}

fn click(mut events: impl FnMut(Vec<Event>) -> FullOutput, label: &str) {
    // A menu can grow past the viewport as more providers are installed.
    // Scroll the actual clipped menu before trying to press its last entry.
    let mut output = events(vec![]);
    if text(&output, label).is_none()
        && let Some((from, delta)) = output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text() == label => {
                let target = t.pos + t.galley.size() * 0.5;
                let from = egui::pos2(target.x, shape.clip_rect.center().y);
                Some((from, from - target))
            }
            _ => None,
        })
    {
        output = events(vec![
            Event::PointerMoved(from),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        for _ in 0..8 {
            if text(&output, label).is_some() {
                break;
            }
            output = events(vec![]);
        }
    }
    let pos = text(&output, label).unwrap_or_else(|| panic!("not visible: {label}"));
    let click = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    events(vec![Event::PointerMoved(pos), click(true)]);
    events(vec![click(false)]);
}

fn replace_text(value: &str) -> Vec<Event> {
    vec![
        Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        },
        Event::Paste(value.into()),
    ]
}

#[test]
fn enter_on_the_conflict_frame_cannot_submit_a_stale_temperature() {
    for change in [
        "current",
        "edited",
        "remounted",
        "reinstalled",
        "activated",
        "unrelated",
        "pinned-late",
        "pinned-cycle",
        "other-default",
        "other-removed",
        "default-cycle",
    ] {
        let mut doc = scenario::document(7);
        if matches!(change, "pinned-late" | "pinned-cycle" | "other-default") {
            doc.projects[0].context_id = Some("test".into());
        }
        let mut runtime = Runtime::from_document(doc).unwrap();
        let store = || metatorio_data::store::PrototypeStore::load(&serde_json::json!({})).unwrap();
        if change == "reinstalled" {
            runtime.install_context("test".into(), store()).unwrap();
            runtime.set_active_context(Some("test".into()));
        }
        let mut ui = Frame::new(&runtime);
        ui.type_in("15", "23");
        assert!(ui.editor.has_draft());
        assert!(ui.ctx.memory(|m| m.focused().is_some()));
        match change {
            "edited" => {
                runtime
                    .dispatch(scenario::cycle(7, 0)[0].1.clone())
                    .unwrap();
            }
            "remounted" => runtime
                .replace_workspace(RuntimeState::new(scenario::document(7)).unwrap())
                .unwrap(),
            "reinstalled" | "unrelated" | "pinned-late" => {
                runtime.install_context("test".into(), store()).unwrap();
            }
            "pinned-cycle" | "other-removed" => {
                runtime.install_context("test".into(), store()).unwrap();
                runtime.remove_context("test");
            }
            "other-default" | "activated" | "default-cycle" => {
                runtime.install_context("other".into(), store()).unwrap();
                runtime.set_active_context(Some("other".into()));
                if change == "default-cycle" {
                    runtime.set_active_context(None);
                }
            }
            _ => {}
        }
        ui.view = View::capture(&runtime);
        ui.events(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let current = matches!(
            change,
            "current" | "unrelated" | "other-default" | "other-removed"
        );
        assert_eq!(ui.action.is_some(), current, "{change}");
        if !current {
            assert!(ui.editor.has_draft());
            assert!(text(&ui.events(vec![]), "23").is_some());
        }
    }
}

#[test]
fn draft_follows_its_id_through_sibling_edits_and_sorting_but_not_aba() {
    let mut r = Runtime::from_document(scenario::document(7)).unwrap();
    let mut ui = Frame::new(&r);
    ui.type_in("15", "23");
    r.dispatch(scenario::cycle(7, 0)[1].1.clone()).unwrap();
    r.dispatch(AppMessage::edit(
        ProjectId(1),
        FactoryId(2),
        ScopeAction::MechanicList(MechanicListAction::Reorder {
            mechanic: MechanicId(10),
            position: 3,
        }),
    ))
    .unwrap();
    ui.view = View::capture(&r);
    assert!(text(&ui.events(vec![]), "23").is_some());
    ui.click("应用");
    let Some(Intent::Apply { message, base }) = ui.action.take() else {
        panic!("sibling edit must not invalidate this row");
    };
    assert_eq!(
        base.revision, 0,
        "keep the original displayed values as the edit base"
    );
    assert!(r.dispatch_checked(&base, message.clone()).unwrap().changed);
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    assert_boiler(
        r.state().read_scope(scope.project, scope.target).unwrap(),
        3,
        23,
    );
    r.undo().unwrap();
    assert_eq!(
        r.dispatch_checked(&base, message).unwrap_err().code,
        "stale-edit"
    );
    ui.view = View::capture(&r);
    ui.events(vec![]);
    ui.click("应用");
    assert!(ui.action.is_none());
}

#[test]
fn temperature_drafts_are_local_and_never_overwrite_a_concurrent_edit() {
    let mut r = Runtime::from_document(scenario::document(100)).unwrap();
    let mut ui = Frame::new(&r);
    ui.type_in("15", "-");
    ui.click("应用");
    assert!(ui.editor.has_draft() && ui.action.is_none());
    assert_eq!(r.state().revision(), 0);
    ui.type_in("-", "23");
    ui.editor.scroll_to(90);
    ui.events(vec![]);
    assert!(ui.editor.has_draft());
    r.dispatch(scenario::cycle(100, 0)[0].1.clone()).unwrap();
    ui.view = View::capture(&r);
    assert!(text(&ui.events(vec![]), "23").is_some());
    ui.click("应用");
    assert!(ui.action.is_none());
    ui.click("放弃草稿");
    ui.type_in("35", "31");
    ui.click("应用");
    let Some(Intent::Apply {
        message: action, ..
    }) = ui.action.take()
    else {
        panic!("no temperature edit")
    };
    assert_eq!(
        action,
        Scope::new(ProjectId(1), FactoryId(2)).edit(
            MechanicId(10),
            MechanicAction::SetTemperature(TemperatureEdit::Input(Some(31.into())))
        )
    );
    r.dispatch(action).unwrap();
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    assert_boiler(
        r.state().read_scope(scope.project, scope.target).unwrap(),
        0,
        31,
    );
}

#[test]
fn temperature_text_preserves_negative_fractions_zero_and_default() {
    let mut r = Runtime::from_document(scenario::document(3)).unwrap();
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    for invalid in ["1e-400", "-1e-400", "NaN", "inf"] {
        let mut ui = Frame::new(&r);
        ui.type_in("15", invalid);
        ui.click("应用");
        assert!(ui.editor.has_draft() && ui.action.is_none(), "{invalid}");
    }
    for (shown, raw, expected) in [
        ("15", "-0.25", Some(-0.25)),
        ("-0.25", "-0", Some(0.)),
        ("0", "0.01", Some(0.01)),
        ("0.01", " ", None),
    ] {
        let mut ui = Frame::new(&r);
        ui.type_in(shown, raw);
        ui.click("应用");
        let Some(Intent::Apply { message, base }) = ui.action.take() else {
            panic!("temperature not committed: {raw}")
        };
        let value = expected.map(|v| Temperature::new(v).unwrap());
        assert_eq!(
            message,
            scope.edit(
                MechanicId(10),
                MechanicAction::SetTemperature(TemperatureEdit::Input(value))
            )
        );
        assert!(r.dispatch_checked(&base, message).unwrap().changed);
        let row = r
            .state()
            .read_scope(scope.project, scope.target)
            .unwrap()
            .row(0);
        assert_eq!(row.content.input, Some(&value));
    }
    r.undo().unwrap();
    assert_boiler(
        r.state().read_scope(scope.project, scope.target).unwrap(),
        0,
        Temperature::new(0.01).unwrap(),
    );
}

#[test]
fn replacing_a_workspace_at_the_same_revision_rebuilds_filtered_indices() {
    let mut runtime = Runtime::from_document(scenario::document(7)).unwrap();
    let mut ui = Frame::new(&runtime);
    ui.editor.search("iron-plate".into());
    ui.events(vec![]);
    assert_eq!(ui.editor.match_count(), 6);

    runtime
        .replace_workspace(RuntimeState::new(scenario::document(3)).unwrap())
        .unwrap();
    assert_eq!(ui.view.version.revision, runtime.state().revision());
    ui.view = View::capture(&runtime);
    ui.events(vec![]);
    assert_eq!(ui.editor.match_count(), 2);
}

#[test]
fn a_10k_list_handles_composition_and_scroll_without_materializing_all_rows() {
    let mut doc = scenario::document(10_000);
    let row = &mut doc.projects[0].scopes[0].mechanics[9_999].mechanic.activity;
    row.components_mut().recipe.expect("recipe role").id = "铜线".into();
    let r = Runtime::from_document(doc).unwrap();
    let mut ui = Frame::new(&r);
    let n = ui.editor.visible_range().len();
    assert!((8..20).contains(&n));
    ui.editor.scroll_to(9_992);
    ui.events(vec![]);
    ui.events(vec![]);
    assert!(ui.editor.visible_range().contains(&9_999));
    ui.click("搜索配方、机器、物料、品质、地点或插件");
    for event in [
        ImeEvent::Enabled,
        ImeEvent::Preedit("tong".into()),
        ImeEvent::Commit("铜线".into()),
        ImeEvent::Disabled,
    ] {
        ui.events(vec![Event::Ime(event)]);
    }
    assert_eq!(ui.editor.match_count(), 1);
    assert!(text(&ui.events(vec![]), "铜线").is_some());
    assert!(ui.action.is_none());
}

fn loaded() -> Runtime {
    let mut r = Runtime::from_document(scenario::demo()).unwrap();
    let asset = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    r.install_context("game".into(), app::load_store_from_dump(&asset).unwrap())
        .unwrap();
    r.set_active_context(Some("game".into()));
    r
}

#[test]
fn repaired_siblings_are_editable_without_retargeting_same_ids_in_another_scope() {
    let mut document = scenario::demo();
    let project = &mut document.projects[0];
    let rows = &mut project.scopes[0].mechanics;
    let iron = rows[1].id;
    rows[2].id = iron;
    rows[2].enabled = false;
    project.scopes[1].mechanics[1].id = iron;
    let mut runtime = Runtime::from_document(document).unwrap();
    let asset = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    runtime
        .install_context("game".into(), app::load_store_from_dump(&asset).unwrap())
        .unwrap();
    runtime.set_active_context(Some("game".into()));

    let scope = Scope::new(ProjectId(1), FactoryId(2));
    let remote_scope = Scope::new(ProjectId(1), FactoryId(21));
    assert_eq!(
        runtime.state().import_notices(scope.project)[0].code,
        "remapped-duplicate-id"
    );
    let snapshot = runtime.state().read_snapshot();
    let factory = snapshot.scope(scope.project, scope.target).unwrap();
    assert_eq!(factory.row_id(1), Some(iron));
    let copper = factory.row_id(2).unwrap();
    assert_ne!(copper, iron);
    let module = |module| {
        scope.edit(
            copper,
            MechanicAction::Module(ModuleAction::SetModuleSlot { slot: 0, module }),
        )
    };
    runtime
        .dispatch(module(Some(metatorio_core::IdWithQuality::new(
            "speed-module",
            "normal",
        ))))
        .unwrap();

    let mut frame = Frame::new(&runtime);
    frame.click("iron-plate");
    let shown = frame.events(vec![]);
    assert!(text(&shown, &format!("机制  #{}", iron.0)).is_some());
    assert!(text(&shown, "应用插件").is_some());
    frame.click("copper-plate");
    let shown = frame.events(vec![]);
    assert!(text(&shown, &format!("机制  #{}", copper.0)).is_some());
    frame.click("speed-module");
    frame.click("空槽");
    frame.click("应用插件");
    let Some(Intent::Apply { message, base }) = frame.action.take() else {
        panic!("repaired row was not editable")
    };
    assert_eq!(message, module(None));
    assert!(runtime.dispatch_checked(&base, message).unwrap().changed);

    let snapshot = runtime.state().read_snapshot();
    let factory = snapshot.scope(scope.project, scope.target).unwrap();
    assert!(!factory.row(2).enabled);
    assert_eq!(factory.mechanic_version(copper), Some(snapshot.revision()));
    assert_eq!(factory.mechanic_version(iron), Some(0));
    let other = snapshot
        .scope(remote_scope.project, remote_scope.target)
        .unwrap();
    assert_eq!(other.row_id(1), Some(iron));
    assert_eq!(other.mechanic_version(iron), Some(0));
}

#[test]
fn changing_a_slot_requires_applying_or_discarding_the_first_slot() {
    let mut runtime = loaded();
    let install = scenario::cycle(7, 0)[2].1.clone();
    runtime.dispatch(install).unwrap();
    let mut ui = Frame::new(&runtime);
    ui.click("iron-plate");
    ui.click("speed-module");
    ui.click("空槽");
    assert!(ui.editor.has_draft());
    ui.click("2");
    assert!(ui.editor.has_draft());
    ui.click("应用插件");
    let Some(Intent::Apply {
        message: action, ..
    }) = ui.action.take()
    else {
        panic!("lost the edit to the first slot")
    };
    assert_eq!(action, scenario::cycle(7, 1)[2].1);
    assert!(runtime.dispatch(action).unwrap().changed);
}

fn tick(session: &mut Session, ctx: &Context) -> FullOutput {
    ctx.run(input(vec![]), |ctx| {
        assert!(crate::support::render(session, ctx).is_none())
    })
}

#[test]
fn a_busy_runtime_keeps_search_interactive_and_defers_receipts_until_the_new_frame() {
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let runtime = Runtime::from_document(scenario::demo()).unwrap();
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    let host = session.host();
    tick(&mut session, &ctx);
    assert_eq!(session.editor.match_count(), 7);
    let first = session.snapshot().clone();
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    session.send(scenario::cycle(7, 0)[0].1.clone());
    run_worker(&workers);

    // Commit has finished, but the frame with the new data cannot be
    // captured yet. Even a full search must work on the previous frame.
    let (ready, held) = std::sync::mpsc::sync_channel(0);
    let (release, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        host.try_read(|runtime| {
            ready.send(runtime.state().revision()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
        })
        .unwrap()
        .unwrap()
    });
    let committed = held.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(committed > session.revision());
    assert!(session.host().try_read(|_| ()).unwrap().is_none());
    session.editor.search("copper-plate".into());
    let before = tick(&mut session, &ctx);
    assert_eq!(session.editor.match_count(), 1);
    assert!(text(&before, "15").is_some());
    assert_eq!(session.snapshot().revision(), first.revision());
    assert_boiler(
        session
            .snapshot()
            .scope(scope.project, scope.target)
            .unwrap(),
        0,
        15,
    );
    assert_eq!(session.pending(), 1);
    release.send(()).unwrap();
    worker.join().unwrap();

    let after = tick(&mut session, &ctx);
    assert_eq!(session.pending(), 0);
    assert_eq!(session.revision(), committed);
    assert!(text(&after, "35").is_some());
    assert_boiler(
        published(&session)
            .scope(scope.project, scope.target)
            .unwrap(),
        0,
        35,
    );
    assert_boiler(first.scope(scope.project, scope.target).unwrap(), 0, 15);
}

#[test]
fn pinned_rows_keep_order_and_input_versions_for_local_and_placed_rows() {
    use metatorio_core::process::{orbital_drop, orbital_export};
    let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
    let view = View::capture(&runtime);
    let scope = view.first_scope().unwrap();
    let factory = view.document.scope(scope.project, scope.target).unwrap();
    let here = factory.index(MechanicId(10)).unwrap();
    let away = view.document.scope(scope.project, FactoryId(21)).unwrap();
    assert_eq!(away.target_count(), 2);
    assert_eq!(away.target(0).0.location.as_ref(), away.row(3).location);
    assert_eq!(away.target(1).0.location.as_ref(), away.row(2).location);
    for (i, process) in [(2, orbital_export()), (3, orbital_drop())] {
        let row = away.row(i).content;
        assert_eq!(row.process, Some(&process));
        assert!(row.machine.is_none());
        assert!(row.item.is_some());
        assert_eq!(row.peer, Some(&metatorio_core::Location::space()));
    }
    let id = MechanicId(10);
    runtime.dispatch(scope.toggle(id, false)).unwrap();
    runtime
        .dispatch(AppMessage::edit(
            scope.project,
            scope.target,
            ScopeAction::MechanicList(MechanicListAction::Reorder {
                mechanic: id,
                position: 3,
            }),
        ))
        .unwrap();
    let next = View::capture(&runtime);
    let edited = next.document.scope(scope.project, scope.target).unwrap();
    assert_eq!(factory.row_id(here), Some(id));
    assert!(factory.row(here).enabled);
    assert_eq!(factory.index(id), Some(here));
    assert_eq!(edited.index(id), Some(3));
    assert!(!edited.row(3).enabled);
    assert_eq!(factory.mechanic_version(id), Some(0));
    assert_eq!(edited.mechanic_version(id), Some(1));
    assert_eq!(edited.solve_version(), 1);
    assert_eq!(away.solve_version(), 0);
}

#[test]
fn selection_survives_reorder_between_apply_and_receipt_and_the_next_edit() {
    // Advance the command worker without drawing a frame. The next frame will
    // receive both the local success and an external edit of the row order.
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let runtime = Runtime::from_document(scenario::document(7)).unwrap();
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    let host = session.host();
    tick(&mut session, &ctx);
    for (before, after) in [("15", "23"), ("23", "31")] {
        let mut frame = |events| {
            ctx.run(input(events), |ctx| {
                assert!(crate::support::render(&mut session, ctx).is_none())
            })
        };
        click(&mut frame, before);
        frame(replace_text(after));
        click(&mut frame, "应用");
        assert_eq!(session.pending(), 1);
        workers.block_on(async {
            let start = Instant::now();
            while workers.metrics().num_alive_tasks() != 0 {
                assert!(start.elapsed() < Duration::from_secs(10));
                tokio::task::yield_now().await;
            }
        });
        if before == "15" {
            let move_row = AppMessage::edit(
                ProjectId(1),
                FactoryId(2),
                ScopeAction::MechanicList(MechanicListAction::Reorder {
                    mechanic: MechanicId(10),
                    position: 3,
                }),
            );
            assert!(
                workers
                    .block_on(app::dispatch(&host, move_row))
                    .unwrap()
                    .changed
            );
        }
        let output = tick(&mut session, &ctx);
        assert_eq!(session.pending(), 0);
        assert!(
            text(&output, "机制  #10").is_some(),
            "lost selection after {before} → {after}"
        );
        assert!(text(&output, after).is_some());
    }
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    let frame = published(&session);
    assert_boiler(frame.scope(scope.project, scope.target).unwrap(), 3, 31);
}

#[test]
fn selection_does_not_jump_to_the_replacement_of_a_deleted_row() {
    for dirty in [false, true] {
        let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
        let mut ui = Frame::new(&runtime);
        if dirty {
            ui.type_in("15", "23");
        }
        runtime
            .dispatch(AppMessage::edit(
                ProjectId(1),
                FactoryId(2),
                ScopeAction::MechanicList(MechanicListAction::Remove {
                    mechanic: MechanicId(10),
                }),
            ))
            .unwrap();
        ui.view = View::capture(&runtime);
        if dirty {
            ui.click("Nauvis → Fulgora");
            assert_eq!(
                ui.editor.current(),
                Some(Scope::new(ProjectId(1), FactoryId(2)))
            );
            ui.click("应用");
            assert!(ui.action.is_none() && ui.editor.has_draft());
            ui.click("放弃草稿");
        }
        let frame = ui.events(vec![]);
        assert!(text(&frame, "机制 #10 已移除，请重新选择。").is_some());
        assert!(text(&frame, "机制  #11").is_none());
        runtime.undo().unwrap();
        ui.view = View::capture(&runtime);
        let restored = ui.events(vec![]);
        assert!(text(&restored, "机制  #10").is_some());
        assert!(text(&restored, "15").is_some());
        runtime.redo().unwrap();
        ui.view = View::capture(&runtime);
        assert!(text(&ui.events(vec![]), "机制 #10 已移除，请重新选择。").is_some());
        ui.click("copper-plate");
        // An explicit selection supersedes even a later restore of #10.
        runtime.undo().unwrap();
        ui.view = View::capture(&runtime);
        assert!(text(&ui.events(vec![]), "机制  #12").is_some());
        ui.click("Nauvis → Fulgora");
        assert!(text(&ui.events(vec![]), "机制  #22").is_some());
    }
}

fn finish(session: &mut Session, ctx: &Context) {
    let start = Instant::now();
    while session.pending() != 0 {
        tick(session, ctx);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "background worker timed out"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
    tick(session, ctx);
}

// Installing a host's inspector registry can create a new document
// lifetime. Pin both calculations *after* Session::new, before rendering.
fn captured_solutions(session: &Session) -> (InputVersion, ScopedSolution, ScopedSolution) {
    let (version, local, remote) = session
        .host()
        .try_read(|r| {
            (
                r.input_version(),
                r.factory_task(ProjectId(1), FactoryId(2)).unwrap(),
                r.factory_task(ProjectId(1), FactoryId(21)).unwrap(),
            )
        })
        .unwrap()
        .unwrap();
    let local = local.resolve().unwrap().solve().unwrap();
    let remote = remote.resolve().unwrap().solve().unwrap();
    assert_eq!(local.scope_key(), (ProjectId(1), FactoryId(2)));
    assert_eq!(remote.scope_key(), (ProjectId(1), FactoryId(21)));
    (version, local, remote)
}

#[test]
fn native_and_headless_match_real_factory_and_delivery_and_late_publications_are_scoped() {
    if !LpSolver::default().is_available() {
        return;
    }
    let r = loaded();
    let ordinary = Scope::new(ProjectId(1), FactoryId(2));
    let delivery = Scope::new(ProjectId(1), FactoryId(21));
    let solved = r.solve(ordinary.project, ordinary.target).unwrap();
    let SolveStatus::Solved { cost, .. } = solved.status else {
        panic!("{:?}", solved.status)
    };
    let located = r.solve(delivery.project, delivery.target).unwrap();
    let SolveStatus::Solved {
        cost: remote,
        ref mechanics,
        ..
    } = located.status
    else {
        panic!("{:?}", located.status)
    };
    for id in [24, 25] {
        assert!(
            mechanics
                .iter()
                .any(|m| m.mechanic == MechanicId(id) && (m.amount - 1.).abs() < 1e-7)
        );
    }
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut session = Session::new(r, &ctx, workers.handle().clone()).unwrap();
    let (version, late, remote_read) = captured_solutions(&session);
    assert_eq!(late.status, solved.status);
    assert_eq!(remote_read.status, located.status);
    tick(&mut session, &ctx);
    session.send(ordinary.solve());
    session.editor.select(delivery);
    finish(&mut session, &ctx);
    assert_eq!(session.editor.cost(), None);
    session.send(delivery.solve());
    finish(&mut session, &ctx);
    assert_eq!(session.editor.cost(), Some(remote));
    let host = session.host();
    let publish_late = |session: &mut Session, label: &str, expected: f64| {
        host.events
            .solution
            .publish(&metatorio_factorio_host::events::SolutionEvent {
                session: version.workspace_id(),
                result: late.clone(),
            });
        // A busy frame can defer both events. A marker on the same queue
        // proves that the result was actually drained before we move on.
        host.events
            .command_error
            .publish(&vec![Diagnostic::new("marker", label)]);
        let marker = format!("[marker] {label}");
        let start = Instant::now();
        loop {
            let frame = tick(session, &ctx);
            assert_eq!(session.editor.cost(), Some(expected));
            if text(&frame, &marker).is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "missing {marker}"
            );
            std::thread::yield_now();
        }
    };
    publish_late(&mut session, "other scope", remote);
    session.editor.select(ordinary);
    tick(&mut session, &ctx);
    assert_eq!(session.editor.cost(), Some(cost));
    let original = published(&session).export_document();
    session.send(scenario::cycle(7, 0)[0].1.clone());
    finish(&mut session, &ctx);
    let edited = published(&session).export_document();
    assert_ne!(original, edited);
    let after = session.editor.cost().expect("editor should recompute");
    assert!((cost - after).abs() > 1e-5);
    publish_late(&mut session, "old version", after);
    let stale = workers
        .block_on(app::dispatch_at(
            &host,
            Some(version),
            ordinary.toggle(MechanicId(10), false),
        ))
        .unwrap_err();
    assert_eq!(stale.code, "stale-document");
    assert_eq!(published(&session).export_document(), edited);
    for (action, expected) in [
        (HistoryAction::Undo, &original),
        (HistoryAction::Redo, &edited),
    ] {
        session.send(AppMessage::History {
            project: None,
            action,
        });
        finish(&mut session, &ctx);
        assert_eq!(&published(&session).export_document(), expected);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("factory.metatorio");
    let selected = host
        .documents()
        .read_tabs()
        .unwrap()
        .tabs
        .into_iter()
        .find(|tab| tab.id == "1")
        .unwrap();
    workers
        .block_on(
            host.documents()
                .persist_tab(selected.stamp(), Some(path.clone()), false),
        )
        .unwrap();
    let saved = std::fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<AppDocument>(&saved).unwrap(),
        edited
    );
    session.complete_dialog(
        metatorio_factorio_native::session::Dialog::OpenCopy,
        path.clone(),
    );
    finish(&mut session, &ctx);
    let copy = session.editor.current().unwrap();
    assert_ne!(copy.project, ProjectId(1));
    let tabs = host.documents().tabs().unwrap();
    let ticket = |project: ProjectId| {
        tabs.tabs
            .iter()
            .find(|t| t.id == project.0.to_string())
            .unwrap()
    };
    assert!(ticket(copy.project).file.is_none());
    assert_eq!(
        ticket(ProjectId(1)).file.as_ref().unwrap().name,
        "factory.metatorio"
    );
    assert_eq!(std::fs::read(&path).unwrap(), saved);
}

#[test]
fn mounted_workspaces_do_not_share_readings_even_with_the_same_ids_and_versions() {
    if !LpSolver::default().is_available() {
        return;
    }
    let mut runtime = loaded();
    let project = ProjectId(1);
    let factory = Scope::new(project, FactoryId(2));
    let remote_scope = Scope::new(project, FactoryId(21));
    let installation = runtime.games().clone();
    let old = View::capture(&runtime);
    let old_local = runtime.solve(project, factory.target).unwrap();
    let old_remote = runtime.solve(project, remote_scope.target).unwrap();

    let mut next = scenario::demo();
    next.projects[0].scopes[0].targets[0].amount *= 2.;
    next.projects[0].scopes[1].targets[0].amount *= 2.;
    runtime
        .replace_workspace(RuntimeState::new(next).unwrap())
        .unwrap();
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    assert!(installation.same_instance(&session.host().games().unwrap()));
    let (current, local, remote) = captured_solutions(&session);
    assert_ne!(current.workspace_id(), old.version.workspace_id());
    assert_eq!(current.revision, old.version.revision);
    assert_eq!(
        old_local.report.context_generation,
        local.report.context_generation
    );
    assert_eq!(
        old_remote.report.context_generation,
        remote.report.context_generation
    );
    let (SolveStatus::Solved { cost: a, .. }, SolveStatus::Solved { cost: b, .. }) =
        (&local.status, &remote.status)
    else {
        panic!("expected the replacement to solve")
    };
    assert!(matches!(old_local.status, SolveStatus::Solved { cost, .. } if cost != *a));
    assert!(matches!(old_remote.status, SolveStatus::Solved { cost, .. } if cost != *b));

    let (a, b) = (*a, *b);
    let host = session.host();
    let publish_old = || {
        host.events
            .solution
            .publish(&metatorio_factorio_host::events::SolutionEvent {
                session: old.version.workspace_id(),
                result: old_local.clone(),
            });
        host.events
            .solution
            .publish(&metatorio_factorio_host::events::SolutionEvent {
                session: old.version.workspace_id(),
                result: old_remote.clone(),
            });
    };
    let costs = |editor: &mut Editor| {
        [factory, remote_scope].map(|scope| {
            editor.select(scope);
            editor.cost()
        })
    };
    publish_old();
    tick(&mut session, &ctx);
    assert_eq!(costs(&mut session.editor), [None, None]);

    session.send(AppMessage::Project {
        project,
        action: ProjectAction::SetName {
            name: "仅重命名".into(),
        },
    });
    run_worker(&workers);
    tick(&mut session, &ctx);
    assert_eq!(session.revision(), current.revision + 1);
    host.events
        .solution
        .publish(&metatorio_factorio_host::events::SolutionEvent {
            session: current.workspace_id(),
            result: local.clone(),
        });
    host.events
        .solution
        .publish(&metatorio_factorio_host::events::SolutionEvent {
            session: current.workspace_id(),
            result: remote.clone(),
        });
    publish_old();
    tick(&mut session, &ctx);
    assert_eq!(costs(&mut session.editor), [Some(a), Some(b)]);

    // A standalone renderer can also switch views without a new publication.
    let _ = ctx.run(input(vec![]), |ctx| {
        assert!(session.editor.show(ctx, &old).is_none());
    });
    assert_eq!(costs(&mut session.editor), [None, None]);
}

#[test]
fn context_changes_reject_late_solutions_and_drafts_at_the_same_revision() {
    if !LpSolver::default().is_available() {
        return;
    }
    let runtime = loaded();
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    let host = session.host();
    let (original, result, located) = captured_solutions(&session);
    let factory = Scope::new(ProjectId(1), FactoryId(2));
    let remote_scope = Scope::new(ProjectId(1), FactoryId(21));
    session.editor.select(factory);
    host.events
        .solution
        .publish(&metatorio_factorio_host::events::SolutionEvent {
            session: original.workspace_id(),
            result: result.clone(),
        });
    assert!(text(&tick(&mut session, &ctx), "重新求解").is_some());
    assert!(session.editor.cost().is_some());
    // Leave and re-enter the same context. Neither the project ID, document
    // revision nor context name can establish input freshness here.
    for context in [None, Some("game".to_owned())] {
        workers
            .block_on(app::change_context(
                &host,
                app::ContextChange::Activate { id: context },
            ))
            .unwrap();
        tick(&mut session, &ctx);
        let version = host.try_read(Runtime::input_version).unwrap().unwrap();
        assert_eq!(original.workspace_id(), version.workspace_id());
        assert_eq!(original.revision, version.revision);
        assert_ne!(original.accessibility_epoch, version.accessibility_epoch);
        let err = workers
            .block_on(app::dispatch_at(
                &host,
                Some(original),
                factory.toggle(MechanicId(10), false),
            ))
            .unwrap_err();
        assert_eq!(err.code, "stale-document");
        host.events
            .solution
            .publish(&metatorio_factorio_host::events::SolutionEvent {
                session: original.workspace_id(),
                result: result.clone(),
            });
        host.events
            .solution
            .publish(&metatorio_factorio_host::events::SolutionEvent {
                session: original.workspace_id(),
                result: located.clone(),
            });
        for scope in [factory, remote_scope] {
            session.editor.select(scope);
            tick(&mut session, &ctx);
            assert_eq!(session.editor.cost(), None);
        }
    }
}

#[test]
fn persistence_and_solve_errors_survive_the_same_frame() {
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let workers = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut session = Session::new(Runtime::new(), &ctx, workers.handle().clone()).unwrap();
    let host = session.host();
    host.events.command_error.publish(&vec![
        Diagnostic::new("save", "不能写入工程"),
        Diagnostic::new("solve", "求解被中断"),
    ]);
    tick(&mut session, &ctx);
    let frame = tick(&mut session, &ctx);
    assert!(text(&frame, "[save] 不能写入工程").is_some());
    assert!(text(&frame, "[solve] 求解被中断").is_some());
}
