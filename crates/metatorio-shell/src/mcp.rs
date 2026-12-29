//! Model Context Protocol 服务端（合并进主二进制）。
//!
//! 端点是一个本机 Streamable-HTTP 服务（决策见 `docs/mcp-design.md`）：它与 GUI 共享
//! 同一份 [`AppState`]（也就是同一个 [`metatorio_runtime::Runtime`]），所以外部 agent 与人是**在同一个
//! 进程里操作同一批项目**。每个规划动作都是 `Runtime::dispatch(AppMessage)`——MCP 这
//! 一层因此只是同一个 reducer 之上的薄封装，与具体框架无关。
//!
//! # 工具面的取向
//!
//! 底线是 `dispatch`（接受原始 `AppMessage` JSON 并转发给 runtime）：它**故意**做成
//! 逃生通道，覆盖整个消息集（项目 / 工厂 / 机制 / 求解），不需要为每种操作设计参数
//! 结构，因此永不失效。在它之上只包**实测高频**的友好工具（`auto_plan` 等）。
//! 垂直领域的工具描述用中文写——面向玩家的术语（物品名、品质、插件塔）本来就是中文，
//! 中文描述反而比英文更准，也少一层翻译损耗。
//!
//! # 安全
//!
//! - 默认只监听 `127.0.0.1`；绑到非回环地址（局域网/手机接入）时**必须有 token**，
//!   见 `crate::Options::mcp_bind` 与 bin 的 `validate`。
//! - rmcp 的 `StreamableHttpServerConfig` 另外限制 `Host` 头（防 DNS rebinding），
//!   绑具体 IP 时把该 IP 加进白名单。
//! - 可选 bearer-token：配了 token（`--mcp-token` / `METATORIO_MCP_TOKEN`）时每个请求
//!   必须带 `Authorization: Bearer <token>`（或裸 token）；回环 + 无 token 是允许的。

use std::net::{IpAddr, SocketAddr};

use crate::app::*;
use crate::host::Host;
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use schemars::JsonSchema;
use std::sync::Arc;

use metatorio_core::{BeaconConfig, DualVar, IdWithQuality, ModuleConfig};
use metatorio_data::FluidComponent;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
#[cfg(test)]
use metatorio_game_mcp::AnalysisCancellation;
use metatorio_game_mcp::{GameTools, analysis_job};
use metatorio_runtime::document::AutoBeaconPlan;
use metatorio_runtime::message::{
    AppMessage, ExternalInputAction, ExternalPrice, FactoryAction, FactoryContextAction, NewTarget,
    PlanningAction, SettingAction, TableAction, TargetAction,
};
use metatorio_runtime::settings::fields;
use metatorio_runtime::{FactoryId, ProjectId};

/// 端点常量已抽到 `metatorio-shell`（GUI 无关），这里再导出一次给 bin 用。
pub use crate::{DEFAULT_MCP_BIND, DEFAULT_MCP_PORT, MCP_PATH};

mod activities;
mod network;
mod planning;
mod profiles;
mod writes;
use metatorio_runtime::analysis::AnalysisScope;
use planning::PlanningRead;
use writes::{Admission, Write};

// dispatch 的 inputSchema **保持完整**：rmcp 会把整个 AppMessage 协议图
// （46 个 $defs、89 个 $ref）内联进 tools/list，实测 44 KB、占工具面 77%。
//
// 曾经把它投影成「只有动作名」的薄壳，再配一个 `get_schema` 工具按需取切片，
// 工具面从 57 KB 降到 17 KB（-70%）。**实测后回退了**：
//   - 目标用户（AI agent）在上下文被压缩后不知道要先调 `get_schema`——
//     实测约 40k token（1M 上下文的 4%）才建出一个项目，工厂还没建成；
//   - 失败调用的响应本身就很大（一次 recompute 响应 16 KB），几次试错的
//     代价就超过省下的 schema；
//   - 而 `DispatchParams` 的文档注释里本来就有完整的调用示例，信息并不缺，
//     缺的是「调用方会去哪找」——多一层间接就是多一次会失败的猜测。
//
// 结论：**省 token 不能以「调用方要额外查一次」为代价**。若将来再优化，
// 判据必须是「每个**成功完成的任务**花了多少 token」，不是「工具面 token 数」。

// ── 工具面 ─────────────────────────────────────────────────────────

/// 只读试算。项目编号取自这行的编辑凭据。
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LocalEditParams {
    expected: metatorio_runtime::EditGuard,
    target: AnalysisScope,
    mechanic: metatorio_runtime::MechanicId,
    action: metatorio_runtime::MechanicAction,
}

