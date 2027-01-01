//! Read the installed catalog and manage its immutable profiles.
use super::*;

#[derive(Debug, serde::Deserialize, JsonSchema)]
pub(super) struct InspectPrototype {
    context_id: Option<String>,
    kind: String,
    name: String,
    provider: Option<String>,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
pub(super) struct SuggestFlow {
    context_id: Option<String>,
    resource: metatorio_core::Resource,
    provider: Option<String>,
    #[serde(flatten)]
    page: PageParams,
}

fn prototype_page<T: serde::Serialize>(
    context_id: &str,
    qualities: &[String],
    total: usize,
    matched_total: usize,
    entries: &[T],
    page: Page,
) -> CallToolResult {
    let mut report = PageReport::default();
    report.record("entries", matched_total, entries.len());
    let mut value = serde_json::json!({
        "context_id": context_id,
        "qualities": qualities,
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
pub(super) struct ListPrototypesParams {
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
pub(super) struct LocalizedNamesParams {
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

#[tool_router(router = catalog_tools, vis="pub(super)")]
impl FactoryTools {
    #[tool(
        description = "从游戏采集 JSON 原文或已登记的可重放副本读取升级选项，试改字段。只使用宿主已安装的编译器。返回限制和整套规则的 rules_revision，未通过时不产生版本号。"
    )]
    pub(super) async fn preview_profile(
        &self,
        Parameters(params): Parameters<profiles::Preview>,
    ) -> Result<CallToolResult, McpError> {
        profiles::preview(&self.host, params).await
    }

    #[tool(
        description = "用 preview_profile 相同的输入和 rules_revision 生成独立的游戏数据副本。不会切换项目或全局上下文。"
    )]
    pub(super) async fn publish_profile(
        &self,
        Parameters(params): Parameters<profiles::Publish>,
    ) -> Result<CallToolResult, McpError> {
        profiles::publish(&self.host, params).await
    }

    #[tool(
        description = "列出游戏数据上下文、来源、升级规则摘要和激活状态。用 preview_profile 试改升级。只为单个项目切换时，用 dispatch 传 {scope: project, action: {project: id, action: {set-context: {context: context_id}}}} 和读取时的 expected。"
    )]
    pub(super) async fn list_contexts(&self) -> Result<CallToolResult, McpError> {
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
    pub(super) async fn prototype_detail(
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
    pub(super) async fn suggest(
        &self,
        Parameters(params): Parameters<SuggestFlow>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.host.state();
        let id = resolve_context_id(state, params.context_id.as_deref())
            .map_err(|e| McpError::invalid_params(e, None))?;
        let page = params.page.resolve();
        let result = suggest(
            state,
            &id,
            params.resource,
            params.provider.as_deref(),
            page.offset,
            page.limit,
        )
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
        let mut report = PageReport::default();
        report.record("suggestions", result.total, result.entries.len());
        let entries = result.into_suggestions();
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
    pub(super) async fn list_prototypes(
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
        if kind
            .as_deref()
            .is_some_and(|name| name.trim().eq_ignore_ascii_case("process"))
        {
            let (qualities, total, result) = if context_id.is_empty() {
                (
                    Vec::new(),
                    0,
                    ProcessPage {
                        matched: 0,
                        entries: Vec::new(),
                        selection: Default::default(),
                    },
                )
            } else {
                read_catalog(state, &context_id, None, move |store, labels| {
                    Ok((
                        store.quality_order().to_vec(),
                        metatorio_core::Processes::modes(store).len(),
                        list_processes(store, labels, needle.as_deref(), page.offset, page.limit),
                    ))
                })
                .await
                .map_err(|e| McpError::invalid_params(e, None))?
            };
            return Ok(prototype_page(
                &context_id,
                &qualities,
                total,
                result.matched,
                &result.entries,
                page,
            ));
        }
        let index = catalog_index_for(state, &context_id)
            .await
            .map_err(|error| {
                McpError::invalid_params(format!("list_prototypes 执行失败: {error}"), None)
            })?;
        let matched = filter_index_entries(&index.entries, kind.as_deref(), needle.as_deref());
        let entries = &matched[page.window(matched.len())];
        Ok(prototype_page(
            &index.context_id,
            &index.qualities,
            index.entries.len(),
            matched.len(),
            entries,
            page,
        ))
    }

    /// 名字 ↔ 本地化名互查：把求解结果里的 id 换成人话，或把群友口述的名字换成 id。
    #[tool(description = "原型名 ↔ 本地化名互查。`queries` 里可以给原始原型 id\
        （如 `iron-gear-wheel`），也可以给玩家口中的本地化名（如 `铁齿轮`）；每个查询\
        同时返回 id 和本地化名的精确匹配，以及前缀/子串的模糊匹配，每条命中都带\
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
        `exact` 保留所有匹配，包括相同译名或仅分隔符不同的多个原型。请核对 `name` 和 `kind`，\
        不要默认选择首项。每个查询的 `partial` 和 `typo` 分别按 `limit_per_query`\
        （默认 8、最多 50）截断，每次调用最多接受 50 个查询。")]
    pub(super) async fn localized_names(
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
