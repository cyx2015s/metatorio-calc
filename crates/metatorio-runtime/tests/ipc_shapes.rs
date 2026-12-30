//! Wire-format contract tests: these dispatch the EXACT JSON shapes the
//! Svelte frontend sends (see metatorio-app/src/lib/runtime/types.ts) so a
//! serde mismatch between frontend and backend fails here, not in the GUI.

use metatorio_runtime::message::{AppMessage, RuntimeCommand};
use metatorio_runtime::solve::{Runtime, SolveStatus};
use metatorio_runtime::{analysis::AnalysisScope, settings::fields};
use serde_json::json;

const DEMO_DUMP: &str = include_str!("../../../assets/demo_dump.json");

fn load_demo_runtime() -> Runtime {
    load_runtime(serde_json::from_str(DEMO_DUMP).unwrap())
}

fn load_runtime(dump: serde_json::Value) -> Runtime {
    let prototype = metatorio_data::store::PrototypeStore::load(&dump).unwrap();
    let mut runtime = Runtime::new();
    runtime
        .install_context("demo-context".to_string(), prototype)
        .unwrap();
    runtime.set_active_context(Some("demo-context".to_string()));
    runtime
}

#[test]
fn frontend_json_new_project_selects_the_project() {
    let mut runtime = load_demo_runtime();

    // Exactly what client.ts sends for runtime.newProject("Demo project").
    let message: AppMessage = serde_json::from_value(json!({
        "scope": "application",
        "action": { "new-project": { "name": "Demo project" } }
    }))
    .unwrap();

    let result = runtime.dispatch(message).unwrap();
    assert!(result.changed);
    assert_eq!(result.revision, 1);
    let project = runtime.state().project_rows().next().unwrap();
    assert_eq!(result.created.projects, [project.id()]);
    let (factory, _) = project.factories().next().unwrap();
    assert_eq!(
        serde_json::to_value(&result).unwrap()["created"]["scopes"],
        json!([{"factory":factory}])
    );
    assert_eq!(project.name(), "Demo project");
}

fn dispatch(
    runtime: &mut Runtime,
    json: serde_json::Value,
) -> metatorio_runtime::state::DispatchResult {
    let message: AppMessage = serde_json::from_value(json).unwrap();
    runtime.dispatch(message).unwrap()
}

#[test]
fn frontend_json_one_click_demo_runs_end_to_end() {
    let mut runtime = load_demo_runtime();

    // 1. New project (exact TS shape).
    let r = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "new-project": { "name": "Demo project" } }
        }),
    );
    let project = r.created.projects[0];
    let default_factory = r.created.single_factory().unwrap();
    let owner = runtime.state().read_project(project).unwrap();
    assert_eq!(owner.factories().len(), 1);
    assert!(
        owner
            .scope(AnalysisScope::Factory(default_factory))
            .unwrap()
            .is_empty()
    );

    // 2. Add factory (struct variant: fields are wrapped under "action").
    let r = dispatch(
        &mut runtime,
        json!({
            "scope": "project",
            "action": {
                "project": project,
                "action": { "add-factory": { "name": "Demo factory" } }
            }
        }),
    );
    let factory = r.created.single_factory().unwrap();
    assert_ne!(factory, default_factory);
    assert!(
        !r.commands
            .iter()
            .any(|cmd| matches!(cmd, RuntimeCommand::Recompute { .. }))
    );

    // 3. Add recipe mechanic.
    let added = dispatch(
        &mut runtime,
        json!({
            "scope": "edit",
            "action": {
                "project": project,
                "target": {"factory":factory},
                "action": { "add-mechanic": { "mechanic": { "kind": "recipe" } } }
            }
        }),
    );
    assert!(added.commands.contains(&RuntimeCommand::Recompute {
        project,
        target: factory.into()
    }));
    let mechanic = added.created.mechanics[0];
    let scope = runtime
        .state()
        .read_scope(project, AnalysisScope::Factory(factory))
        .unwrap();
    assert_eq!(scope.row_id(0), Some(mechanic));

    // 4. Set recipe + machine (exact TS shape; actions are kind-tagged).
    dispatch(
        &mut runtime,
        json!({
            "scope": "edit",
            "action": {
                "project": project,
                "target": {"factory": factory},
                "action": {
                    "mechanic": {
                        "mechanic": mechanic,
                        "action": {"select":{"role":"recipe","value":{ "id": "iron-gear-wheel", "quality": "normal" }}}
                    }
                }
            }
        }),
    );
    dispatch(
        &mut runtime,
        json!({
            "scope": "edit",
            "action": {
                "project": project,
                "target": {"factory": factory},
                "action": {
                    "mechanic": {
                        "mechanic": mechanic,
                        "action": {"select":{"role":"machine","value":{ "id": "assembling-machine-1", "quality": "normal" }}}
                    }
                }
            }
        }),
    );

    // 5. Add target.
    dispatch(
        &mut runtime,
        json!({
            "scope": "factory",
            "action": {
                "project": project,
                "factory": factory,
                "action": {
                    "table": {
                        "target": {
                            "add": {
                                "flow": { "Item": { "id": "iron-gear-wheel", "quality": "normal" } },
                                "amount": 1
                            }
                        }
                    }
                }
            }
        }),
    );

    // 6. Explicit recompute → must solve with the demo dump.
    let r = dispatch(
        &mut runtime,
        json!({
            "scope": "edit",
            "action": {
                "project": project,
                "target": {"factory": factory},
                "action": { "solve": "recompute" }
            }
        }),
    );
    assert!(r.commands.contains(&RuntimeCommand::Recompute {
        project,
        target: factory.into()
    }));

    let solve = runtime.solve_factory(project, factory).unwrap();
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = solve.status
    else {
        panic!("expected the demo factory to solve, got: {solve:?}");
    };
    assert!(
        mechanics
            .iter()
            .any(|item| item.mechanic == mechanic && item.amount > 0.0),
        "recipe mechanic must produce: {mechanics:?}"
    );
    assert!(
        mechanics
            .iter()
            .any(|item| item.mechanic == mechanic && item.cost > 0.0),
        "每台实例必须有正成本: {mechanics:?}"
    );
    assert!(
        flows.iter().any(|item| item.amount > 0.0),
        "flows: {flows:?}"
    );
}

