use super::{McpError, Page, PageParams, PageReport, analysis_job};
use crate::{app, host::Host};
use metatorio_games::Capability;
use metatorio_runtime::{EditGuard, FactoryId, ProjectId, factorio::network::Network};
use rmcp::model::CallToolResult;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    project: ProjectId,
    factory: FactoryId,
    /// 分区算法 ID。省略时首次使用宿主默认值，续读沿用原算法。
    provider: Option<String>,
    /// 上一页或 get_planning_state 返回的 edit_guard。
    expected: Option<EditGuard>,
    /// 首次省略。分区结果截断时返回 run_id，翻页请传回原值。
    run_id: Option<String>,
    /// 分配记录数，默认 50，最多 1000。
    limit: Option<usize>,
    /// 从第几条分配记录开始。非零时必须提供 run_id。
    offset: Option<usize>,
}

// An edit guard pins the inputs, not the choice of optimum or the provider's
// traversal order. Retain only the validated report, never an LP or catalog.
struct Partition {
    factory: FactoryId,
    analysis: app::FactoryClusterAnalysis,
    total: usize,
}

pub(super) async fn analyze(
    host: &Arc<dyn Host>,
    req: Request,
) -> Result<CallToolResult, McpError> {
    let page = PageParams {
        offset: req.offset,
        limit: req.limit,
    }
    .resolve();
    let tasks = host.state().documents().tasks();
    let invalid = |e: String| McpError::invalid_params(e, None);
    if let Some(run_id) = req.run_id {
        let id = analysis_job(&run_id)?;
        let (running, saved) = tasks.resume::<Partition>(&id).map_err(invalid)?;
        let saved = saved.ok_or_else(|| invalid("分区结果已释放，请重新分析".into()))?;
        let guard = &saved.analysis.edit_guard;
        if guard.project != req.project
            || saved.factory != req.factory
            || req
                .provider
                .as_ref()
                .is_some_and(|p| p != &saved.analysis.provider)
            || req.expected.as_ref().is_some_and(|g| g != guard)
        {
            return Err(invalid("分区结果与请求的工程、工厂、算法或版本不符".into()));
        }
        let answer = members(&saved, page, Some(&run_id));
        if !app::with_runtime(host.state(), |r| {
            Ok(r.edit_guard(req.project).as_ref().ok() == Some(guard))
        })
        .map_err(invalid)?
        {
            return Err(invalid("工程、游戏数据或分区算法已变化，请重新分析".into()));
        }
        running.check().map_err(invalid)?;
        return Ok(answer);
    }
    if page.offset != 0 {
        return Err(invalid("请先从第 0 条分析，再用返回的 run_id 翻页".into()));
    }
    let analysis =
        app::analyze_factory_clusters(host, req.project, req.factory, req.provider, req.expected)
            .await
            .map_err(invalid)?;
    let r = &analysis.report;
    let total = r.zones.iter().map(|z| z.members.len()).sum::<usize>() + r.unassigned.len();
    let result = Partition {
        factory: req.factory,
        analysis,
        total,
    };
    if total <= page.limit {
        return Ok(members(&result, page, None));
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let serial = NEXT
        .try_update(Relaxed, Relaxed, |n| n.checked_add(1))
        .map_err(|_| McpError::internal_error("分区结果编号已用尽", None))?;
    let run_id = format!("network-{}-{serial}", result.analysis.edit_guard.session);
    let id = analysis_job(&run_id)?;
    let running = tasks.begin(&id).map_err(invalid)?;
    let answer = members(&result, page, Some(&run_id));
    running.retain(Arc::new(result), 4).map_err(invalid)?;
    Ok(answer)
}

fn members(result: &Partition, page: Page, run_id: Option<&str>) -> CallToolResult {
    let analysis = &result.analysis;
    let r = &analysis.report;
    // A page of zones each containing an unbounded number of members would
    // still serialize the entire factory for a single large production line.
    let members: Vec<_> = r
        .zones
        .iter()
        .enumerate()
        .flat_map(|(i, z)| z.members.iter().map(move |m| (Some(i), Some(z), m)))
        .chain(r.unassigned.iter().map(|m| (None, None, m)))
        .skip(page.offset)
        .take(page.limit)
        .map(|(index, zone, member)| {
            json!({
                "zone_index":index, "zone":zone.map(|z| &z.name),
                "anchor":zone.and_then(|z| z.anchor.as_ref()), "member":member
            })
        })
        .collect();
    let mut pages = PageReport::default();
    pages.record("members", result.total, members.len());
    CallToolResult::structured(json!({
        "game": Network::GAME, "capability": Network::ID, "provider": analysis.provider,
        "project": analysis.edit_guard.project, "factory": result.factory,
        "run_id": run_id, "edit_guard": analysis.edit_guard,
        "zones": r.zones.len(), "unassigned": r.unassigned.len(), "members": members,
        "inter_zone_links": r.inter_zone_links, "inter_zone_transport": r.inter_zone_transport,
        "split_mechanics": r.split_mechanics, "extra_rounded_machines": r.extra_rounded_machines,
        "cyclic_groups": r.cyclic_groups, "page": pages.value(page),
    }))
}
