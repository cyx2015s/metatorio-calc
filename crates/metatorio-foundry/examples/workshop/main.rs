//! Minimal non-GUI app for one native game and an independently installed
//! community plugin. No branches for the game, command or provider.

mod community;

use ecs_app::App;
use metatorio_games::{Games, Preference, Source};
use std::error::Error;

const ORDER: &str = include_str!("../../fixtures/brass-oriented.json");

fn main() -> Result<(), Box<dyn Error>> {
    let mut games = App::new()
        .add(metatorio_foundry::install)
        .add(community::install)
        .try_finish(Games::assemble)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        println!("{}", serde_json::to_string_pretty(&games.descriptors())?);
        return Ok(());
    }
    let [game, capability, provider, flags @ ..] = args.as_slice() else {
        return Err("expected GAME CAPABILITY PROVIDER [--prefer CAPABILITY=PROVIDER] [--stdin] [--allow-approximate]".into());
    };
    let (mut allow, mut stdin, mut preferred) = (false, false, false);
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.as_str() {
            "--allow-approximate" if !allow => allow = true,
            "--stdin" if !stdin => stdin = true,
            "--prefer" if !preferred => {
                let (service, id) = flags
                    .next()
                    .and_then(|p| p.split_once('='))
                    .ok_or("expected CAPABILITY=PROVIDER")?;
                games.set_preference(game, service, Preference::Provider(id.to_owned()))?;
                preferred = true;
            }
            _ => return Err(format!("unknown or repeated flag {flag}").into()),
        }
    }
    let text = stdin
        .then(|| std::io::read_to_string(std::io::stdin()))
        .transpose()?;
    let session = games.open(
        game,
        Source {
            document: text.as_deref().unwrap_or(ORDER),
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
