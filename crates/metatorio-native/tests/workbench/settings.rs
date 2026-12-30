use super::*;
use metatorio_runtime::settings::{Setting, SettingField, fields};
use serde_json::json;

fn scopes() -> [Scope; 2] {
    [
        Scope::new(ProjectId(1), FactoryId(2)),
        Scope::new(ProjectId(1), UniverseId(21)),
    ]
}

fn opened(runtime: &Runtime, scope: Scope) -> Frame {
    let mut ui = Frame::new(runtime);
    ui.editor.select(scope);
    ui.click("工厂设置…");
    ui.events(vec![]);
    ui
}

fn submit(ui: &mut Frame, r: &mut Runtime) -> AppMessage {
    let Some(Intent::Adjust { message, base }) = ui.action.take() else {
        panic!("missing guarded settings action")
    };
    assert_eq!(&base, ui.view.guard(ProjectId(1)).unwrap());
    assert!(r.dispatch_checked(&base, message.clone()).unwrap().changed);
    // A direct editor has no session forwarding the success receipt. Force
    // the same explicit refresh required for an external change.
    ui.view = View::capture(r);
    ui.click("重读设置");
    message
}

fn quality_runtime(project: serde_json::Value) -> Runtime {
    let doc = metatorio_runtime::AppDocument::from_projects(vec![
        serde_json::from_value(project).unwrap(),
    ]);
    let mut runtime = Runtime::from_document(doc).unwrap();
    let store = metatorio_data::store::PrototypeStore::load(&json!({
        "quality": {
            "normal": {"level": 0, "next": "rare"},
            "rare": {"level": 1, "next": "epic"},
            "epic": {"level": 2}
        }
    }))
    .unwrap();
    runtime.install_context("game".into(), store).unwrap();
    runtime.set_active_context(Some("game".into()));
    runtime
}

#[test]
fn saved_limits_and_computed_limits_follow_the_selected_owner_without_writing() {
    let runtime = quality_runtime(json!({
        "id": 1, "settings": {"quality_limit": "removed"},
        "factories": [{"id": 2, "overrides": [{"field": "all_accessible", "value": true}]}],
        "universes": [{"id": 21, "overrides": [
            {"field": "quality_limit", "value": null},
            {"field": "major_quality", "value": "rare"}
        ]}]
    }));
    let before = runtime.state().read_snapshot();
    let [factory, universe] = scopes();
    let mut ui = opened(&runtime, universe);
    ui.click("品质上限");
    let raised = "已有引用提高了品质上限，计算上限为「rare」。存档设置未改动。";
    let missing = "当前游戏数据缺少所选品质，计算上限为「normal」。存档设置未改动。";
    for (tab, target, saved, expected, notice, absent) in [
        (
            "当前工厂",
            Some(universe.target),
            "默认（最低品质）",
            "rare",
            raised,
            missing,
        ),
        ("项目默认", None, "removed", "normal", missing, raised),
    ] {
        ui.click(tab);
        let frame = ui.events(vec![]);
        assert_eq!(
            runtime
                .effective_quality_limit(universe.project, target)
                .unwrap()
                .as_deref(),
            Some(expected)
        );
        assert!(text(&frame, saved).is_some());
        assert!(text(&frame, notice).is_some());
        assert!(text(&frame, absent).is_none());
        assert!(ui.action.is_none());
    }
    let mut ui = opened(&runtime, factory);
    ui.click("品质上限");
    let frame = ui.events(vec![]);
    assert!(text(&frame, "已开启无视可达性，当前可使用全部品质。").is_some());
    assert!(text(&frame, missing).is_none());
    assert!(before.is_current(runtime.state()));
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        before.export_document()
    );
    let local = before.scope(universe.project, universe.target).unwrap();
    assert!(matches!(
        before
            .world()
            .get::<Setting<fields::QualityLimit>>(local.entity()),
        Some(Setting::Own(value)) if value.is_none()
    ));
}

#[test]
fn quality_receipts_explain_both_partial_lowering_and_an_unchanged_limit() {
    let runtime = quality_runtime(json!({
        "id": 1, "settings": {"major_quality": "rare", "quality_limit": "epic"},
        "factories": [{"id": 2}]
    }));
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context::default();
    metatorio_native::configure(&ctx);
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    let mut frame = |events| ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()));
    frame(vec![]);
    for label in ["工厂设置…", "项目默认", "品质上限"] {
        click(&mut frame, label);
    }
    let notice = "主品质、设备或规划偏好需要更高品质，上限为「rare」。";
    for label in ["normal", "默认"] {
        click(&mut frame, label);
        run_worker(&workers);
        assert!(text(&frame(vec![]), notice).is_some());
        click(&mut frame, "知道了");
        assert!(text(&frame(vec![]), notice).is_none());
    }
    assert_eq!(session.revision(), 1);
    let view = published(&session);
    let owner = view.project(ProjectId(1)).unwrap();
    assert_eq!(
        owner.setting::<fields::QualityLimit>().unwrap().as_deref(),
        Some("rare")
    );
}

