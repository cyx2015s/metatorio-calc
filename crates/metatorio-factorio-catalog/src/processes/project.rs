//! A project supplies data to a trusted compiler. Its result is an ordinary
//! extension of the installed inventory and operating points. No editor,
//! script VM or save format is involved in subsequent physical expansion.
use super::{Available, Family, Manifest, ProcessPort, Processes, Provider, register};
use metatorio_data::store::{Annotation, PrototypeCatalog, PrototypeStore};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct ProcessPlan {
    pub revision: u32,
    #[serde(deserialize_with = "metatorio_json::unique_value")]
    #[cfg_attr(feature = "specta", specta(type = serde_json::Value))]
    pub input: serde_json::Value,
}

/// Stored in the project World, shared with history and background readers.
/// Only the authoring inputs travel with a file, never executable code or
/// a second set of physical coefficients.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(transparent)]
pub struct ProjectPlans(Arc<BTreeMap<String, Arc<ProcessPlan>>>);

impl Annotation for ProjectPlans {}

type Json = serde_json::Value;
type Query = dyn Fn(&PrototypeCatalog, Json) -> Result<Json, String> + Send + Sync;

#[derive(Clone)]
pub(super) struct Panel {
    pub(super) available: Available,
    query: Arc<Query>,
}

pub(super) struct Editors(pub(super) Vec<(Arc<Family>, Panel)>);
impl Annotation for Editors {}

fn panels(store: &PrototypeCatalog) -> impl Iterator<Item = &(Arc<Family>, Panel)> {
    store.resource::<Editors>().into_iter().flat_map(|x| &x.0)
}

pub fn editors(store: &PrototypeCatalog) -> impl Iterator<Item = &Family> {
    panels(store).map(|(family, _)| family.as_ref())
}

/// A panel can only query its own active installation. Its input and
/// response are erased at this boundary, never in the execution model.
pub fn query_editor(
    store: &PrototypeCatalog,
    provider: &str,
    request: Json,
) -> Result<Json, String> {
    let (_, panel) = panels(store)
        .find(|(f, _)| f.id() == provider)
        .ok_or_else(|| format!("当前游戏数据未安装工程生产扩展 {provider}"))?;
    (panel.query)(store, request)
}

/// Configurable families share the normal provider namespace. Installation
/// advertises an editor only for catalogs accepted by the provider.
pub fn project_provider<T, P, I, O>(
    id: &'static str,
    revision: u32,
    label: &'static str,
    description: &'static str,
    available: Available,
    compile: impl Fn(&PrototypeCatalog, T) -> Result<Manifest<P>, String> + Send + Sync + 'static,
    query: impl Fn(&PrototypeCatalog, I) -> Result<O, String> + Send + Sync + 'static,
) -> Provider
where
    T: serde::de::DeserializeOwned,
    P: Into<ProcessPort>,
    I: serde::de::DeserializeOwned,
    O: Serialize,
{
    let family = Family::compiled(id, revision, label, description, move |catalog| {
        let source = catalog
            .resource::<ProjectPlans>()
            .and_then(|plans| plans.get(id))
            .ok_or_else(|| format!("缺少 {id} 的工程输入"))?;
        compile(
            catalog,
            T::deserialize(&source.input).map_err(|e| e.to_string())?,
        )
    });
    let query = Arc::new(move |c: &PrototypeCatalog, input| {
        let request = serde_json::from_value(input).map_err(|e| e.to_string())?;
        serde_json::to_value(query(c, request)?).map_err(|e| e.to_string())
    });
    register(Arc::new(family), Some(Panel { available, query }))
}

impl ProjectPlans {
    pub fn get(&self, provider: &str) -> Option<&ProcessPlan> {
        self.0.get(provider).map(AsRef::as_ref)
    }

    /// Remains available when a provider or game data is missing.
    pub fn requirements(&self) -> impl Iterator<Item = (&str, u32)> {
        self.0.iter().map(|(id, plan)| (id.as_str(), plan.revision))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn with(&self, provider: String, plan: Option<Arc<ProcessPlan>>) -> Result<Self, String> {
        metatorio_games::validate_id(&provider)?;
        let mut next = self.clone();
        if self.0.get(&provider) != plan.as_ref() {
            let map = Arc::make_mut(&mut next.0);
            if let Some(plan) = plan {
                map.insert(provider, plan);
            } else {
                map.remove(&provider);
            }
        }
        Ok(next)
    }

    /// Always start at the base installation. Replacing the same source
    /// cannot accumulate stale modes, nor run existing Lua families again.
    pub fn compile(&self, base: &PrototypeStore) -> Result<PrototypeStore, String> {
        if self.is_empty() {
            return Ok(base.clone());
        }
        let mut modes = Processes::active(base).clone();
        let draft = base.with_resource(self.clone());
        for (id, plan) in self.0.iter() {
            let family = editors(base)
                .find(|f| f.id() == id)
                .ok_or_else(|| format!("当前游戏数据未安装工程生产扩展 {id}"))?;
            if plan.revision != family.revision() {
                return Err(format!(
                    "{} 需要扩展版本 {}，当前为 {}",
                    family.label,
                    plan.revision,
                    family.revision()
                ));
            }
            modes = family.bind_project(&draft, modes, metatorio_tasks::check_cancelled)?;
        }
        Ok(draft.with_resource(modes))
    }
}
