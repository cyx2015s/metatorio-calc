//! Offline counterpart of the in-process Factorio context importer.
//! Never bind the result to a live project or replace an existing file.
use metatorio_data::{profile, store::PrototypeStore};
use serde::Serialize;
use std::{io::Write, path::Path};

#[derive(Serialize)]
pub struct Description {
    pub context_id: String,
    pub profile: Option<profile::Profile>,
}

pub(crate) struct Parsed {
    pub dump: serde_json::Value,
    pub store: PrototypeStore,
    pub profile: Option<profile::Profile>,
}

pub(crate) fn parse(raw: &[u8]) -> Result<Parsed, String> {
    let dump = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if !serde_json::Value::is_object(&dump) {
        return Err("需要 Factorio 原型数据对象".into());
    }
    let store = PrototypeStore::load(&dump).map_err(|e| e.to_string())?;
    if store.is_empty() {
        return Err("文件中没有可用的 Factorio 原型".into());
    }
    let profile = profile::provenance(&dump)?;
    Ok(Parsed {
        dump,
        store,
        profile,
    })
}

pub fn inspect(raw: &[u8]) -> Result<Description, String> {
    Ok(Description {
        context_id: profile::context_id(raw),
        profile: parse(raw)?.profile,
    })
}

pub fn derive_file(raw: &[u8], rules: &str, output: &Path) -> Result<Description, String> {
    let prepared = profile::prepare(raw, rules)?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(&prepared.raw)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    temp.persist_noclobber(output)
        .map_err(|e| format!("请指定新的输出文件 {}，{e}", output.display()))?;
    Ok(Description {
        context_id: profile::context_id(&prepared.raw),
        profile: Some(prepared.profile),
    })
}
