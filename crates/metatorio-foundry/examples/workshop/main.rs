//! Minimal non-GUI app for one native game and an independently installed
//! community plugin. The app knows the callable contracts, no provider IDs.

mod community;

use community::Recommend;
use ecs_app::App;
use metatorio_activity_io::{
    Mode, NativeExport,
    loaders::{self, Loaders},
};
use metatorio_foundry::{
    Project,
    game::{self, Export},
    install_with_games,
};
use metatorio_games::{Capability, Games, Preference};
use std::error::Error;

const ORDER: &str = include_str!("../../fixtures/brass-oriented.json");

fn main() -> Result<(), Box<dyn Error>> {
    let mut games = App::new()
        .add(game::install)
        .add(community::install)
        .try_finish(Games::assemble)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        println!("{}", serde_json::to_string_pretty(&games.descriptors())?);
        return Ok(());
    }
    let [game, capability, provider, flags @ ..] = args.as_slice() else {
        return Err("expected GAME CAPABILITY PROVIDER [--allow-approximate]".into());
    };
    let allow = match flags {
        [] => false,
        [flag] if flag == "--allow-approximate" => true,
        _ => return Err("unknown flag".into()),
    };
    games.set_preference(game, capability, Preference::Provider(provider.clone()))?;
    match (game.as_str(), capability.as_str()) {
        (Recommend::GAME, Recommend::ID) => {
            let project: Project = serde_json::from_str(ORDER)?;
            let choose = games.select::<Recommend>(None)?;
            let machine = (choose.provider)(&project).ok_or("no compatible mixer")?;
            println!("{}", serde_json::to_string_pretty(machine)?);
        }
        (Export::GAME, Export::ID) => {
            let mut app = App::new().add(loaders::install);
            install_with_games(&mut app, &games);
            let loaders = app.try_finish(Loaders::assemble)?;
            let result = loaders
                .evaluate_with_export(game, ORDER.into(), Mode::Full(None), allow)
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            match result.export() {
                Some(NativeExport::Ready { json, .. }) => println!("{json}"),
                Some(NativeExport::Unavailable { reason }) => return Err(reason.clone().into()),
                None => return Err("missing native export".into()),
            }
        }
        #[cfg(feature = "highs")]
        (metatorio_foundry::LOADER_ID, metatorio_foundry::game::pricing::Pricer::ID) => {
            if !allow {
                return Err("approximation-not-authorized".into());
            }
            let project: Project = serde_json::from_str(ORDER)?;
            let result = project.plan_on_demand(&games, None, Default::default())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result.solution().report())?
            );
        }
        _ => return Err("this app has no entry point for the requested service".into()),
    }
    Ok(())
}
