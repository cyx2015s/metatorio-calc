//! The same standalone CLI with just a Factorio reader and basic solve.
//! There are no optional service contracts or providers in this host.
fn main() -> std::process::ExitCode {
    metatorio_games::cli::run(ecs_app::App::new().add(metatorio_runtime::factorio::install_game))
}
