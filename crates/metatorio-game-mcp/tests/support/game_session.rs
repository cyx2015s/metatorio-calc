//! Line-oriented document host for browser tests. The test process supplies
//! a file or directory to the native picker. The page never supplies a path.
use metatorio_games::Games;
use metatorio_workspace::DocumentHost;
#[path = "../../../metatorio-workspace/tests/support/desktop.rs"]
mod desktop;
use serde_json::Value;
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
    let mut desktop = desktop::Desktop::default();
    for line in io::stdin().lock().lines() {
        let (command, args): (String, Value) = serde_json::from_str(&line?)?;
        let result = desktop
            .invoke(&host, Some(Path::new(&companion)), &command, &args)
            .await;
        println!("{}", serde_json::to_string(&result)?);
        io::stdout().flush()?;
    }
    Ok(())
}