#[test]
fn both_scopes_can_copy_every_field_and_rejoin_without_touching_their_sibling() {
    for scope in scopes() {
        let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
        let initial = runtime.state().read_snapshot().export_document();
        let mut ui = opened(&runtime, scope);
        let output = ui.events(vec![]);
        for label in [
            "当前工厂",
            "项目默认",
            "主品质",
            "科技里程碑",
            "无限科技",
            "候选机器数量",
            "工作点限制",
            "运输与流量成本",
        ] {
            assert!(
                text(&output, label).is_some(),
                "missing {label} in 1024 × 650"
            );
        }
        ui.click("全部复制为本地");
        assert_eq!(
            submit(&mut ui, &mut runtime),
            AppMessage::edit(
                scope.project,
                scope.target,
                ScopeAction::LocalizeSettings {
                    fields: SettingKey::ALL.to_vec()
                },
            )
        );
        let p = runtime.state().read_project(scope.project).unwrap();
        let assert_localized = |owner: ReadScope<'_>| {
            let mut fields = owner.local_fields().collect::<Vec<_>>();
            let mut expected = SettingKey::ALL.to_vec();
            fields.sort_unstable();
            expected.sort_unstable();
            assert_eq!(fields, expected);
        };
        for sibling in scopes() {
            let target = p.scope(sibling.target).unwrap();
            if sibling == scope {
                assert_localized(target);
            } else {
                assert!(target.local_fields().next().is_none());
            }
        }
        ui.click("全部恢复跟随");
        assert!(ui.action.is_none());
        ui.click("确认恢复");
        submit(&mut ui, &mut runtime);
        assert_eq!(runtime.state().read_snapshot().export_document(), initial);
        runtime.undo().unwrap();
        let restored = runtime
            .state()
            .read_scope(scope.project, scope.target)
            .unwrap();
        assert_localized(restored);
        runtime.undo().unwrap();
        assert_eq!(runtime.state().read_snapshot().export_document(), initial);
    }
}

fn process_settings(saved: serde_json::Value) -> Runtime {
    let project = serde_json::from_value(json!({
        "id":1,"context_id":"demo","planning":{"process_filters":saved},
        "factories":[{"id":2}],"universes":[{"id":21}]
    }))
    .unwrap();
    Runtime::from_document(metatorio_runtime::AppDocument::from_projects(vec![project])).unwrap()
}

