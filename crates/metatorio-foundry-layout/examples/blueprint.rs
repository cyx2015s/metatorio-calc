use ecs_app::App;

fn main() -> std::process::ExitCode {
    metatorio_games::cli::run(
        App::new()
            .add(metatorio_foundry::game::contracts)
            .add(metatorio_foundry_layout::install),
    )
}
