//! Create through a real native frame, without a previously configured
//! row from which to infer either a layout or a provider key.
use super::*;
use metatorio_core::{Location, ProcessKey};

fn open(rt: &Runtime, scope: Scope) -> Frame {
    let mut f = Frame::new(rt);
    f.editor.select(scope);
    f.click("添加机制…");
    f.events(vec![]); // first modal sizing pass
    assert!(visible(&mut f, "取消添加"));
    f
}

fn create(f: &mut Frame, rt: &mut Runtime) -> MechanicId {
    let Some(Intent::Adjust { message, base }) = f.action.take() else {
        panic!("missing guarded add")
    };
    let receipt = rt.dispatch_checked(&base, message).unwrap();
    assert!(receipt.changed);
    let [id] = receipt.created.mechanics.as_slice() else {
        panic!("expected exactly one new row")
    };
    *id
}

fn assert_insert(
    f: &Frame,
    scope: Scope,
    location: Option<Location>,
    kind: ActivityKind,
    choice: SelectionEdit,
) {
    let Some(Intent::Adjust { message, .. }) = &f.action else {
        panic!("selecting a primary component must submit the complete new row")
    };
    let new = NewMechanic {
        kind,
        fields: vec![MechanicAction::Select(choice)],
    };
    assert_eq!(
        message,
        &AppMessage::edit(scope.project, scope.target, new.at(location))
    );
}

const LAST: &str = "batch-18446744073709551615";

fn empty() -> (Runtime, [Scope; 2]) {
    let mut rt = Runtime::new();
    install_stir(&mut rt, LAST);
    rt.set_active_context(Some("demo".into()));
    let new = rt
        .dispatch(AppMessage::Application(ApplicationAction::NewProject {
            name: "plant".into(),
        }))
        .unwrap()
        .created;
    let project = new.projects[0];
    let universe = rt
        .dispatch(AppMessage::Project {
            project,
            action: ProjectAction::AddUniverse {
                name: "stars".into(),
            },
        })
        .unwrap()
        .created
        .universes[0];
    (
        rt,
        [
            Scope::new(project, new.factories[0]),
            Scope::new(project, universe),
        ],
    )
}

