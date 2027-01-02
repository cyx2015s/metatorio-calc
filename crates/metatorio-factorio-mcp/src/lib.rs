//! Factorio workspace tools share the document host and MCP transport of
//! their installation. Each group contributes its rmcp declarations once.
#![forbid(unsafe_code)]
use metatorio_factorio_catalog::prototype::fluid_temperature_range;
use metatorio_factorio_host::app::*;
mod background;
mod requests;
use background::{AutoPlanState, Plans};
use metatorio_game_mcp::{
    GameServer, analysis_job,
    paging::{Page, PageParams, PageReport, truncation_hint},
};
use requests::{
    Claimed, DispatchCache, RequestClaim, RequestKind, RequestSource, claim_request_id,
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
use metatorio_factorio_model::AutoBeaconPlan;
use metatorio_factorio_model::ExternalPrice;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_factorio_project::message::{
    AppMessage, ExternalInputAction, FactoryContextAction, NewTarget, PlanningAction, ScopeAction,
    SettingAction, TargetAction,
};
use metatorio_factorio_project::settings::fields;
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
    host: Arc<FactorioEditor>,
    server: GameServer,
    session: Arc<Session>,
}

#[derive(Default)]
struct Session {
    requests: Arc<DispatchCache>,
    plans: Plans,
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
            metatorio_factorio_engine::planning::check_available,
        );
        routes
    }
}

/// Add project operations to the same router, after the editor is initialized.
pub fn mount(server: GameServer, host: Arc<FactorioEditor>) -> Result<GameServer, String> {
    Ok(FactoryTools::install(server, host)?.server)
}

impl FactoryTools {
    /// A filtered server keeps the same request and planning state as its
    /// parent. Route availability is read from the actual caller's server.
    fn install(server: GameServer, host: Arc<FactorioEditor>) -> Result<Self, String> {
        if !host.documents().same_instance(server.documents()) {
            return Err("工厂工具与游戏工具须共用当前宿主的文档会话".into());
        }
        let session = Arc::<Session>::default();
        let routes = Self::routes(&host);
        let mounted = session.clone();
        let editor = host.clone();
        let server = server.register(routes, move |server| {
            let tools = Self {
                host: editor.clone(),
                server: server.clone(),
                session: mounted.clone(),
            };
            async move {
                tools.host.resume().await;
                tools
            }
        })?;
        Ok(Self {
            host,
            server,
            session,
        })
    }
}

#[cfg(test)]
use {
    analyses::FrontierSelection,
    edits::DispatchParams,
    plan::{AutoPlanParams, AutoPlanTarget, auto_plan_body_messages, resolve_auto_plan_targets},
    queries::PlanningStateParams,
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

#[cfg(test)]
const DEMO_DUMP: &str = include_str!("../../../assets/demo_dump.json");

#[cfg(test)]
fn editor() -> FactorioEditor {
    FactorioEditor::with_extensions(metatorio_bundle::BUNDLED.install().unwrap()).unwrap()
}
