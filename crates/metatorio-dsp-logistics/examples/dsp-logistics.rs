fn main() -> std::process::ExitCode {
    metatorio_games::cli::run(
        ecs_app::App::new()
            .add(metatorio_dsp::install)
            .add(metatorio_dsp_logistics::install),
    )
}
