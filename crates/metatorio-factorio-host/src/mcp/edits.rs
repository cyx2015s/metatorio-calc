//! Single-message edits and their idempotent replies.
use super::*;

/// 只读试算。项目编号取自这行的编辑凭据。
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct LocalEditParams {
    expected: metatorio_runtime::EditGuard,
    target: FactoryId,
    mechanic: metatorio_factorio_project::MechanicId,
    action: metatorio_factorio_catalog::preset::MechanicAction,
}

/// A World edit and its optional concurrency and replay guards.
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DispatchParams {
    /// 用 edit 修改工厂、生产行、目标、表达式和外部输入，或发起求解。target 指定工厂。
    /// 资源写入 resource，包含 flow、可选的 location 和 dimensions。同一工厂可混合地点。
    /// 省略 location 跟随工厂环境，显式地点独立结算。生产行可在 add-mechanic 指定 location。
    /// settings 修改默认值和规划偏好，必须显式提供 target。传 null 修改项目默认值，
    /// 传具体工厂写入本地覆盖。用 edit 复制当前值或恢复继承，可同时处理多项。
    ///
    /// - `{ "scope": "application", "action": { "new-project": { "name": "…" } } }`
    /// - `{ "scope": "settings", "action": { "project": 1, "target": null, "action": { "set-value": { "field": "quality_limit", "value": null } } } }`
    /// - `{ "scope": "settings", "action": { "project": 1, "target": 2, "action": { "set-value": { "field": "mining_productivity", "value": 0.5 } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 3, "action": { "localize-settings": { "fields": ["major_quality", "quality_limit"] } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 2, "action": { "inherit-settings": { "fields": ["mining_productivity"] } } } }`
    /// - `{ "scope": "inspection", "action": { "project": 1, "target": null, "field": "equipment.details@1", "action": { "set": { "json": "true" } } } }`
    /// - `{ "scope": "project", "action": { "project": 1, "action": { "add-factory": { "name": "…" } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 3, "action": { "set-name": { "name": "Orbit" } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 2, "action": { "add-mechanic": { "mechanic": { "kind": "plant", "fields": [ { "select": { "role": "item", "value": { "id": "yumako-seed", "quality": "normal" } } } ] } } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 2, "action": { "solve": "recompute" } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 2, "action": { "target": { "add": { "resource": { "location": null, "flow": { "Item": { "id": "iron-plate", "quality": "normal" } } }, "amount": 60.0 } } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 3, "action": { "external-input": { "add": { "resource": { "location": { "kind": "planet", "name": "nauvis" }, "flow": "Electricity" }, "penalty": 1.0 } } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": 3, "action": { "target": { "set-amount": { "target": 4, "amount": 10.0 } } } } }`
    ///
    /// 清空上下文、品质上限、星球、表面或插件槽时，字段值必须显式传 `null`。
    /// `action` 与界面走 IPC 时发的是同一个值；完整消息集见 `metatorio-runtime`
    /// 的 `AppMessage`。文档一有变化，GUI 会通过 `workspace-changed` 广播自动刷新。
    ///
    /// **单位**：所有流量（目标 amount、外部输入、求解结果 flows）都是
    /// **每秒**。项目或工厂的 `time_scale`（seconds/minutes/hours）只影响界面显示，
    /// 不改变数值。
    message: AppMessage,
    /// 编辑项目内容时传回读取时的 edit_guard。撤销或重做时可传回
    /// get_planning_state 项目索引的 history_cursor，保护共享历史。
    /// 凭据过期会返回 stale-edit，需重新读取后再决定。
    #[serde(default)]
    expected: Option<DispatchGuard>,
    /// 幂等键（可选）：同一个 id 的重复调用只应用一次，重试直接拿回上次的
    /// 载荷（返回里带 `idempotent_replay: true`）。调用超时后重试请带上它，
    /// 避免重复添加目标 / 机制。
    #[serde(default)]
    request_id: Option<String>,
    // Keep the page fields at the command boundary. Serde does not support
    // flatten with deny_unknown_fields, and a typo can discard a precondition.
    /// 每个集合最多返回多少条（默认 50，上限 1000）。
    limit: Option<usize>,
    /// 分页起点，默认 0。
    offset: Option<usize>,
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenProject {
    path: String,
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ContextUpdate {
    change: ContextChange,
}

#[tool_router(router=edit_tools,vis="pub(super)")]
impl FactoryTools {
    #[tool(
        description = "在当前工作区打开本机 Factorio 文件。重复打开会复用已打开的项目。请检查 notices 与 workspace_tabs 的原件保护状态。"
    )]
    pub(super) async fn open_project_file(
        &self,
        Parameters(OpenProject { path }): Parameters<OpenProject>,
    ) -> Result<CallToolResult, McpError> {
        let opened = crate::app::open_project_file(&self.host, path)
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(serde_json::json!(opened)))
    }

    #[tool(
        description = "使用 list_contexts 返回的 ID 激活、重命名或移除已注册的原型缓存。activate.id 传 null 取消激活。不能移除正在引用的数据。"
    )]
    async fn change_context(
        &self,
        Parameters(ContextUpdate { change }): Parameters<ContextUpdate>,
    ) -> Result<CallToolResult, McpError> {
        let list = crate::app::change_context(&self.host, change)
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(serde_json::json!(list)))
    }
    #[tool(
        description = "只读试算一次本地生产行字段修改，支持混合地点。传 get_planning_state 的 edit_guard 作为 expected。返回换用的机器、移除的机内插件数量、清空的字段和保留配置的首个冲突。不会修改工程或运行 LP。核对后用原凭据和同一字段动作调用 dispatch（scope=edit）。"
    )]
    pub(super) async fn preview_local_edit(
        &self,
        Parameters(p): Parameters<LocalEditParams>,
    ) -> Result<CallToolResult, McpError> {
        let message = AppMessage::edit(
            p.expected.project,
            p.target,
            ScopeAction::Mechanic {
                mechanic: p.mechanic,
                action: p.action,
            },
        );
        let preview = crate::app::preview_local_edit(&self.host, message, p.expected)
            .await
            .map_err(|error| {
                McpError::invalid_params(error.to_string(), serde_json::to_value(error).ok())
            })?;
        Ok(CallToolResult::structured(serde_json::json!(preview)))
    }

    #[tool(
        description = "编辑 Factorio 项目或执行求解，返回新的 revision。文件操作使用 open_project_file、workspace_tabs、save_tab 和 close_tab。  \
        返回里 `created` 是本次调用新建对象的 id。两类工厂的求解结果均见 `solve`，按 limit、offset 分页。`errors` 非空时 `isError` 为真。  \
        `new-project` 同时创建一个默认空工厂，id 分别位于 `created.projects` 与 `created.scopes`。  \
        用 scope=settings 修改默认值或规划偏好，target 传 null 表示项目默认值，传工厂地址表示本地覆盖。  \
        **所有流量都是「每秒」**。项目或工厂的 time_scale 只影响界面显示。  \
        传 `request_id` 让重试幂等（同一个 id 只应用一次，重复调用回放上次的载荷）。  \
        撤销或重做用 scope=history，action 中传 project 和 action（undo 或 redo）。显式 project=null 才会移动整个工作区的历史。建议先读项目索引，核对动作后\
        把 `history_cursor` 原样传给 `expected`。省略凭据会操作最新共享记录。返回里的 `history` \
        字段分别给出 workspace 和 projects 的 undo、redo 标签（null 表示不可用）与聚焦对象。  \
        `solve` 的输出始终有界：`mechanics`/`flows` 按 `limit`（默认 50、上限 1000）+\
        `offset` 分页，`page.totals`/`page.truncated` 如实说明被截断的集合。  \
    常规规划可直接使用 auto_plan。"
    )]
    pub(super) async fn dispatch(
        &self,
        Parameters(params): Parameters<DispatchParams>,
    ) -> Result<CallToolResult, McpError> {
        dispatch_message(
            &self.host,
            params.message,
            params.expected,
            params.request_id,
            PageParams {
                limit: params.limit,
                offset: params.offset,
            }
            .resolve(),
        )
        .await
    }
}