/// 上下文动作的线上形状：前端 store 的 setActiveContext / renameContext /
/// deleteContext 现在发送这些 JSON（过去是 Tauri 命令）。形状错了会退化成
/// serde 的 "unknown variant" —— 在 GUI 里表现为「操作没反应」。
///
/// 这些动作改的是 app 层注册表（磁盘缓存清单 + 内存 store），reducer 只发命令，
/// 因此 `changed` 必须为 false：上下文切换不该递增文档 revision。
#[test]
fn frontend_json_context_actions_become_commands() {
    let mut runtime = load_demo_runtime();

    let activated = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "set-active-context": { "context": "demo-context" } }
        }),
    );
    assert_eq!(
        activated.commands,
        vec![RuntimeCommand::SetActiveContext {
            context: Some("demo-context".to_string())
        }]
    );
    assert!(!activated.changed, "切换上下文不改文档，不应递增 revision");

    let cleared = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "set-active-context": { "context": null } }
        }),
    );
    assert_eq!(
        cleared.commands,
        vec![RuntimeCommand::SetActiveContext { context: None }]
    );

    let renamed = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "rename-context": { "id": "demo-context", "name": "Demo" } }
        }),
    );
    assert_eq!(
        renamed.commands,
        vec![RuntimeCommand::RenameContext {
            id: "demo-context".to_string(),
            name: "Demo".to_string()
        }]
    );

    let deleted = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "delete-context": { "id": "demo-context" } }
        }),
    );
    assert_eq!(
        deleted.commands,
        vec![RuntimeCommand::DeleteContext {
            id: "demo-context".to_string()
        }]
    );
}

/// 打开/保存的线上形状：GUI（store.openProject / saveCurrentProject /
/// saveProjectAs）现在只调用文件对话框命令拿路径，真正的读盘/写盘走这些消息。
///
/// 显式保存必须用**专用命令** `SaveProject`（无记忆路径时 app 层报错），
/// 而不是 `Persist{path:None}`——后者是自动落盘，未保存过的新项目应静默跳过。
#[test]
fn frontend_json_persistence_actions_become_commands() {
    let mut runtime = load_demo_runtime();
    let added = dispatch(
        &mut runtime,
        json!({ "scope": "application", "action": { "new-project": { "name": "save me" } } }),
    );
    let project = added.created.projects[0];

    let opened = dispatch(
        &mut runtime,
        json!({ "scope": "application", "action": { "open-project": { "path": "C:/tmp/p.json" } } }),
    );
    assert_eq!(
        opened.commands,
        vec![RuntimeCommand::LoadProject {
            path: "C:/tmp/p.json".to_string()
        }],
        "open-project 只发 LoadProject 命令（导入在命令阶段完成）"
    );

    let saved = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "save-project": { "project": project } }
        }),
    );
    assert_eq!(
        saved.commands,
        vec![RuntimeCommand::SaveProject { project }]
    );

    let saved_as = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "save-project-as": { "project": project, "path": "C:/tmp/out.json" } }
        }),
    );
    assert_eq!(
        saved_as.commands,
        vec![RuntimeCommand::Persist {
            project,
            path: Some("C:/tmp/out.json".to_string())
        }]
    );
}