#[test]
fn process_filters_require_a_real_tuple_and_follow_the_selected_owner() {
    let mut runtime = process_settings(json!([]));
    super::production::install_stir(&mut runtime, "third");
    let [factory, universe] = scopes();
    let mut ui = opened(&runtime, factory);
    for label in [
        "项目默认",
        "工作点限制",
        "参数 · feed · 全部",
        "A",
        "参数 · heat · 全部",
        "Y",
    ] {
        ui.click(label);
    }
    // A and Y both exist, but only B/Y exists as a pair.
    assert!(text(&ui.events(vec![]), "没有同时满足这些条件的工作点。").is_some());
    ui.click("应用限制");
    assert!(ui.action.is_none());
    ui.click("参数 · feed · A");
    ui.click("B");
    assert!(text(&ui.events(vec![]), "匹配 1 个工作点").is_some());
    ui.click("应用限制");
    let Some(Intent::Adjust { message, base }) = ui.action.take() else {
        panic!("missing guarded process filter edit");
    };
    let rule = ProcessFilter {
        provider: "stir".into(),
        revision: 7,
        facets: [("feed".into(), "B".into()), ("heat".into(), "Y".into())].into(),
    };
    assert_eq!(
        message,
        AppMessage::Settings {
            project: factory.project,
            target: None,
            action: SettingAction::replace::<fields::ProcessFilters>(vec![rule.clone()]),
        }
    );
    assert!(runtime.dispatch_checked(&base, message).unwrap().changed);

    let mut ui = opened(&runtime, universe);
    ui.click("工作点限制");
    ui.click("参数 · feed · B");
    ui.click("全部");
    ui.click("应用限制");
    let Some(Intent::Adjust { message, base }) = ui.action.take() else {
        panic!("missing local process filter edit");
    };
    assert!(runtime.dispatch_checked(&base, message).unwrap().changed);
    let settings = |scope: Scope| {
        runtime
            .state()
            .read_scope(scope.project, scope.target)
            .unwrap()
            .setting::<fields::ProcessFilters>()
            .unwrap()
            .clone()
    };
    assert_eq!(settings(factory), [rule.clone()]);
    let mut local = rule.clone();
    local.facets.remove("feed");
    assert_eq!(settings(universe), [local]);
    let mut ui = opened(&runtime, universe);
    ui.click("工作点限制");
    ui.click("恢复跟随");
    ui.click("确认恢复");
    submit(&mut ui, &mut runtime);
    let scope = runtime
        .state()
        .read_scope(universe.project, universe.target)
        .unwrap();
    assert_eq!(
        scope
            .setting::<fields::ProcessFilters>()
            .unwrap()
            .as_slice(),
        [rule]
    );
    assert!(
        !scope
            .local_fields()
            .any(|k| k == fields::ProcessFilters::KEY)
    );

    // Catalog offsets from this draft must not outlive the installation.
    ui.click("参数 · heat · Y");
    ui.click("全部");
    runtime.remove_context("demo");
    ui.view = View::capture(&runtime);
    ui.click("放弃草稿");
    ui.click("重读设置");
    assert!(ui.action.is_none());
    assert!(text(&ui.events(vec![]), "heat = Y").is_some());
}

#[test]
fn process_filters_can_clear_multiple_retired_sources_even_offline() {
    for online in [false, true] {
        let mut runtime = process_settings(json!([
            {"provider":"stir","revision":6,"facets":{"feed":"A"}},
            {"provider":"removed","revision":1,"facets":{"drive":"slow"}}
        ]));
        if online {
            super::production::install_stir(&mut runtime, "third");
        }
        let [factory, _] = scopes();
        let mut ui = opened(&runtime, factory);
        ui.click("项目默认");
        ui.click("工作点限制");
        let displayed = ui.events(vec![]);
        for label in ["stir @6", "feed = A", "removed @1", "drive = slow"] {
            assert!(text(&displayed, label).is_some(), "{label}");
        }
        if online {
            // An identical parameter on the new revision is not a migration.
            ui.click("参数 · feed · 全部");
            ui.click("B");
            ui.click("应用限制");
            assert!(ui.action.is_none());
            ui.click("移除失效限制");
            ui.click("取消限制修改");
            assert!(text(&ui.events(vec![]), "stir @6").is_some());
        }
        ui.click("清空全部限制");
        assert_eq!(
            submit(&mut ui, &mut runtime),
            AppMessage::Settings {
                project: factory.project,
                target: None,
                action: SettingAction::replace::<fields::ProcessFilters>(vec![]),
            }
        );
        runtime.undo().unwrap();
        let owner = runtime.state().read_project(factory.project).unwrap();
        assert_eq!(owner.setting::<fields::ProcessFilters>().unwrap().len(), 2);
    }
}

