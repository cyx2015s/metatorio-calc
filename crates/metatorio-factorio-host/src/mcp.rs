//! Factorio workspace tools share the document host and MCP transport of
//! their installation. Each group contributes its rmcp declarations once.
use crate::app::*;
use crate::host::FactorioHost;
use metatorio_game_mcp::{
    GameServer, analysis_job,
    paging::{Page, PageParams, PageReport, truncation_hint},
};
use rmcp::{
    ErrorData as McpError,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
};
use schemars::JsonSchema;
use std::sync::Arc;

use metatorio_core::{BeaconConfig, DualVar, IdWithQuality, ModuleConfig, dual_var::role as port};
use metatorio_data::FluidComponent;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_runtime::analysis::AnalysisScope;
use metatorio_runtime::document::AutoBeaconPlan;
use metatorio_runtime::message::{
    AppMessage, ExternalInputAction, ExternalPrice, FactoryContextAction, NewTarget,
    PlanningAction, ScopeAction, SettingAction, TargetAction,
};
use metatorio_runtime::settings::fields;
use metatorio_runtime::{FactoryId, ProjectId};
use planning::PlanningRead;
use planning::solutions;
use queries::{
    effective_page, page_overrides, production_detail, stale_read, verify_expansion_read,
};
use writes::{Admission, Write};

mod analyses;
mod catalog;
mod edits;
mod network;
mod plan;
mod planning;
mod profiles;
mod queries;
mod writes;

#[derive(Clone)]
struct FactoryTools {
    host: Arc<dyn FactorioHost>,
    server: GameServer,
}

impl FactoryTools {
    fn routes(state: &FactorioEditor) -> ToolRouter<Self> {
        let mut routes = Self::edit_tools()
            + Self::query_tools()
            + Self::plan_tools()
            + Self::analysis_tools()
            + Self::catalog_tools();
        // Unavailable providers leave manual editing and the remaining tools usable.
        let games = state.games();
        let mut require =
            |tool: fn() -> rmcp::model::Tool,
             check: fn(&metatorio_games::Games) -> Result<(), String>| {
                if !matches!(&games, Ok(games) if check(games).is_ok()) {
                    routes.remove_route(&tool().name);
                }
            };
        // These commands accept a provider ID. A default is optional.
        require(Self::suggest_tool_attr, |g| {
            g.alternatives::<metatorio_runtime::suggestion::Recommendations>()
                .map(drop)
        });
        require(Self::prototype_detail_tool_attr, |g| {
            g.alternatives::<metatorio_runtime::factorio::browse::Browser>()
                .map(drop)
        });
        require(Self::analyze_factory_clusters_tool_attr, |g| {
            g.alternatives::<metatorio_runtime::factorio::network::Network>()
                .map(drop)
        });
        // A workspace planning job always uses the configured default.
        require(
            Self::auto_plan_tool_attr,
            metatorio_runtime::solve::planning::check_available,
        );
        routes
    }
}

/// Only factory operations await workspace startup. Other tools can already
/// use the shared task group, including cancellation of long computations.
pub fn mount(server: GameServer, host: Arc<dyn FactorioHost>) -> Result<GameServer, String> {
    if !Arc::ptr_eq(server.documents(), host.state().documents()) {
        return Err("工厂工具与游戏工具须共用当前宿主的文档会话".into());
    }
    server.register(FactoryTools::routes(host.state()), move |server| {
        let host = host.clone();
        let server = server.clone();
        async move {
            host.state().wait_for_startup().await;
            FactoryTools { host, server }
        }
    })
}

#[cfg(test)]
use {
    analyses::FrontierSelection,
    edits::DispatchParams,
    plan::{AutoPlanParams, AutoPlanTarget, auto_plan_body_messages, resolve_auto_plan_targets},
    queries::{PlanningStateParams, verify_solve_read},
    rmcp::ServerHandler,
};
#[cfg(test)]
mod activity_tests;
#[cfg(test)]
mod auto_plan_assets_tests;
#[cfg(test)]
mod startup_tests;
#[cfg(test)]
mod test_client;