/// `dispatch`（逃生通道）的参数：一份原始 `AppMessage` JSON。
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DispatchParams {
    /// 相邻标签的 AppMessage。用 edit 修改两种工厂的共用字段、新建或编辑机制、求解。
    /// 宇宙工厂新建时在 add-mechanic 里附 location。用 factory / universe 编辑表格。
    /// settings 修改默认值和规划偏好，必须显式提供 target。传 null 修改项目默认值，
    /// 传具体工厂写入本地覆盖。用 edit 复制当前值或恢复继承，可同时处理多项。
    ///
    /// - `{ "scope": "application", "action": { "new-project": { "name": "…" } } }`
    /// - `{ "scope": "settings", "action": { "project": 1, "target": null, "action": { "set-value": { "field": "quality_limit", "value": null } } } }`
    /// - `{ "scope": "settings", "action": { "project": 1, "target": { "factory": 2 }, "action": { "set-value": { "field": "mining_productivity", "value": 0.5 } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": { "universe": 3 }, "action": { "localize-settings": { "fields": ["major_quality", "quality_limit"] } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": { "factory": 2 }, "action": { "inherit-settings": { "fields": ["mining_productivity"] } } } }`
    /// - `{ "scope": "inspection", "action": { "project": 1, "target": null, "field": "equipment.details@1", "action": { "set": { "json": "true" } } } }`
    /// - `{ "scope": "project", "action": { "project": 1, "action": { "add-factory": { "name": "…" } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": { "universe": 3 }, "action": { "set-name": { "name": "Orbit" } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": { "factory": 2 }, "action": { "add-mechanic": { "mechanic": { "kind": "plant", "fields": [ { "select": { "role": "item", "value": { "id": "yumako-seed", "quality": "normal" } } } ] } } } } }`
    /// - `{ "scope": "edit", "action": { "project": 1, "target": { "factory": 2 }, "action": { "solve": "recompute" } } }`
    /// - `{ "scope": "universe", "action": { "project": 1, "universe": 3, "action": { "table": { "target": { "set-amount": { "target": 4, "amount": 10.0 } } } } } }`
    /// - `{ "scope": "factory", "action": { "project": 1, "factory": 2, "action": { "table": { "target": { "add": { "flow": { "Item": { "id": "iron-plate", "quality": "normal" } }, "amount": 60.0 } } } } } }`
    ///
    /// 清空上下文、品质上限、星球、表面或插件槽时，字段值必须显式传 `null`。
    /// `action` 与界面走 IPC 时发的是同一个值；完整消息集见 `metatorio-runtime`
    /// 的 `AppMessage`。文档一有变化，GUI 会通过 `document-changed` 广播自动刷新。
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

#[derive(Debug, serde::Deserialize, JsonSchema)]
struct InspectPrototype {
    context_id: Option<String>,
    kind: String,
    name: String,
    provider: Option<String>,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
struct SuggestFlow {
    context_id: Option<String>,
    flow: DualVar,
    provider: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

fn prototype_page<T: serde::Serialize>(
    index: &CatalogIndex,
    total: usize,
    matched: Vec<&T>,
    page: Page,
) -> CallToolResult {
    let entries = &matched[page.window(matched.len())];
    let matched_total = matched.len();
    let mut report = PageReport::default();
    report.record("entries", matched_total, entries.len());
    let mut value = serde_json::json!({
        "context_id": index.context_id,
        "qualities": index.qualities,
        "total": total,
        "matched": matched_total,
        "returned": entries.len(),
        "entries": entries,
        "page": report.value(page),
    });
    if entries.len() < matched_total {
        // 与嵌套集合同一措辞：被截断就说清怎么收窄，别让调用方以为「就这么多」。
        value["entries_hint"] = serde_json::json!(truncation_hint(matched_total, entries.len()));
    }
    CallToolResult::structured(value)
}

/// `list_prototypes` 的参数：某个游戏上下文里的领域词表，可按 kind 与名字子串收窄。
#[derive(Debug, serde::Deserialize, JsonSchema)]
struct ListPrototypesParams {
    /// 要查询的游戏上下文 id；省略 = 当前激活的上下文。
    #[serde(default)]
    context_id: Option<String>,
    /// 按条目 kind 精确过滤，例如 `item` / `fluid` / `recipe` / `technology` /
    /// `machine` / `mining-machine` / `generator` / `boiler` / `reactor` /
    /// `solar-panel` / `accumulator` / `beacon` / `resource` / `module` /
    /// `planet` / `surface`。省略列出原型。用 `process` 单独列出可选的生产方式，
    /// 返回完整的 process 键、设备、材料和可选参数组合。
    #[serde(default)]
    kind: Option<String>,
    /// 名字包含（大小写不敏感子串）；同时匹配 `name` 与 `localized_name`。
    /// 省略 = 不过滤。
    #[serde(default)]
    name_contains: Option<String>,
    /// 每个集合的返回上限与偏移（默认 50、上限 1000）。
    #[serde(flatten)]
    page: PageParams,
}

/// `localized_names` 的参数：原型 id 与/或本地化名。
#[derive(Debug, serde::Deserialize, JsonSchema)]
struct LocalizedNamesParams {
    /// 要解析的名字，可混用原型 id（`iron-gear-wheel`）与本地化名（`铁齿轮`）。
    queries: Vec<String>,
    /// 限定条目 kind（`item` / `fluid` / `recipe` / `technology` / `machine` / …）；
    /// 省略 = 全部。
    #[serde(default)]
    kind: Option<String>,
    /// 每个查询的**模糊**命中上限（默认 8，最多 50）；精确命中不受此限制。
    #[serde(default)]
    limit_per_query: Option<usize>,
    /// 游戏上下文 id；省略 = 当前激活上下文。
    #[serde(default)]
    context_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
struct AnalysisParams {
    /// 每次查询的唯一标识。前沿查询成功后，用同一标识选择折点。
    run_id: String,
    request: metatorio_runtime::analysis::AnalysisRequest,
    /// 仅展开这个折点的机器、供给与紧约束明细，索引从 0 开始。
    #[serde(default)]
    point: Option<usize>,
    /// 亏模表只保留原型名包含此字符串的配方。
    #[serde(default)]
    recipe: Option<String>,
    /// 新增试算或候选重算的续读。true 要求该 run_id 的同一组价格仍可用。
    /// 默认 offset 大于零时续读。首次直接跳页可显式传 false。
    #[serde(default)]
    resume_quotes: Option<bool>,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
struct FrontierSelection {
    run_id: String,
    index: usize,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
struct FrontierInspection {
    run_id: String,
    index: usize,
    #[serde(flatten)]
    page: PageParams,
}

/// Each server pins its own routes. Stateless HTTP requests share only
/// this installation and its host, never a process-wide selection.
#[derive(Clone)]
pub struct MetatorioMcp {
    host: Arc<dyn Host>,
    tools: Arc<ToolRouter<Self>>,
}

#[tool_router(router = project_tools)]
impl MetatorioMcp {
    #[tool(
        description = "只读试算一次本地生产行字段修改，普通和宇宙工厂通用。传 get_planning_state 的 edit_guard 作为 expected。返回换用的机器、移除的机内插件数量、清空的字段和保留配置的首个冲突。不会修改工程或运行 LP。核对后用原凭据和同一字段动作调用 dispatch（scope=edit）。"
    )]
    async fn preview_local_edit(
        &self,
        Parameters(p): Parameters<LocalEditParams>,
    ) -> Result<CallToolResult, McpError> {
        let message = AppMessage::edit(
            p.expected.project,
            p.target,
            metatorio_runtime::ScopeAction::Mechanic {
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
        description = "只读分析普通工厂网络分区。provider 可指定 factorio/network 下的实现。使用当前工厂重新求解，返回功能区指标及成员分配（zone_index 为零起始序号，null 为公共设施或边界）。members 按分配记录分页，同一机制可拆至多区。翻页会重新计算，请传上页的 provider 和 edit_guard 作为 expected 的依据。"
    )]
    async fn analyze_factory_clusters(
        &self,
        Parameters(params): Parameters<network::Request>,
    ) -> Result<CallToolResult, McpError> {
        network::analyze(&self.host, params).await
    }

    /// 把一条 `AppMessage` 原样转发给规划 runtime（项目 / 工厂 / 机制 / 求解），
    /// 与 GUI 的 dispatch 走同一条路径，返回新的 revision 与求解状态。这是**万能
    /// 逃生通道**：任何规划动作都能用它完成。
    #[tool(
        description = "把一条 AppMessage 转发给切向量化（Metatorio）规划 runtime\
        （项目 / 工厂 / 机制 / 求解），返回新的 revision。这是**万能逃生通道**，任何\
        规划动作都能用它完成。  \
        返回里 `created` 是本次调用新建对象的 id。普通与宇宙工厂的结果分别见 `solve` 和\
        `universe_solve`。`errors` 非空时 `isError` 为真。  \
        `new-project` 同时创建一个默认空工厂，id 分别位于 `created.projects` 与 `created.factories`。  \
        用 scope=settings 修改默认值或规划偏好，target 传 null 表示项目默认值，传工厂地址表示本地覆盖。  \
        **所有流量都是「每秒」**。项目或工厂的 time_scale 只影响界面显示。  \
        传 `request_id` 让重试幂等（同一个 id 只应用一次，重复调用回放上次的载荷）。  \
        撤销或重做用 scope=history、action=undo/redo。建议先读项目索引，核对动作后\
        把 `history_cursor` 原样传给 `expected`。省略凭据会操作最新共享记录。返回里的 `history` \
        字段带 can_undo/can_redo、动作标签与聚焦对象。  \
        `solve` 的输出始终有界：`mechanics`/`flows` 按 `limit`（默认 50、上限 1000）+\
        `offset` 分页，`page.totals`/`page.truncated` 如实说明被截断的集合。  \
        这是**逃生通道**：常规规划请优先用 `auto_plan`（权威入口），不要一个个配方\
        手工拼装——那样既费力又容易漏配严格供给。"
    )]
    async fn dispatch(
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

    /// 读取当前规划状态（共享文档快照）。它是 `dispatch` 的读取对应物：让 agent 在
    /// 动手前先看到项目 / 工厂 / 目标 / 机制以及它们分配到的 id。
    #[tool(description = "逐层读取当前规划的共享文档快照。  \
        不给 `project` → 项目索引（含普通与宇宙工厂的合计行数）、共享历史 `history` 和 `history_cursor`。  \
        给 `project` → 默认设置、规划偏好及 factories 和 universes 索引。每个 target 标明工厂类型与 ID。\
        mechanics（含停用行）、targets、target_expressions、external_inputs、budgets 都是数量。  \
        再给 `factory` 或 `universe` → 工厂文档，含各表的行明细。  \
        项目级 inspection_catalog 是已装分析插件的设置目录，inspection_settings 保存显式设置，值为 JSON 文本。  \
        指定 factory 或 universe 时，effective 包含继承后的 settings、planning 和 inspection_settings，overrides 只记录本地字段。  \
        若有 context_error，目录不可用，effective 仅按工程合并，未验证隐式品质上限。  \
        再加 `mechanic`（该工厂 `mechanics` 列表里的 id）→ **聚焦到这一个机制**：\
        `mechanic` 与表格中的行相同，`controls` 给出设备的生效字段与工作温区。\
        `expansion` 为空表示尚无生产列，error 表示配置有冲突，此时仍可用原配置与 edit_guard 修复。\
        `expansion.inputs` 和 `expansion.outputs` 为单位负荷每秒的净消耗和净产出，分别分页，\
        数值均为正，宇宙工厂每条流含 location。两表总数都为零的生产列仍有效。实际燃料会修正基础排放。  \
        索引、工厂表、设置和偏好中的列表及邻居数映射按相同 `offset` 和 `limit`（默认 50、上限 1000）\
        独立分页。查 `page.totals` 获取各集合总数，查 `page.truncated` 了解哪些集合被截断。\
        字段名清单、单行内的配置和表达式项保持完整。  \
        单独给 `forms=true` 分页读取模板。components 包含所有配置槽。selectors 按序列出可选引用，required_selection 为必选项。\
        mechanic 也可为 {\"template\":{\"kind\":\"plant\",\"fields\":[]}}，宇宙工厂须同层提供 location。依照 add-mechanic 规则试配，\
        不插入行、不求解。返回 configuration、controls 和 expansion。工作点另含 site、returns，返还行是 [流, 负输入, 正输出]。\
        `picker` 需要 project、factory 或 universe、mechanic。模板可用空 fields 查第一个选择器，或携已选字段查后续候选。\
        用 picker={\"prototype\":\"item\"} 查询种子等，prototype 对应 selector.role。模板查询不创建行。\
        查 picker={\"prototype\":\"process\"} 时 options.choices 列出已安装的完整选项，select 的 value 用其中的 process 原键。\
        查插件塔用 picker={\"beacon\":{\"beacon\":null}}，替换时把 null 换成组序号。options.choices 按型号和品质成对返回。\
        options=null 表示无需名称过滤，options.names 为空且总数为零表示没有候选。返回时的 edit_guard 用于提交。  \
        `check_machines=true` 只检查启用的设备配置，需 project 及 factory 或 universe。\
        结果 issues 分页，确认后以原 edit_guard 作为 expected 提交 disable-incompatible。  \
        `recompute`（需 project 和 factory 或 universe）额外同步跑一次求解并附上结果（它的\
        mechanics/flows 同样分页）。  \
        给 `project`+`factory` 时若该工厂有异步自动规划（`auto_plan` 工具发起），\
        返回里还会带 `auto_plan`：`{status: running|done|failed, current?, revision?, result?,\
        error?, diagnostic?}`。done 时检查 current。若 failed 且 diagnostic.code 为 \
        stale-plan，方案已应用但重解时输入已变化，可用 recompute 读取当前解。  \
        所有流量都是「每秒」（time_scale 只影响显示）。")]
    async fn get_planning_state(
        &self,
        Parameters(params): Parameters<PlanningStateParams>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        let page = PageParams {
            limit: params.limit,
            offset: params.offset,
        }
        .resolve();
        let project = params.project.map(ProjectId);
        let factory = params.factory.map(FactoryId);
        if params.forms {
            if project.is_some()
                || factory.is_some()
                || params.universe.is_some()
                || params.mechanic.is_some()
                || params.picker.is_some()
                || params.check_machines
                || params.recompute
            {
                return Err(McpError::invalid_params(
                    "forms 只能与 offset、limit 合用，查询模板候选请改用 mechanic 和 picker",
                    None,
                ));
            }
            return Ok(CallToolResult::structured(planning::forms(page)));
        }
        let trial = matches!(&params.mechanic, Some(PickerTarget::Template { .. }));
        if params.check_machines || params.picker.is_some() || trial {
            use metatorio_runtime::UniverseId;
            let invalid = || {
                let message = if params.picker.is_some() || trial {
                    "picker 或模板试配需要 project、单个 factory 或 universe 以及 mechanic，不能与 check_machines 或 recompute 合用"
                } else {
                    "check_machines 需要 project 与单个 factory 或 universe，不能与 recompute 或 mechanic 合用"
                };
                McpError::invalid_params(message, None)
            };
            let project = project.ok_or_else(invalid)?;
            let target = match (factory, params.universe) {
                (Some(id), None) => AnalysisScope::Factory(id),
                (None, Some(id)) => AnalysisScope::Universe(UniverseId(id)),
                _ => return Err(invalid()),
            };
            if params.recompute {
                return Err(invalid());
            }
            if params.picker.is_some() || trial {
                let mechanic = params
                    .mechanic
                    .filter(|_| !params.check_machines)
                    .ok_or_else(invalid)?;
                let value =
                    planning::inspect(&host, project, target, mechanic, params.picker, page)
                        .await?;
                return Ok(CallToolResult::structured(value));
            }
            if params.mechanic.is_some() {
                return Err(invalid());
            }
            let review = crate::app::machine_review(host.state(), project, target)
                .await
                .map_err(|e| McpError::invalid_params(e, None))?;
            let mut report = PageReport::default();
            let (issues, total) = page.slice(&review.issues);
            report.record("issues", total, issues.len());
            return Ok(CallToolResult::structured(serde_json::json!({
                "project": project, "target": target, "issues": issues,
                "revision": review.guard.revision, "edit_guard": review.guard,
                "page": report.value(page),
            })));
        }
        let mechanic = match params.mechanic {
            Some(PickerTarget::Row(id)) => Some(id.0),
            Some(PickerTarget::Template { .. }) => unreachable!("handled by template inspection"),
            None => None,
        };
        if let Some(id) = params.universe {
            if factory.is_some() {
                return Err(McpError::invalid_params(
                    "factory 和 universe 不能同时提供",
                    None,
                ));
            }
            let project =
                project.ok_or_else(|| McpError::invalid_params("universe 需要 project", None))?;
            let universe = metatorio_runtime::UniverseId(id);
            let solve = if params.recompute {
                Some(
                    crate::app::solve_universe_tracked(
                        &host,
                        host.state(),
                        project,
                        universe,
                        &mut None,
                    )
                    .await
                    .map_err(|e| McpError::invalid_params(e, None))?,
                )
            } else {
                None
            };
            let target = AnalysisScope::Universe(universe);
            let (read, row) =
                PlanningRead::query(host.state(), Some(project), Some(target), mechanic, page)
                    .await?;
            let scope = read.scope(project, target)?;
            let guard = read.guard.as_ref().expect("project guard");
            let revision = guard.revision;
            let solve = solve
                .map(|solved| verify_solve_read(guard, read.workspace, solved))
                .transpose()?;
            let mut report = PageReport::default();
            let mut value = serde_json::json!({"project":project, "solve":null, "revision":revision, "edit_guard":guard});
            if let Some(row) = row {
                let details =
                    mechanic_level_value(&host, project, target, scope, row, page, &mut report)
                        .await?;
                value.as_object_mut().unwrap().extend(details);
            } else {
                read.add_effective(&mut value, project, target, &mut report, page)?;
                value["universe"] = planning::scope_page(scope, page, &mut report)?;
            }
            if let Some(solve) = solve {
                value["solve"] = report.universe_solve(&solve, page).map_err(|e| {
                    McpError::internal_error(format!("solve 序列化失败: {e}"), None)
                })?;
            }
            value["page"] = report.value(page);
            if mechanic.is_some() {
                verify_expansion_read(&host, guard)?;
            }
            return Ok(CallToolResult::structured(value));
        }

        // `recompute` / `mechanic` 只在 project + factory 同时给出时才有意义：其余
        // 组合显式报错，而不是静默忽略（agent 之前无法察觉）。
        if params.recompute && (project.is_none() || factory.is_none()) {
            return Err(McpError::invalid_params(
                "recompute 需要同时提供 project 与 factory".to_string(),
                None,
            ));
        }
        if mechanic.is_some() && (project.is_none() || factory.is_none()) {
            return Err(McpError::invalid_params(
                "mechanic 需要同时提供 project 与 factory（机制属于某个工厂）".to_string(),
                None,
            ));
        }

        // 1) 可选重算：与 GUI 走同一条锁外求解路径（不占 runtime 锁，可与
        //    GUI / 其它 MCP 调用并行）。
        let solve = match (project, factory, params.recompute) {
            (Some(project), Some(factory), true) => {
                let state = host.state();
                match solve_factory_offlock(&host, state, project, factory).await {
                    Ok(result) => Some(result),
                    Err(error) => {
                        return Err(McpError::invalid_params(
                            format!("recompute failed: {error}"),
                            None,
                        ));
                    }
                }
            }
            _ => None,
        };

        // 2) 在短锁内固定同一版 World 和目录，锁外物化所选的行。
        let (read, row) = PlanningRead::query(
            host.state(),
            project,
            factory.map(AnalysisScope::Factory),
            mechanic,
            page,
        )
        .await?;
        let revision = read.view.revision();
        let guard = &read.guard;
        let solve = solve
            .map(|solved| {
                verify_solve_read(
                    guard.as_ref().expect("project guard"),
                    read.workspace,
                    solved,
                )
            })
            .transpose()?;
        let mut report = PageReport::default();

        // 3) 指定 mechanic：再下一层，**聚焦到这一个机制**（配置 + 系数 = 1 的每秒
        //      产/耗）。机制在文档里只有 machine/recipe/modules 这些零件，agent 光看
        //      机制名推不出它到底消耗/产出什么，尤其是插件、插件塔、机器速度都参与之后。
        if let Some(row) = row {
            let (Some(p), Some(f)) = (project, factory) else {
                return Err(McpError::internal_error(
                    "mechanic 需要 project + factory",
                    None,
                ));
            };
            let scope = read.scope(p, AnalysisScope::Factory(f))?;
            let value = serde_json::Value::Object(
                mechanic_level_value(
                    &host,
                    p,
                    AnalysisScope::Factory(f),
                    scope,
                    row,
                    page,
                    &mut report,
                )
                .await?,
            );
            let mut value = report.finish_read(value, solve, revision, page)?;
            if let Some(guard) = guard.as_ref() {
                verify_expansion_read(&host, guard)?;
                value["edit_guard"] = serde_json::json!(guard);
            }
            return Ok(CallToolResult::structured(value));
        }

        let mut planning_generation = None;
        let mut value = match (project, factory) {
            (None, _) => planning::document_index(&read.view, page, &mut report),
            (Some(p), None) => planning::project_index(&read.view, p, page, &mut report)?,
            (Some(p), Some(f)) => {
                let target = AnalysisScope::Factory(f);
                let scope = read.scope(p, target)?;
                planning_generation = Some(scope.planning_version());
                let mut value = planning::factory_value(p, f, scope, page, &mut report)?;
                read.add_effective(&mut value, p, target, &mut report, page)?;
                value
            }
        };
        read.add_notices(&mut value, &mut report);
        if let Some(guard) = guard {
            value["edit_guard"] = serde_json::json!(guard);
        } else if let Some(history) = &read.history {
            value["history"] = serde_json::json!(history);
            value["history_cursor"] = serde_json::json!(DocumentCursor {
                session: read.workspace.wire_session(),
                revision,
            });
        }
        // 工厂层：附上该工厂的**异步自动规划**状态（如果有），供 `auto_plan` 的
        // 调用方轮询。这是「稍后查这个 project + factory」的落点：状态与结果都由
        // 那次规划自己写入，不用猜、也不会与当前文档的 recompute 混淆。
        if let (Some(p), Some(f)) = (project, factory) {
            let status = host.state().auto_plan_status(p, f);
            if let Some(status) = status
                && (guard.as_ref().is_some_and(|g| g.session == status.session)
                    || matches!(status.state, AutoPlanState::Done(_)))
            {
                let mut auto_plan = match &status.state {
                    AutoPlanState::Running(_) => serde_json::json!({ "status": "running" }),
                    AutoPlanState::Failed(error) => {
                        let mut value =
                            serde_json::json!({ "status": "failed", "error": error.message });
                        value["diagnostic"] = report.plan_failure(error, page);
                        value
                    }
                    AutoPlanState::Done(result) => {
                        let revision = result.revision;
                        let current = guard.as_ref().is_some_and(|g| {
                            status.session == g.session
                                && revision <= g.revision
                                && result.report.context_generation == Some(g.context_generation)
                                && planning_generation.is_some_and(|last| last <= revision)
                        });
                        let mut value = serde_json::json!({
                            "status": "done",
                            "current": current,
                            "revision": revision,
                        });
                        value["result"] =
                            report
                                .factory_solve(result, page, "auto_plan")
                                .map_err(|error| {
                                    McpError::internal_error(
                                        format!("自动规划结果序列化失败 {error}"),
                                        None,
                                    )
                                })?;
                        value
                    }
                };
                if !matches!(status.state, AutoPlanState::Running(_)) {
                    auto_plan["changed"] = serde_json::json!(status.changed);
                    if !status.diagnostics.is_empty() {
                        auto_plan["diagnostics"] = serde_json::json!(status.diagnostics);
                    }
                }
                if let Some(object) = value.as_object_mut() {
                    object.insert("auto_plan".to_string(), auto_plan);
                }
            }
        }
        Ok(CallToolResult::structured(
            report.finish_read(value, solve, revision, page)?,
        ))
    }

    /// 一站式入口：建项目/工厂 + 配好目标/星球/品质/插件/插件塔/外部输入，然后
    /// **立刻返回**并异步跑自动规划。
    ///
    /// 群里的实测反馈：每次手拼 `dispatch` 序列既费人又费 AI（而且容易漏配严格
    /// 供给）。这个入口把那条序列固定下来，并把「跑得久」的规划甩到后台。
    #[tool(
        description = "**权威一站式入口**：一条调用建好项目 + 工厂，配好目标 / 星球 / \
        主品质 / 插件 / 插件塔 / 外部输入，然后**异步**开跑自动规划并**立刻返回**。  \
        规划工厂请用这个入口，**不要**一个个配方手工往里加——规划器的强项是从目标\
        反推整条链，手工拼装既费力又容易漏配严格供给。  \
        必填 `targets` = [{ item, quality?, temperature?, amount }]：`item` 可给原型 id\
        （`iron-plate` / `steam`）或本地化名（`铁板` / `蒸汽`），分隔符不敏感。**物品和\
        流体都接受**：流体目标用 `temperature: [下限, 上限]` 指定闭温区，支持小数。\
        省略时取原型默认温度至最高温度的完整闭区间。\
        `[500,500]` 只要 500°C 的蒸汽。拼错、或给了不存在的类型会被拒绝并附候选（拿不准先用 `localized_names`\
        查）；物品给 `temperature`、流体给 `quality` 会**显式报错**，不静默忽略。  \
        **所有手写名字都在建任何东西之前按当前上下文校验**（`item`、`modules.exclude`、\
        `beacons[].beacon`、`beacons[].modules[].module`、`external_inputs[].flow`）：\
        错一个就整个调用失败并给候选，**一个对象都不建**——一个「悄悄什么也没做」\
        （或把垃圾写进文档）的名字比报错危险得多。  \
        可选：`planet`、`major_quality`、`modules` = {best, quality, exclude[]}、\
        `beacons` = [{beacon:{id,quality}, count?, share?, modules:[{module,count?}]}]、\
        `external_inputs` = [{flow, penalty?}]（**缺原料就在这里声明外部输入**——\
        自动规划**永远**严格供给，没有开关）、`project_name`、`factory_name`、\
        `context_id`、`request_id`（幂等重试）。  \
        返回新建的 `project`/`factory` id、`{\"auto_plan\": {\"status\": \"running\"}}`\
        与 `poll` 提示；稍后用 `get_planning_state` 带该 project + factory 读\
        `auto_plan.status`（`running`/`done`/`failed`），done 时还要检查 diagnostics 中的保存错误。  \
        所有流量都是「每秒」。"
    )]
    async fn auto_plan(
        &self,
        Parameters(params): Parameters<AutoPlanParams>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        if params.targets.is_empty() {
            return Err(McpError::invalid_params(
                "targets 至少给一个目标".to_string(),
                None,
            ));
        }
        let request =
            match Write::begin(&host, RequestKind::AutoPlan, params.request_id.as_deref()).await? {
                Admission::Replay(result) => return Ok(result),
                Admission::Start(request) => request,
            };
        // A disabled capability must not leave an empty project or job.
        metatorio_runtime::solve::planning::check_available(
            &host
                .state()
                .games()
                .map_err(|e| McpError::invalid_params(e, None))?,
        )
        .map_err(|e| McpError::invalid_params(e, None))?;
        // 1) 目标名 → 流：用当前/指定的上下文目录索引解析（只接受精确命中的**物品或
        //    流体**原型）。流体目标默认取原型 [default, max] 内的整数，所以这里
        //    还要拿到原型库。
        let state = host.state();
        let context_id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|error| McpError::invalid_params(error, None))?;
        ensure_context_loaded_offlock(state, &context_id)
            .await
            .map_err(|error| McpError::invalid_params(format!("读取原型库失败: {error}"), None))?;
        let task = with_runtime(state, |runtime| {
            runtime
                .new_project_task(&context_id)
                .map_err(|e| e.to_string())
        })
        .map_err(|error| McpError::invalid_params(error, None))?;
        let store = task.store();
        let index = catalog_for_store(state, &context_id, store.clone())
            .await
            .map_err(|error| McpError::invalid_params(format!("读取目录失败: {error}"), None))?;
        let targets = resolve_auto_plan_targets(&index, Some(store.as_ref()), &params.targets)
            .map_err(|error| McpError::invalid_params(error, None))?;
        // 手写名字（插件/插件塔/外部输入）全部先过一遍：不通过就一个对象都不建。
        validate_auto_plan_names(&index, &params)
            .map_err(|error| McpError::invalid_params(error, None))?;

        // Only stage the draft on a worker. If the caller drops this future
        // at the await, nobody can publish the abandoned draft.
        let (prepared, params, targets) = tokio::task::spawn_blocking(move || {
            let prepared = task.build(
                params
                    .project_name
                    .clone()
                    .unwrap_or_else(|| "自动规划".into()),
                params
                    .factory_name
                    .clone()
                    .unwrap_or_else(|| "主工厂".into()),
                |p, f| auto_plan_body_messages(&params, p, f, &targets),
            );
            (prepared, params, targets)
        })
        .await
        .map_err(|error| McpError::internal_error(format!("准备自动规划失败: {error}"), None))?;
        let prepared = prepared.map_err(|error| {
            McpError::invalid_params(format!("auto_plan 配置失败: {error}"), None)
        })?;

        // No suspension point between publication, scheduling and completion
        // of the idempotency claim. No public rollback edits.
        let (published, guard) = with_runtime(state, |runtime| {
            writes::require_workspace(request.workspace, runtime).map_err(|e| e.to_string())?;
            metatorio_runtime::solve::planning::check_available(runtime.games())?;
            let receipt = prepared.publish(runtime).map_err(|e| e.to_string())?;
            let guard = runtime
                .edit_guard(receipt.created.projects[0])
                .map_err(|e| e.to_string())?;
            Ok((receipt, guard))
        })
        .map_err(|error| McpError::invalid_params(error, None))?;
        let project = guard.project;
        let factory = published.created.factories[0];
        let created_targets = published.created.targets;
        let created_inputs = published.created.external_inputs;
        let status = "running";
        spawn_auto_plan(host.clone(), factory, guard);
        host.emit("document-changed", serde_json::json!(published.revision));
        let modules_best = params.modules.as_ref().is_some_and(|modules| modules.best);
        let modules_excluded = params
            .modules
            .as_ref()
            .map(|modules| modules.exclude.len())
            .unwrap_or(0);
        // 轮询提示要跟着**本次启动实际启用的工具**走：如果 get_planning_state 被
        // `--mcp-tools` 关掉了，还让 agent 去调它就是把它指向一个不存在的工具。
        let poll = if self.tools.get("get_planning_state").is_some() {
            serde_json::json!({
                "tool": "get_planning_state",
                "arguments": { "project": project.0, "factory": factory.0 },
                "hint": "规划在后台跑：稍后（普通上下文 2~5s 起，py 这类大上下文要几分钟）\
                用 get_planning_state 查这个 project + factory，读 auto_plan.status\
                （running/done/failed）；done 时求解结果在 auto_plan.result 里（已分页）。",
            })
        } else {
            serde_json::json!({
                "tool": null,
                "arguments": { "project": project.0, "factory": factory.0 },
                "hint": "规划在后台跑，但本次启动**没有启用 get_planning_state**：\
                auto_plan 自己的状态与结果没有查询入口。要读的话请重启并把它加进 \
                --mcp-tools（或留空启用全部），或改用 dispatch 自己触发一次求解。",
            })
        };
        let payload = serde_json::json!({
            "project": project.0,
            "factory": factory.0,
            "created": {
                "project": project.0,
                "factory": factory.0,
                "targets": created_targets,
                "external_inputs": created_inputs,
            },
            "applied": {
                "planet": params.planet,
                "major_quality": params.major_quality,
                "context_id": params.context_id,
                // 目标是**流**（物品或带温度的流体），原样回显 `DualVar`：
                // `{"Item":{"id":..,"quality":..}}` 或 `{"Fluid":{"name":..,"temperature":[lo,hi]}}`。
                "targets": targets.iter().map(|(flow, amount)| serde_json::json!({
                    "flow": flow,
                    "amount": amount,
                })).collect::<Vec<_>>(),
                "external_inputs": created_inputs.len(),
                "modules_best": modules_best,
                "modules_excluded": modules_excluded,
                "beacons": params.beacons.len(),
            },
            "auto_plan": { "status": status },
            "poll": poll,
        });
        Ok(request.finish(payload, true, false))
    }

    #[tool(
        description = "只读分析普通或宇宙工厂。query=recipe-loss 计算当前目标的影子价格、检验数和亏模度，用 recipe-quotes 且 candidates=false 以当前影子价格试算新增候选。recipe-loss 且 candidates=true 重算候选最优解。两种候选报价均按物理顺序分页，等效配置可能共用求解变量，用量只归入实际选中的配置。用相同 run_id 和 resume_quotes=true 在同一组影子价格下翻页或按 recipe 原型 ID 子串筛选，完成后调用 cancel_analysis。也可用 frontier 请求两项最小化指标。轴和预算可嵌入 linear 版本 1 指标，宇宙工厂每项需指定地点。candidates=true 展开自动规划候选并严格供给。流量为每秒，功率用 MW。前沿点索引从 0 起，指定 point 看明细。"
    )]
    async fn analyze_factory(
        &self,
        Parameters(params): Parameters<AnalysisParams>,
    ) -> Result<CallToolResult, McpError> {
        let page = params.page.resolve();
        let id = analysis_job(&params.run_id)?;
        let mut report = if crate::app::PriceMode::for_request(&params.request).is_some() {
            crate::app::read_quotes(
                &self.host,
                id.clone(),
                crate::app::QuoteRead::Tool {
                    request: params.request,
                    resume: params.resume_quotes.unwrap_or(page.offset != 0),
                },
                page.offset,
                Some(page.limit),
                params.recipe.clone(),
            )
            .await
        } else {
            if params.resume_quotes.is_some() {
                return Err(McpError::invalid_params(
                    "只有新增试算和候选重算的配方报价可以续读",
                    None,
                ));
            }
            crate::app::analyze_factory(&self.host, id.clone(), params.request).await
        }
        .map_err(|e| McpError::invalid_params(e, None))?;
        use metatorio_runtime::analysis::AnalysisResult;
        let mut pages = PageReport::default();
        match &mut report.result {
            AnalysisResult::RecipeLoss(prices) => {
                if let Some(window) = prices.quote_window {
                    pages.record("recipes", window.total, prices.recipes.len());
                } else {
                    if let Some(recipe) = params.recipe {
                        prices.recipes.retain(|r| r.recipe.id.contains(&recipe));
                    }
                    pages.trim(&mut prices.recipes, "recipes", page);
                }
                pages.trim(&mut prices.prices, "prices", page);
                pages.trim(&mut prices.target_prices, "target_prices", page);
                pages.trim(&mut prices.budgets, "budgets", page);
            }
            AnalysisResult::Frontier(f) => {
                if params.point.is_some_and(|i| i >= f.points.len()) {
                    let _ = crate::app::cancel_analysis(self.host.state(), &id);
                    return Err(McpError::invalid_params("折点索引超出范围", None));
                }
                for (index, point) in f.points.iter_mut().enumerate() {
                    if params.point == Some(index) {
                        pages.trim_point(point, page);
                    } else {
                        point.mechanics.clear();
                        point.supplies.clear();
                        point.binding.clear();
                        point.limits.clear();
                        point.inspections.clear();
                    }
                }
            }
        }
        Ok(CallToolResult::structured(serde_json::json!({
            "run_id":params.run_id, "report":report, "detail_index":params.point, "page":pages.value(page),
        })))
    }

    #[tool(
        description = "用 analyze_factory 返回的 run_id 与从 0 起的 index 分页查看前沿折点，不重算也不修改工厂。"
    )]
    async fn inspect_frontier(
        &self,
        Parameters(params): Parameters<FrontierInspection>,
    ) -> Result<CallToolResult, McpError> {
        let page = params.page.resolve();
        let mut point = crate::app::inspect_frontier(
            self.host.state(),
            &analysis_job(&params.run_id)?,
            params.index,
        )
        .map_err(|e| McpError::invalid_params(e, None))?;
        let mut pages = PageReport::default();
        pages.trim_point(&mut point, page);
        Ok(CallToolResult::structured(serde_json::json!({
            "run_id": params.run_id, "index": params.index, "point": point, "page": pages.value(page),
        })))
    }

    #[tool(
        description = "明确确认后才应用一次已有的前沿预览。传入 analyze_factory 的 run_id 和从 0 起的 index。会修改工厂并重解，可以一次撤销。"
    )]
    async fn apply_frontier(
        &self,
        Parameters(params): Parameters<FrontierSelection>,
    ) -> Result<CallToolResult, McpError> {
        let result = crate::app::apply_frontier(
            &self.host,
            &analysis_job(&params.run_id)?,
            params.index,
            None,
        )
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(serde_json::json!({
            "revision":result.revision,"changed":result.changed,"history":result.history
        })))
    }
}

