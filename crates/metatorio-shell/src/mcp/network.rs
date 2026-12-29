use super::{McpError, PageParams, PageReport};
use crate::{app, host::Host};
use metatorio_games::Capability;
use metatorio_runtime::{EditGuard, FactoryId, ProjectId, factorio::network::Network};
use rmcp::model::CallToolResult;
use serde_json::json;
use std::sync::Arc;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    project: ProjectId,
    factory: FactoryId,
    /// 分区算法 ID。省略时使用此宿主对 factorio/network 的选择。
    provider: Option<String>,
    /// 上一页或 get_planning_state 返回的 edit_guard。
    expected: Option<EditGuard>,
    /// 分配记录数，默认 50，最多 1000。
    limit: Option<usize>,
    offset: Option<usize>,
}

pub(super) async fn analyze(
    host: &Arc<dyn Host>,
    req: Request,
) -> Result<CallToolResult, McpError> {
    let analysis =
        app::analyze_factory_clusters(host, req.project, req.factory, req.provider, req.expected)
            .await
            .map_err(|e| McpError::invalid_params(e, None))?;
    let r = analysis.report;
    let page = PageParams {
        offset: req.offset,
        limit: req.limit,
    }
    .resolve();
    // A page of zones each containing an unbounded number of members would
    // still serialize the entire factory for a single large production line.
    let total = r.zones.iter().map(|z| z.members.len()).sum::<usize>() + r.unassigned.len();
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
    pages.record("members", total, members.len());
    Ok(CallToolResult::structured(json!({
        "game": Network::GAME, "capability": Network::ID, "provider": analysis.provider,
        "project": req.project, "factory": req.factory, "edit_guard": analysis.edit_guard,
        "zones": r.zones.len(), "unassigned": r.unassigned.len(), "members": members,
        "inter_zone_links": r.inter_zone_links, "inter_zone_transport": r.inter_zone_transport,
        "split_mechanics": r.split_mechanics, "extra_rounded_machines": r.extra_rounded_machines,
        "cyclic_groups": r.cyclic_groups, "page": pages.value(page),
    })))
}
