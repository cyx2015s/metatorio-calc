//! Search the current catalog in its own identity space. No recipes,
//! solver data, UI state or second copy of the catalog are required.
//! The game supplies the relationships and keeps its native result type.
use ecs_app::App;
use metatorio_games::{Capability, Document, Operation, Provider, ReportView, Selected, Service};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, hash::Hash, marker::PhantomData, sync::Arc};

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    /// 原型编号或名称片段，空白时列出全部
    #[serde(default)]
    pub query: String,
    /// 限定直接命中的原型类别。空白时跨类别查找。
    #[serde(default)]
    pub kind: String,
    /// 严格按原始编号查找，区分大小写，不匹配显示名
    #[serde(default)]
    pub exact_id: bool,
    /// 只列直接命中，不带出关联工艺、物料和解锁条件
    #[serde(default)]
    pub direct_only: bool,
}

impl Lookup {
    fn validate(&self, kinds: &[&str]) -> Result<(), String> {
        if !self.kind.is_empty() && !kinds.contains(&self.kind.as_str()) {
            return Err(format!(
                "未知原型类别 {}，可选 {}",
                self.kind,
                kinds.join("、")
            ));
        }
        if self.exact_id && self.query.is_empty() {
            return Err("精确查询需要原型编号".into());
        }
        Ok(())
    }

    /// K is a native identifier, usually an ECS entity. Search text is
    /// never an identity, even for two records with identical names.
    pub fn search<K>(self) -> Search<K> {
        let needle = if self.exact_id {
            self.query
        } else {
            self.query.trim().to_lowercase()
        };
        Search {
            needle,
            kind: self.kind,
            exact: self.exact_id,
            direct_only: self.direct_only,
            direct: HashSet::new(),
            related: HashSet::new(),
        }
    }
}

pub struct Search<K> {
    needle: String,
    kind: String,
    exact: bool,
    direct_only: bool,
    direct: HashSet<K>,
    related: HashSet<K>,
}

impl<K: Eq + Hash + Copy> Search<K> {
    /// Register all direct hits before visiting relationships. Numeric
    /// codes must match in full; textual game ids can double as names.
    pub fn record(&mut self, key: K, kind: &str, id: &str, name: &str) {
        if (self.kind.is_empty() || self.kind == kind)
            && (id == self.needle
                || (!self.exact
                    && (self.needle.is_empty() || name.to_lowercase().contains(&self.needle))))
        {
            self.direct.insert(key);
        }
    }

    pub fn direct(&self, key: K) -> bool {
        self.direct.contains(&key)
    }

    pub fn has_context(&self) -> bool {
        !self.direct_only
            && !self.direct.is_empty()
            && !(self.kind.is_empty() && self.needle.is_empty())
    }

    /// One hop from a direct hit, plus grants explaining each returned
    /// operation. Never follow a *related* material, grant or machine as
    /// a new starting point. Results cannot depend on catalog order.
    pub fn activity(
        &mut self,
        key: K,
        ports: impl IntoIterator<Item = K>,
        grants: impl Iterator<Item = K> + Clone,
    ) {
        if !self.has_context() {
            return;
        }
        let direct = self.direct(key);
        if direct {
            self.related.extend(ports);
        } else if ports.into_iter().any(|k| self.direct(k))
            || grants.clone().any(|k| self.direct(k))
        {
            self.related.insert(key);
        } else {
            return;
        }
        self.related.extend(grants);
    }

    /// Keep native order within each group and prioritize direct hits in
    /// bounded previews. Neither catalog traversal nor serialization uses
    /// hash table order.
    pub fn selected<T>(&self, rows: impl IntoIterator<Item = (K, T)>) -> Vec<T> {
        let mut primary = Vec::new();
        let mut context = Vec::new();
        for (key, row) in rows {
            if self.direct(key) {
                primary.push(row);
            } else if self.related.contains(&key) {
                context.push(row);
            }
        }
        primary.append(&mut context);
        primary
    }
}

/// Keep borrowed native records all the way to response serialization.
/// Replacements share the contract without depending on a stock provider.
pub trait Catalog: 'static {
    type Document: Document;
    type Matches<'a>: Serialize;
    /// Stable identifiers accepted by all providers of this catalog.
    fn kinds() -> Vec<&'static str>;
    fn view(doc: &Self::Document, records: &Self::Matches<'_>) -> ReportView;
}

pub struct Browser<C>(PhantomData<fn() -> C>);

impl<C: Catalog> Capability for Browser<C> {
    const GAME: &'static str = C::Document::GAME;
    const ID: &'static str = "catalog";
    type Provider =
        dyn for<'a> Fn(&'a C::Document, Lookup) -> Result<C::Matches<'a>, String> + Send + Sync;
}

impl<C: Catalog> Operation for Browser<C> {
    type Document = C::Document;
    type Input = Lookup;

    fn input_schema() -> serde_json::Value {
        let mut schema = schemars::schema_for!(Lookup).to_value();
        let choices = std::iter::once(serde_json::json!({"const":"","title":"全部类别"})).chain(
            C::kinds()
                .into_iter()
                .map(|name| serde_json::json!({"const":name})),
        );
        schema["properties"]["kind"]["oneOf"] = serde_json::Value::Array(choices.collect());
        schema
    }

    fn invoke<'a>(
        doc: &'a C::Document,
        selected: Selected<'a, Self>,
        input: Lookup,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        input.validate(&C::kinds())?;
        Ok(metatorio_games::present(
            (selected.provider)(doc, input)?,
            move |m| C::view(doc, m),
        ))
    }
}

impl<C: Catalog> Browser<C> {
    pub fn service(description: &'static str) -> Service {
        Service::command::<Self>("原型查询", description)
    }

    pub fn install(
        app: &mut App,
        description: &'static str,
        id: &'static str,
        name: &'static str,
        search: for<'a> fn(&'a C::Document, Lookup) -> Result<C::Matches<'a>, String>,
    ) {
        app.provide::<Service>(Self::service(description));
        app.provide::<Provider>(
            Provider::new::<Self>(id, name, description, Arc::new(search)).preferred(),
        );
    }
}