#[test]
fn local_and_project_settings_use_real_prototypes_and_distinct_commands() {
    let mut runtime = loaded();
    let [factory, universe] = scopes();
    let mut ui = opened(&runtime, universe);
    ui.click("rare");
    assert_eq!(
        submit(&mut ui, &mut runtime),
        AppMessage::Settings {
            project: universe.project,
            target: Some(universe.target),
            action: SettingAction::replace::<fields::MajorQuality>("rare".into()),
        }
    );
    ui.click("品质上限");
    ui.click("epic");
    submit(&mut ui, &mut runtime);
    ui.click("无视可达性");
    ui.click("全部原型可用");
    submit(&mut ui, &mut runtime);
    ui.click("科技里程碑");
    ui.click("用默认科技瓶替换列表");
    submit(&mut ui, &mut runtime);
    ui.click("解锁");
    submit(&mut ui, &mut runtime);
    ui.click("无限科技");
    ui.click("添加研究次数");
    ui.type_in("搜索原型名", "mining-productivity");
    ui.click("添加");
    ui.type_in("1", "12");
    ui.click("应用数值");
    let Some(Intent::Adjust { message, base }) = ui.action.take() else {
        panic!("missing research action")
    };
    assert!(runtime.dispatch_checked(&base, message).unwrap().changed);
    let view = runtime.state().read_snapshot();
    let local = view.scope(universe.project, universe.target).unwrap();
    assert_eq!(local.setting::<fields::MajorQuality>().unwrap(), "rare");
    assert_eq!(
        local.setting::<fields::QualityLimit>().unwrap().as_deref(),
        Some("epic")
    );
    assert!(!local.setting::<fields::AllAccessible>().unwrap());
    assert!(!local.setting::<fields::Milestones>().unwrap()[0].unlocked);
    let first = &local.setting::<fields::InfiniteLevels>().unwrap()[0];
    assert!(first.tech.starts_with("mining-productivity"));
    assert_eq!(first.level, 12);
    assert_eq!(
        view.resolved_settings(factory.project, Some(factory.target))
            .unwrap()
            .settings,
        view.resolved_settings(factory.project, None)
            .unwrap()
            .settings
    );
    assert!(
        view.scope(factory.project, factory.target)
            .unwrap()
            .local_fields()
            .next()
            .is_none()
    );
    let mut ui = opened(&runtime, universe);
    ui.click("项目默认");
    ui.click("uncommon");
    assert!(matches!(
        submit(&mut ui, &mut runtime),
        AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::SetValue(value),
        } if project == universe.project && value.get::<fields::MajorQuality>().map(String::as_str) == Some("uncommon")
    ));
    let p = runtime.state().read_project(factory.project).unwrap();
    let ordinary = p.scope(factory.target).unwrap();
    let located = p.scope(universe.target).unwrap();
    assert_eq!(
        ordinary.setting::<fields::MajorQuality>().unwrap(),
        "uncommon"
    );
    assert_eq!(located.setting::<fields::MajorQuality>().unwrap(), "rare");
    assert!(
        located
            .local_fields()
            .any(|key| key == fields::MajorQuality::KEY)
    );
    ui.click("当前工厂");
    ui.click("恢复跟随");
    ui.click("确认恢复");
    assert_eq!(
        submit(&mut ui, &mut runtime),
        AppMessage::edit(
            universe.project,
            universe.target,
            ScopeAction::InheritSettings {
                fields: vec![fields::MajorQuality::KEY],
            },
        )
    );
    let p = runtime.state().read_project(factory.project).unwrap();
    let located = p.scope(universe.target).unwrap();
    assert_eq!(
        located.setting::<fields::MajorQuality>().unwrap(),
        "uncommon"
    );
    assert!(
        matches!(runtime.state().world().get::<Setting<fields::MajorQuality>>(located.entity()),
        Some(Setting::Inherit(owner)) if *owner == p.entity())
    );
}

#[test]
fn settings_and_rows_cannot_replace_each_others_drafts_or_follow_stale_guards() {
    let [factory, universe] = scopes();
    for reinstall in [false, true] {
        let mut r = Runtime::from_document(scenario::demo()).unwrap();
        let mut ui = Frame::new(&r);
        ui.type_in("15", "23");
        ui.click("工厂设置…");
        assert!(text(&ui.events(vec![]), "项目默认").is_none());
        assert!(ui.editor.has_draft());
        ui.click("放弃草稿");
        ui.click("工厂设置…");
        ui.click("候选机器数量");
        ui.click("修改");
        ui.type_in("不限", "0");
        ui.click("应用数值");
        assert!(ui.action.is_none());
        ui.type_in("0", "7");
        ui.click("关闭设置");
        ui.click("项目默认");
        ui.editor.select(universe);
        assert_eq!(ui.editor.current(), Some(factory));
        assert!(ui.editor.has_draft());
        if reinstall {
            r.install_context(
                "new".into(),
                metatorio_data::store::PrototypeStore::load(&serde_json::json!({})).unwrap(),
            )
            .unwrap();
            r.set_active_context(Some("new".into()));
        } else {
            r.dispatch(AppMessage::Settings {
                project: factory.project,
                target: None,
                action: SettingAction::replace::<fields::AlternativeCount>(Some(5)),
            })
            .unwrap();
            r.undo().unwrap();
        }
        ui.view = View::capture(&r);
        ui.click("应用数值");
        assert!(ui.action.is_none());
        assert!(ui.editor.has_draft());
        ui.click("放弃草稿");
        ui.click("重读设置");
        assert!(!ui.editor.has_draft());
        assert!(text(&ui.events(vec![]), "修改").is_some());
    }
}

