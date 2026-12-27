//! Offline counterpart of the in-process Factorio context importer.
//! Never bind the result to a live project or replace an existing file.
use metatorio_data::{profile, store::PrototypeStore};
use serde::Serialize;
use std::{io::Write, path::Path};

mod capture;
mod source;
pub use capture::{Compilers, ProfileOption, ProfilePreview};
pub use profile::context_id;
pub use source::ProfileSource;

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
    parse_with(raw, &Default::default())
}

pub(crate) fn parse_with(
    raw: &[u8],
    passes: &metatorio_insights::CatalogPasses,
) -> Result<Parsed, String> {
    let dump = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if !serde_json::Value::is_object(&dump) {
        return Err("需要 Factorio 原型数据对象".into());
    }
    // Reject duplicate keys in the original rule tokens before any
    // extension sees a merged JSON object.
    let profile = dump
        .get(profile::KEY)
        .map(|_| read_rules(raw))
        .transpose()?;
    let store =
        PrototypeStore::load_with(&dump, |b| passes.attach(b)).map_err(|e| e.to_string())?;
    // A force may disable the only recipe in a small, valid data set.
    // A checked projection retains the original in its archive.
    if store.is_empty() && store.profile_id().is_none() {
        return Err("文件中没有可用的 Factorio 原型".into());
    }
    Ok(Parsed {
        dump,
        store,
        profile,
    })
}

/// The ordinary dump reader is intentionally lenient. For a derived file,
/// check the extension record directly from its original JSON tokens. Reading
/// it via Value would silently collapse duplicate keys before validation.
pub(crate) fn read_rules(raw: &[u8]) -> Result<profile::Profile, String> {
    #[derive(serde::Deserialize)]
    struct Context<'a> {
        #[serde(borrow, rename = "__metatorio_profile")]
        profile: Header<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Header<'a> {
        #[serde(borrow)]
        rules: &'a serde_json::value::RawValue,
    }
    let data: Context<'_> = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let checked = metatorio_json::parse(data.profile.rules.get()).map_err(|e| e.to_string())?;
    serde_json::from_value(checked).map_err(|e| e.to_string())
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