impl GameTools for MetatorioMcp {
    fn game_host(&self) -> &metatorio_games::host::DocumentHost {
        self.host.state().documents()
    }
}

#[tool_router(router = activity_tools)]
impl MetatorioMcp {
    #[tool(
        description = "列出已安装的独立活动模型加载器。仅指定 loader 时返回该加载器的样例原文（如有）。"
    )]
    async fn activity_loaders(
        &self,
        Parameters(params): Parameters<activities::List>,
    ) -> Result<CallToolResult, McpError> {
        activities::list(self.host.state(), params)
    }

    #[tool(
        description = "读取独立活动模型的参数，或批量修改后返回新 JSON 字符串和预览。用 activity_loaders 查 loader。不读路径，不改工程。"
    )]
    async fn configure_activity(
        &self,
        Parameters(params): Parameters<activities::Configure>,
    ) -> Result<CallToolResult, McpError> {
        activities::configure(self.host.state(), params).await
    }

    #[tool(
        description = "用已安装的 loader 预览或求解独立 JSON 文档。先用 preview 核对单位和假设，接受近似后才可设 allow_approximate=true。行和活动独立分页，单列系数完整，不改工程。"
    )]
    async fn evaluate_activity_catalog(
        &self,
        Parameters(params): Parameters<activities::Evaluate>,
    ) -> Result<CallToolResult, McpError> {
        activities::evaluate(self.host.state(), params).await
    }

    #[tool(
        description = "将原生文档与全部活动候选打包为可离线复算的工程文本。必须传之前预览的 expected_revision。不会保存到磁盘或记录近似授权。"
    )]
    async fn pack_activity_project(
        &self,
        Parameters(params): Parameters<activities::Pack>,
    ) -> Result<CallToolResult, McpError> {
        activities::pack(self.host.state(), params).await
    }

    #[tool(
        description = "检查生产模型工程文本并取回原文 source 与冻结模型 catalog。不执行原生加载器。恢复原生编辑前需 state=matching，再用 revision 验证预览。"
    )]
    async fn inspect_activity_project(
        &self,
        Parameters(params): Parameters<activities::Inspect>,
    ) -> Result<CallToolResult, McpError> {
        activities::inspect(self.host.state(), params).await
    }
}

// Exchange is a live factory calculation, even though it accepts an
// independent catalog as one of its inputs.
#[tool_router(router = context_tools)]
impl MetatorioMcp {
    #[tool(
        description = "联合试算严格供给的普通工厂与外部模型。仅使用已启用机制和外部完整有限目录，不写回。先用 evaluate_activity_catalog 预览假设，关联 item/s 或 W 的单向零平衡行。总成本含工厂外供和预算罚值。"
    )]
    async fn analyze_exchange(
        &self,
        Parameters(params): Parameters<activities::Exchange>,
    ) -> Result<CallToolResult, McpError> {
        activities::exchange(self.host.state(), params).await
    }

    #[tool(
        description = "从游戏采集 JSON 原文或已登记的可重放副本读取升级选项，试改字段。只使用宿主已安装的编译器。返回限制和整套规则的 rules_revision，未通过时不产生版本号。"
    )]
    async fn preview_profile(
        &self,
        Parameters(params): Parameters<profiles::Preview>,
    ) -> Result<CallToolResult, McpError> {
        profiles::preview(&self.host, params).await
    }

    #[tool(
        description = "用 preview_profile 相同的输入和 rules_revision 生成独立的游戏数据副本。不会切换项目或全局上下文。"
    )]
    async fn publish_profile(
        &self,
        Parameters(params): Parameters<profiles::Publish>,
    ) -> Result<CallToolResult, McpError> {
        profiles::publish(&self.host, params).await
    }

    #[tool(
        description = "列出游戏数据上下文、来源、升级规则摘要和激活状态。用 preview_profile 试改升级。只为单个项目切换时，用 dispatch 传 {scope: project, action: {project: id, action: {set-context: {context: context_id}}}} 和读取时的 expected。"
    )]
    async fn list_contexts(&self) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        let list = tokio::task::spawn_blocking(move || {
            let state = host.state();
            context_list(state)
        })
        .await
        .map_err(|error| {
            McpError::internal_error(format!("list_contexts join 失败: {error}"), None)
        })?;
        let value = serde_json::to_value(&list).map_err(|error| {
            McpError::internal_error(format!("list_contexts 序列化失败: {error}"), None)
        })?;
        Ok(CallToolResult::structured(value))
    }

    #[tool(
        description = "按 kind 和 name 查看一个原型的属性与计算依据。可用 game_capabilities 选择已安装的 browse 实现。"
    )]
    async fn prototype_detail(
        &self,
        Parameters(params): Parameters<InspectPrototype>,
    ) -> Result<CallToolResult, McpError> {
        let host = self.host.clone();
        let id = resolve_context_id(host.state(), params.context_id.as_deref())
            .map_err(|e| McpError::invalid_params(e, None))?;
        let detail = tokio::task::spawn_blocking(move || {
            prototype_detail(
                host.state(),
                id,
                params.kind,
                params.name,
                params.provider.as_deref(),
            )
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(
            serde_json::json!({"detail": detail}),
        ))
    }

    #[tool(
        description = "按原型目录查看某个流的供应和消耗建议，支持分页。可用 game_capabilities 选择 recommend 实现。目录命中不保证当前工厂能生产。"
    )]
    async fn suggest(
        &self,
        Parameters(params): Parameters<SuggestFlow>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.host.state();
        let id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|e| McpError::invalid_params(e, None))?;
        let rows = suggest(state, &id, params.flow, params.provider.as_deref())
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
        let page = params.page.resolve();
        let (entries, _) = page.slice(&rows);
        let mut report = PageReport::default();
        report.record("suggestions", rows.len(), entries.len());
        Ok(CallToolResult::structured(serde_json::json!({
            "context_id":id,"suggestions":entries,"page":report.value(page)
        })))
    }

    /// 领域词表：某个游戏上下文里有哪些原型（物品/流体/配方/科技/机器/…）。
    ///
    /// 消除 agent 的「盲猜字符串」：dispatch 里的 recipe/machine/item/fluid 名字
    /// 必须真实存在（校验会拒绝不存在的名字），这里给出合法取值。
    #[tool(
        description = "列出某个游戏上下文里的原型（领域词表）：物品 / 流体 / 配方 / \
        科技 / 机器 / 资源 / 品质…… 每条含 name、localized_name、group/subgroup、\
        categories、燃料信息与插件槽。省略 `context_id` = 当前激活上下文。  \
        `kind=process` 单独列出生产方式，含设备、材料和已注册的参数组合。用 entries[].process 原键作为 select 的 value，勿拆装参数。  \
        用 `kind`（精确）与/或 `name_contains`（名字或本地化名的大小写不敏感子串，\
        忽略 `-`/`_`/空格）收窄。  \
        **返回始终有界**：`entries` 按 `limit`（默认 50、上限 1000）+ `offset` 翻页；\
        `total` 是该上下文的全部条数，`matched` 是分页前的命中数，`page.truncated` \
        说明是否被截断（被截断时另有 `entries_hint` 说明怎么收窄）。  \
        要「id → 本地化名」或「群里说的名字 → id」请优先用 `localized_names`：它带\
        排序（精确命中优先）且一次能解析多个名字。"
    )]
    async fn list_prototypes(
        &self,
        Parameters(params): Parameters<ListPrototypesParams>,
    ) -> Result<CallToolResult, McpError> {
        let kind = params.kind;
        let needle = params.name_contains;
        let page = params.page.resolve();
        let state = self.host.state();
        // 只是读一次 runtime 里的激活上下文 id（短锁），无需阻塞线程。
        let context_id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|error| McpError::invalid_params(error, None))?;
        let index = catalog_index_for(state, &context_id)
            .await
            .map_err(|error| {
                McpError::invalid_params(format!("list_prototypes 执行失败: {error}"), None)
            })?;
        if kind
            .as_deref()
            .is_some_and(|name| name.trim().eq_ignore_ascii_case("process"))
        {
            return Ok(prototype_page(
                &index,
                index.processes.len(),
                filter_processes(&index, needle.as_deref()),
                page,
            ));
        }
        let matched = filter_index_entries(&index.entries, kind.as_deref(), needle.as_deref());
        Ok(prototype_page(&index, index.entries.len(), matched, page))
    }

    /// 名字 ↔ 本地化名互查：把求解结果里的 id 换成人话，或把群友口述的名字换成 id。
    #[tool(description = "原型名 ↔ 本地化名互查。`queries` 里可以给原始原型 id\
        （如 `iron-gear-wheel`），也可以给玩家口中的本地化名（如 `铁齿轮`）；每个查询\
        先精确匹配（先 id、再本地化名），然后按前缀/子串模糊匹配，每条命中都带\
        `matched_by`，以便区分「精确命中」与「差不多」。  \
        匹配时**忽略分隔符**：`processing unit`、`processing_unit`、`PROCESSING-UNIT` \
        都能命中 `processing-unit`（返回的 `name` 始终是真实 id）。  \
        用途：把求解结果按玩家的语言汇报（而不是甩 raw id）；把群里提到的物品名换成\
        `dispatch` 需要的 id。  \
        精确与模糊都为空时，`typo` 桶给**错拼候选**（查询 3 个字符以上，或非 ASCII\
        查询 2 个字符——两个字的中文名就是一个完整的词），每条带编辑 `distance`\
        （相邻换位算 1 步）。`typo_suggestion` 是**高置信度建议**，只在「最佳距离上\
        名字唯一」时非空（同名跨多个原型组不算歧义——从 `typo` 里挑你要的 `kind`）；\
        它是 null 说明有几个名字同样接近（`processing-unit-2` 与 `-3`）或都不够近——\
        **去问人，不要猜**：一个错的 id 能顺利通过校验，然后悄悄算出一份错的计划。  \
        上下文没有语言 dump 时 `localized_name` 为空（那就退回 `list_prototypes`）。\
        一次查询的 `exact` 可能有多条：同一个名字可能同时是物品 / 配方 / 科技 / 实体，\
        用 `kind` 收窄。  \
        每个查询的各桶按 `limit_per_query`（默认 8、最多 50）截断，且每次调用最多接受\
        50 个查询，因此返回始终有界。")]
    async fn localized_names(
        &self,
        Parameters(params): Parameters<LocalizedNamesParams>,
    ) -> Result<CallToolResult, McpError> {
        // 每个查询的输出已经按 limit_per_query 限制；这里再限制一次「一次问多少
        // 个名字」，避免批量调用本身变成上下文炸弹（超过就显式报错，不静默丢）。
        const MAX_QUERIES: usize = 50;
        if params.queries.is_empty() {
            return Err(McpError::invalid_params(
                "queries 不能为空".to_string(),
                None,
            ));
        }
        if params.queries.len() > MAX_QUERIES {
            return Err(McpError::invalid_params(
                format!(
                    "一次最多解析 {MAX_QUERIES} 个名字（收到 {}），请分批调用",
                    params.queries.len()
                ),
                None,
            ));
        }
        let state = self.host.state();
        let context_id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|error| McpError::invalid_params(error, None))?;
        let index = catalog_index_for(state, &context_id)
            .await
            .map_err(|error| {
                McpError::invalid_params(format!("localized_names 执行失败: {error}"), None)
            })?;
        // kind 过滤只做一次（整个查询共用同一份索引子集）。
        let entries = filter_index_entries(&index.entries, params.kind.as_deref(), None);
        let limit = params.limit_per_query.unwrap_or(8).clamp(1, 50);
        let resolve = name_resolver(entries.iter().copied(), limit);
        let results: Vec<serde_json::Value> = params
            .queries
            .iter()
            .map(|query| {
                let resolved = resolve(query);
                serde_json::json!({
                    "query": query,
                    // 精确 + 模糊命中的总数（模糊部分在截断前计数；typo 单独统计）。
                    "matched": resolved.exact.len() + resolved.partial_matched,
                    // 模糊结果被 limit 截断时置 true：要更全就调大 limit_per_query，
                    // 或用 `list_prototypes` 的 name_contains 自己筛。
                    "partial_truncated": resolved.partial_matched > resolved.partial.len(),
                    "exact": resolved.exact,
                    "partial": resolved.partial,
                    // 错拼候选：只在精确与模糊都为空时才有内容。typo_suggestion 是
                    // 「高置信度结果」——只有最佳距离上**名字唯一**时才非空（同名跨
                    // item/recipe 不算歧义）；为 null 说明有几个同样接近的名字
                    // （processing-unit-2 与 -3）或都没凑到，需要问人。
                    "typo": resolved.typo,
                    "typo_matched": resolved.typo_matched,
                    "typo_best_distance": resolved.typo_best_distance,
                    "typo_best_name_count": resolved.typo_best_name_count,
                    "typo_suggestion": resolved.typo_suggestion,
                })
            })
            .collect();
        Ok(CallToolResult::structured(serde_json::json!({
            "context_id": context_id,
            "kind": params.kind,
            "results": results,
        })))
    }
}

