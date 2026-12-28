//! The only application-specific decision is which games and providers to
//! install. The optional workshop-lua feature enables local review scripts.
mod community;
#[cfg(feature = "workshop-lua")]
mod review;

fn main() -> std::process::ExitCode {
    metatorio_games::cli::run_with(|| {
        let app = ecs_app::App::new()
            .add(metatorio_foundry::install)
            .add(community::install);
        #[cfg(feature = "highs")]
        let app = app.add(metatorio_foundry::game::dispatch::install);
        #[cfg(feature = "workshop-lua")]
        let app = review::install(
            app,
            std::env::var_os("WORKSHOP_REVIEWS")
                .iter()
                .flat_map(std::env::split_paths),
        )?;
        Ok(app)
    })
}
