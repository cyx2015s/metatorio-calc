//! Desktop browser bridge. Only the test driver supplies fixture paths.
use metatorio_workspace::{self as host, DocumentHost};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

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
        command: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let run = || arg::<String>(args, "runId");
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
