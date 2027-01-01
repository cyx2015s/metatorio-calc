//! Factory analyses and their interaction with external models.
use super::*;

#[derive(Debug, serde::Deserialize, JsonSchema)]
pub(super) struct AnalysisParams {
    /// 每次查询的唯一标识。前沿成功后同时保留返回的 frontier_ticket。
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
#[serde(deny_unknown_fields)]
pub(super) struct FrontierSelection {
    pub(super) run_id: String,
    /// analyze_factory 对这份前沿签发的票据，必须原样传回。
    pub(super) frontier_ticket: String,
    pub(super) index: usize,
}

#[derive(Debug, serde::Deserialize, JsonSchema)]
pub(super) struct FrontierInspection {
    run_id: String,
    /// analyze_factory 对这份前沿签发的票据，必须原样传回。
    frontier_ticket: String,
    index: usize,
    #[serde(flatten)]
    page: PageParams,
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Exchange {
    run_id: String,
    project: metatorio_factorio_project::ProjectId,
    factory: metatorio_factorio_project::FactoryId,
    /// 原生模型与单向交换端口。推荐把预览的 revision 放到 expected_revision。
    input: crate::app::exchange::Input,
    /// 在其他工具中读取的工程编辑版本，传入后会在试算前核对。
    expected: Option<metatorio_runtime::EditGuard>,
    #[serde(flatten)]
    page: PageParams,
}

#[tool_router(router = analysis_tools, vis="pub(super)")]
impl FactoryTools {
    #[tool(
        description = "只读分析工厂网络分区。provider 可指定 factorio/network 下的实现。members 按分配记录分页，同一机制可拆至多区（zone_index 从 0 起，null 为公共设施或边界）。首次省略 run_id，从第 0 条开始。结果截断时，用返回的 run_id 和 offset 续读同一份分区，完成后可用 cancel_analysis 释放。宿主保留最近四份分页结果，失效时请重新分析。"
    )]
    pub(super) async fn analyze_factory_clusters(
        &self,
        Parameters(params): Parameters<network::Request>,
    ) -> Result<CallToolResult, McpError> {
        network::analyze(&self.host, params).await
    }

    #[tool(
        description = "只读分析工厂。query=recipe-loss 计算当前目标的影子价格、检验数和亏模度，用 recipe-quotes 且 candidates=false 以当前影子价格试算新增候选。recipe-loss 且 candidates=true 重算候选最优解。两种候选报价均按物理顺序分页，等效配置可能共用求解变量，用量只归入实际选中的配置。用相同 run_id 和 resume_quotes=true 在同一组影子价格下翻页或按 recipe 原型 ID 子串筛选，完成后调用 cancel_analysis。也可用 frontier 请求两项最小化指标。轴和预算可嵌入 linear 版本 1 指标，宇宙工厂每项需指定地点。candidates=true 展开自动规划候选并严格供给。流量为每秒，功率用 MW。前沿点索引从 0 起，指定 point 看明细。保留返回的 run_id 和 frontier_ticket 以查看或应用这份前沿。"
    )]
    pub(super) async fn analyze_factory(
        &self,
        Parameters(params): Parameters<AnalysisParams>,
    ) -> Result<CallToolResult, McpError> {
        let page = params.page.resolve();
        let id = analysis_job(&params.run_id)?;
        let AnalysisPublication {
            mut report,
            frontier_ticket,
        } = if crate::app::PriceMode::for_request(&params.request).is_some() {
            crate::app::read_quotes(
                &self.host,
                id,
                crate::app::QuoteRead::Tool {
                    request: params.request,
                    resume: params.resume_quotes.unwrap_or(page.offset != 0),
                },
                page.offset,
                Some(page.limit),
                params.recipe.clone(),
            )
            .await
            .map(AnalysisPublication::read_only)
        } else {
            if params.resume_quotes.is_some() {
                return Err(McpError::invalid_params(
                    "只有新增试算和候选重算的配方报价可以续读",
                    None,
                ));
            }
            crate::app::analyze_snapshot(&self.host, id, params.request, params.point).await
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
                for (index, point) in f.points.iter_mut().enumerate() {
                    if params.point == Some(index) {
                        trim_point(&mut pages, point, page);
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
        let mut answer = serde_json::json!({
            "run_id":params.run_id, "report":report, "detail_index":params.point, "page":pages.value(page),
        });
        if let Some(ticket) = frontier_ticket {
            answer["frontier_ticket"] = ticket.into();
        }
        Ok(CallToolResult::structured(answer))
    }

    #[tool(
        description = "用 analyze_factory 返回的 run_id、frontier_ticket 与从 0 起的 index 分页查看前沿折点，不重算也不修改工厂。"
    )]
    pub(super) async fn inspect_frontier(
        &self,
        Parameters(params): Parameters<FrontierInspection>,
    ) -> Result<CallToolResult, McpError> {
        let page = params.page.resolve();
        let mut point = crate::app::inspect_frontier(
            &self.host,
            &analysis_job(&params.run_id)?,
            &params.frontier_ticket,
            params.index,
        )
        .map_err(|e| McpError::invalid_params(e, None))?;
        let mut pages = PageReport::default();
        trim_point(&mut pages, &mut point, page);
        Ok(CallToolResult::structured(serde_json::json!({
            "run_id": params.run_id, "frontier_ticket": params.frontier_ticket,
            "index": params.index, "point": point, "page": pages.value(page),
        })))
    }

    #[tool(
        description = "明确确认后才应用一次已有的前沿预览。传入 analyze_factory 的 run_id、frontier_ticket 和从 0 起的 index。会修改工厂并重解，可以一次撤销。"
    )]
    pub(super) async fn apply_frontier(
        &self,
        Parameters(params): Parameters<FrontierSelection>,
    ) -> Result<CallToolResult, McpError> {
        let result = crate::app::apply_frontier(
            &self.host,
            &analysis_job(&params.run_id)?,
            &params.frontier_ticket,
            params.index,
            None,
        )
        .await
        .map_err(|e| McpError::invalid_params(e, None))?;
        Ok(CallToolResult::structured(serde_json::json!({
            "revision":result.revision,"changed":result.changed,"history":result.history
        })))
    }

    #[tool(
        description = "联合试算严格供给的工厂与外部模型。仅使用已启用机制和外部完整有限目录，不写回。先用 evaluate_activity_catalog 预览假设，关联 item/s 或 W 的单向零平衡行。总成本含工厂外供和预算罚值。"
    )]
    pub(super) async fn analyze_exchange(
        &self,
        Parameters(params): Parameters<Exchange>,
    ) -> Result<CallToolResult, McpError> {
        exchange(&self.host, params).await
    }
}

