//! Tauri 桌面端适配层：将平台中立的 `metatorio-shell` 桥接至 Tauri 2.0 运行时。
//!
//! 核心业务与状态管理完全驻留于 `metatorio-shell`，本层专注负责桌面原生外壳职责：
//! - [`TauriHost`]：基于 Tauri `AppHandle` 实现 [`Host`] 契约（原生事件广播与系统数据目录解析）；
//! - 应用启动与生命周期（[`run`]）：窗口创建、插件集成、MCP 服务启动与上下文缓存恢复；
//! - 类型化 IPC 桥梁：提供与前端通过 `tauri-specta` 绑定的命令与事件处理薄包装；
//! - 平台专属原生集成：跨平台文件选择对话框（`pick_*`）与单实例进程关联调起。

use std::path::PathBuf;
use std::sync::Arc;

use metatorio_core::{Accessible, DualVar};
use metatorio_runtime::id::{FactoryId, MechanicId, ProjectId, UniverseId};
use metatorio_runtime::message::AppMessage;
use metatorio_runtime::state::DispatchResult;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

use metatorio_shell::app::{
    AppState, CatalogIndex, ContextInfo, ContextList, PrototypeDetail, Suggestion,
};
use metatorio_shell::host::Host;

pub use metatorio_shell::Options;
pub use metatorio_shell::mcp;
mod bindings;
pub mod launch;
mod project_files;

/// 用 `AppHandle` 实现 shell 的 `Host`：GUI 副作用（emit / 应用数据目录）在这里落地。
///
/// 与 shell 共享同一个 `Arc<AppState>`——两者生命周期/线程都不保证一致，所以
/// 一律经 `Arc` 共享，不假设谁先谁后。
pub struct TauriHost {
    app: AppHandle,
    state: Arc<AppState>,
}

impl TauriHost {
    fn new(app: AppHandle, state: Arc<AppState>) -> Self {
        Self { app, state }
    }
}

impl Host for TauriHost {
    fn state(&self) -> &AppState {
        &self.state
    }

    fn app_data_dir(&self) -> PathBuf {
        self.app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
    }

    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }
}

type HostState<'a> = State<'a, Arc<TauriHost>>;

/// 从 Tauri 管理的 `Arc<TauriHost>` 取一个 `Arc<dyn Host>` 交给 shell。
fn host_of(state: &HostState<'_>) -> Arc<dyn Host> {
    state.inner().clone()
}

// ── 命令薄包装（原逻辑在 metatorio-shell::app）──────────────────────

#[tauri::command]
#[specta::specta]
async fn load_bundled_dump(host: HostState<'_>) -> Result<ContextInfo, String> {
    metatorio_shell::app::load_bundled_dump(&host_of(&host)).await
}

#[tauri::command]
#[specta::specta]
async fn load_game_context(
    host: HostState<'_>,
    executable_path: String,
    mod_dir: Option<String>,
) -> Result<ContextInfo, String> {
    metatorio_shell::app::load_game_context(&host_of(&host), executable_path, mod_dir).await
}

#[tauri::command]
#[specta::specta]
async fn load_dump(host: HostState<'_>, path: String) -> Result<ContextInfo, String> {
    metatorio_shell::app::load_dump(&host_of(&host), path).await
}

#[tauri::command]
#[specta::specta]
async fn install_profile(
    host: HostState<'_>,
    base: String,
    rules: String,
) -> Result<ContextInfo, String> {
    metatorio_shell::app::install_profile(&host_of(&host), base, rules).await
}