impl MetatorioMcp {
    /// Cache only the declarations. No host or configuration is captured.
    fn independent_tools() -> &'static ToolRouter<Self> {
        static ROUTES: std::sync::OnceLock<ToolRouter<MetatorioMcp>> = std::sync::OnceLock::new();
        ROUTES.get_or_init(|| Self::game_tools() + Self::activity_tools())
    }

    fn base_tool_router() -> &'static ToolRouter<Self> {
        static ROUTES: std::sync::OnceLock<ToolRouter<MetatorioMcp>> = std::sync::OnceLock::new();
        ROUTES.get_or_init(|| {
            Self::independent_tools().clone() + Self::project_tools() + Self::context_tools()
        })
    }

    fn configured(host: Arc<dyn Host>, requested: &[String]) -> Result<Self, String> {
        let workspace = host.state().has_workspace();
        let mut tools = if workspace {
            Self::base_tool_router().clone()
        } else if host.state().has_activity_tools() {
            Self::independent_tools().clone()
        } else {
            Self::game_tools()
        };
        let names = resolve_tools(requested)?;
        if workspace {
            // A broken installation still supports manual edits. Hide just the
            // unavailable commands on this server's clone, including from call_tool.
            let games = host.state().games();
            let mut require =
                |tool: fn() -> rmcp::model::Tool,
                 check: fn(&metatorio_games::Games) -> Result<(), String>| {
                    if let Err(error) = games.as_ref().map_err(Clone::clone).and_then(check) {
                        let name = tool().name;
                        if names.iter().any(|n| n == name.as_ref()) {
                            return Err(format!("工具 {name} 不可用：{error}"));
                        }
                        tools.disable_route(name);
                    }
                    Ok(())
                };
            // These commands accept a provider ID. A default is optional.
            require(Self::suggest_tool_attr, |g| {
                g.alternatives::<metatorio_runtime::suggestion::Recommendations>()
                    .map(drop)
            })?;
            require(Self::prototype_detail_tool_attr, |g| {
                g.alternatives::<metatorio_runtime::factorio::browse::Browser>()
                    .map(drop)
            })?;
            require(Self::analyze_factory_clusters_tool_attr, |g| {
                g.alternatives::<metatorio_runtime::factorio::network::Network>()
                    .map(drop)
            })?;
            // A workspace planning job always uses the configured default.
            require(
                Self::auto_plan_tool_attr,
                metatorio_runtime::solve::planning::check_available,
            )?;
        }
        if !names.is_empty() {
            if let Some(name) = names.iter().find(|n| tools.get(n).is_none()) {
                if Self::independent_tools().has_route(name) {
                    return Err(format!("工具 {name} 需要安装活动目录加载器"));
                }
                return Err(format!("工具 {name} 需要挂载 Factorio 编辑工作区"));
            }
            for tool in tools.list_all() {
                if !names.iter().any(|name| name == tool.name.as_ref()) {
                    tools.disable_route(tool.name);
                }
            }
        }
        Ok(Self {
            host,
            tools: Arc::new(tools),
        })
    }

    #[cfg(test)]
    fn for_tests(host: Arc<dyn Host>) -> Self {
        Self::configured(host, &[]).unwrap()
    }
}

/// 全部工具名（用于 `--mcp-tools` 的校验与报错提示）。名字来自宏生成的路由，
/// 因此**不可能**与真实工具面漂移：加一个 `#[tool]` 方法，这里自动跟着变。
pub fn all_tool_names() -> Vec<String> {
    MetatorioMcp::base_tool_router()
        .list_all()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect()
}

/// Validate explicit selections for a native documents-only desktop app.
pub fn resolve_game_tools(requested: &[String]) -> Result<Vec<String>, String> {
    let available = MetatorioMcp::game_tools();
    let selected = resolve_tools(requested)?;
    if let Some(name) = selected.iter().find(|name| !available.has_route(name)) {
        return Err(format!("--games 模式下无法调用工具 {name}"));
    }
    Ok(selected)
}

/// 解析 `--mcp-tools`：空（或只给 `all`）= 全部启用；否则给出要启用的子集。
///
/// 名字写错**直接报错并列出合法名字**，不退化成「静默全开」或「静默少开一个」——
/// 后两者都会让调用方以为某个工具在，实际却不在。
pub fn resolve_tools(requested: &[String]) -> Result<Vec<String>, String> {
    let mut wanted: Vec<String> = Vec::new();
    let mut all = false;
    for name in requested {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if name.eq_ignore_ascii_case("all") {
            all = true;
            continue;
        }
        if !wanted.iter().any(|existing| existing == name) {
            wanted.push(name.to_string());
        }
    }
    // Keep the full Factorio dispatch schema out of standalone processes.
    let unknown: Vec<&String> = wanted
        .iter()
        .filter(|name| {
            !MetatorioMcp::independent_tools().has_route(name)
                && !MetatorioMcp::base_tool_router().has_route(name)
        })
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "--mcp-tools 里有不存在的工具：{}。可用工具：{}（或写 `all` / 留空表示全部）",
            unknown
                .iter()
                .map(|name| name.as_str())
                .collect::<Vec<_>>()
                .join("、"),
            all_tool_names().join("、")
        ));
    }
    Ok(if all { Vec::new() } else { wanted })
}

/// 列表、查询和执行都使用本服务器的路由。只让工作区工具等待目录就绪。
#[tool_handler(router = self.tools)]
impl ServerHandler for MetatorioMcp {
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        if self.tools.has_route(&request.name)
            && !Self::independent_tools().has_route(&request.name)
        {
            self.host.state().wait_for_startup().await;
        }
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        self.tools.call(call).await
    }
}

/// `dispatch` 工具的实际逻辑：与具体 Tauri runtime 解耦，便于用 mock host 测试。
///
/// `request_id` 为幂等键：重复的 id 不重新应用消息，直接回放上次的载荷。
/// `page` 决定返回里 `solve` 的 mechanics/flows 上限（求解可能产出几百条，
/// 实测 py 上一次自动规划就有 757 条机制）。
async fn dispatch_message(
    host: &Arc<dyn Host>,
    message: AppMessage,
    expected: Option<DispatchGuard>,
    request_id: Option<String>,
    page: Page,
) -> Result<CallToolResult, McpError> {
    let request = match Write::begin(host, RequestKind::Dispatch, request_id.as_deref()).await? {
        Admission::Replay(result) => return Ok(result),
        Admission::Start(request) => request,
    };
    prepare_edit_context(host.state(), &message)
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
    host: Arc<dyn Host>,
    message: AppMessage,
    expected: Option<DispatchGuard>,
    request: Write,
    page: Page,
) -> Result<CallToolResult, McpError> {
    let reduce_app = host.clone();
    let workspace = request.workspace;
    let edit_error = |error: metatorio_runtime::Diagnostic| {
        McpError::invalid_params(
            format!("dispatch 执行失败: {error}"),
            serde_json::to_value(&error).ok(),
        )
    };
    let (pending, expected) = tokio::task::spawn_blocking(move || {
        let state = reduce_app.state();
        let mut runtime = state.runtime.lock()?;
        writes::require_workspace(workspace, &runtime)?;
        crate::app::commit_dispatch(&mut runtime, expected, message)
    })
    .await
    .map_err(|error| McpError::internal_error(format!("dispatch join 失败: {error}"), None))?
    .map_err(edit_error)?;
    let mut outcome = pending.finish(host.state()).await.map_err(edit_error)?;
    let crate::app::CommandResults {
        solve,
        universe_solve,
        mut errors,
        mut diagnostics,
        ..
    } = run_dispatch_commands(&host, &mut outcome, expected.as_ref())
        .await
        .map_err(edit_error)?;
    let mut report = PageReport::default();
    // Losing a response after commit must not make a keyed edit retryable.
    let solve = solve.and_then(
        |result| match report.factory_solve(&result, page, "solve") {
            Ok(value) => Some(value),
            Err(error) => {
                let message = format!("求解结果序列化失败 {error}");
                diagnostics.push(metatorio_runtime::Diagnostic::new(
                    "solve-serialization",
                    message.clone(),
                ));
                errors.push(message);
                None
            }
        },
    );
    // Unlike get_planning_state, dispatch has always returned the full universe solution.
    let payload = serde_json::json!({
        "revision": outcome.revision,
        "changed": outcome.changed,
        "created": &outcome.created,
        "existing_external_input": outcome.existing_external_input,
        "history": &outcome.history,
        "scheduled_commands": &outcome.commands,
        "solve": solve,
        "universe_solve":universe_solve,
        "errors": errors, "diagnostics": diagnostics,
        "page": report.value(page),
    });
    Ok(request.finish(payload, outcome.changed, !errors.is_empty()))
}

// Do not publish a read guard for a mixture of two different snapshots.
fn verify_solve_read<T>(
    guard: &metatorio_runtime::EditGuard,
    workspace: metatorio_runtime::solve::WorkspaceId,
    (result, origin): (T, crate::app::SolveOrigin),
) -> Result<T, McpError> {
    if origin.workspace == workspace
        && origin.revision == guard.revision
        && origin.context_generation == Some(guard.context_generation)
    {
        return Ok(result);
    }
    Err(stale_read())
}

fn stale_read() -> McpError {
    McpError::invalid_params(
        "读取期间工程或游戏数据已更改，请重试 get_planning_state",
        Some(serde_json::json!({"code":"stale-read"})),
    )
}

fn verify_expansion_read(
    host: &Arc<dyn Host>,
    guard: &metatorio_runtime::EditGuard,
) -> Result<(), McpError> {
    let current = with_runtime(host.state(), |runtime| {
        runtime.edit_guard(guard.project).map_err(|e| e.to_string())
    })
    .map_err(|e| McpError::invalid_params(e, None))?;
    if current != *guard {
        return Err(stale_read());
    }
    Ok(())
}

// Keep the public defaults, but reject misspelled fields before creating a
// project. Shared game types also need a strict read at this command boundary.
metatorio_json::json_record! {
    /// 一个目标：**物品或流体**（原型 id 或本地化名）+ 可选品质 + 可选温度区间 + 每秒速率。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanTarget {
        /// 目标名：原型 id（`iron-plate` / `steam`）或本地化名（`铁板` / `蒸汽`）都行；
        /// 分隔符不敏感。**物品和流体都接受**。
        item: String,
        /// 品质（`normal` / `uncommon` / …）；省略 = `normal`。仅物品有意义。
        #[serde(default)]
        quality: Option<String>,
        /// 流体目标的温度闭区间 `[下限, 上限]`。端点可含小数，省略时取原型默认温度至最高温度。
        /// 显式区间属于流的身份，`[500, 500]` 只接受 500°C。
        #[serde(default)]
        temperature: Option<[metatorio_core::Temperature; 2]>,
        /// 目标速率（每秒，time_scale 只影响显示）。
        amount: f64,
    }
}

metatorio_json::json_record! {
    /// 插件策略。
    #[derive(Debug, Default, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanModules {
        /// 用「每类别 tier 最高的插件」填充枚举列表（需要 `quality`）。
        #[serde(default)]
        best: bool,
        /// `best` 使用的品质，省略时沿用新项目主品质。
        #[serde(default)]
        quality: Option<String>,
        /// 从枚举列表里剔除的插件（在 `best` 之后应用，例如排除效率 3）。
        #[serde(default, deserialize_with = "metatorio_json::reject_unknown")]
        exclude: Vec<IdWithQuality>,
    }
}

metatorio_json::json_record! {
    /// 插件塔方案（自动规划叠加的插件塔配置）。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanBeacon {
        /// 插件塔本体（id + 品质）。
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        beacon: IdWithQuality,
        /// 插件塔数量；省略 = 1。
        #[serde(default)]
        count: Option<usize>,
        /// 共享比例（平均一个塔覆盖几台机器）；省略 = 1.0。
        #[serde(default)]
        share: Option<f64>,
        /// 塔内插件（数量是「塔内插件数」，不是塔数量）。
        #[serde(default)]
        modules: Vec<AutoPlanBeaconModule>,
    }
}

metatorio_json::json_record! {
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanBeaconModule {
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        module: IdWithQuality,
        #[serde(default)]
        count: Option<usize>,
    }
}

metatorio_json::json_record! {
    /// 外部输入：手动指定原料来源（**这才是「放宽严格供给」的正确做法**——
    /// 自动规划总是严格供给，缺什么就在这里声明什么，而不是关掉严格供给）。
    #[derive(Debug, Clone, JsonSchema)]
    #[schemars(deny_unknown_fields)]
    struct AutoPlanExternalInput {
        /// 流（`{"Item":{"id":"iron-plate","quality":"normal"}}` / `{"Fluid":{…}}` / `"Electricity"`）。
        #[serde(deserialize_with = "metatorio_json::reject_unknown")]
        flow: DualVar,
        /// 惩罚系数；省略 = 1.0。
        #[serde(default)]
        penalty: Option<f64>,
    }
}

/// `auto_plan` 的参数：把群里 bot 实际用过的配置序列收敛成**一个入口**。
///
/// 一次调用内部依次执行：新建项目 → （可选绑定上下文）→ 新建工厂 →
/// 星球/主品质 → 目标（多个）→ 外部输入 → 插件策略 → 插件塔方案 → 触发自动规划。
/// 与逐条 `dispatch` 相比，人只需记一个工具、AI 只需一次调用。
#[derive(Debug, Clone, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AutoPlanParams {
    /// 目标列表（至少一个）。
    targets: Vec<AutoPlanTarget>,
    /// 项目名；省略 = “自动规划”。
    #[serde(default)]
    project_name: Option<String>,
    /// 工厂名；省略 = “主工厂”。
    #[serde(default)]
    factory_name: Option<String>,
    /// 星球（工厂设置，如 `nauvis` / `vulcanus`）；省略 = 保持新工厂默认（nauvis）。
    #[serde(default)]
    planet: Option<String>,
    /// 新项目的默认主品质，省略时为 `normal`。
    #[serde(default)]
    major_quality: Option<String>,
    /// 新项目默认的插件策略（最佳 / 剔除）。
    #[serde(default)]
    modules: Option<AutoPlanModules>,
    /// 新项目默认的枚举插件塔方案。
    #[serde(default)]
    beacons: Vec<AutoPlanBeacon>,
    /// 外部输入（手动指定原料来源）。
    #[serde(default)]
    external_inputs: Vec<AutoPlanExternalInput>,
    /// 绑定到某个游戏上下文 id；省略 = 当前激活上下文。
    #[serde(default)]
    context_id: Option<String>,
    /// 幂等键：同一个 id 的重复调用只应用一次，重试直接拿回上次载荷。
    #[serde(default)]
    request_id: Option<String>,
}