/// MCP advertises AppMessage directly. Do not invite callers to dispatch
/// read-only queries or desktop updater operations as document mutations.
#[test]
fn retired_actions_are_absent_from_schemas_and_rejected_at_decode() {
    let requests = serde_json::to_string(&schemars::schema_for!(AppMessage)).unwrap();
    let commands = serde_json::to_string(&schemars::schema_for!(RuntimeCommand)).unwrap();
    assert!(requests.contains("set-prices") && requests.contains("显式设价"));
    for tag in [
        "request-suggestions",
        "replace-from-location",
        "replace-external-inputs",
        "ExternalLocation",
        "check-for-update",
        "install-update",
        "restart-after-update",
    ] {
        assert!(!requests.contains(tag) && !commands.contains(tag), "{tag}");
    }

    for tag in ["check-for-update", "install-update", "restart-after-update"] {
        let message = json!({"scope":"application", "action":tag});
        assert!(serde_json::from_value::<AppMessage>(message).is_err());
        assert!(serde_json::from_value::<RuntimeCommand>(json!(tag)).is_err());
    }
    for (action, command) in [
        (
            json!({"flow":{"request-suggestions":{"flow":"Electricity","amount":1}}}),
            json!({"request-suggestions":{"project":1,"factory":2,"flow":"Electricity","amount":1}}),
        ),
        (
            json!({"external-input":{"replace-from-location":{"location":{"planet":"nauvis"}}}}),
            json!({"replace-external-inputs":{"project":1,"factory":2,"location":{"planet":"nauvis"}}}),
        ),
    ] {
        let message =
            json!({"scope":"factory","action":{"project":1,"factory":2,"action":{"table":action}}});
        assert!(serde_json::from_value::<AppMessage>(message).is_err());
        assert!(serde_json::from_value::<RuntimeCommand>(command).is_err());
    }
}

#[test]
fn frontend_json_external_price_shortcut_sets_explicit_prices() {
    let mut runtime = load_demo_runtime();
    let added = dispatch(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"prices"}}}),
    );
    let project = added.created.projects[0];
    let factory = added.created.single_factory().unwrap();
    let result = dispatch(
        &mut runtime,
        json!({
            "scope": "factory",
            "action": {
                "project": project, "factory": factory,
                "action": {
                    "table": {"external-input":{"set-prices":{"prices":[
                        {"flow":"Electricity","penalty":7}
                    ]}}}
                }
            }
        }),
    );
    assert_eq!(result.revision, added.revision + 1);
    let scope = runtime
        .state()
        .read_scope(project, AnalysisScope::Factory(factory))
        .unwrap();
    assert_eq!(scope.external_input_count(), 1);
    assert_eq!(
        scope.external_input(0),
        (None, &metatorio_core::DualVar::Electricity, 7.)
    );
}

/// 使用最佳插件时，由 GUI 明确传入当前工厂的主品质和目标作用域。
/// demo 目录没有插件原型，编辑项目默认值时最佳集合为空，命令不产生变更。
#[test]
fn frontend_json_use_best_modules_shape() {
    let mut runtime = load_demo_runtime();
    let added = dispatch(
        &mut runtime,
        json!({ "scope": "application", "action": { "new-project": { "name": "best modules" } } }),
    );
    let project = added.created.projects[0];

    let result = dispatch(
        &mut runtime,
        json!({
            "scope": "settings",
            "action": {
                "project": project,
                "target": null,
                "action": { "planning": { "use-best-modules": { "quality": "normal" } } }
            }
        }),
    );
    assert!(!result.changed, "空仓库上不应产生变更");
    assert!(
        runtime
            .state()
            .setting::<fields::EnumerateModules>(project, None)
            .unwrap()
            .is_empty()
    );

    // quality 是必填参数：缺了应当反序列化失败（而不是静默用一个推断值）。
    let missing = serde_json::from_value::<AppMessage>(json!({
        "scope": "settings",
        "action": {
            "project": project,
            "target": null,
            "action": { "planning": { "use-best-modules": {} } }
        }
    }));
    assert!(missing.is_err(), "quality 缺失应被拒绝：{missing:?}");
}