#[tauri::command]
#[specta::specta]
async fn preview_profile(
    host: HostState<'_>,
    base: String,
    input: String,
    changes: Vec<metatorio_shell::activities::editor::Change>,
) -> Result<metatorio_shell::profiles::ProfilePreview, String> {
    let host = host_of(&host);
    tokio::task::spawn_blocking(move || {
        metatorio_shell::app::preview_profile(host.state(), &base, &input, changes)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
async fn profile_rules(host: HostState<'_>, context: String) -> Result<String, String> {
    let host = host_of(&host);
    tokio::task::spawn_blocking(move || metatorio_shell::app::profile_rules(host.state(), &context))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
fn list_contexts(host: HostState<'_>) -> ContextList {
    let host = host_of(&host);
    metatorio_shell::app::list_contexts(host.state())
}

#[tauri::command]
#[specta::specta]
fn icon(host: HostState<'_>, ty: String, name: String, context_id: String) -> Option<Vec<u8>> {
    let host = host_of(&host);
    metatorio_shell::app::icon(host.state(), ty, name, context_id)
}

#[tauri::command]
#[specta::specta]
async fn catalog_index(host: HostState<'_>, context_id: String) -> Result<CatalogIndex, String> {
    metatorio_shell::app::catalog_index(&host_of(&host), context_id).await
}

#[tauri::command]
#[specta::specta]
async fn implicit_sources(
    host: HostState<'_>,
    project: ProjectId,
    factory: FactoryId,
) -> Result<Vec<DualVar>, String> {
    metatorio_shell::app::implicit_sources(&host_of(&host), project, factory).await
}

#[tauri::command]
#[specta::specta]
async fn suggest(
    host: HostState<'_>,
    context_id: String,
    flow: DualVar,
    provider: Option<String>,
) -> Result<Vec<Suggestion>, String> {
    metatorio_shell::app::suggest(
        host_of(&host).state(),
        &context_id,
        flow,
        provider.as_deref(),
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn mechanic_preview_batch(
    host: HostState<'_>,
    request: metatorio_shell::app::PreviewRequest,
    rows: Vec<(usize, MechanicId)>,
) -> Result<Vec<Option<metatorio_shell::app::MechanicPreview>>, String> {
    metatorio_shell::app::mechanic_preview_batch(&host_of(&host), request, rows).await
}

#[tauri::command]
#[specta::specta]
async fn preview_local_edit(
    host: HostState<'_>,
    message: metatorio_runtime::AppMessage,
    expected: metatorio_runtime::EditGuard,
) -> Result<metatorio_runtime::state::read::LocalEditPreview, metatorio_runtime::Diagnostic> {
    metatorio_shell::app::preview_local_edit(&host_of(&host), message, expected).await
}

#[tauri::command]
#[specta::specta]
async fn mechanic_options(
    host: HostState<'_>,
    request: metatorio_shell::app::PreviewRequest,
    mechanic: MechanicId,
    field: metatorio_runtime::validate::MechanicPicker,
) -> Result<Option<metatorio_runtime::validate::MechanicOptions>, String> {
    metatorio_shell::app::mechanic_options(&host_of(&host), request, mechanic, field).await
}

#[tauri::command]
#[specta::specta]
async fn editor_facts(
    host: HostState<'_>,
    context_id: String,
    kind: String,
    name: String,
) -> Result<Option<metatorio_runtime::prototype::EditorFacts>, String> {
    metatorio_shell::app::editor_facts(host.state(), context_id, kind, name).await
}

#[tauri::command]
#[specta::specta]
async fn prototype_detail(
    host: HostState<'_>,
    context_id: String,
    kind: String,
    name: String,
    provider: Option<String>,
) -> Result<Option<PrototypeDetail>, String> {
    let host = host_of(&host);
    tokio::task::spawn_blocking(move || {
        metatorio_shell::app::prototype_detail(
            host.state(),
            context_id,
            kind,
            name,
            provider.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[specta::specta]
async fn dispatch(
    host: HostState<'_>,
    message: AppMessage,
    expected: Option<metatorio_shell::app::DispatchGuard>,
) -> Result<DispatchResult, metatorio_runtime::Diagnostic> {
    metatorio_shell::app::dispatch_desktop(&host_of(&host), expected, message).await
}

#[tauri::command]
#[specta::specta]
fn parse_linear_indicator(
    json: String,
) -> Result<metatorio_runtime::analysis::LinearIndicator, String> {
    metatorio_runtime::analysis::LinearIndicator::parse(&json).map_err(|e| e.to_string())
}

/// Native document commands remain usable even if this desktop lacks a
/// dedicated adapter for the same service in the project editor.
#[derive(Clone, Copy, Debug, serde::Serialize, specta::Type)]
struct DesktopMount {
    workspace: bool,
    blueprint: bool,
}

impl DesktopMount {
    fn new(workspace: bool) -> Self {
        Self {
            workspace,
            blueprint: workspace && cfg!(feature = "blueprint"),
        }
    }
}

#[tauri::command]
#[specta::specta]
fn workspace_mounted(host: HostState<'_>) -> DesktopMount {
    DesktopMount::new(host.state().has_workspace())
}

#[tauri::command]
#[specta::specta]
fn game_capabilities(
    host: HostState<'_>,
) -> Result<Vec<metatorio_shell::games::GameDescriptor>, String> {
    Ok(host.state().games()?.descriptors())
}

#[tauri::command]
#[specta::specta]
async fn open_game_document(
    host: HostState<'_>,
    run_id: String,
    game: String,
    document: String,
    selection: String,
    directory: bool,
) -> Result<Option<metatorio_shell::games::host::GameDocumentTicket>, String> {
    let app = host.app.clone();
    metatorio_shell::games::host::open_local_game_document(
        host.state().documents(),
        run_id,
        game,
        document,
        selection,
        directory,
        move |label| {
            let dialog = app.dialog().file().set_title(format!("选择 {label}"));
            let picked = if directory {
                dialog.blocking_pick_folder()
            } else {
                dialog.blocking_pick_file()
            };
            picked
                .map(|p| p.into_path().map_err(|e| e.to_string()))
                .transpose()
        },
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn edit_game_document(
    host: HostState<'_>,
    run_id: String,
    session: String,
    edit: metatorio_shell::games::host::GameDocumentEdit,
) -> Result<metatorio_shell::games::host::GameDocumentTicket, String> {
    metatorio_shell::games::host::edit_game_document(
        host.state().documents(),
        run_id,
        session,
        edit,
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn save_game_document(
    host: HostState<'_>,
    run_id: String,
    session: String,
) -> Result<metatorio_shell::games::SavedDocument, String> {
    metatorio_shell::games::host::save_game_document(host.state().documents(), run_id, session)
        .await
}

#[tauri::command]
#[specta::specta]
async fn close_game_document(host: HostState<'_>, session: String) -> Result<(), String> {
    metatorio_shell::games::host::close_game_document(host.state().documents(), &session)
}

#[tauri::command]
#[specta::specta]
async fn query_game_document(
    host: HostState<'_>,
    run_id: String,
    session: String,
    capability: Option<String>,
    provider: Option<String>,
    input: String,
) -> Result<metatorio_shell::games::host::GameQuery, String> {
    metatorio_shell::games::host::query_game_document(
        host.state().documents(),
        run_id,
        session,
        capability,
        provider,
        input,
    )
    .await
}

#[tauri::command]
#[specta::specta]
fn activity_loaders(
    host: HostState<'_>,
) -> Result<Vec<metatorio_shell::activities::loaders::LoaderDescriptor>, String> {
    metatorio_shell::app::activity_loaders(host.state())
}

#[tauri::command]
#[specta::specta]
async fn evaluate_activity_catalog(
    host: HostState<'_>,
    run_id: String,
    json: String,
    request: metatorio_shell::app::ActivityRequest,
    loader: String,
    expected_revision: Option<String>,
) -> Result<metatorio_shell::activities::Report, String> {
    metatorio_shell::app::evaluate_activity_catalog_at(
        host.state(),
        run_id,
        json,
        request,
        loader,
        expected_revision,
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn prepare_activity_file(
    host: HostState<'_>,
    run_id: String,
    loader: String,
    document: String,
    expected_revision: String,
    output: metatorio_shell::activities::project::ActivityFile,
) -> Result<String, String> {
    metatorio_shell::app::prepare_activity_file(
        host.state(),
        run_id,
        loader,
        document,
        expected_revision,
        output,
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn inspect_activity_project(
    host: HostState<'_>,
    run_id: String,
    json: String,
) -> Result<metatorio_shell::activities::project::ActivityRecovery, String> {
    metatorio_shell::app::inspect_activity_project(host.state(), run_id, json).await
}

#[tauri::command]
#[specta::specta]
fn parse_exchange_ports(
    text: String,
) -> Result<Vec<metatorio_runtime::analysis::exchange::Port>, String> {
    metatorio_shell::app::exchange::parse_ports(&text)
}

#[tauri::command]
#[specta::specta]
async fn analyze_exchange(
    host: HostState<'_>,
    run_id: String,
    project: metatorio_runtime::ProjectId,
    factory: metatorio_runtime::FactoryId,
    input: metatorio_shell::app::exchange::Input,
    expected: metatorio_runtime::EditGuard,
) -> Result<metatorio_shell::app::exchange::Output, String> {
    metatorio_shell::app::exchange::analyze(
        host.state(),
        run_id,
        project,
        factory,
        input,
        Some(expected),
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn configure_activity(
    host: HostState<'_>,
    run_id: String,
    loader: String,
    json: String,
    changes: Vec<metatorio_shell::activities::editor::Change>,
) -> Result<metatorio_shell::activities::editor::Configuration, String> {
    metatorio_shell::app::configure_activity(host.state(), run_id, loader, json, changes).await
}

#[tauri::command]
#[specta::specta]
async fn analyze_factory(
    host: HostState<'_>,
    run_id: String,
    request: metatorio_runtime::analysis::AnalysisRequest,
) -> Result<metatorio_runtime::analysis::AnalysisReport, String> {
    metatorio_shell::app::analyze_factory(&host_of(&host), run_id, request).await
}

#[tauri::command]
#[specta::specta]
async fn recipe_quote_window(
    host: HostState<'_>,
    run_id: String,
    offset: usize,
    limit: Option<usize>,
    recipe: Option<String>,
) -> Result<metatorio_runtime::analysis::AnalysisReport, String> {
    metatorio_shell::app::recipe_quote_window(&host_of(&host), run_id, offset, limit, recipe).await
}

#[tauri::command]
#[specta::specta]
fn cancel_analysis(host: HostState<'_>, run_id: String) -> Result<(), String> {
    metatorio_shell::app::cancel_analysis(host.state(), &run_id)
}

#[tauri::command]
#[specta::specta]
async fn apply_frontier(
    host: HostState<'_>,
    run_id: String,
    index: usize,
    expected: Option<Vec<metatorio_runtime::analysis::Budget>>,
) -> Result<DispatchResult, String> {
    metatorio_shell::app::apply_frontier(&host_of(&host), &run_id, index, expected).await
}

#[tauri::command]
#[specta::specta]
async fn solve_universe(
    host: HostState<'_>,
    project: ProjectId,
    universe: UniverseId,
) -> Result<metatorio_runtime::UniverseSolveResult, String> {
    let host = host_of(&host);
    let state = host.state();
    metatorio_shell::app::solve_universe_offlock(&host, state, project, universe).await
}

#[tauri::command]
#[specta::specta]
async fn universe_sources(
    host: HostState<'_>,
    request: metatorio_shell::app::PreviewRequest,
) -> Result<Vec<metatorio_core::LocatedDualVar>, String> {
    metatorio_shell::app::universe_sources(&host_of(&host), request).await
}

#[cfg(feature = "blueprint")]
#[tauri::command]
#[specta::specta]
async fn get_blueprint_logistics_catalog(
    host: HostState<'_>,
    project: ProjectId,
    factory: FactoryId,
    manual: Option<bool>,
) -> Result<metatorio_shell::app::BlueprintLogisticsCatalog, String> {
    metatorio_shell::app::get_blueprint_logistics_catalog(&host_of(&host), project, factory, manual)
        .await
}

#[tauri::command]
#[specta::specta]
async fn analyze_factory_clusters(
    host: HostState<'_>,
    project: ProjectId,
    factory: FactoryId,
    provider: Option<String>,
    expected: Option<metatorio_runtime::EditGuard>,
) -> Result<metatorio_shell::app::FactoryClusterAnalysis, String> {
    metatorio_shell::app::analyze_factory_clusters(
        &host_of(&host),
        project,
        factory,
        provider,
        expected,
    )
    .await
}

#[cfg(feature = "blueprint")]
#[tauri::command]
#[specta::specta]
async fn generate_factory_blueprint(
    host: HostState<'_>,
    project: ProjectId,
    factory: FactoryId,
    options: Option<metatorio_shell::app::BlueprintGenerateOptions>,
) -> Result<metatorio_shell::app::BlueprintExportResult, String> {
    metatorio_shell::app::generate_factory_blueprint(
        &host_of(&host),
        project,
        factory,
        options.unwrap_or_default(),
    )
    .await
}

#[tauri::command]
#[specta::specta]
async fn sync_document(
    host: HostState<'_>,
    base: Option<u64>,
) -> Result<metatorio_shell::app::WorkspaceSync, String> {
    metatorio_shell::app::sync_document(&host_of(&host), base).await
}

#[tauri::command]
#[specta::specta]
async fn effective_quality_limit(
    host: HostState<'_>,
    expected: metatorio_runtime::EditGuard,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<Option<String>, String> {
    metatorio_shell::app::effective_quality_limit(&host_of(&host), expected, target).await
}

#[tauri::command]
#[specta::specta]
async fn machine_review(
    host: HostState<'_>,
    project: ProjectId,
    target: metatorio_runtime::analysis::AnalysisScope,
) -> Result<metatorio_runtime::MachineReview, String> {
    metatorio_shell::app::machine_review(host_of(&host).state(), project, target).await
}

#[tauri::command]
#[specta::specta]
async fn accessibility(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<Vec<Accessible>, String> {
    metatorio_shell::app::accessibility(&host_of(&host), project, target).await
}

#[tauri::command]
#[specta::specta]
async fn milestones_ordered(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<Vec<metatorio_runtime::Milestone>, String> {
    metatorio_shell::app::milestones_ordered(&host_of(&host), project, target).await
}

#[tauri::command]
#[specta::specta]
async fn productivity(
    host: HostState<'_>,
    project: ProjectId,
    target: Option<metatorio_runtime::analysis::AnalysisScope>,
) -> Result<metatorio_runtime::ProductivityView, String> {
    metatorio_shell::app::productivity(&host_of(&host), project, target).await
}

/// 项目记忆的保存路径（未保存过返回 null），供界面显示"保存位置"。
#[tauri::command]
#[specta::specta]
fn project_save_path(host: HostState<'_>, project: ProjectId) -> Option<String> {
    let host = host_of(&host);
    metatorio_shell::app::project_save_path(host.state(), project)
}

// ── 纯 GUI：文件对话框（留在 Tauri 外壳）────────────────────────────

/// 打开系统文件对话框，选择 Factorio 可执行文件（用于导出游戏上下文）。
#[tauri::command]
#[specta::specta]
async fn pick_game_executable(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        let picked = app
            .dialog()
            .file()
            .add_filter("Factorio 可执行文件", &["exe"])
            .blocking_pick_file();
        #[cfg(not(windows))]
        let picked = app.dialog().file().blocking_pick_file();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 打开系统文件对话框，选择预生成的 `data-raw-dump.json`。
#[tauri::command]
#[specta::specta]
async fn pick_dump_file(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .add_filter("Factorio 数据 dump", &["json"])
            .blocking_pick_file();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 打开系统目录对话框，选择 Factorio 模组目录。
#[tauri::command]
#[specta::specta]
async fn pick_mod_dir(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app.dialog().file().blocking_pick_folder();
        Ok(picked
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.to_string_lossy().to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// OS 文件对话框：选一个工程文件路径。真正的导入走
/// `ApplicationAction::OpenProject` 消息（`RuntimeCommand::LoadProject`），
/// 这样 GUI 与 MCP agent 共用同一条导入路径。
#[tauri::command]
#[specta::specta]
async fn pick_project_file(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .add_filter("Metatorio 工程", &["metatorio", "json", "fpp"])
            .blocking_pick_file();
        picked
            .map(|file| {
                let path = file.into_path().map_err(|e| e.to_string())?;
                metatorio_shell::app::project_path_text(&path)
                    .map(str::to_owned)
                    .map_err(|e| e.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

/// OS 文件对话框：选「另存为」的路径。写盘走
/// `ApplicationAction::SaveProjectAs` 消息（`RuntimeCommand::Persist`）。
#[tauri::command]
#[specta::specta]
async fn pick_project_save_path(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_file_name("metatorio-project.metatorio")
            .add_filter("Metatorio 工程", &["metatorio"])
            .add_filter("JSON 工程（兼容）", &["json"])
            .blocking_save_file();
        picked
            .map(|file| {
                let path = file.into_path().map_err(|e| e.to_string())?;
                metatorio_shell::app::project_path_text(&path)
                    .map(str::to_owned)
                    .map_err(|e| e.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 打开一次保存对话框；后续画布分块流式写入原生 PNG 编码器。
#[tauri::command]
#[specta::specta]
async fn begin_network_png(
    app: AppHandle,
    file_name: String,
    width: u32,
    height: u32,
) -> Result<Option<metatorio_shell::network_png::ExportInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = app
            .dialog()
            .file()
            .set_file_name(&file_name)
            .add_filter("PNG 图片", &["png"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = picked.into_path().map_err(|e| e.to_string())?;
        app.state::<metatorio_shell::network_png::NetworkPngExports>()
            .begin(path, width, height)
            .map(Some)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
#[specta::specta]
async fn write_network_png_tile(
    app: AppHandle,
    export_id: u64,
    x: u32,
    y: u32,
    image_base64: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<metatorio_shell::network_png::NetworkPngExports>()
            .tile(export_id, x, y, &image_base64)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
#[specta::specta]
async fn finish_network_png(app: AppHandle, export_id: u64) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<metatorio_shell::network_png::NetworkPngExports>()
            .finish(export_id)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
#[specta::specta]
async fn abort_network_png(app: AppHandle, export_id: u64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<metatorio_shell::network_png::NetworkPngExports>()
            .abort(export_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
#[specta::specta]
fn take_project_open_requests(app: AppHandle) -> Result<Vec<String>, String> {
    app.state::<project_files::OpenRequests>().take()
}

#[tauri::command]
#[specta::specta]
async fn open_project_file(
    host: HostState<'_>,
    path: String,
) -> Result<metatorio_shell::app::ProjectFileOpen, String> {
    metatorio_shell::app::open_project_file(&host_of(&host), path).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run(options: Options) {
    run_with_project_files(options, Vec::new());
}

pub fn run_with_project_files(options: Options, files: Vec<PathBuf>) {
    launch_host(options, files, None).expect("error while running tauri application")
}

/// Start the regular project editor and MCP with one caller-owned installation.
/// Choose providers before assembling adapters. No plugin discovery runs here.
/// A custom desktop instance opens its files itself, since a running bundled
/// window may have different providers even when both use the same app ID.
pub fn run_with_extensions(
    options: Options,
    files: Vec<PathBuf>,
    extensions: metatorio_shell::extensions::Extensions,
) -> Result<(), String> {
    let state = prepare_workspace(extensions)?;
    launch_host(options, files, Some(state)).map_err(|e| e.to_string())
}

fn prepare_workspace(
    extensions: metatorio_shell::extensions::Extensions,
) -> Result<AppState, String> {
    let state = AppState::with_extensions(extensions);
    if !state.has_workspace() {
        return Err("完整编辑器要求 Factorio 工程读取器和分析插件来自同一份安装。独立游戏请使用 run_games。".into());
    }
    Ok(state)
}

/// A third-party composition root can provide just its registered games.
/// Do not start a Factorio editor or forward native documents to another
/// single-instance process that expects a list of Factorio projects.
pub fn run_games(options: Options, games: metatorio_shell::games::Games) {
    launch_host(options, Vec::new(), Some(AppState::games_only(games)))
        .expect("error while running tauri application")
}

// Defer bundled discovery until Tauri setup, after single-instance forwarding.
// An explicit installation is authoritative even for a headless tool subset.
fn prepare_host(
    options: Options,
    installed: Option<AppState>,
) -> Result<(AppState, Option<mcp::ServerConfig>), String> {
    let config = mcp::ServerConfig {
        bind: options.mcp_bind,
        port: options.mcp_port,
        token: options.mcp_token,
        allow_hosts: options.mcp_allow_hosts,
        tools: options.mcp_tools,
    };
    let state = match installed {
        Some(state) => state,
        None if options.headless => config.headless_state(metatorio_bundle::BUNDLED)?,
        None => AppState::configured(metatorio_bundle::BUNDLED),
    };
    Ok((
        state.with_solve_timeout(options.solve_timeout_ms),
        (cfg!(not(mobile)) && options.mcp).then_some(config),
    ))
}

fn launch_host(
    options: Options,
    files: Vec<PathBuf>,
    installed: Option<AppState>,
) -> tauri::Result<()> {
    let project_window =
        !options.headless && installed.as_ref().is_none_or(AppState::has_workspace);
    // The headless mode still starts MCP, but creates no windows.
    let mut context = tauri::generate_context!();
    if options.headless {
        context.config_mut().app.windows.clear();
        if options.mcp {
            println!(
                "切向量化 headless：不创建窗口，MCP 端点在 http://{}:{}{}",
                options.mcp_bind,
                options.mcp_port,
                metatorio_shell::MCP_PATH
            );
        } else {
            println!("切向量化 headless：不创建窗口，且已关闭 MCP（没有任何接口）");
        }
    }
    let requests = project_files::OpenRequests::default();
    let cwd = std::env::current_dir().unwrap_or_default();
    requests.push(files.into_iter().map(|path| {
        if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        }
    }));
    let ipc = bindings::builder();
    let setup_ipc = ipc.clone();
    let mut builder = tauri::Builder::default()
        .manage(requests)
        .manage(metatorio_shell::network_png::NetworkPngExports::default());
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    if project_window && installed.is_none() {
        // 首要注册单实例插件：再次启动 GUI 时只把文件路径转交给已有窗口。
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            match launch::requested_paths(args, std::path::Path::new(&cwd)) {
                Ok(files) => project_files::request(app, files),
                Err(error) => {
                    let _ = app.emit("command-error", vec![error]);
                }
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(move |window, event| {
            if project_window
                && let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                    event
            {
                project_files::request(window.app_handle(), paths.clone());
            }
        })
        .setup(move |app| {
            setup_ipc.mount_events(app);
            let (state, server) =
                prepare_host(options, installed).map_err(std::io::Error::other)?;
            let host = Arc::new(TauriHost::new(app.handle().clone(), Arc::new(state)));
            app.manage(host.clone());
            let shell_host: Arc<dyn Host> = host;
            metatorio_shell::app::start_host(&shell_host, server);
            Ok(())
        })
        .invoke_handler(ipc.invoke_handler())
        .run(context)
}

#[cfg(test)]
mod mount_tests;
