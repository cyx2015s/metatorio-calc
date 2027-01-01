//! Catalogs declare the allowed direction and classes. Projects own the
//! actual links, including links between named stations on the same body.
use super::{Processes, inventory::check_address, present};
use crate::{AIndexMap, Location, ResourceId};
use metatorio_data::store::PrototypeStore;
use metatorio_sparse::AIndexSet;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub id: ResourceId,
    pub title: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = Option<ResourceId>))]
    pub from_class: Option<ResourceId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = Option<ResourceId>))]
    pub to_class: Option<ResourceId>,
}

impl Relation {
    /// Shape only. A disconnected process can still have valid parameters.
    pub fn matches(&self, processes: &Processes, from: &Location, to: &Location) -> bool {
        let accepts = |site: &Location, class: &Option<ResourceId>| {
            class.as_ref().is_none_or(|class| {
                site.custom_id()
                    .and_then(|id| processes.place(id))
                    .is_some_and(|place| &place.class == class)
            })
        };
        from != to && accepts(from, &self.from_class) && accepts(to, &self.to_class)
    }
}

metatorio_json::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug, Eq, PartialEq, Hash, JsonSchema)]
    pub struct Connection {
        pub relation: ResourceId,
        pub from: Location,
        pub to: Location,
    }
}

impl Connection {
    /// Structural checks are possible even for an offline document.
    pub fn check(&self) -> Result<(), String> {
        check_address(&self.from)?;
        check_address(&self.to)?;
        if self.from == self.to {
            return Err(format!("连接 {} 的起点与终点相同", self.relation));
        }
        Ok(())
    }

    pub fn validate(&self, store: &PrototypeStore) -> Result<(), String> {
        let processes = Processes::active(store);
        let relation = processes
            .relation(&self.relation)
            .ok_or_else(|| format!("目录未声明连接类型 {}", self.relation))?;
        self.from.access_node(store)?;
        self.to.access_node(store)?;
        if !relation.matches(processes, &self.from, &self.to) {
            return Err(format!(
                "连接「{}」不支持从 {} 到 {}",
                relation.title, self.from, self.to
            ));
        }
        Ok(())
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Adjacency {
    outgoing: AIndexMap<Location, AIndexSet<Location>>,
    incoming: AIndexMap<Location, Vec<Location>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Index {
    edges: Vec<Connection>,
    by_relation: AIndexMap<ResourceId, Adjacency>,
}

/// Forward membership and both traversal directions are indexed. Neighbors
/// iterate in document order. An empty project allocates no index.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Connections(Option<Arc<Index>>);

impl Connections {
    pub fn compile(store: &PrototypeStore, edges: &[Connection]) -> Result<Self, String> {
        if edges.is_empty() {
            return Ok(Self::default());
        }
        let mut by_relation = AIndexMap::<ResourceId, Adjacency>::default();
        for edge in edges {
            edge.validate(store)?;
            let graph = by_relation.entry(edge.relation.clone()).or_default();
            if !graph
                .outgoing
                .entry(edge.from.clone())
                .or_default()
                .insert(edge.to.clone())
            {
                return Err(format!(
                    "重复连接 {}：{} → {}",
                    edge.relation, edge.from, edge.to
                ));
            }
            graph
                .incoming
                .entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
        }
        Ok(Self(Some(Arc::new(Index {
            edges: edges.to_vec(),
            by_relation,
        }))))
    }

    fn graph(&self, relation: &ResourceId) -> Option<&Adjacency> {
        self.0.as_ref()?.by_relation.get(relation)
    }

    pub fn contains(&self, relation: &ResourceId, from: &Location, to: &Location) -> bool {
        self.graph(relation)
            .and_then(|graph| graph.outgoing.get(from))
            .is_some_and(|neighbors| neighbors.contains(to))
    }

    pub fn outgoing<'a>(
        &'a self,
        relation: &ResourceId,
        from: &Location,
    ) -> impl Iterator<Item = &'a Location> + use<'a> {
        self.graph(relation)
            .and_then(|graph| graph.outgoing.get(from))
            .into_iter()
            .flatten()
    }

    pub fn incoming<'a>(
        &'a self,
        relation: &ResourceId,
        to: &Location,
    ) -> impl Iterator<Item = &'a Location> + use<'a> {
        self.graph(relation)
            .and_then(|graph| graph.incoming.get(to))
            .into_iter()
            .flatten()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &Connection> {
        self.0
            .as_ref()
            .map_or(&[][..], |index| index.edges.as_slice())
            .iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}