/// `dispatch` 工具的实际逻辑：与具体 Tauri runtime 解耦，便于用 mock host 测试。
///
/// `request_id` 为幂等键：重复的 id 不重新应用消息，直接回放上次的载荷。
/// `page` 决定返回里 `solve` 的 mechanics/flows 上限（求解可能产出几百条，
/// 实测 py 上一次自动规划就有 757 条机制）。
async fn dispatch_message(
    host: &Arc<FactorioEditor>,
    message: AppMessage,
    expected: Option<DispatchGuard>,
    request_id: Option<String>,
    page: Page,
) -> Result<CallToolResult, McpError> {
    let request = match Write::begin(host, RequestKind::Dispatch, request_id.as_deref()).await? {
        Admission::Replay(payload, error) => return Ok(writes::response(payload, error)),
        Admission::Start(request) => request,
    };
    prepare_edit_context(&host, &message)
        .await
        .map_err(|error| {
            McpError::invalid_params(error.to_string(), serde_json::to_value(error).ok())
        })?;
    let keyed = request.keyed();
    let task = execute_dispatch(host.clone(), message, expected, request, page);
    if !keyed {
        return task.await;
    }
    // Once submitted to the reducer, a keyed write is owned by the host.
    // Losing the caller while a blocking commit or its effects are in flight
    // must never free its request_id for a second execution.
    tokio::spawn(task)
        .await
        .map_err(|e| McpError::internal_error(format!("dispatch 任务异常 {e}"), None))?
}

