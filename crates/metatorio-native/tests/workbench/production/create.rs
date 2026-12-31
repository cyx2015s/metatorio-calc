//! Create or replace through a real native frame. Neither path should infer
//! a layout, provider key or device from an existing row.
use super::*;
use metatorio_core::{Location, ProcessKey};

// The row and its properties behind the dialog already display the
// same payload and platform. Hit the frontmost painted match.
fn in_dialog(f: &mut Frame, label: &str) {
    click(
        |events| {
            let mut frame = f.events(events);
            frame.shapes.reverse();
            frame
        },
        label,
    );
}

fn open(rt: &Runtime, scope: Scope) -> Frame {
    let mut f = Frame::new(rt);
    f.editor.select(scope);
    f.click("添加机制…");
    f.events(vec![]); // first modal sizing pass
    assert!(visible(&mut f, "取消添加"));
    f
}

fn changing(rt: &Runtime, scope: Scope) -> Frame {
    let mut f = Frame::new(rt);
    f.editor.select(scope);
    f.click("更换类型…");
    f.events(vec![]);
    assert!(visible(&mut f, "取消更换"));
    assert!(visible(
        &mut f,
        "替换会重置整行生产配置，包括设备、燃料、插件和插件塔。"
    ));
    f
}

fn confirm(f: &mut Frame, rt: &mut Runtime, scope: Scope, id: MechanicId, new: NewMechanic) {
    assert!(f.action.is_none());
    f.click("确认替换");
    let Some(Intent::Adjust { message, base }) = f.action.take() else {
        panic!("missing guarded replacement")
    };
    assert_eq!(Some(&base), f.view.guard(scope.project));
    assert_eq!(
        message,
        AppMessage::edit(scope.project, scope.target, new.replace(id))
    );
    let receipt = rt.dispatch_checked(&base, message).unwrap();
    assert!(receipt.changed && receipt.created.mechanics.is_empty());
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

fn empty() -> (Runtime, Scope) {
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
    (rt, Scope::new(project, new.single_factory().unwrap()))
}

fn stage(f: &mut Frame, submit: &str) {
    f.click("生产方式");
    f.events(vec![]);
    assert!(visible(f, "匹配 3 项"));
    f.click("全部来源");
    f.click("stir @7");
    f.click("参数 · heat · 全部");
    f.click("Y");
    assert!(visible(f, "匹配 1 项"));
    assert!(!visible(f, submit));
    f.click("RX · feed B · heat Y · box · normal");
    f.events(vec![]);
    let staged = f.events(vec![]);
    assert!(
        text(&staged, "候选工艺 · 每台流量").is_some() && text(&staged, submit).is_some(),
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
fn installed_choices_mix_inherited_and_explicit_sites_in_the_same_factory() {
    let (mut rt, scope) = empty();
    for (index, location) in [None, Some(Location::planet("vulcanus"))]
        .into_iter()
        .enumerate()
    {
        let mut f = open(&rt, scope);
        if location.is_some() {
            in_dialog(&mut f, "地点 · 跟随工厂");
            f.click("vulcanus");
        }
        stage(&mut f, "添加到工厂");
        f.click("添加到工厂");
        let id = create(&mut f, &mut rt);
        let verify = |rt: &Runtime| {
            let rows = rt.state().read_scope(scope.project, scope.target).unwrap();
            assert_eq!(rows.len(), index + 1);
            assert_eq!(rows.row(0).location, None);
            let row = rows.row(index);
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
        assert_eq!(
            rt.state()
                .read_scope(scope.project, scope.target)
                .unwrap()
                .len(),
            index
        );
        rt.redo().unwrap();
        verify(&rt);
    }
}

#[test]
fn order_and_purchase_keep_their_other_coordinates_and_price_on_reopen() {
    use metatorio_core::dimensions::Dimensions;
    let (mut rt, scope) = empty();
    let expected = stirred("A", "X");
    let mut target = expected.clone();
    target.location = None;
    target.dimensions = Dimensions::new(
        target
            .dimensions
            .iter()
            .filter(|d| d.axis.id() == "feed")
            .cloned(),
    )
    .unwrap();
    for action in [
        ScopeAction::SetStrictSource { strict: true },
        ScopeAction::Target(TargetAction::add(target, 4.)),
        ScopeAction::ExternalInput(ExternalInputAction::add(stirred("B", "X"), 3.)),
    ] {
        rt.dispatch(AppMessage::edit(scope.project, scope.target, action))
            .unwrap();
    }
    for (field, choice) in [
        ("地点 · 跟随工厂", "stir · dock · v7"),
        ("维度 2", "stir · feed · v7 = A"),
        ("维度 1", "stir · heat · v7 = X"),
    ] {
        let mut f = Frame::new(&rt);
        f.click("订单与外供");
        f.click(field);
        f.click(choice);
        let Some(Intent::Adjust { message, base }) = f.action else {
            panic!("missing edit for {choice}")
        };
        assert!(rt.dispatch_checked(&base, message).unwrap().changed);
    }
    let bytes = serde_json::to_vec(&rt.document_for_save(scope.project).unwrap()).unwrap();
    rt.replace_workspace(RuntimeState::new(serde_json::from_slice(&bytes).unwrap()).unwrap())
        .unwrap();
    let rows = rt.state().read_scope(scope.project, scope.target).unwrap();
    assert_eq!(rows.target(0), (&expected, 4.));
    assert_eq!(rows.external_input(0), (&expected, 3.));
    if LpSolver::default().is_available() {
        let solved = rt.solve(scope.project, scope.target).unwrap();
        let [purchase] = solved.report.supplies.as_slice() else {
            panic!("{:?}", solved.status)
        };
        assert_eq!(purchase.resource, expected);
        assert!((purchase.amount - 4.).abs() < 1e-8 && (purchase.cost - 12.).abs() < 1e-8);
    }
}

#[test]
fn catalog_reinstall_invalidates_a_staged_first_row_even_if_the_same_key_returns() {
    let (mut rt, scope) = empty();
    let mut f = open(&rt, scope);
    stage(&mut f, "添加到工厂");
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
            Scope::new(P, FactoryId(3)),
            Some(Location::planet("nauvis")),
        ),
    ] {
        let mut rt = press();
        let before = rt.state().read_snapshot();
        let mut f = open(&rt, scope);
        if location.is_some() {
            in_dialog(&mut f, "地点 · 跟随工厂");
            f.click("nauvis");
        }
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
fn drafts_stay_in_the_selected_factory_and_orbital_routes_require_a_planet() {
    let factory = Scope::new(P, FactoryId(2));
    let remote_scope = Scope::new(P, FactoryId(3));
    let mut rt = press();
    rt.dispatch(AppMessage::edit(
        P,
        remote_scope.target,
        ScopeAction::MechanicList(MechanicListAction::Remove { mechanic: M }),
    ))
    .unwrap();
    let mut f = open(&rt, factory);
    assert!(!visible(&mut f, "生产方式"));
    f.click("火箭发运");
    assert!(!visible(&mut f, "选择物品后添加货运。"));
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
    assert_eq!(
        rt.state().read_scope(P, remote_scope.target).unwrap().len(),
        0
    );

    for (direction, transport) in [
        ("火箭发运", Transport::RocketExport),
        ("轨道投送", Transport::OrbitalDrop),
    ] {
        let mut f = open(&rt, remote_scope);
        in_dialog(&mut f, "地点 · 跟随工厂");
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
            remote_scope,
            Some(Location::planet("vulcanus")),
            ActivityKind::Cargo(transport),
            SelectionEdit::Item(IdWithQuality::new("payload", "rare")),
        );
        let id = create(&mut f, &mut rt);
        let row = rt
            .state()
            .read_scope(P, remote_scope.target)
            .unwrap()
            .row(0);
        assert_eq!(row.id, id);
        assert_eq!(row.location, Some(&Location::planet("vulcanus")));
        let item = match (direction, row.content) {
            ("火箭发运", ReadContent::Cargo(metatorio_core::Transport::RocketExport, item, _))
            | ("轨道投送", ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, item, _)) => {
                item
            }
            _ => panic!("wrong cargo direction"),
        };
        assert_eq!(item, &IdWithQuality::new("payload", "rare"));
        rt.undo().unwrap();
    }
    let mut f = open(&rt, remote_scope);
    in_dialog(&mut f, "地点 · 跟随工厂");
    f.click("太空");
    f.click("太阳能");
    f.events(vec![]);
    assert!(!visible(&mut f, "engine"));
    f.click("rare");
    f.click("panel");
    create(&mut f, &mut rt);
    let row = rt
        .state()
        .read_scope(P, remote_scope.target)
        .unwrap()
        .row(0);
    assert_eq!(row.location, Some(&Location::space()));
    assert_eq!(row.local().unwrap().kind, MechanicKind::Solar);
    assert_eq!(
        row.local().unwrap().machine,
        Some(&IdWithQuality::new("panel", "rare"))
    );
    let mut f = changing(&rt, remote_scope);
    assert!(visible(&mut f, "固定地点 · space"));
    for direction in ["火箭发运", "轨道投送"] {
        assert!(!visible(&mut f, direction));
    }
}

#[test]
fn reversing_cargo_keeps_the_named_platform_until_the_user_selects_shared_space() {
    use metatorio_core::{DualVar, Resource};

    let submit = |mut f: Frame, rt: &mut Runtime| {
        in_dialog(&mut f, "payload");
        f.click("确认替换");
        let Some(Intent::Adjust { message, base }) = f.action else {
            panic!("expected a guarded cargo replacement")
        };
        assert!(rt.dispatch_checked(&base, message).unwrap().changed);
    };
    let mut rt = press();
    let scope = Scope::new(P, FactoryId(3));
    let ground = Location::planet("nauvis");
    let platform = Location::orbit("nauvis").named("Dock");
    let shared = Location::space();

    for direction in ["火箭发运", "轨道投送"] {
        let mut f = changing(&rt, scope);
        in_dialog(&mut f, direction);
        f.events(vec![]);
        if direction == "火箭发运" {
            f.click("货运平台 · space");
            f.click("nauvis (orbit)");
            f.click("货运平台 · nauvis (orbit)");
            f.type_in("当前环境中的站点名", "Dock");
            f.click("使用站点");
        }
        assert!(visible(&mut f, "货运平台 · nauvis (orbit) / Dock"));
        submit(f, &mut rt);
    }

    let payload = DualVar::item(IdWithQuality::from("payload"));
    let at = |site: &Location| Resource::new(site.clone(), payload.clone());
    for action in [
        ScopeAction::SetStrictSource { strict: true },
        ScopeAction::Target(TargetAction::add(at(&ground), 3.)),
        ScopeAction::ExternalInput(ExternalInputAction::add(at(&platform), 7.)),
        ScopeAction::ExternalInput(ExternalInputAction::add(at(&shared), 1.)),
    ] {
        rt.dispatch(AppMessage::edit(P, scope.target, action))
            .unwrap();
    }
    let check = |rt: &Runtime, from: &Location, cost: f64| {
        let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
        assert_eq!(row.location, Some(&ground));
        assert!(
            matches!(row.content, ReadContent::Cargo(Transport::OrbitalDrop, _, site) if site == from)
        );
        if LpSolver::default().is_available() {
            let solution = rt.solve(P, scope.target).unwrap();
            let [supply] = solution.report.supplies.as_slice() else {
                panic!("expected one purchase, got {:?}", solution.status)
            };
            assert_eq!(supply.resource.location.as_ref(), Some(from));
            assert_eq!(supply.resource.flow, payload);
            assert!((supply.amount - 3.).abs() < 1e-8);
            assert!((supply.cost - cost).abs() < 1e-8);
        }
    };
    check(&rt, &platform, 21.);
    let mut f = changing(&rt, scope);
    in_dialog(&mut f, "轨道投送");
    f.events(vec![]);
    in_dialog(&mut f, "货运平台 · nauvis (orbit) / Dock");
    f.click("太空");
    assert!(visible(&mut f, "货运平台 · space"));
    submit(f, &mut rt);
    check(&rt, &shared, 3.);
    rt.undo().unwrap();
    check(&rt, &platform, 21.);
}

#[test]
fn planetary_replacements_keep_the_row_not_its_configuration_in_both_directions() {
    let mut rt = press();
    let scope = Scope::new(P, FactoryId(3));
    let edit = |op| AppMessage::edit(P, scope.target, op);
    rt.dispatch(edit(ScopeAction::MechanicList(
        MechanicListAction::SetEnabled {
            mechanic: M,
            enabled: false,
        },
    )))
    .unwrap();
    let other = rt
        .dispatch(edit(
            NewMechanic::new(MechanicKind::Solar).at(Some(Location::space())),
        ))
        .unwrap()
        .created
        .mechanics[0];
    let before = rt.state().read_snapshot();
    let mut f = changing(&rt, scope);
    assert!(visible(&mut f, "固定地点 · nauvis"));
    f.click("火箭发运");
    f.events(vec![]);
    assert!(!visible(&mut f, "选择空白草稿"));
    f.click("rare");
    f.click("payload");
    assert!(visible(&mut f, "替换为 火箭发运 · payload · rare"));
    assert!(before.is_current(rt.state()));
    let cargo = IdWithQuality::new("payload", "rare");
    confirm(
        &mut f,
        &mut rt,
        scope,
        M,
        NewMechanic::new(Transport::RocketExport)
            .with(MechanicAction::Select(SelectionEdit::Item(cargo.clone()))),
    );
    let check = |rt: &Runtime| {
        let rows = rt.state().read_scope(P, scope.target).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row(1).id, other);
        let row = rows.row(0);
        assert_eq!(row.id, M);
        assert!(!row.enabled);
        assert_eq!(row.location, Some(&Location::planet("nauvis")));
        assert!(
            matches!(row.content, ReadContent::Cargo(Transport::RocketExport, item,_) if item == &cargo)
        );
        let ordinary = rt.state().read_scope(P, FactoryId(2)).unwrap().row(0);
        assert_eq!(ordinary.id, M);
        assert_eq!(ordinary.local().unwrap().kind, MechanicKind::Recipe);
    };
    check(&rt);
    let mut f = changing(&rt, scope);
    f.click("采矿");
    f.events(vec![]);
    f.click("petroleum");
    confirm(
        &mut f,
        &mut rt,
        scope,
        M,
        NewMechanic::new(MechanicKind::Mining).with(MechanicAction::Select(
            SelectionEdit::Resource("petroleum".into()),
        )),
    );
    let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
    assert_eq!(row.id, M);
    assert!(!row.enabled);
    assert_eq!(row.location, Some(&Location::planet("nauvis")));
    let local = row.local().unwrap();
    assert_eq!(local.resource.map(String::as_str), Some("petroleum"));
    assert_eq!(local.machine, Some(&IdWithQuality::from("pump")));
    rt.undo().unwrap();
    check(&rt);
    rt.undo().unwrap();
    let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
    assert_eq!(
        row.local().unwrap().machine,
        Some(&IdWithQuality::from("press"))
    );
    rt.redo().unwrap();
    check(&rt);
}

#[test]
fn retired_mode_can_be_replaced_without_resolving_it_but_never_after_a_catalog_swap() {
    let scope = Scope::new(P, FactoryId(2));
    let old = ProcessKey::new("retired", 1, &"old".to_owned()).unwrap();
    let mut rt = paired(json!({
        "type":"process","machine":IdWithQuality::from("missing"),"process":old
    }));
    let choose = |rt: &Runtime| {
        let mut f = changing(rt, scope);
        assert!(!visible(&mut f, "生产方式"));
        assert!(!visible(&mut f, "火箭发运"));
        f.click("种植");
        f.events(vec![]);
        f.click("rare");
        f.click("second-seed");
        assert!(visible(&mut f, "替换为 种植 · second-seed · rare"));
        assert!(f.action.is_none());
        f
    };
    let before = rt.state().read_snapshot();
    let mut f = choose(&rt);
    f.click("重新选择");
    assert!(!visible(&mut f, "确认替换"));
    f.click("取消更换");
    assert!(f.action.is_none() && before.is_current(rt.state()));

    let mut f = choose(&rt);
    rt.install_context("demo".into(), game()).unwrap();
    f.view = View::capture(&rt);
    assert!(visible(&mut f, "工程或游戏数据已更改，请关闭后重新选择。"));
    assert!(!visible(&mut f, "确认替换"));
    assert!(f.action.is_none());

    let mut f = choose(&rt);
    let seed = IdWithQuality::new("second-seed", "rare");
    confirm(
        &mut f,
        &mut rt,
        scope,
        M,
        NewMechanic::new(MechanicKind::Plant)
            .with(MechanicAction::Select(SelectionEdit::Item(seed.clone()))),
    );
    let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
    assert_eq!(row.local().unwrap().item, Some(&seed));
    rt.undo().unwrap();
    let original = rt.state().read_scope(P, scope.target).unwrap().row(0);
    assert_eq!(original.local().unwrap().process, Some(&old));
}

#[test]
fn offline_replacement_requires_explicit_draft_and_rejects_a_race_after_confirmation() {
    let scope = Scope::new(P, FactoryId(2));
    let mut rt = Runtime::from_document(scenario::document(4)).unwrap();
    let choose = |rt: &Runtime| {
        let mut f = changing(rt, scope);
        f.click("采矿");
        f.events(vec![]);
        assert!(!visible(&mut f, "确认替换"));
        f.click("选择空白草稿");
        assert!(visible(&mut f, "替换为 采矿 · 空白草稿"));
        assert!(f.action.is_none());
        f
    };
    let mut f = choose(&rt);
    // Edits to another row need not discard the staged choice or silently
    // advance the guard to the new revision.
    let original = f.view.guard(P).unwrap().clone();
    let [(_, change), (_, unrelated), ..] = scenario::cycle(4, 0);
    rt.dispatch(unrelated).unwrap();
    f.view = View::capture(&rt);
    assert_ne!(f.view.guard(P), Some(&original));
    f.click("确认替换");
    let Some(Intent::Adjust { message, base }) = f.action.take() else {
        panic!("missing guarded draft")
    };
    assert_eq!(base, original);
    // A second editor commits a temperature before this command is handled.
    rt.dispatch(change).unwrap();
    assert_eq!(
        rt.dispatch_checked(&base, message).unwrap_err().code,
        "stale-edit"
    );
    assert_boiler(rt.state().read_scope(P, scope.target).unwrap(), 0, 35);

    let mut f = choose(&rt);
    confirm(
        &mut f,
        &mut rt,
        scope,
        MechanicId(10),
        NewMechanic::new(MechanicKind::Mining),
    );
    let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
    assert_eq!(row.id, MechanicId(10));
    assert_eq!(row.local(), MechanicKind::Mining.defaults());
    rt.undo().unwrap();
    assert_boiler(rt.state().read_scope(P, scope.target).unwrap(), 0, 35);
}

#[test]
fn replacing_with_a_published_mode_requires_the_complete_previewed_choice() {
    let (mut rt, scope) = empty();
    let id = rt
        .dispatch(AppMessage::edit(
            scope.project,
            scope.target,
            NewMechanic::new(MechanicKind::Solar).at(None),
        ))
        .unwrap()
        .created
        .mechanics[0];
    let mut f = changing(&rt, scope);
    stage(&mut f, "确认替换");
    assert!(!visible(&mut f, "选择空白草稿"));
    let key = ProcessKey::new("stir", 7, &LAST.to_owned()).unwrap();
    confirm(
        &mut f,
        &mut rt,
        scope,
        id,
        NewMechanic::new(MechanicKind::Process)
            .with(MechanicAction::Select(SelectionEdit::Process(key.clone()))),
    );
    let row = rt
        .state()
        .read_scope(scope.project, scope.target)
        .unwrap()
        .row(0);
    assert_eq!(row.id, id);
    assert_eq!(
        row.local().unwrap().machine,
        Some(&IdWithQuality::from("box"))
    );
    assert_eq!(row.local().unwrap().process, Some(&key));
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