#[test]
fn a_settings_receipt_only_advances_its_own_panel_and_keeps_the_selected_row() {
    let workers = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx = Context::default();
    metatorio_native::configure(&ctx);
    let r = Runtime::from_document(scenario::demo()).unwrap();
    let mut session = Session::new(r, &ctx, workers.handle().clone()).unwrap();
    let frame = |session: &mut Session, events| {
        ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()))
    };
    let tap = |session: &mut Session, name| click(|events| frame(session, events), name);
    tick(&mut session, &ctx);
    tap(&mut session, "copper-plate");
    tap(&mut session, "工厂设置…");
    tap(&mut session, "候选机器数量");
    tap(&mut session, "修改");
    tap(&mut session, "不限");
    frame(&mut session, replace_text("6"));
    tap(&mut session, "应用数值");
    assert_eq!(session.pending(), 1);
    run_worker(&workers);
    let output = tick(&mut session, &ctx);
    assert_eq!(session.revision(), 1);
    assert!(text(&output, "恢复跟随").is_some());
    assert!(!session.editor.has_draft());
    tap(&mut session, "保留已有机制");
    tap(&mut session, "保留已启用的手动机制并追加规划结果");
    run_worker(&workers);
    tick(&mut session, &ctx);
    let [factory, universe] = scopes();
    let view = published(&session);
    let selected = view.scope(factory.project, factory.target).unwrap();
    assert_eq!(
        *selected.setting::<fields::AlternativeCount>().unwrap(),
        Some(6)
    );
    assert!(
        *selected
            .setting::<fields::PreserveExistingMechanics>()
            .unwrap()
    );
    assert_eq!(
        view.resolved_settings(universe.project, Some(universe.target))
            .unwrap()
            .planning,
        view.resolved_settings(universe.project, None)
            .unwrap()
            .planning
    );
    assert!(
        view.scope(universe.project, universe.target)
            .unwrap()
            .local_fields()
            .next()
            .is_none()
    );
    tap(&mut session, "关闭设置");
    assert!(text(&tick(&mut session, &ctx), "机制  #12").is_some());
    tap(&mut session, "撤销");
    run_worker(&workers);
    tick(&mut session, &ctx);
    let after = published(&session);
    let restored = after.scope(factory.project, factory.target).unwrap();
    assert_eq!(
        *restored.setting::<fields::AlternativeCount>().unwrap(),
        Some(6)
    );
    assert!(
        !restored
            .setting::<fields::PreserveExistingMechanics>()
            .unwrap()
    );
    assert_eq!(
        restored.local_fields().collect::<Vec<_>>(),
        [fields::AlternativeCount::KEY]
    );
    assert!(
        *selected
            .setting::<fields::PreserveExistingMechanics>()
            .unwrap()
    );
    assert_eq!(session.editor.current(), Some(factory));
}

#[test]
fn a_peer_writing_before_or_after_the_worker_cannot_be_implicitly_accepted() {
    for local_first in [false, true] {
        let workers = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ctx = Context::default();
        metatorio_native::configure(&ctx);
        let r = Runtime::from_document(scenario::demo()).unwrap();
        let mut session = Session::new(r, &ctx, workers.handle().clone()).unwrap();
        let host = session.host();
        let mut frame =
            |events| ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()));
        frame(vec![]);
        for name in ["工厂设置…", "候选机器数量", "修改", "不限"] {
            click(&mut frame, name);
        }
        frame(replace_text("8"));
        click(&mut frame, "应用数值");
        assert_eq!(session.pending(), 1);
        if local_first {
            run_worker(&workers);
        }
        let scope = scopes()[0];
        let peer = AppMessage::Settings {
            project: scope.project,
            target: Some(scope.target),
            action: SettingAction::replace::<fields::AlternativeCount>(Some(9)),
        };
        // No UI frame between queuing the local write and publishing the competing write.
        workers.block_on(app::dispatch(&host, peer)).unwrap();
        run_worker(&workers);
        let output = tick(&mut session, &ctx);
        assert_eq!(session.revision(), if local_first { 2 } else { 1 });
        assert_eq!(session.pending(), 0);
        assert!(text(&output, "放弃草稿").is_some());
        assert!(session.editor.has_draft());
        let view = published(&session);
        let selected = view.scope(scope.project, scope.target).unwrap();
        assert_eq!(
            *selected.setting::<fields::AlternativeCount>().unwrap(),
            Some(9)
        );
        assert_eq!(
            selected.local_fields().collect::<Vec<_>>(),
            [fields::AlternativeCount::KEY]
        );
    }
}

