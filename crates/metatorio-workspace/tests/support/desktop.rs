//! Browser integration transport for both the app and independent game samples.
//! The test runner selects companion files; the webview cannot supply a path.
use metatorio_workspace::{self as host, DocumentHost};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::Path;

// Decode each named argument into the host function's own parameter type.
fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args.get(name).ok_or_else(|| format!("missing {name}"))?;
    T::deserialize(value).map_err(|e| format!("{name}: {e}"))
}

#[derive(Default)]
pub struct Desktop {
    exits: std::collections::HashMap<u32, host::WorkspaceExit>,
    next: u32,
    paths: Vec<String>,
}

impl Desktop {
    #[allow(dead_code)]
    pub fn with_paths(paths: Vec<String>) -> Self {
        Self {
            paths,
            ..Self::default()
        }
    }

    pub async fn invoke(
        &mut self,
        host: &DocumentHost,
        companion: Option<&Path>,
        command: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let run = || arg::<String>(args, "runId");
        let session = || arg::<String>(args, "session");
        let source = || {
            arg::<host::DocumentSource<u32>>(args, "document")?.resolve(|file| {
                self.paths
                    .get(file as usize)
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| "unsupported fixture file".into())
            })
        };
        Ok(match command {
            "workspace_tabs" => json!(host.read_tabs()?),
            "prepare_workspace_exit" => {
                let expected: Vec<host::TabStamp> = arg(args, "expected")?;
                let guard = host.prepare_exit(&expected)?;
                self.next += 1;
                self.exits.insert(self.next, guard);
                json!(self.next)
            }
            "plugin:resources|close" => {
                drop(
                    self.exits
                        .remove(&arg::<u32>(args, "rid")?)
                        .ok_or("unknown test resource")?,
                );
                Value::Null
            }
            "document_asset" => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                json!(
                    host.asset(
                        &arg::<String>(args, "game")?,
                        &arg::<String>(args, "scope")?,
                        &arg(args, "key")?
                    )?
                    .map(|data| STANDARD.encode(data))
                )
            }
            "cancel_analysis" => json!(host.tasks().cancel(&run()?)?),
            "game_capabilities" => json!(host.games()?.descriptors()),
            "game_document_menu" => {
                json!(host::game_document_menu(host, run()?, arg(args, "game")?, source()?).await?)
            }
            "open_game_document" => {
                let path = companion.map(Path::to_owned);
                json!(
                    host::open_local_game_document(
                        host,
                        run()?,
                        arg(args, "game")?,
                        source()?,
                        arg(args, "selection")?,
                        arg(args, "directory")?,
                        move |_| Ok(path),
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
            "save_game_document" => {
                json!(host::save_game_document(host, run()?, session()?).await?)
            }
            "persist_tab" => {
                let path = if arg::<bool>(args, "saveAs")? {
                    let i: usize = arg(args, "file")?;
                    Some(self.paths.get(i).ok_or("unsupported fixture file")?.into())
                } else {
                    None
                };
                json!(
                    host.persist_tab(arg(args, "expected")?, path, arg(args, "close")?)
                        .await?
                )
            }
            "close_tab" => json!(host.close_tab(&arg(args, "expected")?)?),
            _ => return Err(format!("unexpected command {command}")),
        })
    }
}
