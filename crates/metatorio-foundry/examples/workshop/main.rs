//! Minimal non-GUI app for one native game and an independently installed
//! community plugin. No branches for the game, command or provider.

mod community;

use ecs_app::App;
use metatorio_games::{Games, Source};
use std::error::Error;

const ORDER: &str = include_str!("../../fixtures/brass-oriented.json");

fn main() -> Result<(), Box<dyn Error>> {
    let games = App::new()
        .add(metatorio_foundry::install)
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
    let session = games.open(
        game,
        Source {
            document: ORDER,
            data: None,
        },
        "{}",
    )?;
    let input = if allow {
        r#"{"allow_approximate":true}"#
    } else {
        "{}"
    };
    let reply = session.run(Some(capability), Some(provider), input)?;
    println!("{}", serde_json::to_string_pretty(&reply)?);
    Ok(())
}
