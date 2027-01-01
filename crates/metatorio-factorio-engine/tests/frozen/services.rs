use super::{column_gen, planning};
use ecs_app::App;
use metatorio_games::{Game, Games};
pub fn games() -> Games {
    App::new()
        .add(|app: &mut App| {
            app.provide::<Game>(Game::new(
                metatorio_factorio_catalog::ID,
                "Factorio",
                "Production",
            ));
            metatorio_factorio_candidates::install_services(app);
            metatorio_factorio_candidates::install_providers(app);
            app.provide::<metatorio_games::Service>(
                metatorio_games::Service::new::<planning::Planning>("Plan", "Frozen inputs")
                    .requires::<metatorio_factorio_candidates::equipment::Candidates>(),
            );
            planning::install_providers(app);
            column_gen::install_pricing_service(app);
            column_gen::install_pricing_providers(app);
        })
        .try_finish(Games::assemble)
        .unwrap()
}
