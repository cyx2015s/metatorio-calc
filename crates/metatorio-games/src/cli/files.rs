//! The same offline input and JSON output conventions for a host that
//! exposes other commands alongside the game CLI.
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::Path;

fn input_error(path: &Path, e: io::Error) -> Value {
    json!({"code":"input-error", "message":format!("{}: {e}", path.display())})
}

pub(super) fn read_bytes(path: &Path) -> Result<Vec<u8>, Value> {
    std::fs::read(path).map_err(|e| input_error(path, e))
}

/// Read a UTF-8 file or stdin when the path is a single dash.
pub fn read(path: &Path) -> Result<String, Value> {
    if path.as_os_str() == "-" {
        io::read_to_string(io::stdin().lock())
    } else {
        std::fs::read_to_string(path)
    }
    .map_err(|e| input_error(path, e))
}

/// Stream the result to stdout and propagate a broken pipe or failed flush.
pub fn write_json(report: &impl serde::Serialize) -> Result<(), Value> {
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, report)
        .map_err(io::Error::other)
        .and_then(|()| writeln!(stdout))
        .and_then(|()| stdout.flush())
        .map_err(|e| json!({"code":"output-error", "message":e.to_string()}))
}

/// Write exact bytes. A trailing newline can change native file contents.
pub fn write_bytes(bytes: &[u8]) -> Result<(), Value> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)
        .and_then(|()| out.flush())
        .map_err(|e| json!({"code":"output-error","message":e.to_string()}))
}