fn stage(f: &mut Frame) {
    f.click("生产方式");
    f.events(vec![]);
    assert!(visible(f, "匹配 3 项"));
    f.click("全部来源");
    f.click("stir @7");
    f.click("参数 · heat · 全部");
    f.click("Y");
    assert!(visible(f, "匹配 1 项"));
    assert!(!visible(f, "添加到工厂"));
    f.click("RX · feed B · heat Y · box · normal");
    f.events(vec![]);
    let staged = f.events(vec![]);
    assert!(
        text(&staged, "候选工艺 · 每台流量").is_some() && text(&staged, "添加到工厂").is_some(),
        "expected preview and explicit submit after staging, rendered {:?}",
        staged
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
    assert!(f.action.is_none());
}

#[test]
fn installed_choice_creates_a_complete_first_row_in_both_scopes_and_round_trips() {
    let (mut rt, scopes) = empty();
    for (scope, location) in scopes
        .into_iter()
        .zip([None, Some(Location::Planet("vulcanus".into()))])
    {
        let rows = |rt: &Runtime| {
            rt.state()
                .read_scope(scope.project, scope.target)
                .unwrap()
                .len()
        };
        assert_eq!(rows(&rt), 0);
        let mut f = open(&rt, scope);
        if location.is_some() {
            f.click("地点 · nauvis");
            f.click("vulcanus");
        } else {
            assert!(!visible(&mut f, "火箭发运"));
        }
        stage(&mut f);
        f.click("添加到工厂");
        let id = create(&mut f, &mut rt);
        let verify = |rt: &Runtime| {
            let rows = rt.state().read_scope(scope.project, scope.target).unwrap();
            assert_eq!(rows.len(), 1);
            let row = rows.row(0);
            assert_eq!(row.id, id);
            assert_eq!(row.location, location.as_ref());
            let fields = row.local().unwrap();
            assert_eq!(
                fields.process,
                Some(&ProcessKey::new("stir", 7, &LAST.to_owned()).unwrap())
            );
            assert_eq!(fields.machine, Some(&IdWithQuality::from("box")));
        };
        verify(&rt);
        rt.undo().unwrap();
        assert_eq!(rows(&rt), 0);
        rt.redo().unwrap();
        verify(&rt);
    }
}

#[test]
fn catalog_reinstall_invalidates_a_staged_first_row_even_if_the_same_key_returns() {
    let (mut rt, [scope, _]) = empty();
    let mut f = open(&rt, scope);
    stage(&mut f);
    let old = rt.context_arc(scope.project).unwrap();
    rt.install_context("demo".into(), (*old).clone()).unwrap();
    f.view = View::capture(&rt);
    assert!(visible(&mut f, "工程或游戏数据已更改，请关闭后重新添加。"));
    assert!(!visible(&mut f, "添加到工厂"));
    f.click("取消添加");
    assert!(f.action.is_none());
    assert_eq!(
        rt.state()
            .read_scope(scope.project, scope.target)
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn first_selection_is_one_guarded_insert_and_one_history_step() {
    for (scope, location) in [
        (Scope::new(P, FactoryId(2)), None),
        (
            Scope::new(P, UniverseId(2)),
            Some(Location::Planet("nauvis".into())),
        ),
    ] {
        let mut rt = press();
        let before = rt.state().read_snapshot();
        let mut f = open(&rt, scope);
        f.click("种植");
        f.events(vec![]);
        assert!(!visible(&mut f, "plain"));
        assert!(visible(&mut f, "匹配 2 项"));
        f.click("rare");
        f.type_in("搜索原型名", "SECOND");
        assert!(visible(&mut f, "匹配 1 项"));
        assert!(f.action.is_none() && before.is_current(rt.state()));
        f.click("second-seed");
        let seed = IdWithQuality::new("second-seed", "rare");
        assert_insert(
            &f,
            scope,
            location.clone(),
            MechanicKind::Plant.into(),
            SelectionEdit::Item(seed.clone()),
        );
        let id = create(&mut f, &mut rt);
        let check = |rt: &Runtime| {
            let rows = rt.state().read_scope(P, scope.target).unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows.row(1).id, id);
            assert_eq!(rows.row(1).location, location.as_ref());
            assert_eq!(rows.row(1).local().unwrap().item, Some(&seed));
        };
        check(&rt);
        rt.undo().unwrap();
        assert_eq!(rt.state().read_scope(P, scope.target).unwrap().len(), 1);
        rt.redo().unwrap();
        check(&rt);
    }
}

#[test]
fn sparse_quality_catalog_agrees_for_a_new_row_and_an_empty_reference() {
    let scope = Scope::new(P, FactoryId(2));
    let install = |rt: &mut Runtime| {
        let store = PrototypeStore::load(&json!({
            "quality":{"rare":{"level":2}},
            "item":{"sparse-seed":{"plant_result":"tree"}},
            "plant":{"tree":{"growth_ticks":90}}
        }))
        .unwrap();
        assert_eq!(store.quality_order(), ["rare"]);
        rt.install_context("demo".into(), store).unwrap();
    };
    let seed = SelectionEdit::Item(IdWithQuality::new("sparse-seed", "rare"));
    let mut rt = press();
    install(&mut rt);
    let mut f = open(&rt, scope);
    f.click("种植");
    f.events(vec![]);
    f.click("sparse-seed");
    assert_insert(&f, scope, None, MechanicKind::Plant.into(), seed.clone());
    create(&mut f, &mut rt);

    let mut rt = paired(json!({"type":"plant","seed":IdWithQuality::new("", "normal")}));
    install(&mut rt);
    let mut f = Frame::new(&rt);
    f.click("选择种子");
    f.click("sparse-seed");
    f.click("应用选择");
    apply(&mut f, &mut rt, scope.edit(M, MechanicAction::Select(seed)));
}

#[test]
fn back_and_cancel_discard_only_the_picker_and_an_empty_list_never_means_all() {
    let mut rt = press();
    let scope = Scope::new(P, FactoryId(2));
    let before = rt.state().read_snapshot();
    let mut f = open(&rt, scope);
    f.click("种植");
    f.events(vec![]);
    f.click("rare");
    f.type_in("搜索原型名", "first");
    f.click("返回类型");
    f.events(vec![]);
    f.click("流体燃料");
    f.events(vec![]);
    assert!(visible(&mut f, "oil"));
    assert!(!visible(&mut f, "water"));
    assert!(!visible(&mut f, "rare"));
    f.click("取消添加");
    assert!(f.action.is_none() && before.is_current(rt.state()));

    let mut f = open(&rt, scope);
    f.click("变质");
    f.events(vec![]);
    assert!(visible(&mut f, "匹配 0 项"));
    assert!(!visible(&mut f, "plain"));
    assert!(f.action.is_none());
    f.click("添加空白草稿");
    create(&mut f, &mut rt);
    let row = rt.state().read_scope(P, scope.target).unwrap().row(1);
    assert_eq!(row.local(), MechanicKind::Spoil.defaults());
}

#[test]
fn equal_scope_ids_do_not_leak_drafts_and_orbital_routes_require_a_planet() {
    let factory = Scope::new(P, FactoryId(2));
    let universe = Scope::new(P, UniverseId(2));
    let mut rt = press();
    rt.dispatch(AppMessage::edit(
        P,
        universe.target,
        ScopeAction::MechanicList(MechanicListAction::Remove { mechanic: M }),
    ))
    .unwrap();
    let mut f = open(&rt, factory);
    for absent in ["生产方式", "火箭发运", "轨道投送"] {
        assert!(!visible(&mut f, absent));
    }
    f.click("采矿");
    f.events(vec![]);
    assert!(f.action.is_none());
    assert!(!visible(&mut f, "panel"));
    f.click("petroleum");
    let id = create(&mut f, &mut rt);
    let rows = rt.state().read_scope(P, factory.target).unwrap();
    assert_eq!(rows.row(1).id, id);
    assert_eq!(rows.row(1).local().unwrap().kind, MechanicKind::Mining);
    let mining = rows.row(1).local().unwrap();
    assert_eq!(mining.resource.map(String::as_str), Some("petroleum"));
    assert_eq!(mining.machine, Some(&IdWithQuality::from("pump")));
    assert_eq!(rt.state().read_scope(P, universe.target).unwrap().len(), 0);

    for (direction, transport) in [
        ("火箭发运", Transport::RocketExport),
        ("轨道投送", Transport::OrbitalDrop),
    ] {
        let mut f = open(&rt, universe);
        f.click("地点 · nauvis");
        f.click("太空");
        f.click(direction);
        assert!(f.action.is_none());
        assert!(!visible(&mut f, "选择物品后添加货运。"));
        f.click("地点 · space");
        f.click("vulcanus");
        f.click(direction);
        f.events(vec![]);
        f.click("rare");
        f.click("payload");
        assert_insert(
            &f,
            universe,
            Some(Location::Planet("vulcanus".into())),
            ActivityKind::Cargo(transport),
            SelectionEdit::Item(IdWithQuality::new("payload", "rare")),
        );
        let id = create(&mut f, &mut rt);
        let row = rt.state().read_scope(P, universe.target).unwrap().row(0);
        assert_eq!(row.id, id);
        assert_eq!(row.location, Some(&Location::Planet("vulcanus".into())));
        let item = match (direction, row.content) {
            ("火箭发运", ReadContent::Cargo(metatorio_core::Transport::RocketExport, item))
            | ("轨道投送", ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, item)) => {
                item
            }
            _ => panic!("wrong cargo direction"),
        };
        assert_eq!(item, &IdWithQuality::new("payload", "rare"));
        rt.undo().unwrap();
    }
    let mut f = open(&rt, universe);
    f.click("地点 · nauvis");
    f.click("太空");
    f.click("太阳能");
    f.events(vec![]);
    assert!(!visible(&mut f, "engine"));
    f.click("rare");
    f.click("panel");
    create(&mut f, &mut rt);
    let row = rt.state().read_scope(P, universe.target).unwrap().row(0);
    assert_eq!(row.location, Some(&Location::Space));
    assert_eq!(row.local().unwrap().kind, MechanicKind::Solar);
    assert_eq!(
        row.local().unwrap().machine,
        Some(&IdWithQuality::new("panel", "rare"))
    );
}

#[test]
fn command_receipt_selects_the_created_draft_even_after_an_external_reorder() {
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context::default();
    metatorio_native::configure(&ctx);
    let rt = Runtime::from_document(scenario::document(7)).unwrap();
    let mut session = Session::new(rt, &ctx, workers.handle().clone()).unwrap();
    tick(&mut session, &ctx);
    let mut frame = |events| ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()));
    click(&mut frame, "添加机制…");
    frame(vec![]);
    click(&mut frame, "采矿");
    frame(vec![]);
    assert_eq!(session.pending(), 0);
    let mut frame = |events| ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()));
    click(&mut frame, "添加空白草稿");
    assert_eq!(session.pending(), 1);
    run_worker(&workers);

    let host = session.host();
    let scope = Scope::new(P, FactoryId(2));
    let id = host
        .state()
        .try_read(|r| {
            let rows = r.state().read_scope(P, scope.target).unwrap();
            assert_eq!(rows.len(), 8);
            rows.row(7).id
        })
        .unwrap()
        .unwrap();
    workers
        .block_on(app::dispatch(
            &host,
            AppMessage::edit(
                P,
                scope.target,
                ScopeAction::MechanicList(MechanicListAction::Reorder {
                    mechanic: id,
                    position: 2,
                }),
            ),
        ))
        .unwrap();
    let output = tick(&mut session, &ctx);
    assert_eq!(session.pending(), 0);
    assert!(text(&output, &format!("机制  #{}", id.0)).is_some());
    let shown = published(&session);
    let row = shown.scope(P, scope.target).unwrap().row(2);
    assert_eq!(row.id, id);
    assert_eq!(row.local().unwrap().kind, MechanicKind::Mining);
}
