//! The ID and bytes belong to one immutable input. The command line and
//! native editor decode only if a script asks a question. A desktop host
//! can pin an already verified instance of the same catalog instead.
use metatorio_data::{
    RecipeComponent, TechnologyComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use serde_json::{Value, json};
use std::sync::OnceLock;

pub struct ProfileSource {
    id: String,
    bytes: Vec<u8>,
    store: OnceLock<Result<PrototypeStore, String>>,
}

impl ProfileSource {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            id: super::context_id(&bytes),
            bytes,
            store: OnceLock::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn store(&self) -> Result<PrototypeStore, String> {
        self.store
            .get_or_init(|| super::parse(&self.bytes).map(|p| p.store))
            .clone()
    }
}

/// The host owns the schema and gives Lua a detached copy. Never expose a
/// live handle, installation path, existing force or a mutable project.
pub(super) fn lookup(store: &PrototypeStore, table: &str, key: &str) -> Result<Value, String> {
    if store.profile_id().is_some() {
        return Err("采集扩展只能查询原始游戏数据".into());
    }
    if table != "recipe" {
        return Err(format!("不支持的原型查询 {table}"));
    }
    let Some(row) = store.get(PrototypeGroup::Recipe, key) else {
        return Ok(Value::Null);
    };
    let mut technologies = Vec::new();
    let mut machines = Vec::new();
    for source in row.recipe_unlocks() {
        match source.component::<TechnologyComponent>() {
            Some(tech) => {
                technologies.push((source.identity().name.as_str(), tech.enabled, tech.hidden))
            }
            None => machines.push(source.identity().name.as_str()),
        }
    }
    technologies.sort_unstable();
    technologies.dedup();
    machines.sort_unstable();
    Ok(json!({
        "enabled": row.component_required::<RecipeComponent>().enabled,
        "technologies": technologies.into_iter().map(|(name, enabled, hidden)|
            json!({"name":name, "enabled":enabled, "hidden":hidden})).collect::<Vec<_>>(),
        "fixed_machines": machines,
    }))
}