#[test]
fn frontend_json_supports_all_dual_var_flow_kinds() {
    let mut runtime = load_demo_runtime();

    let added = dispatch(
        &mut runtime,
        json!({
            "scope": "application",
            "action": { "new-project": { "name": "flows" } }
        }),
    );
    let project = added.created.projects[0];
    let factory = added.created.single_factory().unwrap();
    dispatch(
        &mut runtime,
        json!({
            "scope": "project",
            "action": { "project": project, "action": { "add-factory": { "name": "f" } } }
        }),
    );

    // 流体目标（单点温度）
    dispatch(
        &mut runtime,
        json!({
            "scope": "factory",
            "action": {
                "project": project,
                "factory": factory,
                "action": {
                    "table": {
                        "target": {
                            "add": {
                                "flow": { "Fluid": { "name": "water", "temperature": [15, 15] } },
                                "amount": 100
                            }
                        }
                    }
                }
            }
        }),
    );
    // 电外部输入（unit 变体 = 裸字符串）
    dispatch(
        &mut runtime,
        json!({
            "scope": "factory",
            "action": {
                "project": project,
                "factory": factory,
                "action": {
                    "table": {
                        "external-input": {
                            "add": { "flow": "Electricity", "penalty": 1 }
                        }
                    }
                }
            }
        }),
    );
    // 火箭运力目标
    dispatch(
        &mut runtime,
        json!({
            "scope": "factory",
            "action": {
                "project": project,
                "factory": factory,
                "action": {
                    "table": {
                        "target": {
                            "add": {
                                "flow": "RocketWeightCapacity",
                                "amount": 10
                            }
                        }
                    }
                }
            }
        }),
    );

    use metatorio_core::DualVar;
    let scope = runtime
        .state()
        .read_scope(project, AnalysisScope::Factory(factory))
        .unwrap();
    assert_eq!(scope.target_count(), 2);
    assert_eq!(
        scope.target(0),
        (
            None,
            &DualVar::Fluid {
                name: "water".into(),
                temperature: [15.into(); 2]
            },
            100.
        )
    );
    assert_eq!(scope.target(1), (None, &DualVar::RocketWeightCapacity, 10.));
    assert_eq!(scope.external_input_count(), 1);
    assert_eq!(scope.external_input(0), (None, &DualVar::Electricity, 1.));
}

#[test]
fn frontend_json_add_beacon_plan_is_atomic_and_matches_legacy_defaults() {
    let dump = json!({
        "quality": {
            "normal":{"level":0, "next":"rare"},
            "rare":{"level":2, "next":"legendary"},
            "legendary":{"level":5}
        },
        "beacon":{"beacon":{"module_slots":2, "allowed_effects":["speed"], "distribution_effectivity":0.5}}
    });
    let mut runtime = load_runtime(dump.clone());
    let added = dispatch(
        &mut runtime,
        json!({"scope":"application","action":{"new-project":{"name":"beacon plans"}}}),
    );
    let project = added.created.projects[0];
    let legacy_source = runtime.state().clone();
    let legacy_source_doc = legacy_source.read_snapshot().export_document();
    let before = runtime.state().checkpoint();
    let message = |beacon: serde_json::Value| {
        serde_json::from_value::<AppMessage>(json!({
            "scope":"settings", "action":{"project":project,"target":null,"action":{"planning":{
                "add-enumerated-beacon-with-prototype":{"beacon":beacon}
            }}}
        }))
        .unwrap()
    };
    assert!(
        runtime
            .dispatch(message(json!({"id":"","quality":"rare"})))
            .is_err()
    );
    assert_eq!(
        runtime.state().checkpoint(),
        before,
        "invalid input must not leave an empty plan or history entry"
    );
    let error = runtime
        .dispatch(message(json!({"id":"absent","quality":"rare"})))
        .unwrap_err();
    assert!(error.to_string().contains("absent"), "{error}");
    assert_eq!(runtime.state().checkpoint(), before);
    let beacon = json!({"id":"beacon","quality":"rare"});
    let added = runtime.dispatch(message(beacon.clone())).unwrap();
    assert!(added.changed);
    assert_eq!(added.revision, before.revision() + 1);
    let populated = runtime.state().read_snapshot();
    // The host applies catalog-based quality limits on both paths.
    let mut legacy = load_runtime(dump);
    legacy.replace_workspace(legacy_source).unwrap();
    for planning in [
        json!("add-enumerated-beacon"),
        json!({
            "enumerated-beacon-module":{"beacon":0,"action":{"add-beacon":{"beacon":beacon}}}
        }),
    ] {
        legacy
            .dispatch(
                serde_json::from_value(json!({
                    "scope":"settings","action":{"project":project,"target":null,"action":{"planning":planning}}
                }))
                .unwrap(),
            )
            .unwrap();
    }
    assert_eq!(
        populated.export_document(),
        legacy.state().read_snapshot().export_document(),
        "retain existing count/share/quality defaults"
    );
    assert_eq!(
        populated
            .project(project)
            .unwrap()
            .setting::<fields::QualityLimit>()
            .unwrap()
            .as_deref(),
        Some("rare")
    );
    runtime.undo().unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        legacy_source_doc,
        "one undo removes the complete plan"
    );
    runtime.redo().unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        populated.export_document()
    );
    runtime
        .dispatch(message(json!({"id":"beacon","quality":"legendary"})))
        .unwrap();
    let plans = runtime
        .state()
        .setting::<fields::EnumerateBeacons>(project, None)
        .unwrap();
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0].module_config.beacons[0].beacon.quality, "rare");
    assert_eq!(
        plans[1].module_config.beacons[0].beacon.quality,
        "legendary"
    );
}

