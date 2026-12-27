use super::*;
use serde_json::json;

fn scopes() -> [Scope; 2] {
    [
        Scope::factory(ProjectId(1), FactoryId(2)),
        Scope::universe(ProjectId(1), UniverseId(21)),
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
    let doc = serde_json::from_value(json!({ "projects": [project] })).unwrap();
    let mut runtime = Runtime::from_document(doc).unwrap();
    let store = metatorio_data::store::PrototypeStore::load(&json!({
        "quality": {
            "normal": {"level": 0, "next": "rare"},
            "rare": {"level": 1, "next": "epic"},
            "epic": {"level": 2}
        }
    }))
    .unwrap();
    runtime.install_context("game".into(), store);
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
    let before = runtime.state.document_snapshot();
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
    assert_eq!(runtime.state.document(), before.as_ref());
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
    let doc = workers
        .block_on(app::get_document(&session.host()))
        .unwrap();
    assert_eq!(
        doc.projects[0].settings.quality_limit.as_deref(),
        Some("rare")
    );
}

#[test]
fn both_scopes_can_copy_every_field_and_rejoin_without_touching_their_sibling() {
    for scope in scopes() {
        let mut runtime = Runtime::from_document(scenario::demo()).unwrap();
        let initial = runtime.state.document_snapshot();
        let mut ui = opened(&runtime, scope);
        let output = ui.events(vec![]);
        for label in [
            "当前工厂",
            "项目默认",
            "主品质",
            "科技里程碑",
            "无限科技",
            "候选机器数量",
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
            AppMessage::Settings {
                project: scope.project,
                target: scope.target,
                action: SettingAction::Localize {
                    fields: SettingKey::ALL.to_vec()
                },
            }
        );
        let p = runtime.state.project(scope.project).unwrap();
        for sibling in scopes() {
            let expected = if sibling == scope {
                SettingKey::ALL.len()
            } else {
                0
            };
            assert_eq!(
                p.overrides(sibling.target).unwrap().iter().count(),
                expected
            );
        }
        ui.click("全部恢复跟随");
        assert!(ui.action.is_none());
        ui.click("确认恢复");
        submit(&mut ui, &mut runtime);
        assert_eq!(runtime.state.document(), initial.as_ref());
        runtime.state.undo().unwrap();
        assert_eq!(
            runtime
                .state
                .project(scope.project)
                .unwrap()
                .overrides(scope.target)
                .unwrap()
                .iter()
                .count(),
            SettingKey::ALL.len()
        );
        runtime.state.undo().unwrap();
        assert_eq!(runtime.state.document(), initial.as_ref());
    }
}

#[test]
fn local_and_project_settings_use_real_prototypes_and_distinct_commands() {
    let mut runtime = loaded();
    let [factory, universe] = scopes();
    let mut ui = opened(&runtime, universe);
    ui.click("rare");
    submit(&mut ui, &mut runtime);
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
    let p = runtime.state.project(factory.project).unwrap();
    let local = p.resolved_settings(universe.target).unwrap().settings;
    assert_eq!(local.major_quality, "rare");
    assert_eq!(local.quality_limit.as_deref(), Some("epic"));
    assert!(!local.all_accessible);
    assert!(!local.milestones[0].unlocked);
    assert!(
        local.infinite_levels[0]
            .tech
            .starts_with("mining-productivity")
    );
    assert_eq!(local.infinite_levels[0].level, 12);
    assert_eq!(
        p.resolved_settings(factory.target).unwrap().settings,
        p.settings
    );
    let mut ui = opened(&runtime, universe);
    ui.click("项目默认");
    ui.click("uncommon");
    assert!(matches!(
        submit(&mut ui, &mut runtime),
        AppMessage::Project {
            action: ProjectAction::SetValue(value),
            ..
        } if value.get::<metatorio_runtime::settings::fields::MajorQuality>().map(String::as_str) == Some("uncommon")
    ));
    let p = runtime.state.project(factory.project).unwrap();
    assert_eq!(
        p.resolved_settings(factory.target)
            .unwrap()
            .settings
            .major_quality,
        "uncommon"
    );
    assert_eq!(
        p.resolved_settings(universe.target)
            .unwrap()
            .settings
            .major_quality,
        "rare"
    );
    ui.click("当前工厂");
    ui.click("恢复跟随");
    ui.click("确认恢复");
    submit(&mut ui, &mut runtime);
    let p = runtime.state.project(factory.project).unwrap();
    assert_eq!(
        p.resolved_settings(universe.target)
            .unwrap()
            .settings
            .major_quality,
        "uncommon"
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
        ui.type_in("3", "0");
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
            );
            r.set_active_context(Some("new".into()));
        } else {
            r.dispatch(AppMessage::Project {
                project: factory.project,
                action: ProjectAction::Planning(PlanningAction::SetAlternativeCount { count: 5 }),
            })
            .unwrap();
            r.state.undo().unwrap();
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
    let host = session.host();
    let frame = |session: &mut Session, events| {
        ctx.run(input(events), |ctx| assert!(session.frame(ctx).is_none()))
    };
    let tap = |session: &mut Session, name| click(|events| frame(session, events), name);
    tick(&mut session, &ctx);
    tap(&mut session, "copper-plate");
    tap(&mut session, "工厂设置…");
    tap(&mut session, "候选机器数量");
    tap(&mut session, "修改");
    tap(&mut session, "3");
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
    let doc = workers.block_on(app::get_document(&host)).unwrap();
    let p = &doc.projects[0];
    let selected = p.resolved_settings(factory.target).unwrap().planning;
    assert_eq!(selected.alternative_count, 6);
    assert!(selected.preserve_existing_mechanics);
    assert_eq!(
        p.resolved_settings(universe.target).unwrap().planning,
        p.planning
    );
    tap(&mut session, "关闭设置");
    assert!(text(&tick(&mut session, &ctx), "机制  #12").is_some());
    tap(&mut session, "撤销");
    run_worker(&workers);
    tick(&mut session, &ctx);
    let doc = workers.block_on(app::get_document(&host)).unwrap();
    let selected = doc.projects[0]
        .resolved_settings(factory.target)
        .unwrap()
        .planning;
    assert_eq!(selected.alternative_count, 6);
    assert!(!selected.preserve_existing_mechanics);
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
        for name in ["工厂设置…", "候选机器数量", "修改", "3"] {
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
            target: scope.target,
            action: SettingAction::Set(Box::new(ProjectAction::Planning(
                PlanningAction::SetAlternativeCount { count: 9 },
            ))),
        };
        // No UI frame between queuing the local write and publishing the competing write.
        workers.block_on(app::dispatch(&host, peer)).unwrap();
        run_worker(&workers);
        let output = tick(&mut session, &ctx);
        assert_eq!(session.revision(), if local_first { 2 } else { 1 });
        assert_eq!(session.pending(), 0);
        assert!(text(&output, "放弃草稿").is_some());
        assert!(session.editor.has_draft());
        let doc = workers.block_on(app::get_document(&host)).unwrap();
        assert_eq!(
            doc.projects[0]
                .resolved_settings(scope.target)
                .unwrap()
                .planning
                .alternative_count,
            9
        );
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
    let p = runtime.state.project(factory.project).unwrap();
    assert_eq!(
        p.resolved_settings(factory.target)
            .unwrap()
            .settings
            .mining_productivity,
        0.125
    );
    assert_eq!(
        p.resolved_settings(universe.target)
            .unwrap()
            .settings
            .mining_productivity,
        0.
    );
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
        ui.type_in("3", "19");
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
        assert!(
            runtime
                .state
                .project(remaining.project)
                .unwrap()
                .overrides(remaining.target)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn a_local_list_starts_from_the_project_then_owns_even_an_empty_value() {
    let mut runtime = loaded();
    let scope = scopes()[0];
    runtime
        .dispatch(AppMessage::Project {
            project: scope.project,
            action: ProjectAction::Planning(PlanningAction::AddMachinePreference {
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
    let p = runtime.state.project(scope.project).unwrap();
    let local = p.resolved_settings(scope.target).unwrap().planning;
    assert_eq!(local.machine_preferences.len(), 2);
    assert_eq!(local.machine_preferences[1].quality, "rare");
    assert_eq!(local.machine_preferences[1].id, "assembling-machine-2");
    ui.click("下移");
    submit(&mut ui, &mut runtime);
    let p = runtime.state.project(scope.project).unwrap();
    assert_eq!(
        p.resolved_settings(scope.target)
            .unwrap()
            .planning
            .machine_preferences[0]
            .quality,
        "rare"
    );
    for _ in 0..2 {
        ui.click("移除");
        submit(&mut ui, &mut runtime);
    }
    let p = runtime.state.project(scope.project).unwrap();
    assert!(
        p.resolved_settings(scope.target)
            .unwrap()
            .planning
            .machine_preferences
            .is_empty()
    );
    assert_eq!(p.planning.machine_preferences.len(), 1);
    ui.click("恢复跟随");
    ui.click("确认恢复");
    submit(&mut ui, &mut runtime);
    let p = runtime.state.project(scope.project).unwrap();
    assert_eq!(
        p.resolved_settings(scope.target)
            .unwrap()
            .planning
            .machine_preferences,
        p.planning.machine_preferences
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
        assert!(*r.state.setting::<Toggle>(scope.project, None).unwrap());
        assert!(
            !r.state
                .setting::<Toggle>(scope.project, Some(scope.target))
                .unwrap()
        );
        ui.click("当前工厂");
        ui.click("恢复跟随");
        submit(&mut ui, &mut r);
        assert!(
            *r.state
                .setting::<Toggle>(scope.project, Some(scope.target))
                .unwrap()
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
        assert_eq!(
            *r.state
                .setting::<N>(scope.project, Some(scope.target))
                .unwrap(),
            9_007_199_254_740_993
        );
        r.state.undo().unwrap();
        assert_eq!(
            *r.state
                .setting::<N>(scope.project, Some(scope.target))
                .unwrap(),
            234
        );
    }
}
