//! 唯一命令注册表，同时驱动运行时命令与生成的 TypeScript 契约。
use super::*;
use serde::Serialize;
use specta::Type;
use tauri_specta::{Builder, ErrorHandlingMode};

macro_rules! event_contracts {
    ($($name:ident($payload:ty) => $wire:literal),* $(,)?) => {
        $(
            #[derive(Debug, Clone, Serialize, Type, tauri_specta::Event)]
            #[serde(transparent)]
            #[tauri_specta(event_name = $wire)]
            pub struct $name(pub $payload);
        )*
        fn register_events(builder: Builder<tauri::Wry>) -> Builder<tauri::Wry> {
            builder.events(tauri_specta::collect_events![$($name),*])
        }
    };
}

event_contracts! {
    AnalysisProgressEvent(metatorio_shell::events::AnalysisProgress) => "analysis-progress",
    SolveResultEvent(metatorio_shell::events::SolutionEvent<metatorio_runtime::SolveResult>) => "solve-result",
    SolveErrorEvent(metatorio_shell::events::FactorySolveError) => "solve-error",
    UniverseSolveResultEvent(metatorio_shell::events::SolutionEvent<metatorio_runtime::UniverseSolveResult>) => "universe-solve-result",
    UniverseSolveErrorEvent(metatorio_shell::events::UniverseSolveError) => "universe-solve-error",
    AutoPlanProgressNotification(metatorio_shell::events::AutoPlanProgressEvent) => "auto-plan-progress",
    ContextsChangedEvent(ContextList) => "contexts-changed",
    ContextErrorEvent(String) => "context-error",
    DocumentChangedEvent(Option<u64>) => "document-changed",
    CommandErrorEvent(Vec<metatorio_shell::events::EventError>) => "command-error",
    ProjectOpenRequestedEvent(()) => "project-open-requested",
}

// tauri-specta takes one command list. Registering a second list would
// replace the first handler. Omitted adapters have no wire types or commands.
macro_rules! desktop_commands {
    ($($blueprint:ident),* $(,)?) => {
        metatorio_game_tauri::game_commands![
            load_bundled_dump,
            load_game_context,
            load_dump,
            install_profile,
            preview_profile,
            profile_rules,
            list_contexts,
            pick_game_executable,
            pick_dump_file,
            pick_mod_dir,
            icon,
            catalog_index,
            editor_facts,
            prototype_detail,
            suggest,
            implicit_sources,
            mechanic_preview_batch,
            process_preview,
            preview_template,
            mechanic_options,
            preview_local_edit,
            dispatch,
            parse_linear_indicator,
            workspace_mounted,
            activity_loaders,
            configure_activity,
            evaluate_activity_catalog,
            prepare_activity_file,
            inspect_activity_project,
            parse_exchange_ports,
            analyze_exchange,
            analyze_factory,
            recipe_quote_window,
            apply_frontier,
            solve_universe,
            $($blueprint,)*
            analyze_factory_clusters,
            universe_sources,
            sync_document,
            accessibility,
            machine_review,
            effective_quality_limit,
            milestones_ordered,
            productivity,
            pick_project_file,
            pick_project_save_path,
            begin_network_png,
            write_network_png_tile,
            finish_network_png,
            abort_network_png,
            project_save_path,
            open_project_file,
            take_project_open_requests,
        ]
    };
}

pub(super) fn builder() -> Builder<tauri::Wry> {
    #[cfg(feature = "blueprint")]
    let commands = desktop_commands!(get_blueprint_logistics_catalog, generate_factory_blueprint);
    #[cfg(not(feature = "blueprint"))]
    let commands = desktop_commands!();

    register_events(
        Builder::new()
            .constant("PRODUCTION_FORMS", metatorio_runtime::editor::forms())
            .constant(
                "SETTINGS_CATALOG",
                metatorio_runtime::settings::fields::CATALOG,
            )
            .constant(
                "MECHANIC_FLOW_BATCH_LIMIT",
                metatorio_shell::app::MECHANIC_FLOW_BATCH_LIMIT,
            )
            .commands(commands)
            // 保持既有 Tauri Promise 拒绝格式与 JSON number 数值传输契约。
            .error_handling(ErrorHandlingMode::Throw)
            .dangerously_cast_bigints_to_number(),
    )
}