fn trim_point(
    report: &mut PageReport,
    point: &mut metatorio_runtime::analysis::PlanPoint,
    page: Page,
) {
    report.trim(&mut point.mechanics, "mechanics", page);
    report.trim(&mut point.supplies, "supplies", page);
    report.trim(&mut point.binding, "binding", page);
    report.trim(&mut point.limits, "limits", page);
    report.trim(&mut point.inspections, "inspections", page);
}

async fn exchange(state: &FactorioEditor, params: Exchange) -> Result<CallToolResult, McpError> {
    let mut output = crate::app::exchange::analyze(
        state,
        analysis_job(&params.run_id)?,
        params.project,
        params.factory,
        params.input,
        params.expected,
    )
    .await
    .map_err(|e| McpError::invalid_params(e, None))?;
    let mut pages = metatorio_game_mcp::paging::Pages::new(params.page);
    let report = &mut output.report;
    pages.trim("mechanics", &mut report.mechanics);
    pages.trim("supplies", &mut report.supplies);
    pages.trim("limits", &mut report.limits);
    pages.trim("ports", &mut report.ports);
    pages.trim("activities", &mut report.activities);
    pages.trim("activity_units", &mut output.activity_units);
    pages.trim("rows", &mut report.rows);
    pages.trim("row_units", &mut output.row_units);
    Ok(CallToolResult::structured(serde_json::json!({
        "run_id":params.run_id,"exchange":output,"page":pages.finish(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn factory_analysis_tools_publish_the_same_typed_queries_and_paginate_independently() {
        use metatorio_runtime::analysis::AnalysisQuery;
        let tools = FactoryTools::analysis_tools().list_all();
        for name in ["analyze_factory", "inspect_frontier", "apply_frontier"] {
            assert!(tools.iter().any(|tool| tool.name == name));
        }
        let params: AnalysisParams = serde_json::from_value(serde_json::json!({
            "run_id":"research",
            "request":{"project":1, "scope":2,"candidates":false,"query":"recipe-quotes"},
            "recipe":"iron", "limit":2, "offset":3,
        }))
        .unwrap();
        assert_eq!(params.request.scope, FactoryId(2));
        assert!(matches!(params.request.query, AnalysisQuery::RecipeQuotes));
        assert_eq!(params.page.resolve().limit, 2);
        assert_eq!(params.page.resolve().offset, 3);
        let params: AnalysisParams = serde_json::from_value(serde_json::json!({
            "run_id":"science","request":{"project":1,"scope":3,"candidates":true,
            "query":{"frontier":{"x":"external-cost","y":"power","budget":48,"tolerance":1e-6,
                "budgets":[{"metric":"machines","max":200}]}}}
        }))
        .unwrap();
        assert!(matches!(
            params.request.query,
            AnalysisQuery::Frontier { .. }
        ));
    }
}
