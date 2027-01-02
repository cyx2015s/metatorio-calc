//! Invoke the real binary. No server, inherited extensions or shared cache.
use serde_json::Value;
use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

pub fn run(
    dir: &str,
    args: &[&str],
    input: Option<&str>,
    scripts: &[(&str, PathBuf)],
) -> Result<Value, Value> {
    run_configured(dir, args, input, |command| {
        for (key, path) in scripts {
            command.env(key, std::env::join_paths([path]).unwrap());
        }
    })
}

pub fn run_configured(
    dir: &str,
    args: &[&str],
    input: Option<&str>,
    configure: impl FnOnce(&mut Command),
) -> Result<Value, Value> {
    raw(dir, args, input, configure).map(|bytes| serde_json::from_slice(&bytes).unwrap())
}

/// Native files can contain non-JSON text and significant whitespace.
pub fn raw(
    dir: &str,
    args: &[&str],
    input: Option<&str>,
    configure: impl FnOnce(&mut Command),
) -> Result<Vec<u8>, Value> {
    let data = std::env::temp_dir().join(format!(
        "metatorio-offline-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_metatorio-headless"));
    command
        .current_dir(dir)
        .args(args)
        .env("METATORIO_MCP_PORT", "invalid-in-offline-mode")
        .env("HOME", &data)
        .env("APPDATA", &data)
        .env("XDG_DATA_HOME", &data)
        .env_remove("METATORIO_PLUGINS_FILE")
        .env_remove(metatorio_games::PROVIDERS);
    // The CLI can be built without a workspace. Never let a test install
    // local code from the user's profile, including in that configuration.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("METATORIO_LUA_")
        {
            command.env_remove(name);
        }
    }
    configure(&mut command);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(!data.exists(), "offline command created an app directory");
    if output.status.success() {
        return Ok(output.stdout);
    }
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    Err(serde_json::from_str(stderr.lines().last().unwrap()).unwrap())
}