#[cfg(test)]
mod tests {
    fn bindings_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/runtime/bindings.ts")
    }

    fn game_bindings_path() -> std::path::PathBuf {
        bindings_path().with_file_name("game-bindings.ts")
    }

    fn render_bindings() -> String {
        render(super::builder())
    }

    fn render(builder: tauri_specta::Builder<tauri::Wry>) -> String {
        let path =
            std::env::temp_dir().join(format!("metatorio-bindings-{}.ts", std::process::id()));
        builder
            .export(specta_typescript::Typescript::default(), &path)
            .expect("render IPC bindings");
        let generated = std::fs::read_to_string(&path).expect("read generated bindings");
        std::fs::remove_file(path).expect("remove temporary bindings");
        // Specta separates union variants with " | ", even when the
        // next variant starts with a newline and documentation.
        let mut output = String::with_capacity(generated.len());
        for line in generated.trim_end().lines() {
            output.push_str(line.trim_end());
            output.push('\n');
        }
        output
    }

    // Only the complete desktop schema can replace the shared frontend file.
    #[cfg(feature = "blueprint")]
    #[test]
    #[ignore = "explicitly regenerate checked-in frontend bindings"]
    fn export_frontend_bindings() {
        std::fs::write(bindings_path(), render_bindings()).expect("export IPC bindings");
        std::fs::write(game_bindings_path(), render(metatorio_game_tauri::ipc()))
            .expect("export standalone game IPC bindings");
    }

    fn check_game_bindings(full: &str) {
        let checked_in = std::fs::read_to_string(game_bindings_path()).expect("read game bindings");
        let shared = render(metatorio_game_tauri::ipc());
        assert_eq!(
            checked_in.replace("\r\n", "\n"),
            shared,
            "standalone IPC bindings changed; run pnpm bindings in metatorio-app"
        );
        for command in shared
            .lines()
            .filter(|line| line.contains("=> __TAURI_INVOKE<"))
        {
            assert!(
                full.lines().any(|line| line == command),
                "inconsistent game command {command}"
            );
        }
    }

    #[cfg(feature = "blueprint")]
    #[test]
    fn bindings_are_current() {
        let checked_in =
            std::fs::read_to_string(bindings_path()).expect("read checked-in bindings");
        check_game_bindings(&checked_in);
        assert_eq!(
            checked_in.replace("\r\n", "\n"),
            render_bindings(),
            "IPC bindings changed; run pnpm bindings in metatorio-app and commit the result"
        );
    }

    // The frontend is compiled against the complete desktop schema. A lean
    // host must still accept the exact payloads of every shared command.
    #[cfg(not(feature = "blueprint"))]
    #[test]
    fn bindings_are_current() {
        fn commands(s: &str) -> impl Iterator<Item = &str> {
            s.lines().filter(|line| line.contains("=> __TAURI_INVOKE<"))
        }
        let full = std::fs::read_to_string(bindings_path()).expect("read checked-in bindings");
        let lean = render_bindings();
        check_game_bindings(&lean);
        assert!(!lean.contains("export type Blueprint"));
        let expected = commands(&full).filter(|line| {
            !line.contains("\"get_blueprint_logistics_catalog\"")
                && !line.contains("\"generate_factory_blueprint\"")
        });
        assert_eq!(commands(&full).count(), commands(&lean).count() + 2);
        assert_eq!(
            expected.collect::<Vec<_>>(),
            commands(&lean).collect::<Vec<_>>()
        );
    }
}
