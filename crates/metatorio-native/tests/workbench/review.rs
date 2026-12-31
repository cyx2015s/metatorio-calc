use super::*;
use metatorio_core::LocatedMechanic;

struct Workbench {
    ctx: Context,
    workers: tokio::runtime::Runtime,
    session: Session,
}

fn incompatible(m: &mut LocalActivity) {
    let fields = m.components_mut();
    assert!(fields.recipe.is_some(), "expected smelting recipe");
    fields.machine.unwrap().id = "assembling-machine-1".into();
}

impl Workbench {
    fn new() -> Self {
        Self::with_extra(0)
    }

    fn fixture(extra: u64) -> AppDocument {
        // Real game data. The incompatible enabled rows coexist with a valid
        // boiler, a disabled incompatible row and unrelated transport rows.
        let mut doc = scenario::demo();
        let project = &mut doc.projects[0];
        let factory = project.factories_mut().next().unwrap();
        for row in &mut factory.mechanics[1..=3] {
            incompatible(&mut row.mechanic);
        }
        factory.mechanics[3].enabled = false;
        for i in 0..extra {
            let mut other = factory.mechanics[1].clone();
            other.id = MechanicId(100 + i);
            factory.mechanics.push(other);
        }
        let LocatedMechanic::Local(local) =
            &mut project.universes_mut().next().unwrap().mechanics[1].mechanic
        else {
            unreachable!()
        };
        incompatible(&mut local.mechanic);
        doc
    }
    fn with_extra(extra: u64) -> Self {
        let mut r = Runtime::from_document(Self::fixture(extra)).unwrap();
        let asset = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
        r.install_context("game".into(), app::load_store_from_dump(&asset).unwrap())
            .unwrap();
        r.set_active_context(Some("game".into()));
        let ctx = Context::default();
        metatorio_native::configure(&ctx);
        let workers = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut session = Session::new(r, &ctx, workers.handle().clone()).unwrap();
        tick(&mut session, &ctx);
        Self {
            ctx,
            workers,
            session,
        }
    }
    // The serialized fixture is an independent differential oracle. Check
    // World row identity as well: rebuilding a table could pass that oracle
    // while dropping components belonging to other plugins.
    fn assert_disabled(&self, before: &ReadSnapshot, disabled: &[u64], expected: &AppDocument) {
        let after = published(&self.session);
        let project = ProjectId(1);
        let mut changed = Vec::new();
        for (target, _) in before.scopes(project) {
            let old = before.scope(project, target).unwrap();
            let current = after.scope(project, target).unwrap();
            assert_eq!(old.len(), current.len());
            for (index, (left, right)) in old.rows().zip(current.rows()).enumerate() {
                assert_eq!(left.id, right.id);
                assert_eq!(old.row_entity(index), current.row_entity(index));
                if left.enabled != right.enabled {
                    assert!(!right.enabled);
                    changed.push(right.id.0);
                }
            }
        }
        assert_eq!(changed, disabled);
        assert_eq!(&after.export_document(), expected);
    }
    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.ctx.run(input(events), |ctx| {
            assert!(self.session.frame(ctx).is_none())
        })
    }
    fn tap(&mut self, name: &str) {
        click(|events| self.frame(events), name);
    }
    fn settle(&mut self) -> FullOutput {
        run_worker(&self.workers);
        self.frame(vec![]);
        assert_eq!(self.session.pending(), 0);
        self.frame(vec![])
    }
}

