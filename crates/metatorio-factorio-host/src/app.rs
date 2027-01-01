//! Factorio services registered in a live document workspace.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::host::FactorioHost;
#[cfg(test)]
use metatorio_core::{DualVar, IdWithQuality, LocalActivity};
#[cfg(any(feature = "mcp", test))]
use metatorio_data::locale::{self as rich_text, normalize_for_match};
use metatorio_data::locale::localized_name;
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::TechnologyMaxLevel;
use metatorio_data::{
    AccumulatorComponent, BeaconComponent, CraftingMachineComponent, EntityComponent,
    MiningDrillComponent, ModuleComponent, OffshorePumpComponent, RecipeComponent,
    ResourceEntityComponent, TechnologyComponent,
};
use metatorio_runtime::factorio::browse::{Browser, Prototype};
use metatorio_runtime::{
    ScopedSolution,
    analysis::AnalysisScope,
    id::{FactoryId, ProjectId},
    message::{AppMessage, RuntimeCommand, ScopeAction, SolveAction},
    prototype::{
        effective_recipe_categories, effective_resource_category, fluid_fuel_info, fluid_tags,
        item_fuel_info, item_tags,
    },
    solve::{Runtime, WorkspaceId},
    state::DispatchResult,
};
use metatorio_tasks::CancellationToken;
use metatorio_workspace::DocumentHost;
use serde::{Deserialize, Serialize};

// 求解任务调度（长求解移出 `Mutex<Runtime>`）。
use crate::solve_jobs;

#[cfg(any(feature = "mcp", test))]
mod requests;
#[cfg(any(feature = "mcp", test))]
use requests::DispatchCache;
#[cfg(any(feature = "mcp", test))]
pub(crate) use requests::{Claimed, RequestClaim, RequestKind, RequestSource, claim_request_id};

/// 内嵌最小游戏数据 dump，保证应用开箱即可测试求解；实际使用可通过界面加载真实游戏数据。
pub(crate) const DEMO_DUMP: &str = include_str!("../../../assets/demo_dump.json");

mod session;
pub use session::FactorioEditor;
#[cfg(any(feature = "mcp", test))]
mod background;
#[cfg(all(test, feature = "highs"))]
use background::queued_auto_plan;
#[cfg(any(feature = "mcp", test))]
pub(crate) use background::{AutoPlanState, spawn_auto_plan};

const STALE_PLAN: &str = "stale-plan";

mod contexts;
pub use contexts::*;
mod install;
pub use install::*;
mod icons;
pub(crate) use icons::*;
mod export;
pub(crate) use export::*;
mod index;
pub use index::*;
mod names;
pub use names::*;
mod queries;
pub use queries::*;
mod commands;
pub(crate) use commands::*;
mod dispatch;
pub use dispatch::*;
mod sync;
pub use sync::*;

pub use metatorio_runtime::factorio::browse::PrototypeDetail;
pub use metatorio_runtime::suggestion::Suggestion;

mod flow;
#[cfg(test)]
use flow::mechanic_flow_from_snapshot;
#[cfg(test)]
pub(crate) use flow::request as preview_request;
pub use flow::{
    MECHANIC_FLOW_BATCH_LIMIT, MechanicColumn, MechanicPreview, PickerTarget, PreviewRequest,
    ProcessPreview, ProductionPreview, mechanic_options, mechanic_preview, mechanic_preview_batch,
    natural_sources, preview_local_edit, preview_template, process_preview,
};
#[cfg(feature = "mcp")]
pub(crate) use flow::{focus_row, focus_template, read_options};
pub(crate) fn emit<T: Serialize>(host: &Arc<dyn FactorioHost>, event: &str, payload: T) {
    let payload = serde_json::to_value(payload).unwrap_or(serde_json::Value::Null);
    host.emit(event, payload);
}

/// 短暂持有 runtime 锁执行一段逻辑（**不得跨 `await`**）。
pub(crate) fn with_runtime<T>(
    state: &FactorioEditor,
    f: impl FnOnce(&mut Runtime) -> Result<T, String>,
) -> Result<T, String> {
    let mut runtime = state.runtime.lock()?;
    f(&mut runtime)
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProjectFileOpen {
    pub notices: Vec<metatorio_runtime::Diagnostic>,
    pub path: String,
    pub projects: Vec<ProjectId>,
    pub reused: bool,
}

mod cache;
mod catalog;
pub use catalog::{CatalogLabels, catalog_labels, processes::*};
#[cfg(any(feature = "mcp", test))]
pub(crate) use catalog::{catalog_for_store, catalog_index_for};
mod profiles;
pub use profiles::{ProfileSummary, install_profile, preview_profile, profile_rules};

mod analysis;
pub use analysis::*;
mod production;
mod project_io;
use project_io::SaveTo;
#[cfg(test)]
use project_io::persist_project;
#[cfg(test)]
pub(crate) use project_io::prepare_test_destination;
pub use project_io::{
    import_project_copy, open_project_file, project_path_text, project_save_path,
};
#[cfg(test)]
mod browser_tests;

#[cfg(test)]
mod fusion_tests;
#[cfg(test)]
mod tests;