/// 组装 `auto_plan` 在「项目与工厂都已建好」之后要依次执行的消息序列
/// （纯函数：`project`/`factory` id 由工具按 `created` 回填后传入）。
///
/// **这里不建工厂**：工厂必须由工具先建，才能拿到 id 去组装工厂级消息；本函数若
/// 再发一条 `add-factory`，一个 `auto_plan` 调用就会给项目留下两个工厂（一个是
/// 刚配好的、一个是空模板）——实测踩到过：项目里凭空多出一个 12 机制的 `主工厂`。
///
/// 顺序有讲究：
/// 1. **星球/主品质在目标之前**：它们决定求解环境（太阳能系数、允许的品质档）；
/// 2. 目标 → 外部输入：先确定「要什么」，再声明「从哪来」；
/// 3. `best` 模块（整体替换枚举列表）**在剔除之前**，否则剔除会被覆盖；
/// 4. 配置插件塔。只有整份草稿发布成功后，才能用正式 ID 启动规划。
fn auto_plan_body_messages(
    params: &AutoPlanParams,
    project: ProjectId,
    factory: FactoryId,
    targets: &[(DualVar, f64)],
) -> Vec<AppMessage> {
    let mut messages = Vec::new();
    if let Some(planet) = &params.planet {
        messages.push(AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Context(FactoryContextAction::SetPlanet {
                planet: Some(planet.clone()),
            }),
        });
    }
    let defaults = |action| AppMessage::Settings {
        project,
        target: None,
        action,
    };
    if let Some(quality) = &params.major_quality {
        messages.push(defaults(SettingAction::replace::<fields::MajorQuality>(
            quality.clone(),
        )));
    }
    let mut table = |action| {
        messages.push(AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Table(action),
        });
    };
    if !targets.is_empty() {
        table(TableAction::Target(TargetAction::AddMany {
            targets: targets
                .iter()
                .map(|(flow, amount)| NewTarget {
                    flow: flow.clone(),
                    amount: *amount,
                })
                .collect(),
        }));
    }
    if !params.external_inputs.is_empty() {
        let prices = params
            .external_inputs
            .iter()
            .map(|input| ExternalPrice {
                flow: input.flow.clone(),
                penalty: input.penalty.unwrap_or(1.0),
            })
            .collect();
        table(TableAction::ExternalInput(ExternalInputAction::SetPrices {
            prices,
        }));
    }
    let planning = |action| defaults(SettingAction::Planning(action));
    if let Some(modules) = &params.modules {
        if modules.best {
            let quality = modules
                .quality
                .clone()
                .or_else(|| params.major_quality.clone())
                .unwrap_or_else(|| "normal".to_string());
            messages.push(planning(PlanningAction::UseBestModules { quality }));
        }
        for module in &modules.exclude {
            messages.push(planning(PlanningAction::RemoveEnumeratedModule {
                module: module.clone(),
            }));
        }
    }
    for (index, beacon) in params.beacons.iter().enumerate() {
        // 新项目的枚举插件塔列表从空开始，因此这里逐个 append，index 即序号。
        messages.push(planning(PlanningAction::AddEnumeratedBeacon));
        let plan = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![BeaconConfig {
                    beacon: beacon.beacon.clone(),
                    count: beacon.count.unwrap_or(1),
                    share: beacon.share.unwrap_or(1.0),
                    modules: beacon
                        .modules
                        .iter()
                        .map(|entry| (entry.module.clone(), entry.count.unwrap_or(1)))
                        .collect(),
                }],
            },
        };
        messages.push(planning(PlanningAction::SetEnumeratedBeacon {
            beacon: index,
            plan,
        }));
    }
    messages
}

/// 把目标里的名字解析成 `(DualVar, amount)`：**物品和流体都接受**（原型 id 或
/// 本地化名，分隔符不敏感），但**只接受精确命中的原型**——不猜：名字打错或指向配方时
/// 报错并附候选（含错拼候选），因为错误的名字能通过校验、却会让计划悄悄跑偏。
///
/// 为什么要支持流体：`auto_plan` 是「常规规划的权威入口」，而**产出指定温度的流体**
/// 恰恰是最需要自动规划的场景（也是求解器严格产出语义修好后第一个被验证的场景）。
/// 之前它只收物品，调用方只能退回 `dispatch` 手工拼 `TargetAction::add`——实测
/// 每次都先浪费两次 `auto_plan` 调用（"蒸汽是流体、不是物品"）。
///
/// 保留显式温度区间。省略时与桌面选择器共用原型温度范围，无法推断时在建项目前报错。
fn resolve_auto_plan_targets(
    index: &CatalogIndex,
    store: Option<&PrototypeStore>,
    targets: &[AutoPlanTarget],
) -> Result<Vec<(DualVar, f64)>, String> {
    let mut resolved = Vec::new();
    for target in targets {
        if !(target.amount.is_finite() && target.amount > 0.0) {
            return Err(format!(
                "目标「{}」的 amount 必须是正数（每秒速率）",
                target.item
            ));
        }
        let (name, kind) = require_index_entry_of(index, &["item", "fluid"], "目标", &target.item)?;
        let flow = if kind == "fluid" {
            if target.quality.is_some() {
                return Err(format!("目标「{}」是流体，不接受 quality", target.item));
            }
            let temperature = match target.temperature {
                Some(range) => range,
                None => {
                    let fluid = store
                        .and_then(|s| s.get(PrototypeGroup::Fluid, &name))
                        .and_then(|record| record.component::<FluidComponent>())
                        .ok_or_else(|| {
                            format!(
                                "无法读取流体「{name}」的原型，必须给 temperature: [下限, 上限]"
                            )
                        })?;
                    fluid_temperature_range(fluid).ok_or_else(|| {
                        format!("流体「{name}」的原型温度范围无效，无法推断 temperature")
                    })?
                }
            };
            if temperature[0] > temperature[1] {
                return Err(format!(
                    "目标「{}」的 temperature 下界 {} 大于上界 {}",
                    target.item, temperature[0], temperature[1]
                ));
            }
            let flow = DualVar::Fluid { name, temperature };
            if let Some(store) = store {
                metatorio_runtime::validate::require_flow(store, &flow)
                    .map_err(|err| err.to_string())?;
            }
            flow
        } else {
            if target.temperature.is_some() {
                return Err(format!("目标「{}」是物品，不接受 temperature", target.item));
            }
            let quality = target
                .quality
                .clone()
                .unwrap_or_else(|| "normal".to_string());
            DualVar::Item(IdWithQuality::new(name, quality))
        };
        resolved.push((flow, target.amount));
    }
    Ok(resolved)
}

/// 「近似候选」提示：把精确/模糊/错拼命中压成短标签，附在报错里。
fn name_candidates(outcome: &ResolvedQuery) -> Vec<String> {
    let mut hints: Vec<String> = outcome
        .exact
        .iter()
        .chain(outcome.partial.iter())
        .take(5)
        .map(|hit| format!("{} [{}]", hit.name, hit.kind))
        .collect();
    hints.extend(outcome.typo.iter().take(3).map(|hit| {
        format!(
            "{} [{}]（错拼? d={}）",
            hit.name,
            hit.kind,
            hit.distance.unwrap_or(0)
        )
    }));
    hints
}

/// 手写名字必须**精确命中** `kinds` 里的某一种原型，命中则返回规范原型名，否则报错
/// 并附候选（id / 本地化名 / 错拼都行，分隔符不敏感）。
///
/// 规划参数允许按本地化名查找。建表前统一校验，避免把写错的插件名当成
/// 已排除，或把外供报价发给错误的资源。最终编辑仍按对应目录复核。
fn require_index_entry(
    index: &CatalogIndex,
    kinds: &[&str],
    label: &str,
    name: &str,
) -> Result<String, String> {
    require_index_entry_of(index, kinds, label, name).map(|(name, _)| name)
}

/// 同上，但把命中的**原型种类**一起返回（调用方要按种类走不同分支时用）。
fn require_index_entry_of(
    index: &CatalogIndex,
    kinds: &[&str],
    label: &str,
    name: &str,
) -> Result<(String, String), String> {
    let outcome = resolve_index_entry(&index.entries, name, 8);
    if let Some(hit) = outcome
        .exact
        .iter()
        .find(|hit| kinds.contains(&hit.kind.as_str()))
    {
        return Ok((hit.name.clone(), hit.kind.clone()));
    }
    let hints = name_candidates(&outcome);
    Err(if hints.is_empty() {
        format!("{label}「{name}」不存在于当前游戏上下文：用 localized_names 查一下正确名字")
    } else {
        format!(
            "{label}「{name}」不存在于当前游戏上下文，近似候选：{}",
            hints.join("、")
        )
    })
}

/// `auto_plan` 里**所有手写名字的参数**在「建任何东西之前」统一过一遍：插件剔除项、
/// 插件塔与其插件、外部输入的物品/流体/实体。
///
/// 名称校验通过后仍须完整执行草稿中的编辑，成功才可提交。
/// 虚拟流（电/热/污染/燃料流）不是原型，不校验。
fn validate_auto_plan_names(index: &CatalogIndex, params: &AutoPlanParams) -> Result<(), String> {
    if let Some(modules) = &params.modules {
        for module in &modules.exclude {
            require_index_entry(index, &["module", "item"], "要剔除的插件", &module.id)?;
        }
    }
    for (position, beacon) in params.beacons.iter().enumerate() {
        let label = format!("第 {} 个插件塔", position + 1);
        require_index_entry(index, &["beacon", "entity"], &label, &beacon.beacon.id)?;
        for module in &beacon.modules {
            require_index_entry(
                index,
                &["module", "item"],
                &format!("{label}里的插件"),
                &module.module.id,
            )?;
        }
    }
    metatorio_runtime::supply::check_prices(
        params
            .external_inputs
            .iter()
            .map(|input| (&input.flow, input.penalty.unwrap_or(1.0))),
    )
    .map_err(|error| error.to_string())?;
    for input in &params.external_inputs {
        match &input.flow {
            DualVar::Item(item) => {
                require_index_entry(index, &["item"], "外部输入物品", &item.id)?;
            }
            DualVar::Fluid { name, .. } => {
                require_index_entry(index, &["fluid"], "外部输入流体", name)?;
            }
            DualVar::Entity(entity) => {
                require_index_entry(index, &["entity"], "外部输入实体", &entity.id)?;
            }
            // 电 / 热 / 污染 / 燃料流 / 自定义流都是虚拟流，没有对应原型。
            _ => {}
        }
    }
    Ok(())
}

/// 分页参数：所有返回集合的工具共用（`limit` 默认 50、上限 1000）。
///
/// 群里的实测反馈：以前「截断」是调用方（bash/客户端）替我们兜的——一条查询就能让
/// 上下文爆炸。现在**工具自己保证有上界**，并在 `page` 元信息里如实说明哪些集合被
/// 截断了、截断前有多少条，调用方据此翻页或收窄查询。
#[derive(Debug, Clone, Copy, Default, serde::Deserialize, JsonSchema)]
struct PageParams {
    /// 每个集合最多返回多少条（默认 50，上限 1000）。
    #[serde(default)]
    limit: Option<usize>,
    /// 从第几条开始返回（配合 `limit` 翻页）。
    #[serde(default)]
    offset: Option<usize>,
}

impl PageParams {
    const DEFAULT_LIMIT: usize = 50;
    const MAX_LIMIT: usize = 1000;

    fn resolve(&self) -> Page {
        Page {
            offset: self.offset.unwrap_or(0),
            limit: self
                .limit
                .unwrap_or(Self::DEFAULT_LIMIT)
                .clamp(1, Self::MAX_LIMIT),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Page {
    offset: usize,
    limit: usize,
}

impl Page {
    fn window(self, total: usize) -> std::ops::Range<usize> {
        let start = self.offset.min(total);
        start..start.saturating_add(self.limit).min(total)
    }

    /// 按页切一个数组，返回 `(页内元素, 截断前总数)`。
    fn slice<T: Clone>(&self, items: &[T]) -> (Vec<T>, usize) {
        (items[self.window(items.len())].to_vec(), items.len())
    }

    /// Owned rows can discard the tail before shifting at most one page.
    fn retain_page<T>(self, rows: &mut Vec<T>) -> usize {
        let total = rows.len();
        let range = self.window(total);
        rows.truncate(range.end);
        rows.drain(..range.start);
        total
    }
}

/// 分页记账：把每个被截断集合的「截断前总数」与「是否被截断」汇总进 `page` 元信息。
#[derive(Debug, Default)]
struct PageReport {
    totals: serde_json::Map<String, serde_json::Value>,
    truncated: Vec<String>,
}

/// 被截断时的收窄提示（扁平列表与嵌套集合共用同一措辞）。
fn truncation_hint(total: usize, returned: usize) -> String {
    format!("已截断：共 {total} 条，本页 {returned} 条。用 offset/limit 翻页，或收窄查询")
}

impl PageReport {
    fn field_map(&mut self, value: &mut serde_json::Value, path: &str, page: Page) {
        let Some(fields) = value.as_object_mut() else {
            return;
        };
        let total = fields.len();
        let mut i = 0;
        fields.retain(|_, _| {
            let keep = (page.offset..page.offset.saturating_add(page.limit)).contains(&i);
            i += 1;
            keep
        });
        self.record(path, total, fields.len());
    }

    fn trim_point(&mut self, point: &mut metatorio_runtime::analysis::PlanPoint, page: Page) {
        self.trim(&mut point.mechanics, "mechanics", page);
        self.trim(&mut point.supplies, "supplies", page);
        self.trim(&mut point.binding, "binding", page);
        self.trim(&mut point.limits, "limits", page);
        self.trim(&mut point.inspections, "inspections", page);
    }

    fn trim<T>(&mut self, rows: &mut Vec<T>, path: &str, page: Page) {
        let total = page.retain_page(rows);
        self.record(path, total, rows.len());
    }

    fn record(&mut self, path: &str, total: usize, returned: usize) {
        self.totals
            .insert(path.to_string(), serde_json::json!(total));
        if returned < total {
            self.truncated.push(path.to_string());
        }
    }

    /// 对 JSON 对象里的某个数组键分页（键不存在或不是数组时跳过）。
    fn page_key(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        path: &str,
        page: Page,
    ) {
        let Some(items) = object.get_mut(key).and_then(|v| v.as_array_mut()) else {
            return;
        };
        let total = page.retain_page(items);
        self.record_key(object, key, path, total);
    }

    /// The same setting may appear as a default, an effective value or a
    /// sparse override (where its JSON slot is always named "value").
    fn page_setting(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        slot: &str,
        name: &str,
        owner: &str,
        page: Page,
    ) {
        use metatorio_runtime::settings::SettingField as _;
        let path = format!("{owner}.{name}");
        if name == fields::ReactorNeighbours::KEY.name() {
            // The remaining object-valued fields are records, not dynamic maps.
            if let Some(map) = object.get_mut(slot) {
                self.field_map(map, &path, page);
            }
        } else {
            self.page_key(object, slot, &path, page);
        }
    }

    fn page_settings(&mut self, value: &mut serde_json::Value, prefix: &str, page: Page) {
        for section in ["settings", "planning"] {
            if let Some(fields) = value[section].as_object_mut() {
                let owner = format!("{prefix}{section}");
                for key in fields.keys().cloned().collect::<Vec<_>>() {
                    self.page_setting(fields, &key, &key, &owner, page);
                }
            }
        }
    }

    /// For rows paged before serialization, retain the same totals and hints
    /// as arrays trimmed in the JSON response.
    fn record_key(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        path: &str,
        total: usize,
    ) {
        let Some(kept) = object.get(key).and_then(|v| v.as_array()).map(Vec::len) else {
            return;
        };
        if kept < total {
            object.insert(
                format!("{key}_hint"),
                serde_json::json!(truncation_hint(total, kept)),
            );
        }
        self.record(path, total, kept);
    }

    fn value(&self, page: Page) -> serde_json::Value {
        serde_json::json!({
            "offset": page.offset,
            "limit": page.limit,
            "totals": self.totals,
            "truncated": self.truncated,
        })
    }
}

fn effective_page(
    settings: &metatorio_runtime::ResolvedSettings,
    report: &mut PageReport,
    page: Page,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "settings": settings.settings,
        "planning": settings.planning
    });
    if !settings.extensions.is_empty() {
        value["inspection_settings"] = serde_json::json!(
            metatorio_runtime::settings::InspectionSettings::effective(settings)
        );
        report.field_map(
            &mut value["inspection_settings"],
            "effective.inspection_settings",
            page,
        );
    }
    report.page_settings(&mut value, "effective.", page);
    value
}

fn page_overrides(
    document: &mut serde_json::Map<String, serde_json::Value>,
    prefix: &str,
    report: &mut PageReport,
    page: Page,
) {
    if let Some(fields) = document.get_mut("inspection_settings") {
        report.field_map(fields, &format!("{prefix}.inspection_settings"), page);
    }
    if let Some(entries) = document.get_mut("overrides").and_then(|v| v.as_array_mut()) {
        let owner = format!("{prefix}.overrides");
        for entry in entries.iter_mut().filter_map(|v| v.as_object_mut()) {
            if let Some(field) = entry
                .get("field")
                .and_then(|f| f.as_str())
                .map(str::to_owned)
            {
                report.page_setting(entry, "value", &field, &owner, page);
            }
        }
    }
}

/// `get_planning_state` 的参数（都可选；全不给 = 整个文档的项目索引）。
#[derive(Debug, serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanningStateParams {
    /// 只读编辑器模板和字段，独立于文档及目录。仅与 limit、offset 合用。
    #[serde(default)]
    forms: bool,
    /// 只检查启用行的设备兼容性。不求解，issues 按 offset 和 limit 分页。
    #[serde(default)]
    check_machines: bool,
    /// 宇宙工厂 id；与 factory 互斥。
    #[serde(default)]
    universe: Option<u64>,
    /// 项目 id；省略 = 返回项目索引。
    #[serde(default)]
    project: Option<u64>,
    /// 工厂 id；需要 `project`，返回该工厂的文档。
    #[serde(default)]
    factory: Option<u64>,
    /// 机制 id，或待试配的配置，例如 {"template":{"kind":"plant"}}。
    /// 宇宙工厂的模板还需要 location。不带 picker 时返回生效配置及单位流量。
    #[serde(default)]
    mechanic: Option<PickerTarget>,
    /// 只读物理选择器。插件塔编号从 0 开始。不会执行展开、求解或按科技进度过滤。
    #[serde(default)]
    picker: Option<metatorio_runtime::validate::MechanicPicker>,
    /// 同时指定项目和工厂时，执行一次相应的普通或宇宙求解并附上结果。
    #[serde(default)]
    recompute: bool,
    // As for dispatch, avoid flatten so a misspelled picker is rejected.
    /// 每个集合最多返回多少条（默认 50，上限 1000）。
    limit: Option<usize>,
    /// 分页起点，默认 0。
    offset: Option<usize>,
}

