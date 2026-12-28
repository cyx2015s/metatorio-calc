//! Local game scripts. `default-features = false` exposes [inspection] and
//! [form] without a catalog or optimizer backend. The `activities` feature
//! adds a finite-production adapter; microlp and highs enable it as well.
//!
//! The installation list belongs to the process owner. Never use a path
//! supplied by an opened document, RPC, or downloaded mod. Snapshot the
//! source at registration, run a fresh VM per request, and give pricing no
//! handles into that VM.

mod bridge;
#[cfg(feature = "activities")]
mod compiler;
#[cfg(feature = "activities")]
mod document;
pub mod form;
pub mod inspection;
#[cfg(feature = "activities")]
mod parameters;
mod vm;

#[cfg(feature = "activities")]
pub use document::load;
use std::{fs::File, io::Read, path::Path};

fn read(path: &Path, max_bytes: u64) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("需要普通文件 {}", path.display()));
    }
    let mut text = String::new();
    file.take(max_bytes + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() as u64 > max_bytes {
        return Err(format!("文件 {} 超过 {max_bytes} 字节", path.display()));
    }
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Ok(text)
}

fn sibling(root: &Path, name: &str, limit: u64) -> Result<String, String> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\', ':', '\0']) {
        return Err(format!("扩展文件名无效 {name:?}，需要同目录文件"));
    }
    read(&root.join(name), limit)
}