#[test]
fn clearing_a_machine_limit_is_a_local_unlimited_setting_and_can_be_undone() {
    for scope in scopes() {
        let mut doc = scenario::demo();
        doc.projects[0].planning.alternative_count = Some(7);
        let mut runtime = Runtime::from_document(doc).unwrap();
        let mut ui = opened(&runtime, scope);
        ui.click("候选机器数量");
        ui.click("修改");
        let mut previous = "7";
        for invalid in ["0", "-1", "1.5", "abc", "18446744073709551616"] {
            ui.type_in(previous, invalid);
            ui.click("应用数值");
            assert!(ui.action.is_none());
            assert!(ui.editor.has_draft());
            assert!(text(&ui.events(vec![]), "请输入正整数或留空。").is_some());
            previous = invalid;
        }
        ui.type_in(previous, "   ");
        ui.click("应用数值");
        let Some(Intent::Adjust { message, base }) = ui.action.take() else {
            panic!("missing unlimited machine choice");
        };
        assert_eq!(&base, ui.view.guard(scope.project).unwrap());
        assert_eq!(
            message,
            AppMessage::Settings {
                project: scope.project,
                target: Some(scope.target),
                action: SettingAction::replace::<fields::AlternativeCount>(None),
            }
        );
        assert!(runtime.dispatch_checked(&base, message).unwrap().changed);

        let check = |runtime: &Runtime, local: bool| {
            let p = runtime.state().read_project(scope.project).unwrap();
            assert_eq!(*p.setting::<fields::AlternativeCount>().unwrap(), Some(7));
            let owner = p.scope(scope.target).unwrap();
            assert_eq!(
                owner
                    .local_fields()
                    .any(|k| k == fields::AlternativeCount::KEY),
                local
            );
            assert_eq!(
                *owner.setting::<fields::AlternativeCount>().unwrap(),
                if local { None } else { Some(7) }
            );
            let mut panel = opened(runtime, scope);
            panel.click("候选机器数量");
            let label = if local { "不限" } else { "7" };
            assert!(text(&panel.events(vec![]), label).is_some());
        };
        check(&runtime, true);
        runtime.undo().unwrap();
        check(&runtime, false);
        runtime.redo().unwrap();
        check(&runtime, true);
    }
}

#[test]
fn offline_number_edit_preserves_value_and_never_rounds_an_invalid_input_to_zero() {
    let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
    let [factory, universe] = scopes();
    let mut ui = opened(&runtime, factory);
    ui.click("采矿产能");
    ui.click("修改");
    let mut previous = "0";
    for invalid in ["-1", "NaN", "inf", "1e500", "1e-500"] {
        ui.type_in(previous, invalid);
        ui.click("应用数值");
        assert!(ui.action.is_none());
        previous = invalid;
    }
    ui.type_in(previous, "0.125");
    ui.click("应用数值");
    let Some(Intent::Adjust { message, base }) = ui.action.take() else {
        panic!("no numeric edit")
    };
    runtime.dispatch_checked(&base, message).unwrap();
    let p = runtime.state().read_project(factory.project).unwrap();
    let edited = p.scope(factory.target).unwrap();
    let sibling = p.scope(universe.target).unwrap();
    assert_eq!(
        *edited.setting::<fields::MiningProductivity>().unwrap(),
        0.125
    );
    assert_eq!(
        edited.local_fields().collect::<Vec<_>>(),
        [fields::MiningProductivity::KEY]
    );
    assert_eq!(
        *sibling.setting::<fields::MiningProductivity>().unwrap(),
        0.
    );
    assert!(sibling.local_fields().next().is_none());
}

#[test]
fn removing_a_scope_keeps_the_input_visible_but_never_applies_it_to_the_surviving_scope() {
    let [factory, universe] = scopes();
    for (removed, remaining, action) in [
        (
            factory,
            universe,
            ProjectAction::RemoveFactory {
                factory: FactoryId(2),
            },
        ),
        (
            universe,
            factory,
            ProjectAction::RemoveUniverse {
                universe: UniverseId(21),
            },
        ),
    ] {
        let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
        let mut ui = opened(&runtime, removed);
        ui.click("候选机器数量");
        ui.click("修改");
        ui.type_in("不限", "19");
        runtime
            .dispatch(AppMessage::Project {
                project: removed.project,
                action,
            })
            .unwrap();
        ui.view = View::capture(&runtime);
        ui.click("应用数值");
        assert!(ui.action.is_none());
        let frame = ui.events(vec![]);
        assert!(text(&frame, "19").is_some());
        assert!(text(&frame, "重读设置").is_none());
        ui.click("放弃草稿");
        ui.click("关闭设置");
        ui.events(vec![]);
        assert_eq!(ui.editor.current(), Some(remaining));
        assert!(!ui.editor.has_draft());
        let p = runtime.state().read_project(remaining.project).unwrap();
        assert!(p.scope(removed.target).is_none());
        assert!(
            p.scope(remaining.target)
                .unwrap()
                .local_fields()
                .next()
                .is_none()
        );
    }
}

