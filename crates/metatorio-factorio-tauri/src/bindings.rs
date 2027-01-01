//! 唯一命令注册表，同时驱动运行时命令与生成的 TypeScript 契约。
use crate::{analysis, catalog, context, editor, network_png, project_files};
use metatorio_factorio_host::app::ContextList;
use metatorio_game_tauri::Interface;
use serde::Serialize;
use specta::Type;
use tauri_specta::Builder;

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
builder.events(tauri_specta::collect_events![$($name),*])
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

event_contracts! {
    analysis: AnalysisProgressEvent(metatorio_factorio_host::events::AnalysisProgress) => "analysis-progress",
    solution: SolveResultEvent(metatorio_factorio_host::events::SolutionEvent) => "solve-result",
    solve_error: SolveErrorEvent(metatorio_factorio_host::events::SolveError) => "solve-error",
    planning: AutoPlanProgressNotification(metatorio_factorio_host::events::AutoPlanProgressEvent) => "auto-plan-progress",
    contexts: ContextsChangedEvent(ContextList) => "contexts-changed",
    command_error: CommandErrorEvent(Vec<metatorio_factorio_project::Diagnostic>) => "command-error",
}

pub fn ipc() -> Interface {
    Interface::new(
        "bindings.ts",
        register_events(
            Builder::new()
                .constant(
                    "PRODUCTION_FORMS",
                    metatorio_factorio_project::editor::forms(),
                )
                .constant(
                    "SETTINGS_CATALOG",
                    metatorio_factorio_project::settings::fields::CATALOG,
                )
                .constant(
                    "MECHANIC_FLOW_BATCH_LIMIT",
                    metatorio_factorio_host::app::MECHANIC_FLOW_BATCH_LIMIT,
                ),
        ),
        tauri_specta::collect_commands![
            context::load_bundled_dump,
            context::load_game_context,
            context::load_dump,
            context::install_profile,
            context::preview_profile,
            context::profile_rules,
            context::list_contexts,
            context::change_context,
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
            network_png::begin_network_png,
            network_png::write_network_png_tile,
            network_png::finish_network_png,
            network_png::abort_network_png,
            project_files::open_project_file,
        ],
    )
}
