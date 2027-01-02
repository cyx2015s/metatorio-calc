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

/// An inventory may also be a factory floor. Existing addresses without a
/// floor remain depots. Tiles, mineable deposits and daylight are independent:
/// paving an orbit does not import the parent planet's water or minerals.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worksite {
    pub location: Location,
    pub tiles: Vec<String>,
    #[serde(default)]
    pub deposits: Vec<String>,
    pub solar_multiplier: f64,
    /// Continuous daylight has no accumulator cycle.
    pub day_ticks: Option<f64>,
}

impl Worksite {
    pub(crate) fn properties(&self) -> std::collections::BTreeMap<String, f64> {
        let mut properties = std::collections::BTreeMap::from([(
            "solar-power".into(),
            100. * self.solar_multiplier,
        )]);
        if let Some(ticks) = self.day_ticks {
            properties.insert("day-night-cycle".into(), ticks);
        }
        properties
    }

    fn check(&self, catalog: &PrototypeCatalog) -> Result<(), String> {
        check_address(&self.location)?;
        if self.tiles.is_empty()
            || !self.solar_multiplier.is_finite()
            || self.solar_multiplier < 0.
            || self.day_ticks.is_some_and(|d| !d.is_finite() || d <= 0.)
        {
            return Err(format!("{} 需要有效地格、日照和昼夜周期", self.location));
        }
        for name in &self.tiles {
            if catalog
                .get(PrototypeGroup::Tile, name)
                .and_then(|r| r.component::<metatorio_data::TileComponent>())
                .is_none()
            {
                return Err(format!("{} 的地格 {name} 不存在", self.location));
            }
        }
        for name in &self.deposits {
            if catalog
                .entity(name)
                .and_then(|r| r.component::<metatorio_data::ResourceEntityComponent>())
                .is_none()
            {
                return Err(format!("{} 的矿藏 {name} 不存在", self.location));
            }
        }
        Ok(())
    }
}

/// Coordinates can be declared even if no operating point uses them yet.
/// A bare reference never overrides a definition from another family.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Inventory {
    pub sites: Vec<ResourceId>,
    pub worksites: Vec<Worksite>,
    pub places: Vec<Place>,
    pub relations: Vec<Relation>,
    pub dimensions: Vec<DimensionValue>,
}

impl Inventory {
    pub fn extend(&mut self, other: Self) {
        self.sites.extend(other.sites);
        self.worksites.extend(other.worksites);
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
        for worksite in inventory.worksites {
            check()?;
            worksite.check(catalog)?;
            let site = &worksite.location;
            if !site.custom_id().is_some_and(|id| self.knows_site(id))
                || self.worksites.contains_key(site)
            {
                return Err(format!("生产环境 {site} 对应的物流地点未声明或重复"));
            }
            self.worksites.insert(site.clone(), worksite);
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

    pub fn worksites(&self) -> impl Iterator<Item = &Worksite> {
        self.worksites.values()
    }

    pub fn worksite(&self, site: &Location) -> Option<&Worksite> {
        self.worksites.get(site)
    }

    /// Only an address without a physical environment needs a mode to
    /// explicitly opt into that depot. Connections already have such a grant.
    pub fn depot(&self, site: Option<&Location>) -> bool {
        site.is_some_and(|s| s.custom_id().is_some() && !self.worksites.contains_key(s))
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
