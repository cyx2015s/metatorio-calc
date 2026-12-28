//! One checked dump reader shared by file, memory and GUI hosts.
//! The original tokens are needed to validate any embedded profile.
use crate::{
    profile,
    store::{CatalogBuilder, PrototypeStore},
};

pub struct Parsed {
    pub dump: serde_json::Value,
    pub store: PrototypeStore,
    pub profile: Option<profile::Profile>,
}

pub fn parse(raw: &[u8]) -> Result<Parsed, String> {
    parse_with(raw, |_| Ok(()))
}

pub fn parse_with(
    raw: &[u8],
    decorate: impl FnOnce(&mut CatalogBuilder<'_>) -> Result<(), String>,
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
    let store = PrototypeStore::load_with(&dump, decorate).map_err(|e| e.to_string())?;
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
pub fn read_rules(raw: &[u8]) -> Result<profile::Profile, String> {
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