#[test]
fn explicitly_selected_conflicts_disable_as_one_undoable_command() {
    let mut ui = Workbench::new();
    let before = published(&ui.session);
    ui.tap("15");
    ui.frame(replace_text("36"));
    ui.tap("检查设备…");
    assert_eq!(ui.session.pending(), 0);
    assert!(ui.session.editor.has_draft());
    ui.tap("放弃草稿");
    ui.tap("检查设备…");
    assert_eq!(ui.session.pending(), 1);
    let frame = ui.settle();
    for label in ["机制 #11", "机制 #12", "已选 0 / 2 项"] {
        assert!(text(&frame, label).is_some(), "{label}");
    }
    assert!(text(&frame, "机制 #13").is_none());
    assert!(
        frame.shapes.iter().any(
            |s| matches!(&s.shape,Shape::Text(t) if t.galley.text().contains("制造类别不匹配"))
        )
    );
    ui.tap("确认停用所选机制");
    assert_eq!(ui.session.pending(), 0);
    assert_eq!(
        published(&ui.session).export_document(),
        before.export_document()
    );
    ui.tap("全选冲突项");
    ui.tap("清空选择");
    assert!(text(&ui.frame(vec![]), "已选 0 / 2 项").is_some());
    ui.tap("机制 #11");
    ui.tap("机制 #12");
    ui.tap("确认停用所选机制");
    assert_eq!(ui.session.pending(), 1);
    ui.settle();
    let mut disabled = Workbench::fixture(0);
    for row in &mut disabled.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics[1..=2]
    {
        row.enabled = false;
    }
    assert_eq!(ui.session.revision(), 1);
    ui.assert_disabled(&before, &[11, 12], &disabled);
    ui.tap("检查设备…");
    let empty = ui.settle();
    assert!(text(&empty, "已启用的机制中未发现明确的设备冲突。").is_some());
    ui.tap("关闭检查");
    ui.tap("撤销");
    ui.settle();
    assert_eq!(
        published(&ui.session).export_document(),
        before.export_document()
    );
    ui.tap("重做");
    ui.settle();
    ui.assert_disabled(&before, &[11, 12], &disabled);
}

#[test]
fn selected_ids_span_pages_without_disabling_every_conflict() {
    let mut ui = Workbench::with_extra(12);
    let before = published(&ui.session);
    let mut expected = Workbench::fixture(12);
    ui.tap("检查设备…");
    let frame = ui.settle();
    assert!(text(&frame, "已选 0 / 14 项").is_some());
    assert!(text(&frame, "确认停用所选机制").is_some());
    ui.tap("机制 #11");
    ui.tap("下一页");
    ui.tap("机制 #111");
    ui.tap("上一页");
    assert!(text(&ui.frame(vec![]), "已选 2 / 14 项").is_some());
    ui.tap("确认停用所选机制");
    ui.settle();
    for row in &mut expected.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
    {
        if matches!(row.id, MechanicId(11 | 111)) {
            row.enabled = false;
        }
    }
    ui.assert_disabled(&before, &[11, 111], &expected);
}

#[test]
fn a_late_factory_inspection_cannot_take_over_the_universe_review() {
    let mut ui = Workbench::new();
    let before = published(&ui.session);
    let mut expected = Workbench::fixture(0);
    ui.tap("检查设备…");
    ui.tap("关闭检查");
    ui.tap("星际 · Nauvis → Fulgora");
    ui.tap("检查设备…");
    assert_eq!(ui.session.pending(), 2);
    let frame = ui.settle();
    assert!(text(&frame, "机制 #23").is_some());
    assert!(text(&frame, "nauvis").is_some());
    assert!(text(&frame, "机制 #11").is_none());
    ui.tap("机制 #23");
    ui.tap("确认停用所选机制");
    ui.settle();
    expected.projects[0]
        .universes_mut()
        .next()
        .unwrap()
        .mechanics[1]
        .enabled = false;
    ui.assert_disabled(&before, &[23], &expected);
}

#[test]
fn a_competing_edit_before_the_worker_invalidates_confirmation_and_clears_selection() {
    let mut ui = Workbench::new();
    ui.tap("检查设备…");
    ui.settle();
    ui.tap("机制 #12");
    ui.tap("确认停用所选机制");
    assert_eq!(ui.session.pending(), 1);
    let host = ui.session.host();
    // The confirmation has not acquired the lock. A peer disables #11.
    let peer = Scope::new(ProjectId(1), FactoryId(2)).toggle(MechanicId(11), false);
    ui.workers.block_on(app::dispatch(&host, peer)).unwrap();
    let stale = ui.settle();
    assert!(text(&stale, "工程或游戏数据已更改，不能用旧结果停用机制。").is_some());
    let target = Scope::new(ProjectId(1), FactoryId(2));
    let snapshot = published(&ui.session);
    let rows = snapshot.scope(target.project, target.target).unwrap();
    assert!(!rows.row(1).enabled);
    assert!(rows.row(2).enabled);
    assert_eq!(ui.session.revision(), 1);
    ui.tap("重新检查");
    let fresh = ui.settle();
    assert!(text(&fresh, "已选 0 / 1 项").is_some());
    ui.tap("机制 #12");
    ui.tap("确认停用所选机制");
    ui.settle();
    assert!(
        !published(&ui.session)
            .scope(target.project, target.target)
            .unwrap()
            .row(2)
            .enabled
    );
    assert!(
        rows.row(2).enabled,
        "the older published frame is immutable"
    );
}