#[test]
fn frontend_settings_keep_explicit_null_distinct_from_following_the_project() {
    use metatorio_runtime::{FactoryId, ProjectId, UniverseId, settings::fields::QualityLimit};
    let document = json!({"projects":[{"id":1, "factories":[{"id":2}], "universes":[{"id":3}]}]});
    let mut runtime = Runtime::from_document(serde_json::from_value(document).unwrap()).unwrap();
    let project = ProjectId(1);
    let factory = AnalysisScope::Factory(FactoryId(2));
    let universe = AnalysisScope::Universe(UniverseId(3));
    let message = |scope: &str, target, action: serde_json::Value| {
        json!({
            "scope":scope,"action":{"project":1,"target":target,"action":action}
        })
    };
    let project_value = json!({"field":"quality_limit","value":"normal"});
    let explicit_null = json!({"field":"quality_limit","value":null});
    let set = message("settings", json!(null), json!({"set-value":project_value}));
    dispatch(&mut runtime, set);
    let local = message(
        "settings",
        json!({"factory":2}),
        json!({"set-value":explicit_null}),
    );
    dispatch(&mut runtime, local);
    let copy = message(
        "edit",
        json!({"universe":3}),
        json!({"localize-settings":{"fields":["quality_limit"]}}),
    );
    dispatch(&mut runtime, copy);
    let pinned = runtime.state().read_snapshot();
    let owner = pinned.project(project).unwrap();
    let ordinary = owner.scope(factory).unwrap();
    let located = owner.scope(universe).unwrap();
    assert_eq!(
        owner.setting::<QualityLimit>().unwrap().as_deref(),
        Some("normal")
    );
    assert_eq!(ordinary.setting::<QualityLimit>().unwrap(), &None);
    assert_eq!(
        located.setting::<QualityLimit>().unwrap().as_deref(),
        Some("normal")
    );
    let sync = serde_json::to_value(runtime.sync_document(None)).unwrap();
    let wire = &sync["update"]["document"]["projects"][0];
    assert_eq!(wire["factories"][0]["overrides"], json!([explicit_null]));
    assert_eq!(wire["universes"][0]["overrides"], json!([project_value]));
    // A missing payload must never become a request to clear this field.
    let absent = message(
        "settings",
        json!({"factory":2}),
        json!({"set-value":{"field":"quality_limit"}}),
    );
    assert!(serde_json::from_value::<AppMessage>(absent).is_err());
    let reset = message(
        "edit",
        json!({"factory":2}),
        json!({"inherit-settings":{"fields":["quality_limit"]}}),
    );
    dispatch(&mut runtime, reset);
    let inherited = runtime.state().read_scope(project, factory).unwrap();
    assert_eq!(
        inherited.setting::<QualityLimit>().unwrap(),
        owner.setting::<QualityLimit>().unwrap()
    );
    assert_eq!(inherited.local_fields().count(), 0);
    runtime.undo().unwrap();
    assert_eq!(
        runtime.state().read_snapshot().export_document(),
        pinned.export_document()
    );
}