const PREVIEW_RATES: &str = "单位负荷每秒的名义流量，含机器速度、插件与插件塔。计算实际流量时，先乘以求解行的 amount，再按污染物名称加上该行各 fuel_draws 的 emission_delta。";

/// All hosts retain a real column even when every resource cancels.
async fn mechanic_level_value(
    host: &Arc<dyn Host>,
    project: ProjectId,
    target: AnalysisScope,
    scope: metatorio_runtime::state::read::ReadScope<'_>,
    row: planning::RowTask,
    page: Page,
    report: &mut PageReport,
) -> Result<serde_json::Map<String, serde_json::Value>, McpError> {
    use serde_json::json;
    let index = scope
        .index(row.id)
        .ok_or_else(|| McpError::invalid_params("机制不在该工厂中", None))?;
    let detail = focus_row(host.state(), row.task, index)
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
    let (configuration, mut value) = production_detail(detail, page, report);
    let saved = scope.row(index);
    let published = metatorio_runtime::editor::ProductionRow {
        id: saved.id,
        enabled: saved.enabled,
        location: saved.location.cloned(),
        mechanic: configuration,
    };
    value.insert("level".into(), json!("mechanic"));
    value.insert("project".into(), json!(project));
    value.insert("target".into(), json!(target));
    value.insert("mechanic".into(), json!(published));
    Ok(value)
}

/// Identical rate convention and pagination for a proposed and a saved row.
fn production_detail(
    detail: ProductionPreview,
    page: Page,
    report: &mut PageReport,
) -> (
    metatorio_core::mechanic::ComponentValues<metatorio_runtime::ActivityKind>,
    serde_json::Map<String, serde_json::Value>,
) {
    use serde_json::json;
    let preview = detail.expansion;
    let expansion = if let Some(error) = preview.error {
        json!({"error":error})
    } else if let Some(flow) = preview.flows {
        let (inputs, outputs) = split_mechanic_flow(flow);
        let mut section = |name: &str, ports: &MechanicColumn| {
            let (slice, total) = page.slice(ports);
            report.record(&format!("expansion.{name}"), total, slice.len());
            slice
                .into_iter()
                .map(|(location, flow, amount)| {
                    let mut port = json!({"flow":flow,"amount":amount});
                    if let Some(site) = location {
                        port["location"] = json!(site)
                    }
                    port
                })
                .collect::<Vec<_>>()
        };
        json!({"inputs":section("inputs",&inputs),"outputs":section("outputs",&outputs),"solar_balance":preview.solar_balance})
    } else {
        serde_json::Value::Null
    };
    let mut value = serde_json::Map::from_iter([
        ("controls".into(), json!(detail.controls)),
        ("expansion".into(), expansion),
        ("rate_note".into(), json!(PREVIEW_RATES)),
    ]);
    if let Some(site) = detail.site {
        let mut ports = detail.returns;
        report.trim(&mut ports, "returns", page);
        value.insert("site".into(), json!(site));
        value.insert("returns".into(), json!(ports));
    }
    (detail.configuration, value)
}

/// The side of the table carries the sign. Never throw away a small
/// but nonzero rate or merge inputs at different sites.
fn split_mechanic_flow(flow: MechanicColumn) -> (MechanicColumn, MechanicColumn) {
    let (mut inputs, outputs): (MechanicColumn, MechanicColumn) =
        flow.into_iter().partition(|(_, _, v)| *v < 0.);
    for (_, _, amount) in &mut inputs {
        *amount = -*amount;
    }
    (inputs, outputs)
}

// ── Server lifecycle ───────────────────────────────────────────────

/// MCP 端点的启动配置（由 `Options` 组装后传入，见 `run`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// 监听地址：`127.0.0.1`（默认）/ 本机 IP / `0.0.0.0`，或 `localhost`。
    pub bind: String,
    /// 监听端口。
    pub port: u16,
    /// Bearer token；`None`/空 = 不鉴权（只允许出现在回环绑定上）。
    pub token: Option<String>,
    /// 额外允许的 `Host`（主机名/mDNS 名）；IP 由 `bind` 自动允许。
    pub allow_hosts: Vec<String>,
    /// 要启用的工具名；**空 = 全部启用**（见 `--mcp-tools`）。
    pub tools: Vec<String>,
}

impl ServerConfig {
    /// A standalone MCP process needs a live editor only if one of the
    /// requested tools uses it. A desktop server always shares its GUI's
    /// existing state, regardless of this server's tool selection.
    pub fn headless_state(
        &self,
        distribution: metatorio_extensions::Distribution,
    ) -> Result<AppState, String> {
        let names = resolve_tools(&self.tools)?;
        if names.is_empty()
            || names
                .iter()
                .any(|n| !MetatorioMcp::independent_tools().has_route(n))
        {
            return Ok(AppState::configured(distribution));
        }
        let games = (distribution.configured_games)();
        let game_tools = MetatorioMcp::game_tools();
        let loaders = names.iter().any(|n| !game_tools.has_route(n)).then(|| {
            games
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|g| distribution.loaders_for_installation(g))
        });
        Ok(AppState::independent(games, loaders))
    }
}

/// 把 `--mcp-bind` 解析成「监听地址 + Host 白名单」。
///
/// 白名单来自 rmcp 的 DNS-rebinding 防护（默认只认回环 Host）：绑到具体 IP 时把该 IP
/// 加进去，客户端用 `http://<那个 IP>:<port>/mcp` 就不会被 Host 校验拦下。绑到
/// `0.0.0.0`/`::` 时无从枚举本机地址，返回 `None` 表示**关闭**这项校验——此时调用方
/// 已明确要求对所有网卡开放，访问控制只剩 token（启动日志会写明这一点）。
///
/// `pub` 是为了让 bin 的 `validate` 复用同一份解析（非回环必须有 token 的判断要用它），
/// 而不是各写一份「什么算回环」。
pub fn resolve_bind(
    bind: &str,
    allow_hosts: &[String],
) -> Result<(IpAddr, Option<Vec<String>>), String> {
    let bind = bind.trim();
    if bind.is_empty() {
        return Err("--mcp-bind 不能为空".to_string());
    }
    let addr: IpAddr = if bind.eq_ignore_ascii_case("localhost") {
        IpAddr::from([127, 0, 0, 1])
    } else {
        bind.parse().map_err(|_| {
            format!(
                "--mcp-bind `{bind}` 不是合法地址：只接受 IP 字面量（`127.0.0.1` / \
                 `0.0.0.0` / `192.168.1.23`）或 `localhost`"
            )
        })?
    };
    if addr.is_unspecified() {
        return Ok((addr, None));
    }
    let mut hosts = vec![
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    hosts.push(addr.to_string());
    for host in allow_hosts {
        let host = host.trim();
        if !host.is_empty() && !hosts.iter().any(|existing| existing == host) {
            hosts.push(host.to_string());
        }
    }
    Ok((addr, Some(hosts)))
}

/// 猜一个「手机该连的地址」：绑到 `0.0.0.0` 时本机可能有多个网卡，这里 connect 一个
/// 公网地址（UDP，不发包）让内核挑一条出口路由，得到最可能的局域网 IP。**只是提示**，
/// 多网卡/无默认路由时会不准（返回 `None`，日志里就写占位符）。
fn guess_lan_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|addr| addr.ip())
}

/// 在独立的 tokio runtime 线程上启动 MCP 服务（发后不理：进程退出时线程随之结束）。
///
/// 首次从磁盘恢复目录的宿主使用 [`crate::app::start_host`]，以免工具提前执行。
/// 监听地址 / 端口 / token / Host 白名单都由启动选项（CLI 或环境变量）解析后传入——
/// 这里不再自己读环境变量，避免出现「CLI 指定了但服务仍按 env 起」的双份真相。
pub fn spawn_server(host: Arc<dyn Host>, config: ServerConfig) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("构建 MCP 的 tokio runtime 失败");
        runtime.block_on(serve(host, config));
    });
}

/// 组装 axum router + listener，一直服务到进程退出。
async fn serve(host: Arc<dyn Host>, config: ServerConfig) {
    let token = config.token.filter(|token| !token.is_empty());
    let (bind, allowed_hosts) = match resolve_bind(&config.bind, &config.allow_hosts) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("metatorio MCP server 未启动：{error}");
            return;
        }
    };

    let server_config = StreamableHttpServerConfig::default()
        // Stateless for every protocol version: each request gets a fresh
        // handler, shared state lives in the managed `AppState`.
        .with_legacy_session_mode(false)
        // Simple request/response tools reply as `application/json`.
        .with_json_response(true);
    let server_config = match &allowed_hosts {
        Some(hosts) => server_config.with_allowed_hosts(hosts.clone()),
        None => server_config.disable_allowed_hosts(),
    };

    let handler = match MetatorioMcp::configured(host, &config.tools) {
        Ok(handler) => handler,
        Err(error) => {
            eprintln!("metatorio MCP server 未启动：{error}");
            return;
        }
    };
    if !config.tools.is_empty() {
        let tools = handler.tools.list_all();
        let chosen: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        eprintln!(
            "  --mcp-tools 启用 {} 个工具：{}",
            chosen.len(),
            chosen.join("、")
        );
        if chosen.contains(&"auto_plan") && !chosen.contains(&"get_planning_state") {
            eprintln!(
                "  注意：启用了 auto_plan 却没有 get_planning_state——异步规划的结果\
                 没有查询入口，agent 只能另开一次求解或重跑规划"
            );
        }
    }

    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        LocalSessionManager::default().into(),
        server_config,
    );

    let router = Router::new()
        .nest_service(MCP_PATH, service)
        .layer(middleware::from_fn_with_state(token.clone(), require_token));

    let addr = SocketAddr::new(bind, config.port);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("metatorio MCP 服务绑定 {addr} 失败：{error}");
            return;
        }
    };
    eprintln!(
        "metatorio MCP 服务已启动：http://{addr}{MCP_PATH}{}",
        if token.is_some() {
            "（已启用 token 鉴权）"
        } else {
            "（无 token 鉴权；仅回环）"
        }
    );
    // 手机等其它设备要连的地址、以及最容易踩的坑，直接打在启动日志里：这个端点不再
    // 只给本机用时，「手机上填什么」完全取决于它。
    if !bind.is_loopback() {
        let reachable = if bind.is_unspecified() {
            guess_lan_ip()
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "<本机局域网 IP>".to_string())
        } else {
            bind.to_string()
        };
        eprintln!(
            "  其它设备（手机/局域网）：http://{reachable}:{}{MCP_PATH}",
            config.port
        );
        match &allowed_hosts {
            Some(hosts) => eprintln!("  Host 白名单：{}", hosts.join(", ")),
            None => eprintln!(
                "  注意：绑定 {bind} 时 Host 校验已关闭（无法枚举本机地址），访问控制只靠 token"
            ),
        }
        if token.is_none() {
            eprintln!(
                "  危险：没有 token——这个端点能改文档、跑规划，暴露到局域网前请加 --mcp-token"
            );
        }
    }
    if let Err(error) = axum::serve(listener, router).await {
        eprintln!("metatorio MCP 服务出错：{error}");
    }
}

