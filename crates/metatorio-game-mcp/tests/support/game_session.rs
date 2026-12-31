//! Line-oriented document host for browser tests. The test process supplies
//! a file or directory to the native picker. The page never supplies a path.
use metatorio_games::Games;
use metatorio_workspace::{self as host, DocumentHost};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, Write},
    path::Path,
};

pub async fn run(
    games: Games,
    companion: Option<OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    let companion = companion.ok_or("session requires a companion file or directory")?;
    let host = DocumentHost::new(games);
    for line in io::stdin().lock().lines() {
        let (command, args): (String, Value) = serde_json::from_str(&line?)?;
        let result = invoke(&host, Path::new(&companion), &command, &args).await;
        println!("{}", serde_json::to_string(&result)?);
        io::stdout().flush()?;
    }
    Ok(())
}

// Decode each named argument into the host function's own parameter type.
fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args.get(name).ok_or_else(|| format!("missing {name}"))?;
    T::deserialize(value).map_err(|e| format!("{name}: {e}"))
}

async fn invoke(
    host: &DocumentHost,
    companion: &Path,
    command: &str,
    args: &Value,
) -> Result<Value, String> {
    let run = || arg::<String>(args, "runId");
    let session = || arg::<String>(args, "session");
    let source = || {
        arg::<host::DocumentSource<u32>>(args, "document")?
            .resolve(|_| Err("this test has no document picker".into()))
    };
    Ok(match command {
        "cancel_analysis" => json!(host.tasks().cancel(&run()?)?),
        "game_capabilities" => json!(host.games()?.descriptors()),
        "game_document_menu" => {
            json!(host::game_document_menu(host, run()?, arg(args, "game")?, source()?).await?)
        }
        "open_game_document" => {
            let path = companion.to_owned();
            json!(
                host::open_local_game_document(
                    host.new_tab(),
                    run()?,
                    arg(args, "game")?,
                    source()?,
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
