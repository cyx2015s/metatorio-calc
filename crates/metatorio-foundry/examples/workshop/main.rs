//! The only application-specific decision is which games and providers to
//! install. No Factorio, shell, Lua or UI dependency is needed.
mod community;

fn main() -> std::process::ExitCode {
    metatorio_games::cli::run(
        ecs_app::App::new()
            .add(metatorio_foundry::install)
            .add(community::install),
    )
}