#[test]
fn a_local_list_starts_from_the_project_then_owns_even_an_empty_value() {
    let mut runtime = loaded();
    let scope = scopes()[0];
    runtime
        .dispatch(AppMessage::Settings {
            project: scope.project,
            target: None,
            action: SettingAction::Planning(PlanningAction::AddMachinePreference {
                machine: metatorio_core::IdWithQuality::new("electric-furnace", "normal"),
            }),
        })
        .unwrap();
    let mut ui = opened(&runtime, scope);
    ui.click("机器偏好");
    ui.click("添加偏好机器");
    ui.click("rare");
    ui.type_in("搜索原型名", "assembling-machine-2");
    ui.click("添加");
    submit(&mut ui, &mut runtime);
    let local = runtime
        .state()
        .read_scope(scope.project, scope.target)
        .unwrap();
    let preferences = local.setting::<fields::MachinePreferences>().unwrap();
    assert_eq!(preferences.len(), 2);
    assert_eq!(preferences[1].quality, "rare");
    assert_eq!(preferences[1].id, "assembling-machine-2");
    ui.click("下移");
    submit(&mut ui, &mut runtime);
    let local = runtime
        .state()
        .read_scope(scope.project, scope.target)
        .unwrap();
    assert_eq!(
        local.setting::<fields::MachinePreferences>().unwrap()[0].quality,
        "rare"
    );
    for _ in 0..2 {
        ui.click("移除");
        submit(&mut ui, &mut runtime);
    }
    let p = runtime.state().read_project(scope.project).unwrap();
    let local = p.scope(scope.target).unwrap();
    assert!(
        local
            .setting::<fields::MachinePreferences>()
            .unwrap()
            .is_empty()
    );
    assert!(
        matches!(runtime.state().world().get::<Setting<fields::MachinePreferences>>(local.entity()),
        Some(Setting::Own(items)) if items.is_empty())
    );
    assert_eq!(p.setting::<fields::MachinePreferences>().unwrap().len(), 1);
    ui.click("恢复跟随");
    ui.click("确认恢复");
    submit(&mut ui, &mut runtime);
    let p = runtime.state().read_project(scope.project).unwrap();
    let local = p.scope(scope.target).unwrap();
    assert_eq!(
        local.setting::<fields::MachinePreferences>().unwrap(),
        p.setting::<fields::MachinePreferences>().unwrap()
    );
    assert!(
        matches!(runtime.state().world().get::<Setting<fields::MachinePreferences>>(local.entity()),
        Some(Setting::Inherit(owner)) if *owner == p.entity())
    );
}

