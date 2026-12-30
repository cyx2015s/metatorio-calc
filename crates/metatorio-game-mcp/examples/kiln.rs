//! The same small installation runs the ordinary game CLI, an MCP stdio
//! server, or interactive documents for the standalone browser regression.
#[path = "../tests/support/kiln.rs"]
mod kiln;

use metatorio_game_mcp::GameServer;
use metatorio_games::{
    Games,
    host::{self, DocumentHost},
};
use rmcp::ServiceExt;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::Path,
    process::ExitCode,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let app = kiln::app(|pieces| pieces);
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    let Some(mode @ ("game-stdio" | "session")) =
        command.as_deref().and_then(std::ffi::OsStr::to_str)
    else {
        return Ok(metatorio_games::cli::run(app));
    };
    let games = metatorio_games::finish(app, Games::assemble)?.with_provider_env()?;
    if mode == "game-stdio" {
        GameServer::new(games)
            .serve(rmcp::transport::stdio())
            .await?
            .waiting()
            .await?;
    } else {
        // Only the test process chooses a local path. The page never supplies one.
        let tray = args.next().ok_or("session requires a tray file")?;
        let host = DocumentHost::new(games);
        for line in io::stdin().lock().lines() {
            let (command, args): (String, Value) = serde_json::from_str(&line?)?;
            let result = invoke(&host, Path::new(&tray), &command, &args).await;
            println!("{}", serde_json::to_string(&result)?);
            io::stdout().flush()?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

// Decode each named argument into the host function's own parameter type.
fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args.get(name).ok_or_else(|| format!("missing {name}"))?;
    T::deserialize(value).map_err(|e| format!("{name}: {e}"))
}

async fn invoke(
    host: &DocumentHost,
    tray: &Path,
    command: &str,
    args: &Value,
) -> Result<Value, String> {
    let run = || arg::<String>(args, "runId");
    let session = || arg::<String>(args, "session");
    Ok(match command {
        "cancel_analysis" => json!(host.tasks().cancel(&run()?)?),
        "game_capabilities" => json!(host.games()?.descriptors()),
        "open_game_document" => {
            let path = tray.to_owned();
            json!(
                host::open_local_game_document(
                    host.new_tab(),
                    run()?,
                    arg(args, "game")?,
                    arg(args, "document")?,
                    arg(args, "selection")?,
                    arg(args, "directory")?,
                    move |_| Ok(Some(path)),
                )
                .await?
            )
        }
        "query_game_document" => json!(
            host::query_game_document(
                host,
                run()?,
                session()?,
                arg(args, "capability")?,
                arg(args, "provider")?,
                arg(args, "input")?,
            )
            .await?
        ),
        "edit_game_document" => {
            json!(host::edit_game_document(host, run()?, session()?, arg(args, "edit")?).await?)
        }
        "save_game_document" => json!(host::save_game_document(host, run()?, session()?).await?),
        "close_game_document" => json!(host::close_game_document(host, &session()?)?),
        _ => return Err(format!("unexpected command {command}")),
    })
}
