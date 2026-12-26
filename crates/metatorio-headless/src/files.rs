use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::Path;

pub(super) fn read(path: &Path) -> Result<String, Value> {
    if path.as_os_str() == "-" {
        io::read_to_string(io::stdin().lock())
    } else {
        std::fs::read_to_string(path)
    }
    .map_err(|e| json!({"code":"input-error", "message":format!("{}: {e}", path.display())}))
}

pub(super) fn write_json(report: &impl serde::Serialize) -> Result<(), Value> {
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, report)
        .map_err(io::Error::other)
        .and_then(|()| writeln!(stdout))
        .and_then(|()| stdout.flush())
        .map_err(|e| json!({"code":"output-error", "message":e.to_string()}))
}