#[test]
fn inspector_fields_use_the_same_guarded_editor_even_offline() {
    use metatorio_runtime::{
        message::InspectionAction as Action,
        settings::{Definition, InspectionRegistry, SettingField, SettingImpact},
    };
    struct Toggle;
    impl SettingField for Toggle {
        type Value = bool;
        const DEFINITION: Definition<bool> = Definition::new(
            "test.enabled@1",
            "扩展负荷视图",
            SettingImpact::Display,
            || false,
        );
    }
    struct N;
    impl SettingField for N {
        type Value = u64;
        const DEFINITION: Definition<u64> =
            Definition::new("test.count@1", "显示数量", SettingImpact::Display, || 234);
    }
    let mut registry = InspectionRegistry::default();
    registry.register::<Toggle>().unwrap();
    registry.register::<N>().unwrap();
    for scope in scopes() {
        let mut r =
            Runtime::with_document_and_inspectors(scenario::demo(), registry.clone()).unwrap();
        let mut ui = opened(&r, scope);
        ui.click("分析插件");
        ui.click("跟随项目 · 复制为本地");
        assert!(
            matches!(submit(&mut ui,&mut r), AppMessage::Inspection{action:Action::Localize,target:Some(t),..} if t == scope.target)
        );
        ui.click("项目默认");
        ui.click("启用");
        assert!(
            matches!(submit(&mut ui,&mut r), AppMessage::Inspection{action: Action::Set{json},target:None,..} if json=="true")
        );
        let p = r.state().read_project(scope.project).unwrap();
        let local = p.scope(scope.target).unwrap();
        assert!(*p.setting::<Toggle>().unwrap());
        assert!(!local.setting::<Toggle>().unwrap());
        assert!(matches!(
            r.state().world().get::<Setting<Toggle>>(local.entity()),
            Some(Setting::Own(value)) if !**value
        ));
        ui.click("当前工厂");
        ui.click("恢复跟随");
        submit(&mut ui, &mut r);
        let p = r.state().read_project(scope.project).unwrap();
        let local = p.scope(scope.target).unwrap();
        assert!(*local.setting::<Toggle>().unwrap());
        assert!(
            matches!(r.state().world().get::<Setting<Toggle>>(local.entity()), Some(Setting::Inherit(owner)) if *owner == p.entity())
        );
        ui.click("编辑 JSON");
        ui.type_in("234", "9007199254740993");
        ui.click("应用 JSON");
        let Some(Intent::Adjust { message, base }) = ui.action.take() else {
            panic!("missing JSON edit");
        };
        assert_eq!(
            message,
            AppMessage::Inspection {
                project: scope.project,
                target: Some(scope.target),
                field: "test.count@1".to_string(),
                action: Action::Set {
                    json: "9007199254740993".into()
                },
            }
        );
        assert!(r.dispatch_checked(&base, message).unwrap().changed);
        // Without a host acknowledgement the draft must remain recoverable.
        ui.view = View::capture(&r);
        ui.click("放弃草稿");
        ui.click("重读设置");
        assert!(text(&ui.events(vec![]), "9007199254740993").is_some());
        let local = r.state().read_scope(scope.project, scope.target).unwrap();
        assert_eq!(*local.setting::<N>().unwrap(), 9_007_199_254_740_993);
        r.undo().unwrap();
        let p = r.state().read_project(scope.project).unwrap();
        let local = p.scope(scope.target).unwrap();
        assert_eq!(*local.setting::<N>().unwrap(), 234);
        assert!(
            matches!(r.state().world().get::<Setting<N>>(local.entity()), Some(Setting::Inherit(owner)) if *owner == p.entity())
        );
    }
}

#[test]
fn an_optional_boolean_can_select_explicit_null_or_edit_nonpreset_json() {
    use metatorio_runtime::{
        message::InspectionAction as Action,
        settings::{Definition, InspectionRegistry, SettingField, SettingImpact},
    };
    struct Mode;
    impl SettingField for Mode {
        type Value = Option<bool>;
        const DEFINITION: Definition<Self::Value> =
            Definition::new("test.mode@1", "列模式", SettingImpact::Display, || {
                Some(true)
            });
    }
    let mut registry = InspectionRegistry::default();
    registry
        .register_with_presets::<Mode>([("自动选择", None), ("全部展开", Some(true))])
        .unwrap();
    for scope in scopes() {
        let mut r =
            Runtime::with_document_and_inspectors(scenario::demo(), registry.clone()).unwrap();
        let mut ui = opened(&r, scope);
        ui.click("分析插件");
        ui.click("自动选择");
        assert!(
            matches!(submit(&mut ui,&mut r), AppMessage::Inspection{action:Action::Set{json},target:Some(t),..} if t==scope.target && json=="null")
        );
        let read = |r: &Runtime| {
            *r.state()
                .setting::<Mode>(scope.project, Some(scope.target))
                .unwrap()
        };
        assert_eq!(read(&r), None);
        ui.click("全部展开");
        submit(&mut ui, &mut r);
        assert_eq!(read(&r), Some(true));
        ui.click("编辑 JSON");
        ui.type_in("true", "false");
        ui.click("应用 JSON");
        let Some(Intent::Adjust { message, base }) = ui.action.take() else {
            panic!("missing manual JSON edit")
        };
        assert!(
            matches!(&message, AppMessage::Inspection{action:Action::Set{json},target:Some(t),..} if *t==scope.target && json=="false")
        );
        assert!(r.dispatch_checked(&base, message).unwrap().changed);
        // The stand-alone frame has no session to acknowledge its draft.
        ui.view = View::capture(&r);
        ui.click("放弃草稿");
        ui.click("重读设置");
        assert_eq!(read(&r), Some(false));
        ui.click("恢复跟随");
        submit(&mut ui, &mut r);
        assert_eq!(read(&r), Some(true));
    }
}
