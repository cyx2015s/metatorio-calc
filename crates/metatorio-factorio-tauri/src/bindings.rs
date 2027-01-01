//! 唯一命令注册表，同时驱动运行时命令与生成的 TypeScript 契约。
use crate::{analysis, catalog, context, editor, network_png, project_files};
use metatorio_factorio_host::app::ContextList;
use serde::Serialize;
use specta::Type;
use tauri_specta::{Builder, Commands, ErrorHandlingMode};

// Each entry checks the in-process payload, the wire event and the generated
// TS listener together. Only OpenRequests originates in the desktop adapter.
macro_rules! event_contracts {
    ($($field:ident: $name:ident($payload:ty) => $wire:literal),* $(,)?) => {
        $(
            #[derive(Debug, Clone, Serialize, Type, tauri_specta::Event)]
            #[serde(transparent)]
            #[tauri_specta(event_name = $wire)]
            pub struct $name(pub $payload);
        )*
        fn register_events(builder: Builder<tauri::Wry>) -> Builder<tauri::Wry> {
            builder.events(tauri_specta::collect_events![ProjectOpenRequestedEvent,$($name),*])
        }

        pub(super) fn forward(app: &tauri::App, events:&metatorio_factorio_host::events::Events){
            use tauri::{Emitter,Manager};
            use tauri_specta::Event;
            struct Listeners { _subscriptions: Vec<metatorio_workspace::Subscription> }
            app.manage(Listeners { _subscriptions:vec![$({
                let sender=app.handle().clone();
                events.$field.listen(move |payload:&$payload| {
                    if let Err(error) = sender.emit($name::NAME, payload) {
                        eprintln!("{} · {error}",$name::NAME);
                    }
                })
            }),*]});
        }
    };
}

#[derive(Debug, Clone, Serialize, Type, tauri_specta::Event)]
#[serde(transparent)]
#[tauri_specta(event_name = "project-open-requested")]
pub struct ProjectOpenRequestedEvent(pub ());

event_contracts! {
    analysis: AnalysisProgressEvent(metatorio_factorio_host::events::AnalysisProgress) => "analysis-progress",
    solution: SolveResultEvent(metatorio_factorio_host::events::SolutionEvent) => "solve-result",
    solve_error: SolveErrorEvent(metatorio_factorio_host::events::SolveError) => "solve-error",
    planning: AutoPlanProgressNotification(metatorio_factorio_host::events::AutoPlanProgressEvent) => "auto-plan-progress",
    contexts: ContextsChangedEvent(ContextList) => "contexts-changed",
    context_error: ContextErrorEvent(String) => "context-error",
    command_error: CommandErrorEvent(Vec<metatorio_runtime::Diagnostic>) => "command-error",
}

// Tauri owns a single invoke handler. Expand this list once into the
// selected collector, so an embedding application never needs a second
// registry or a hand-written command-name router.
macro_rules! factorio_commands {
    ($ns:ident::$collector:ident $(, $group:ident::$next:ident)?) => {
        $ns::$collector![
            $($group::$next;)?
            context::load_bundled_dump,
            context::load_game_context,
            context::load_dump,
            context::install_profile,
            context::preview_profile,
            context::profile_rules,
            context::list_contexts,
            context::pick_game_executable,
            context::pick_dump_file,
            context::pick_mod_dir,
            catalog::catalog_index,
            catalog::editor_facts,
            catalog::prototype_detail,
            catalog::suggest,
            editor::natural_sources,
            editor::mechanic_preview_batch,
            catalog::process_page,
            catalog::process_lookup,
            catalog::process_values,
            catalog::process_coverage,
            editor::process_preview,
            editor::preview_template,
            editor::mechanic_options,
            editor::preview_local_edit,
            editor::dispatch,
            analysis::parse_linear_indicator,
            analysis::parse_exchange_ports,
            analysis::analyze_exchange,
            analysis::analyze_factory,
            analysis::recipe_quote_window,
            analysis::apply_frontier,
            analysis::solve_scope,
            analysis::analyze_factory_clusters,
            editor::sync_document,
            editor::accessibility,
            editor::machine_review,
            editor::effective_quality_limit,
            editor::milestones_ordered,
            editor::productivity,
            project_files::pick_project_file,
            project_files::pick_project_save_path,
            network_png::begin_network_png,
            network_png::write_network_png_tile,
            network_png::finish_network_png,
            network_png::abort_network_png,
            project_files::open_project_file,
            project_files::take_project_open_requests,
        ]
    };
}

fn contract(builder: Builder<tauri::Wry>, commands: Commands<tauri::Wry>) -> Builder<tauri::Wry> {
    register_events(
        builder
            .constant("PRODUCTION_FORMS", metatorio_runtime::editor::forms())
            .constant(
                "SETTINGS_CATALOG",
                metatorio_runtime::settings::fields::CATALOG,
            )
            .constant(
                "MECHANIC_FLOW_BATCH_LIMIT",
                metatorio_factorio_host::app::MECHANIC_FLOW_BATCH_LIMIT,
            )
            .commands(commands)
            // 保持既有 Tauri Promise 拒绝格式与 JSON number 数值传输契约。
            .error_handling(ErrorHandlingMode::Throw)
            .dangerously_cast_bigints_to_number(),
    )
}

/// Export just the Factorio command and event contract.
pub fn ipc() -> Builder<tauri::Wry> {
    contract(
        Builder::new(),
        factorio_commands!(tauri_specta::collect_commands),
    )
}

/// Mount the editor alongside the host's generic game documents.
pub fn with_games() -> Builder<tauri::Wry> {
    contract(
        metatorio_game_tauri::ipc_builder(),
        factorio_commands!(metatorio_game_tauri::game_commands),
    )
}

/// Include activity-file tools only when the application supplies an ActivityHost.
#[cfg(feature = "activities")]
pub fn with_games_and_activities() -> Builder<tauri::Wry> {
    contract(
        metatorio_game_tauri::ipc_builder(),
        factorio_commands!(
            metatorio_game_tauri::activity_commands,
            metatorio_game_tauri::game_commands
        ),
    )
}
