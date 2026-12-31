//! Inventory identity is independent of access to a celestial body. A customs
//! depot can depend on discovering a planet without acquiring its ore or sun.
use super::{FrozenProcess, Processes, Relation, present};
use crate::{Location, ResourceId, dimensions::DimensionValue};
use metatorio_data::store::{PrototypeCatalog, PrototypeGroup, PrototypeId, PrototypeStore};
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub id: ResourceId,
    pub class: ResourceId,
    pub title: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "std::option::Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = Location))]
    pub requires: Option<Location>,
}

/// Coordinates can be declared even if no operating point uses them yet.
/// A bare reference never overrides a definition from another family.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Inventory {
    pub sites: Vec<ResourceId>,
    pub places: Vec<Place>,
    pub relations: Vec<Relation>,
    pub dimensions: Vec<DimensionValue>,
}

impl Inventory {
    pub fn extend(&mut self, other: Self) {
        self.sites.extend(other.sites);
        self.places.extend(other.places);
        self.relations.extend(other.relations);
        self.dimensions.extend(other.dimensions);
    }
}

impl Processes {
    pub(super) fn install_places(
        &mut self,
        catalog: &PrototypeCatalog,
        inventory: Inventory,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        for id in inventory.sites {
            check()?;
            self.sites.entry(id).or_default();
        }
        for place in inventory.places {
            check()?;
            if place.title.trim().is_empty() || place.title.contains(char::is_control) {
                return Err(format!("地点 {} 缺少有效名称", place.id));
            }
            if let Some(site) = &place.requires {
                if body(catalog, site)?.is_none() || site.site().is_some() {
                    return Err(format!("地点 {} 的访问条件需要明确的天体", place.id));
                }
            }
            let slot = self.sites.entry(place.id.clone()).or_default();
            if slot.as_ref().is_some_and(|bound| *bound != place) {
                return Err(format!("地点 {} 存在相互冲突的定义", place.id));
            }
            *slot = Some(place);
        }
        for relation in inventory.relations {
            check()?;
            if relation.title.trim().is_empty() || relation.title.contains(char::is_control) {
                return Err(format!("连接类型 {} 缺少有效名称", relation.id));
            }
            if let Some(bound) = self.relations.get(&relation.id) {
                if *bound != relation {
                    return Err(format!("连接类型 {} 存在相互冲突的定义", relation.id));
                }
            } else {
                self.relations.insert(relation.id.clone(), relation);
            }
        }
        for value in inventory.dimensions {
            check()?;
            value.check()?;
            self.dimensions.insert(value);
        }
        Ok(())
    }

    pub fn sites(&self) -> impl ExactSizeIterator<Item = &ResourceId> {
        self.sites.keys()
    }

    pub fn knows_site(&self, id: &ResourceId) -> bool {
        self.sites.contains_key(id)
    }

    pub fn place(&self, id: &ResourceId) -> Option<&Place> {
        self.sites.get(id)?.as_ref()
    }

    pub fn places(&self) -> impl Iterator<Item = &Place> {
        self.sites.values().flatten()
    }

    pub fn relation(&self, id: &ResourceId) -> Option<&Relation> {
        self.relations.get(id)
    }

    pub fn relations(&self) -> impl ExactSizeIterator<Item = &Relation> {
        self.relations.values()
    }
}

pub(super) fn check_address(site: &Location) -> Result<(), String> {
    site.check()?;
    if site.custom_id().is_some() && site.site().is_some() {
        return Err(format!("自定义地点 {site} 已有唯一标识，不能再指定站点名"));
    }
    Ok(())
}

/// Resolve the actual catalog entity. A planet name is never an alias for a
/// different kind of celestial body. An orbit can refer to either kind.
pub(super) fn body(
    catalog: &PrototypeCatalog,
    site: &Location,
) -> Result<Option<PrototypeId>, String> {
    check_address(site)?;
    if let Some(name) = site.planet_name() {
        return catalog
            .get(PrototypeGroup::Planet, name)
            .map(|r| Some(r.id()))
            .ok_or_else(|| format!("星球 {name} 不存在于当前游戏上下文"));
    }
    if let Some(name) = site.orbit_name() {
        return catalog
            .get(PrototypeGroup::Planet, name)
            .or_else(|| catalog.get(PrototypeGroup::SpaceLocation, name))
            .map(|r| Some(r.id()))
            .ok_or_else(|| format!("轨道 {name} 不存在于当前游戏上下文"));
    }
    Ok(None)
}

impl Location {
    /// Discovery is a relation, distinct from sharing a physical surface.
    pub fn access_node(&self, store: &PrototypeStore) -> Result<Option<PrototypeId>, String> {
        let node = body(store, self)?;
        let Some(id) = self.custom_id() else {
            return Ok(node);
        };
        let place = Processes::active(store)
            .sites
            .get(id)
            .ok_or_else(|| format!("目录未声明物流地点 {self}"))?;
        match place.as_ref().and_then(|p| p.requires.as_ref()) {
            Some(anchor) => body(store, anchor),
            None => Ok(None),
        }
    }

    pub fn accessible(&self, store: &PrototypeStore, access: &crate::Accessibility) -> bool {
        self.access_node(store)
            .is_ok_and(|node| node.is_none_or(|id| access.contains_entity(id)))
    }
}

impl FrozenProcess {
    /// Scope-specific discovery. It must never invalidate a saved manual row.
    pub fn discovered(&self, store: &PrototypeStore, access: &crate::Accessibility) -> bool {
        self.research_met(access)
            && self
                .declared_sites()
                .all(|site| site.accessible(store, access))
    }
}
