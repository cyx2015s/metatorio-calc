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
    SolveResultEvent(metatorio_shell::events::SolutionEvent<metatorio_runtime::ScopedSolution>) => "solve-result",
    SolveErrorEvent(metatorio_shell::events::SolveError) => "solve-error",
    AutoPlanProgressNotification(metatorio_shell::events::AutoPlanProgressEvent) => "auto-plan-progress",
    ContextsChangedEvent(ContextList) => "contexts-changed",
    ContextErrorEvent(String) => "context-error",
    DocumentChangedEvent(Option<u64>) => "document-changed",
    CommandErrorEvent(Vec<metatorio_shell::events::EventError>) => "command-error",
    ProjectOpenRequestedEvent(()) => "project-open-requested",
}

pub(super) fn builder() -> Builder<tauri::Wry> {
    let commands = metatorio_game_tauri::game_commands![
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
        natural_sources,
        mechanic_preview_batch,
        process_page,
        process_lookup,
        process_values,
        process_coverage,
        process_preview,
        preview_template,
        mechanic_options,
        preview_local_edit,
        dispatch,
        parse_linear_indicator,
        workspace_mounted,
        prepare_workspace_exit,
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
        solve_scope,
        analyze_factory_clusters,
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
    ];

    register_events(
        metatorio_game_tauri::ipc_builder()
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
}