async fn execute_dispatch(
    host: Arc<FactorioEditor>,
    message: AppMessage,
    expected: Option<DispatchGuard>,
    request: Write,
    page: Page,
) -> Result<CallToolResult, McpError> {
    let reduce_app = host.clone();
    let workspace = request.workspace;
    let edit_error = |error: metatorio_factorio_project::Diagnostic| {
        McpError::invalid_params(
            format!("dispatch 执行失败: {error}"),
            serde_json::to_value(&error).ok(),
        )
    };
    let (pending, expected) = tokio::task::spawn_blocking(move || {
        let mut runtime = reduce_app.runtime.lock()?;
        writes::require_workspace(workspace, &runtime)?;
        crate::app::commit_dispatch(&mut runtime, expected, message)
    })
    .await
    .map_err(|error| McpError::internal_error(format!("dispatch join 失败: {error}"), None))?
    .map_err(edit_error)?;
    let mut outcome = pending.finish(&host).await.map_err(edit_error)?;
    let crate::app::CommandOutcome {
        effect,
        mut errors,
        mut diagnostics,
        ..
    } = run_dispatch_commands(&host, &mut outcome, expected.as_ref(), None)
        .await
        .map_err(edit_error)?;
    let mut report = PageReport::default();
    // Losing a response after commit must not make a keyed edit retryable.
    let solve = effect.map(|(solution, _)| solution).and_then(|result| {
        match solutions::solution(&mut report, &result, page, "solve") {
            Ok(value) => Some(value),
            Err(error) => {
                let message = format!("求解结果序列化失败 {error}");
                diagnostics.push(metatorio_factorio_project::Diagnostic::new(
                    "solve-serialization",
                    message.clone(),
                ));
                errors.push(message);
                None
            }
        }
    });
    let payload = serde_json::json!({
        "revision": outcome.revision,
        "changed": outcome.changed,
        "created": &outcome.created,
        "existing_external_input": outcome.existing_external_input,
        "history": &outcome.history,
        "solve": solve,
        "errors": errors, "diagnostics": diagnostics,
        "page": report.value(page),
    });
    let error = !errors.is_empty();
    request.finish(&payload, outcome.changed, error);
    Ok(writes::response(payload, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_factorio_project::document::AppDocument;

    /// A client must discover fields and copy working examples from tools/list
    /// without a second request for an action schema.
    #[test]
    fn dispatch_schema_is_inlined_in_full() {
        use metatorio_core::Location;
        use metatorio_factorio_project::RuntimeState;
        use serde_json::{Value, json};

        fn declares(node: &Value, key: &str) -> bool {
            match node {
                Value::Object(map) => {
                    node["properties"].get(key).is_some()
                        || map.values().any(|child| declares(child, key))
                }
                Value::Array(items) => items.iter().any(|item| declares(item, key)),
                _ => false,
            }
        }
        let tool = FactoryTools::edit_tools()
            .list_all()
            .into_iter()
            .find(|tool| tool.name == "dispatch")
            .unwrap();
        let schema = json!(tool.input_schema);
        for key in [
            "add-mechanic",
            "set-mechanic-location",
            "set-order",
            "set-amount",
            "set-term-coefficient",
            "set-prices",
            "resource",
            "location",
            "flow",
            "set-value",
            "inherit-settings",
            "localize-settings",
        ] {
            assert!(declares(&schema, key), "missing field {key}");
        }
        let projects = serde_json::from_value(json!([{
            "id":1, "scopes":[{"id":2},
            {"discover_sites":true,"id":3,"targets":[{"id":4,"amount":1.,
                "flow":{"location":{"kind":"planet","name":"nauvis"},"flow":"Electricity"}
            }]}]
        }]))
        .unwrap();
        let mut state = RuntimeState::new(AppDocument::from_projects(projects)).unwrap();
        let help = schema["properties"]["message"]["description"]
            .as_str()
            .unwrap();
        for example in help.split('`').filter(|s| s.starts_with('{')) {
            let value: Value = serde_json::from_str(example).unwrap();
            let params: DispatchParams = serde_json::from_value(json!({"message":value}))
                .unwrap_or_else(|e| panic!("{example}: {e}"));
            assert_eq!(serde_json::to_value(&params.message).unwrap(), value);
            if matches!(
                &params.message,
                AppMessage::Edit {
                    action: ScopeAction::Target(_) | ScopeAction::ExternalInput(_),
                    ..
                }
            ) {
                assert!(state.dispatch(params.message).unwrap().changed);
            }
        }
        let project = state.read_project(ProjectId(1)).unwrap();
        let local = project.scope(FactoryId(2).into()).unwrap();
        let remote = project.scope(FactoryId(3).into()).unwrap();
        assert_eq!(
            local.target(0),
            (
                &DualVar::item(IdWithQuality::from("iron-plate")).into(),
                60.
            )
        );
        assert_eq!(local.external_input_count(), 0);
        let site = Location::planet("nauvis");
        assert_eq!(
            remote.target(0),
            (
                &metatorio_core::Resource::new(site.clone(), DualVar::electricity()),
                10.
            )
        );
        assert_eq!(
            remote.external_input(0),
            (
                &metatorio_core::Resource::new(site.clone(), DualVar::electricity()),
                1.
            )
        );
    }

    #[test]
    fn dispatch_never_drops_misnamed_write_guards_or_retry_keys() {
        use serde_json::{from_value, json};

        let message = json!({"scope":"edit","action":{
            "project":1,"target":2,"action":{"set-name":{"name":"next"}}
        }});
        let guard = json!({"project":1,"session":"host","revision":4,"context_generation":3});
        for request in [
            json!({"message":message,"edit_guard":guard}),
            json!({"message":message,"expectd":guard}),
            json!({"message":message,"requestId":"retry"}),
            json!({"message":message,"page":{"limit":1}}),
            json!({"message":message,"expected":{"edit_guard":guard}}),
        ] {
            assert!(
                from_value::<DispatchParams>(request.clone()).is_err(),
                "{request}"
            );
        }

        let plain = from_value::<DispatchParams>(json!({"message":message})).unwrap();
        assert!(plain.expected.is_none());
        let checked = from_value::<DispatchParams>(json!({
            "message":message,"expected":guard,"request_id":"retry","limit":3,"offset":4
        }))
        .unwrap();
        assert!(checked.expected.is_some());
        assert_eq!(checked.request_id.as_deref(), Some("retry"));
    }

    #[test]
    fn dispatch_rejects_ambiguous_settings_addresses_and_legacy_wrappers() {
        use serde_json::json;
        let limit = json!({"set-value":{"field":"quality_limit","value":null}});
        let factory = json!(2);
        for message in [
            json!({"scope":"settings","action":{"project":1,"action":limit}}),
            json!({"scope":"settings","action":{"project":1,"target":null,
                "action":{"set-value":{"field":"quality_limit"}}}}),
            json!({"scope":"project","action":{"project":1,"action":limit}}),
            json!({"scope":"project","action":{"project":1,"action":{"set-major-quality":{"quality":"normal"}}}}),
            json!({"scope":"settings","action":{"project":1,"target":factory,"action":{"set":limit}}}),
            json!({"scope":"settings","action":{"project":1,"target":null,
                "action":{"planning":{"set-alternative-count":{"count":3}}}}}),
            json!({"scope":"settings","action":{"project":1,"target":factory,
                "action":{"inherit":{"fields":["quality_limit"]}}}}),
            json!({"scope":"edit","action":{"project":1,"target":null,
                "action":{"inherit-settings":{"fields":["quality_limit"]}}}}),
            json!({"scope":"settings","action":{"project":1,"target":factory,
                "action":{"set-name":{"name":"not a setting"}}}}),
        ] {
            let result = serde_json::from_value::<DispatchParams>(json!({"message":message}));
            assert!(result.is_err(), "unexpectedly accepted {message}");
        }
    }

    #[test]
    fn dispatch_requires_one_named_resource_per_flow_edit() {
        use serde_json::json;
        for action in [
            json!({"target":{"add":{"flow":"Electricity","amount":1.}}}),
            json!({"target":{"set-flow":{"target":4,"resource":"Heat"}}}),
            json!({"target-expression":{"add-term":{
                "expression":7,"resource":[null,"Heat"],"coefficient":2.
            }}}),
            json!({"external-input":{"add":{
                "resource":{"location":null,"flow":"Electricity"},
                "location":{"kind":"space"},"penalty":1.
            }}}),
        ] {
            let message = json!({"scope":"edit","action":{"project":1,"target":2,"action":action}});
            let result = serde_json::from_value::<DispatchParams>(json!({"message":message}));
            assert!(result.is_err(), "unexpectedly accepted {message}");
        }
    }
}