/// Bearer token 闸门：`token` 为 `None`（没配置）时直接放行；否则请求必须带
/// `Authorization: Bearer <token>`（或裸 token）。
async fn require_token(
    State(token): State<Option<String>>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(token) = token {
        let authorized = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(|header| header.strip_prefix("Bearer ").unwrap_or(header))
            .is_some_and(|presented| presented == token);
        if !authorized {
            return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod auto_plan_assets_tests;

#[cfg(test)]
mod startup_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{DualVar, IdWithQuality};
    use metatorio_runtime::document::{AppDocument, FactoryDocument, FlowTarget, ProjectDocument};
    use metatorio_runtime::id::{FactoryId, ProjectId, TargetId};

    #[test]
    fn factory_analysis_tools_publish_the_same_typed_queries_and_paginate_independently() {
        use metatorio_runtime::analysis::{AnalysisQuery, AnalysisScope};
        let tools = MetatorioMcp::base_tool_router().list_all();
        for name in [
            "analyze_factory",
            "inspect_frontier",
            "apply_frontier",
            "cancel_analysis",
        ] {
            assert!(tools.iter().any(|tool| tool.name == name));
        }
        let params: AnalysisParams = serde_json::from_value(serde_json::json!({
            "run_id":"research",
            "request":{"project":1, "scope":{"factory":2},"candidates":false,"query":"recipe-quotes"},
            "recipe":"iron", "limit":2, "offset":3,
        })).unwrap();
        assert_eq!(params.request.scope, AnalysisScope::Factory(FactoryId(2)));
        assert!(matches!(params.request.query, AnalysisQuery::RecipeQuotes));
        assert_eq!(params.page.resolve().limit, 2);
        assert_eq!(params.page.resolve().offset, 3);
        let params: AnalysisParams = serde_json::from_value(serde_json::json!({
            "run_id":"science","request":{"project":1,"scope":{"universe":3},"candidates":true,
            "query":{"frontier":{"x":"external-cost","y":"power","budget":48,"tolerance":1e-6,
                "budgets":[{"metric":"machines","max":200}]}}}
        }))
        .unwrap();
        assert!(matches!(
            params.request.query,
            AnalysisQuery::Frontier { .. }
        ));
    }

    /// 索引工具必须「小而有信息」：只给规模与关键字段，不含机制明细。
    #[test]
    fn summaries_are_compact_and_informative() {
        let mut factory = FactoryDocument {
            id: FactoryId(2),
            name: "f".to_string(),
            ..Default::default()
        };
        factory.targets.push(FlowTarget {
            id: TargetId(3),
            flow: DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
            amount: 60.0,
        });
        let mut project = ProjectDocument {
            id: ProjectId(1),
            name: "p".to_string(),
            ..Default::default()
        };
        project.factories.push(factory);
        let document = AppDocument {
            schema_version: metatorio_runtime::CURRENT_SCHEMA_VERSION,
            projects: vec![project.clone()],
        };

        let state = metatorio_runtime::RuntimeState::new(document).unwrap();
        let view = state.read_snapshot();
        let page = PageParams::default().resolve();
        let document = planning::document_index(&view, page, &mut PageReport::default());
        let projects = document["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["id"], 1);
        assert_eq!(projects[0]["factories"], 1);
        assert_eq!(projects[0]["targets"], 1);
        assert!(projects[0].get("factories_document").is_none());

        let project =
            planning::project_index(&view, project.id, page, &mut PageReport::default()).unwrap();
        let factories = project["factories"].as_array().unwrap();
        assert_eq!(factories.len(), 1);
        assert_eq!(factories[0]["id"], 2);
        assert_eq!(factories[0]["targets"], 1);
        assert!(factories[0].get("mechanics").is_some());
        // Only a scope request includes target details. Its address comes
        // directly from the index, even when another type shares the ID.
        let target = serde_json::from_value(factories[0]["target"].clone()).unwrap();
        let scope = view.scope(ProjectId(1), target).unwrap();
        let document = planning::scope_page(scope, page, &mut PageReport::default()).unwrap();
        assert_eq!(document["targets"][0]["amount"], 60.0);
        assert_eq!(document["targets"][0]["flow"]["Item"]["id"], "iron-plate");
    }

    #[cfg(feature = "highs")]
    #[test]
    fn auto_plan_rejects_unknown_keys_before_defaults_can_change_the_request() {
        use serde_json::json;

        let valid = json!({
            "targets":[{"item":"steam","amount":1}],
            "modules":{"exclude":[{"id":"efficiency-module","quality":"normal"}]},
            "beacons":[{"beacon":{"id":"beacon","quality":"normal"},
                "modules":[{"module":{"id":"speed-module","quality":"normal"}}]}],
            "external_inputs":[{"flow":"Electricity"},
                {"flow":{"Item":{"id":"coal","quality":"normal"}},"penalty":0}]
        });
        let params: AutoPlanParams = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(params.targets[0].temperature, None);
        assert!(!params.modules.unwrap().best);
        assert_eq!(params.beacons[0].modules[0].count, None);
        assert_eq!(params.external_inputs[0].penalty, None);
        assert_eq!(params.external_inputs[1].penalty, Some(0.));

        for (owner, key) in [
            ("", "external_input"),
            ("/targets/0", "temprature"),
            ("/external_inputs/0", "price"),
            ("/external_inputs/1/flow/Item", "rank"),
            ("/modules", "bset"),
            ("/modules/exclude/0", "tier"),
            ("/beacons/0", "shares"),
            ("/beacons/0/beacon", "rank"),
            ("/beacons/0/modules/0", "counts"),
            ("/beacons/0/modules/0/module", "rank"),
        ] {
            let mut bad = valid.clone();
            bad.pointer_mut(owner).unwrap()[key] = json!(2);
            let error = serde_json::from_value::<AutoPlanParams>(bad).unwrap_err();
            assert!(error.to_string().contains(key), "{error}");
        }
        let mut positional = valid;
        positional["external_inputs"][0] = json!(["Heat", 7]);
        assert!(serde_json::from_value::<AutoPlanParams>(positional).is_err());
    }

    /// `auto_plan` 的消息序列：顺序与形状就是这个工具的契约——星球/品质在目标
    /// 之前（决定求解环境）、`best` 在剔除之前（否则剔除被整体替换覆盖）、
    /// 插件塔逐条 append。配置序列里不能启动求解，须等真实 ID 分配并提交后再发起。
    #[cfg(feature = "highs")]
    #[test]
    fn auto_plan_body_messages_are_ordered_and_complete() {
        let params = AutoPlanParams {
            targets: vec![
                AutoPlanTarget {
                    item: "iron-plate".to_string(),
                    quality: None,
                    temperature: None,
                    amount: 60.0,
                },
                AutoPlanTarget {
                    item: "copper-plate".to_string(),
                    quality: Some("legendary".to_string()),
                    temperature: None,
                    amount: 30.0,
                },
            ],
            project_name: Some("p".to_string()),
            factory_name: Some("f".to_string()),
            planet: Some("vulcanus".to_string()),
            major_quality: Some("legendary".to_string()),
            modules: Some(AutoPlanModules {
                best: true,
                quality: None,
                exclude: vec![IdWithQuality::new("efficiency-module-3", "normal")],
            }),
            beacons: vec![AutoPlanBeacon {
                beacon: IdWithQuality::new("beacon", "legendary"),
                count: Some(2),
                share: Some(8.0),
                modules: vec![AutoPlanBeaconModule {
                    module: IdWithQuality::new("speed-module-3", "legendary"),
                    count: Some(2),
                }],
            }],
            external_inputs: vec![AutoPlanExternalInput {
                flow: DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
                penalty: None,
            }],
            context_id: Some("ctx".to_string()),
            request_id: None,
        };
        let targets = vec![
            (
                DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
                60.0,
            ),
            (
                DualVar::Item(IdWithQuality::new("copper-plate", "legendary")),
                30.0,
            ),
        ];
        let messages = auto_plan_body_messages(&params, ProjectId(7), FactoryId(9), &targets);

        // 星球 → 主品质 → 一批目标 → 外部输入 → best → 剔除 → 插件塔×2。
        assert_eq!(messages.len(), 8, "{messages:#?}");
        let encoded: Vec<serde_json::Value> = messages
            .iter()
            .map(|message| serde_json::to_value(message).unwrap())
            .collect();
        // 工厂由工具先建（要拿 id），本序列**绝不能再建工厂**：否则一个项目里会多出
        // 一个空模板工厂（实测踩到）。这条断言就是那个回归的守卫。
        assert!(
            !encoded
                .iter()
                .any(|message| message["action"]["action"].get("add-factory").is_some()),
            "auto_plan 的配置序列里不该再有 add-factory：{encoded:#?}"
        );
        assert_eq!(
            encoded[0]["action"]["action"]["context"]["set-planet"]["planet"],
            "vulcanus"
        );
        for index in [1, 4, 5, 6, 7] {
            let message = &encoded[index];
            assert_eq!(message["scope"], "settings");
            assert_eq!(message["action"]["project"], 7);
            assert_eq!(
                serde_json::from_value::<AppMessage>(message.clone()).unwrap(),
                messages[index]
            );
            assert_eq!(
                message["action"].get("target"),
                Some(&serde_json::Value::Null)
            );
        }
        assert_eq!(
            encoded[1]["action"]["action"],
            serde_json::json!({"set-value":{"field":"major_quality","value":"legendary"}})
        );
        // 目标批次保留顺序、品质和每秒速率，用发布回执的同序 ID 逐项对应。
        assert_eq!(
            encoded[2]["action"]["action"]["table"]["target"]["add-many"]["targets"],
            serde_json::json!([
                {"flow":{"Item":{"id":"iron-plate","quality":"normal"}},"amount":60.0},
                {"flow":{"Item":{"id":"copper-plate","quality":"legendary"}},"amount":30.0}
            ])
        );
        // 外部输入：penalty 省略时默认 1.0（严格供给下靠它声明原料来源）。
        assert_eq!(
            encoded[3]["action"]["action"]["table"]["external-input"]["set-prices"]["prices"][0]["penalty"],
            serde_json::json!(1.0)
        );
        // best 用新项目主品质（modules.quality 省略），且在剔除之前。
        assert_eq!(
            encoded[4]["action"]["action"]["planning"]["use-best-modules"]["quality"],
            "legendary"
        );
        assert_eq!(
            encoded[5]["action"]["action"]["planning"]["remove-enumerated-module"]["module"]["id"],
            "efficiency-module-3"
        );
        // 插件塔：先 append 空方案，再把方案写进该索引（index = 0）。
        assert_eq!(
            encoded[6]["action"]["action"]["planning"],
            "add-enumerated-beacon"
        );
        let plan = &encoded[7]["action"]["action"]["planning"]["set-enumerated-beacon"];
        assert_eq!(plan["beacon"], serde_json::json!(0));
        let beacon = &plan["plan"]["module_config"]["beacons"][0];
        assert_eq!(beacon["beacon"]["id"], "beacon");
        assert_eq!(beacon["count"], serde_json::json!(2));
        assert_eq!(beacon["share"], serde_json::json!(8.0));
        assert_eq!(beacon["modules"][0][0]["id"], "speed-module-3");
        assert_eq!(beacon["modules"][0][1], serde_json::json!(2));
        // Never launch against provisional IDs. edit_generation also
        // verifies a real run, write-back and two-step undo/redo.
        assert!(!messages.iter().any(|m| matches!(
            m,
            AppMessage::Edit {
                action: metatorio_runtime::ScopeAction::Solve(_),
                ..
            }
        )));
    }

    /// 目标名解析：id 与本地化名都行、分隔符不敏感；**不猜**——指向配方或拼错时
    /// 报错并给出候选（错误的名字能过校验，却会让计划悄悄跑偏）。
    #[test]
    fn auto_plan_targets_resolve_strictly_with_hints() {
        let entry = |kind: &str, name: &str, localized: &str| IndexEntry {
            kind: kind.to_string(),
            name: name.to_string(),
            localized_name: localized.to_string(),
            ..Default::default()
        };
        let index = CatalogIndex {
            processes: vec![],
            context_id: "c".to_string(),
            qualities: vec!["normal".to_string()],
            names: Default::default(),
            entries: vec![
                entry("item", "processing-unit", "处理器"),
                entry("recipe", "processing-unit", "处理器"),
                entry("item", "iron-plate", "铁板"),
            ],
        };
        let target = |item: &str, amount: f64| AutoPlanTarget {
            item: item.to_string(),
            quality: None,
            temperature: None,
            amount,
        };

        // id / 本地化名 / 分隔符变体都能解析到物品原型。
        for name in ["iron-plate", "铁板", "IRON_PLATE", "iron plate"] {
            let resolved =
                resolve_auto_plan_targets(&index, None, &[target(name, 1.0)]).expect(name);
            let DualVar::Item(item) = &resolved[0].0 else {
                panic!("应当是物品流: {:?}", resolved[0].0)
            };
            assert_eq!(item.id, "iron-plate");
            assert_eq!(item.quality, "normal");
            assert_eq!(resolved[0].1, 1.0);
        }
        // 同名跨 item/recipe 时取物品（目标同时接受物品与流体）。
        let resolved =
            resolve_auto_plan_targets(&index, None, &[target("processing unit", 5.0)]).unwrap();
        let DualVar::Item(item) = &resolved[0].0 else {
            panic!("应当是物品流")
        };
        assert_eq!(item.id, "processing-unit");
        // 品质原样带上。
        let resolved = resolve_auto_plan_targets(
            &index,
            None,
            &[AutoPlanTarget {
                item: "铁板".to_string(),
                quality: Some("legendary".to_string()),
                temperature: None,
                amount: 2.0,
            }],
        )
        .unwrap();
        let DualVar::Item(item) = &resolved[0].0 else {
            panic!("应当是物品流")
        };
        assert_eq!(item.quality, "legendary");
        // 拼错 → 报错并附错拼候选，不猜。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("iron-plte", 1.0)]).unwrap_err();
        assert!(error.contains("iron-plate"), "{error}");
        // 完全不认识 → 提示去查名字。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("nonsense-xyz", 1.0)]).unwrap_err();
        assert!(error.contains("localized_names"), "{error}");
        // amount 必须是正数。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("iron-plate", 0.0)]).unwrap_err();
        assert!(error.contains("正数"), "{error}");
    }

    /// 流体目标：解析成 DualVar::Fluid，温度原样带上；物品/流体各自不该有的字段
    /// **显式报错**，不静默忽略。
    ///
    /// 实测驱动：auto_plan 原先只收物品，而「产出指定温度的流体」恰恰是最需要自动
    /// 规划的场景（也是严格产出语义修好后第一个被验证的场景）。调用方只能退回
    /// dispatch 手工拼 TargetAction，实测每次先浪费两次 auto_plan 调用
    /// （返回「蒸汽是流体、不是物品」）。
    #[test]
    fn auto_plan_accepts_fluid_targets() {
        let entry = |kind: &str, name: &str, localized: &str| IndexEntry {
            kind: kind.to_string(),
            name: name.to_string(),
            localized_name: localized.to_string(),
            ..Default::default()
        };
        let index = CatalogIndex {
            processes: vec![],
            context_id: "c".to_string(),
            qualities: vec!["normal".to_string()],
            names: Default::default(),
            entries: vec![
                entry("item", "iron-plate", "铁板"),
                entry("fluid", "steam", "蒸汽"),
            ],
        };
        let target =
            |name: &str, temperature: Option<[i32; 2]>, quality: Option<&str>| AutoPlanTarget {
                item: name.to_string(),
                quality: quality.map(str::to_string),
                temperature: temperature.map(|t| t.map(Into::into)),
                amount: 1.0,
            };
        let fluid = |temperature: [i32; 2]| DualVar::Fluid {
            name: "steam".to_string(),
            temperature: temperature.map(Into::into),
        };

        // 本地化名 + 温度区间。
        let resolved =
            resolve_auto_plan_targets(&index, None, &[target("蒸汽", Some([15, 500]), None)])
                .unwrap();
        assert_eq!(resolved[0].0, fluid([15, 500]));
        // 精确温度也是合法的区间。
        let resolved =
            resolve_auto_plan_targets(&index, None, &[target("steam", Some([500, 500]), None)])
                .unwrap();
        assert_eq!(resolved[0].0, fluid([500, 500]));
        // 流体没给温度、又拿不到原型库 → 报错要求显式给，不塞一个猜的默认值。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("steam", None, None)]).unwrap_err();
        assert!(error.contains("temperature"), "{error}");
        // 区间反了 → 报错。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("steam", Some([500, 15]), None)])
                .unwrap_err();
        assert!(error.contains("下界"), "{error}");
        // 流体不接受 quality。
        let error = resolve_auto_plan_targets(
            &index,
            None,
            &[target("steam", Some([15, 500]), Some("legendary"))],
        )
        .unwrap_err();
        assert!(error.contains("不接受 quality"), "{error}");
        // 物品不接受 temperature（不静默忽略）。
        let error =
            resolve_auto_plan_targets(&index, None, &[target("iron-plate", Some([1, 2]), None)])
                .unwrap_err();
        assert!(error.contains("不接受 temperature"), "{error}");
    }

    /// `auto_plan` 的手写名字必须在**建任何东西之前**被挡住：两类实测过的静默失败
    /// ——`remove-enumerated-module` 对不存在的插件是 no-op（`retain` 找不到就报
    /// 「无变化」），新增外供会把不存在的物品**原样写进文档**、自动规划
    /// 照常报「成功」。两者都会让调用方以为配置生效了，所以这里必须报错并给候选。
    #[test]
    fn auto_plan_rejects_unknown_names_before_creating_anything() {
        let entry = |kind: &str, name: &str, localized: &str| IndexEntry {
            kind: kind.to_string(),
            name: name.to_string(),
            localized_name: localized.to_string(),
            ..Default::default()
        };
        let index = CatalogIndex {
            processes: vec![],
            context_id: "c".to_string(),
            qualities: vec!["normal".to_string()],
            names: Default::default(),
            entries: vec![
                entry("item", "iron-plate", "铁板"),
                entry("module", "speed-module-3", "速度插件 3"),
                entry("beacon", "beacon", "插件塔"),
                entry("fluid", "water", "水"),
            ],
        };
        let module = |id: &str| IdWithQuality::new(id, "normal");
        let params = |modules: Option<AutoPlanModules>,
                      beacons: Vec<AutoPlanBeacon>,
                      inputs: Vec<AutoPlanExternalInput>| AutoPlanParams {
            targets: vec![AutoPlanTarget {
                item: "iron-plate".to_string(),
                quality: None,
                temperature: None,
                amount: 1.0,
            }],
            project_name: None,
            factory_name: None,
            planet: None,
            major_quality: None,
            modules,
            beacons,
            external_inputs: inputs,
            context_id: None,
            request_id: None,
        };
        let fluid = |name: &str| DualVar::Fluid {
            name: name.to_string(),
            temperature: [15.into(); 2],
        };
        let exclude = |ids: &[&str]| {
            Some(AutoPlanModules {
                best: false,
                quality: None,
                exclude: ids.iter().map(|id| module(id)).collect(),
            })
        };

        // 合法名字全部通过：包括「索引里的模块既是 item 也是 module」的两种 kind，
        // 以及没有原型的虚拟流（电）。
        assert!(
            validate_auto_plan_names(
                &index,
                &params(
                    exclude(&["speed-module-3"]),
                    vec![AutoPlanBeacon {
                        beacon: module("beacon"),
                        count: None,
                        share: None,
                        modules: vec![AutoPlanBeaconModule {
                            module: module("speed-module-3"),
                            count: None,
                        }],
                    }],
                    vec![
                        AutoPlanExternalInput {
                            flow: DualVar::Item(module("iron-plate")),
                            penalty: None,
                        },
                        AutoPlanExternalInput {
                            flow: fluid("water"),
                            penalty: None,
                        },
                        AutoPlanExternalInput {
                            flow: DualVar::Electricity,
                            penalty: None,
                        },
                    ],
                )
            )
            .is_ok()
        );

        // 剔除一个不存在的插件 → 报错，并把正确名字当候选给出来。
        let error = validate_auto_plan_names(
            &index,
            &params(exclude(&["speed-module-99"]), Vec::new(), Vec::new()),
        )
        .unwrap_err();
        assert!(error.contains("speed-module-3"), "{error}");
        assert!(error.contains("要剔除的插件"), "{error}");
        // 外部输入写错物品 → 报错（否则垃圾会被原样写进文档）。
        let error = validate_auto_plan_names(
            &index,
            &params(
                None,
                Vec::new(),
                vec![AutoPlanExternalInput {
                    flow: DualVar::Item(module("iron-plte")),
                    penalty: None,
                }],
            ),
        )
        .unwrap_err();
        assert!(error.contains("iron-plate"), "{error}");
        assert!(error.contains("外部输入物品"), "{error}");
        // 外部输入写错流体。
        let error = validate_auto_plan_names(
            &index,
            &params(
                None,
                Vec::new(),
                vec![AutoPlanExternalInput {
                    flow: fluid("watter"),
                    penalty: None,
                }],
            ),
        )
        .unwrap_err();
        assert!(error.contains("water"), "{error}");
        // 插件塔写错。
        let error = validate_auto_plan_names(
            &index,
            &params(
                None,
                vec![AutoPlanBeacon {
                    beacon: module("beacon-99"),
                    count: None,
                    share: None,
                    modules: Vec::new(),
                }],
                Vec::new(),
            ),
        )
        .unwrap_err();
        assert!(error.contains("插件塔"), "{error}");
        // 完全不着边际的名字 → 提示去查名字（不许猜一个相近的原型）。
        let error = validate_auto_plan_names(
            &index,
            &params(exclude(&["zzzzzzzz"]), Vec::new(), Vec::new()),
        )
        .unwrap_err();
        assert!(error.contains("localized_names"), "{error}");
    }

    /// `--mcp-bind` 解析：默认/`localhost` → 回环；本机 IP → 该 IP 进 Host 白名单；
    /// `0.0.0.0` → 无从枚举地址，返回 `None`（关闭 Host 校验，启动日志会写明）；
    /// 非法地址必须报错，而不是静默退化成回环。
    #[test]
    fn bind_parsing_is_explicit_about_hosts_and_wildcards() {
        // 默认：回环，白名单只含回环名。
        let (addr, hosts) = resolve_bind("127.0.0.1", &[]).unwrap();
        assert!(addr.is_loopback());
        let hosts = hosts.expect("回环也要给白名单");
        assert!(hosts.contains(&"127.0.0.1".to_string()));
        assert!(hosts.contains(&"localhost".to_string()));

        // localhost 归一化成 127.0.0.1。
        assert_eq!(
            resolve_bind("localhost", &[]).unwrap().0,
            resolve_bind("127.0.0.1", &[]).unwrap().0
        );

        // 具体局域网 IP：该 IP 必须在白名单里（手机用 http://<IP>:port 访问）。
        let (addr, hosts) = resolve_bind(" 192.168.1.23 ", &[]).unwrap();
        assert_eq!(addr.to_string(), "192.168.1.23");
        let hosts = hosts.unwrap();
        assert!(hosts.contains(&"192.168.1.23".to_string()));
        // 额外 Host（主机名/mDNS）会追加，且不重复。
        let (_, hosts) = resolve_bind(
            "192.168.1.23",
            &["mirac-pc.local".to_string(), " 192.168.1.23 ".to_string()],
        )
        .unwrap();
        let hosts = hosts.unwrap();
        assert!(hosts.contains(&"mirac-pc.local".to_string()));
        assert_eq!(
            hosts.iter().filter(|host| *host == "192.168.1.23").count(),
            1
        );

        // 所有网卡：白名单为 None = 关闭 Host 校验（日志里会说明）。
        assert!(resolve_bind("0.0.0.0", &[]).unwrap().1.is_none());
        assert!(resolve_bind("::", &[]).unwrap().1.is_none());

        // 非法地址 / 空串：报错带上开关名，便于排查。
        assert!(
            resolve_bind("not-an-ip", &[])
                .unwrap_err()
                .contains("mcp-bind")
        );
        assert!(resolve_bind("  ", &[]).unwrap_err().contains("mcp-bind"));
        // 主机名不解析（只接受 IP 字面量与 localhost），避免依赖 DNS 结果。
        assert!(resolve_bind("mirac-pc", &[]).is_err());
    }

    /// 展开结果是**带符号**的一串流（正=产出、负=消耗），直接给 LLM 看 `-2.0` 容易
    /// 被读成「产出 2」。这里按数组名承载方向、数值一律正数。
    #[test]
    fn mechanic_flow_splits_into_positive_inputs_and_outputs() {
        let iron = DualVar::Item(IdWithQuality::new("iron-plate", "normal"));
        let gear = DualVar::Item(IdWithQuality::new("iron-gear-wheel", "normal"));
        let water = DualVar::Fluid {
            name: "water".to_string(),
            temperature: [15.into(); 2],
        };

        let (inputs, outputs) = split_mechanic_flow(vec![
            (None, iron.clone(), -2.0),
            (None, gear.clone(), 1.0),
            (Some(metatorio_core::Location::Space), water.clone(), -0.5),
        ]);
        assert_eq!(inputs.len(), 2);
        assert_eq!(outputs.len(), 1);
        // 消耗是正数（方向由 inputs 数组承载）。
        assert_eq!(inputs[0], (None, iron, 2.0));
        assert_eq!(
            inputs[1],
            (Some(metatorio_core::Location::Space), water, 0.5)
        );
        assert_eq!(outputs[0], (None, gear, 1.0));

        // 只有消耗（例如采矿机吃电）或只有产出（例如太阳能）都不能丢。
        let (inputs, outputs) = split_mechanic_flow(vec![(None, DualVar::Electricity, -0.09)]);
        assert_eq!(inputs.len(), 1);
        assert!(outputs.is_empty());
    }

    /// `--mcp-tools` 的解析：空 = 全部；`all` = 全部；子集原样；**写错就报错并列出
    /// 可用工具**（绝不静默全开、也不静默少开——两者都会让调用方以为某个工具在）。
    #[test]
    fn tool_selection_is_explicit_and_never_silently_wrong() {
        let all = all_tool_names();
        for expected in ["auto_plan", "dispatch", "get_planning_state"] {
            assert!(all.contains(&expected.to_string()), "{all:?}");
        }

        // 空 / 只给空白 / `all` → 全部（用空列表表示）。
        assert!(resolve_tools(&[]).unwrap().is_empty());
        assert!(resolve_tools(&["  ".to_string()]).unwrap().is_empty());
        assert!(resolve_tools(&["all".to_string()]).unwrap().is_empty());
        assert!(resolve_tools(&["ALL".to_string()]).unwrap().is_empty());

        // 子集：保留顺序、去重、去空白。
        let chosen = resolve_tools(&[
            " auto_plan ".to_string(),
            "dispatch".to_string(),
            "auto_plan".to_string(),
        ])
        .unwrap();
        assert_eq!(
            chosen,
            vec!["auto_plan".to_string(), "dispatch".to_string()]
        );

        // 群内 agent 推荐的「三个核心」是可用的组合。
        let core = resolve_tools(&[
            "auto_plan".to_string(),
            "dispatch".to_string(),
            "get_planning_state".to_string(),
        ])
        .unwrap();
        assert_eq!(core.len(), 3);

        // 写错 → 报错，且错误里既有那个错名字，也有可用工具清单。
        let error = resolve_tools(&["no-such-tool".to_string()]).unwrap_err();
        assert!(error.contains("no-such-tool"), "{error}");
        assert!(error.contains("auto_plan"), "{error}");
        assert!(error.contains("all"), "{error}");
    }

    /// 分页参数：默认 50、下限 1、上限 1000；offset 原样传递。
    #[test]
    fn page_params_are_defaulted_and_clamped() {
        assert_eq!(PageParams::default().resolve().limit, 50);
        assert_eq!(PageParams::default().resolve().offset, 0);
        assert_eq!(
            PageParams {
                limit: Some(0),
                offset: None
            }
            .resolve()
            .limit,
            1
        );
        assert_eq!(
            PageParams {
                limit: Some(9_999),
                offset: None
            }
            .resolve()
            .limit,
            1000
        );
        let paged = PageParams {
            limit: Some(10),
            offset: Some(7),
        }
        .resolve();
        assert_eq!((paged.limit, paged.offset), (10, 7));
        // 切片语义：起始位置超出总数时返回空页，而不是 panic 或倒回开头。
        assert!(paged.slice(&[1, 2, 3]).0.is_empty());
    }

    /// `get_planning_state` 逐层只给下一层索引，最内层才给细节并分页——这是
    /// 「一条查询把上下文撑爆」的结构性修法（原来读整个文档会把每层工厂的每条
    /// 机制一起倒出来）。
    #[test]
    fn planning_state_is_level_by_level_and_paged() {
        let document: AppDocument = serde_json::from_value(serde_json::json!({
            "schema_version": metatorio_runtime::CURRENT_SCHEMA_VERSION,
            "projects": [{
                "id": 1,
                "name": "p",
                "factories": [{
                    "id": 2,
                    "name": "f",
                    "targets": [
                        { "id": 3, "flow": { "Item": { "id": "iron-plate", "quality": "normal" } }, "amount": 1.0 },
                        { "id": 4, "flow": { "Item": { "id": "copper-plate", "quality": "normal" } }, "amount": 2.0 },
                    ],
                    "mechanics": [
                        { "id": 5, "mechanic": { "type": "recipe" } },
                        { "id": 6, "mechanic": { "type": "recipe" } },
                        { "id": 7, "mechanic": { "type": "mining" } },
                    ]
                }]
            }]
        }))
        .unwrap();
        let state = metatorio_runtime::RuntimeState::new(document).unwrap();
        let view = state.read_snapshot();
        let project = ProjectId(1);
        let factory = FactoryId(2);
        let page = PageParams {
            limit: Some(2),
            offset: None,
        }
        .resolve();

        // 文档层：项目索引（没有工厂/机制明细）。
        let mut report = PageReport::default();
        let value = planning::document_index(&view, page, &mut report);
        assert_eq!(value["level"], "document");
        assert_eq!(value["projects"].as_array().unwrap().len(), 1);
        assert!(
            value["projects"][0]["mechanics"].is_number(),
            "项目索引里的 mechanics 是数量而不是明细数组：{}",
            value["projects"][0]
        );
        assert_eq!(report.totals["projects"], 1);
        assert!(report.truncated.is_empty(), "1 条项目不该被截断");

        // 项目层：设置/规划偏好 + 工厂索引（同样没有机制明细）。
        let value =
            planning::project_index(&view, project, page, &mut PageReport::default()).unwrap();
        assert_eq!(value["level"], "project");
        assert_eq!(value["name"], "p");
        assert!(value.get("settings").is_some() && value.get("planning").is_some());
        assert_eq!(value["factories"].as_array().unwrap().len(), 1);
        assert!(
            value["factories"][0]["mechanics"].is_number(),
            "工厂索引里的 mechanics 是数量，项目层不该泄漏机制明细：{}",
            value["factories"][0]
        );
        assert_eq!(value["factories"][0]["targets"], 2);

        // 工厂层：给细节，但重复集合按 page 截断且如实上报（3 条机制 → 2 条）。
        let mut report = PageReport::default();
        let scope = view
            .scope(project, AnalysisScope::Factory(factory))
            .unwrap();
        let value = planning::factory_value(project, factory, scope, page, &mut report).unwrap();
        assert_eq!(value["level"], "factory");
        let document = &value["factory_document"];
        assert_eq!(document["mechanics"].as_array().unwrap().len(), 2);
        assert_eq!(document["targets"].as_array().unwrap().len(), 2);
        assert_eq!(report.totals["mechanics"], 3);
        assert_eq!(report.totals["targets"], 2);
        assert!(
            report.truncated.contains(&"mechanics".to_string()),
            "{:?}",
            report.truncated
        );
        assert!(
            !report.truncated.contains(&"targets".to_string()),
            "刚好放得下就不该标成截断"
        );
        assert!(
            document["mechanics_hint"]
                .as_str()
                .unwrap()
                .contains("共 3 条"),
            "被截断的集合要带收窄提示：{}",
            document["mechanics_hint"]
        );
        // page 元信息本身要能自证：截断前总数 + 被截断的集合名。
        let meta = report.value(page);
        assert_eq!(meta["limit"], 2);
        assert_eq!(meta["totals"]["mechanics"], 3);
        assert_eq!(meta["truncated"][0], "mechanics");
    }

    /// dispatch 的 inputSchema **保持完整**：rmcp 直接内联 AppMessage 的协议图。
    ///
    /// 曾经把它投影成「只有动作名」的薄壳 + 一个 get_schema 工具按需取切片
    /// （工具面 -70%），实测后回退了：调用方在上下文被压缩后不知道要先查 schema，
    /// 约 40k token（1M 上下文的 4%）才建出一个项目。**省 token 不能以「调用方要
    /// 额外查一次」为代价**——多一层间接就是多一次会失败的猜测。
    ///
    /// 这条测试钉住这个方向：不要再把它换成需要额外查询的投影。
    #[test]
    fn dispatch_schema_is_inlined_in_full() {
        // 与 rmcp 的 schema_for_input 同款口径（draft2020_12）。
        let generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
        let schema = serde_json::to_value(generator.into_root_schema_for::<DispatchParams>())
            .expect("DispatchParams schema 应当可序列化");
        let text = schema.to_string();
        let defs = schema.get("$defs").and_then(|node| node.as_object());
        let count = defs.map(|defs| defs.len()).unwrap_or(0);
        assert!(
            count >= 40,
            "完整 schema 应当内联整套协议图（约 46 个 $defs），实际 {count} 个"
        );
        assert!(
            text.len() > 30_000,
            "完整 schema 应当是 30 KB 量级，实际 {} 字节",
            text.len()
        );
        // Both the shared edits and scope-specific tables must stay visible.
        for operation in [
            "set-amount",
            "set-term-coefficient",
            "add-mechanic",
            "table",
            "set-order",
            "set-value",
            "inherit-settings",
            "localize-settings",
        ] {
            assert!(
                text.contains(&format!(r#""{operation}""#)),
                "missing {operation}"
            );
        }
        // Clients copy the examples from tools/list. Exercise the published
        // JSON itself, so a stale spelling cannot survive a message migration.
        let help = schema["properties"]["message"]["description"]
            .as_str()
            .unwrap();
        let mut examples = std::collections::BTreeSet::new();
        for example in help.split('`').filter(|s| s.starts_with('{')) {
            let value: serde_json::Value = serde_json::from_str(example).unwrap();
            let parsed: DispatchParams = serde_json::from_value(serde_json::json!({
                "message": value,
            }))
            .unwrap_or_else(|e| panic!("{example}: {e}"));
            assert_eq!(serde_json::to_value(parsed.message).unwrap(), value);
            examples.insert(value["scope"].as_str().unwrap().to_owned());
        }
        for scope in ["edit", "settings", "factory", "universe"] {
            assert!(
                examples.contains(scope),
                "missing dispatch example for {scope}"
            );
        }

        // 全部 scope 都在（schemars 派生，不存在手写清单漂移）。
        for scope in [
            "application",
            "project",
            "factory",
            "universe",
            "edit",
            "settings",
            "inspection",
            "disable-incompatible",
            "history",
        ] {
            assert!(
                text.contains(&format!(r#""{scope}""#)),
                "schema 里缺少 scope {scope}"
            );
        }
    }

    #[test]
    fn dispatch_never_drops_misnamed_write_guards_or_retry_keys() {
        use serde_json::{from_value, json};

        let message = json!({"scope":"edit","action":{
            "project":1,"target":{"factory":2},"action":{"set-name":{"name":"next"}}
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
        let factory = json!({"factory":2});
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
    fn dispatch_rejects_old_edits_and_misrouted_table_actions() {
        use serde_json::json;
        for message in [
            json!({"scope":"factory","action":{"project":1,"factory":2,"action":{"solve":"recompute"}}}),
            json!({"scope":"project","action":{"project":1,"action":{"rename-universe":{"universe":3,"name":"x"}}}}),
            json!({"scope":"universe","action":{"project":1,"universe":3,"action":{"target":{"set-amount":{"target":4,"amount":2.}}}}}),
            json!({"scope":"edit","action":{"project":1,"target":{"universe":3},"action":{
                "table":{"target":{"set-amount":{"target":4,"amount":2.}}}
            }}}),
            json!({"scope":"edit","action":{"project":1,"target":{"factory":2},"action":{
                "mechanic-list":{"add":{"kind":"recipe"}}
            }}}),
        ] {
            let result = serde_json::from_value::<DispatchParams>(json!({"message":message}));
            assert!(result.is_err(), "unexpectedly accepted {message}");
        }
    }

    /// 量一遍工具面，并把明细打出来——**只测量，不设优化目标**。
    ///
    /// 尺寸不是要优化的指标（判据是「每个成功完成的任务花多少 token」，见上面
    /// dispatch_schema_is_inlined_in_full 的说明）。这里只留一个很松的天花板，
    /// 防止重复内联之类的意外把工具面搞爆。
    #[test]
    fn tool_surface_is_measured() {
        let tools = MetatorioMcp::base_tool_router().list_all();
        let mut total = 0usize;
        let mut rows: Vec<(String, usize)> = Vec::new();
        for tool in &tools {
            // 与真实客户端一致：只转发 name / description / inputSchema。
            let payload = serde_json::json!({
                "name": tool.name.to_string(),
                "description": tool.description.as_deref().unwrap_or(""),
                "inputSchema": tool.input_schema,
            });
            // 与客户端实际计价口径一致：DSH 的 token 计量是 JSON 字符数（UTF-16）/ 4。
            let size = serde_json::to_string(&payload).unwrap().chars().count();
            total += size;
            rows.push((tool.name.to_string(), size));
        }
        rows.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        println!(
            "工具面 {} 个，合计 {total} 字符（DSH 计量约 {} tokens）",
            tools.len(),
            total / 4
        );
        for (name, size) in &rows {
            println!("  {name:26} {size:7}");
        }
        // 很松的天花板：只挡「意外重复内联」这类事故，不挡刻意设计。
        assert!(total < 150_000, "工具面涨到 {total} 字符：{rows:?}");
    }

    #[test]
    fn universe_workspaces_are_discoverable_and_have_a_distinct_query_scope() {
        let document: AppDocument = serde_json::from_value(
            serde_json::json!({"projects":[{"id":1,"universes":[{"id":3,"name":"宇宙"}]}]}),
        )
        .unwrap();
        let state = metatorio_runtime::RuntimeState::new(document).unwrap();
        let index = planning::project_index(
            &state.read_snapshot(),
            ProjectId(1),
            PageParams::default().resolve(),
            &mut PageReport::default(),
        )
        .unwrap();
        assert_eq!(index["universes"][0]["id"], 3);
        assert_eq!(index["universes"][0]["name"], "宇宙");
        let params: PlanningStateParams = serde_json::from_value(
            serde_json::json!({"project":1,"universe":3,"mechanic":9,"recompute":true}),
        )
        .unwrap();
        assert_eq!(params.universe, Some(3));
        assert_eq!(params.factory, None);
    }
}
