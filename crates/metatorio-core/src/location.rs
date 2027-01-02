//! Portable placement and transport declarations. Runtime addresses resolve
//! into sites, separate from the prototype of their physical environment.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

mod sites;
pub use sites::{OrbitOf, Platform, SiteId, SurfaceOf};

/// Portable identity within a table. A station name is local to its
/// environment. A catalog body is neither an inventory nor a power grid.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Location(Arc<address::Location>);

// Keep tags and optional field spelling at the wire boundary. Declarations
// are cheap to pass through detached commands, previews and saved frames.
mod address {
    use super::*;
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(
        Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
    )]
    #[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
    pub(super) enum Location {
        Custom {
            id: crate::ResourceId,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            site: Option<String>,
        },
        Planet {
            name: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            site: Option<String>,
        },
        Space {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            orbit: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            site: Option<String>,
        },
    }
}

#[cfg(feature = "specta")]
impl specta::Type for Location {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        address::Location::definition(types)
    }
}

impl std::fmt::Debug for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl Location {
    /// Base addresses selectable in this catalog. Named stations belong
    /// to an individual document. Access requirements do not create a
    /// second inventory or grant a custom site its own orbit.
    pub fn catalog(
        store: &metatorio_data::store::PrototypeStore,
    ) -> impl Iterator<Item = Self> + '_ {
        use metatorio_data::store::PrototypeGroup;

        // Preserve catalog order within each group. A body can be present
        // in both namespaces but has just one orbit.
        let planets = move || {
            store
                .group(PrototypeGroup::Planet)
                .map(|p| p.identity().name.as_str())
        };
        let other_bodies = store
            .group(PrototypeGroup::SpaceLocation)
            .map(|p| p.identity().name.as_str())
            .filter(move |name| store.get(PrototypeGroup::Planet, name).is_none());
        planets()
            .map(Self::planet)
            .chain(std::iter::once_with(Self::space))
            .chain(planets().chain(other_bodies).map(Self::orbit))
            .chain(
                crate::Processes::active(store)
                    .sites()
                    .cloned()
                    .map(Self::custom),
            )
    }

    pub fn custom(id: crate::ResourceId) -> Self {
        Self(Arc::new(address::Location::Custom { id, site: None }))
    }
    pub fn custom_id(&self) -> Option<&crate::ResourceId> {
        match &*self.0 {
            address::Location::Custom { id, .. } => Some(id),
            _ => None,
        }
    }
    pub fn planet(name: impl Into<String>) -> Self {
        Self(Arc::new(address::Location::Planet {
            name: name.into(),
            site: None,
        }))
    }

    /// Historical shared platform pool. Do not substitute it for every
    /// platform: platforms in different orbits have different resources.
    pub fn space() -> Self {
        Self::shared_space().clone()
    }
    pub fn shared_space() -> &'static Self {
        static SPACE: LazyLock<Location> = LazyLock::new(|| {
            Location(Arc::new(address::Location::Space {
                orbit: None,
                site: None,
            }))
        });
        &SPACE
    }

    pub fn orbit(name: impl Into<String>) -> Self {
        Self(Arc::new(address::Location::Space {
            orbit: Some(name.into()),
            site: None,
        }))
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        let (address::Location::Planet { site, .. }
        | address::Location::Space { site, .. }
        | address::Location::Custom { site, .. }) = Arc::make_mut(&mut self.0);
        *site = Some(name.into());
        self
    }

    pub fn site(&self) -> Option<&str> {
        let (address::Location::Planet { site, .. }
        | address::Location::Space { site, .. }
        | address::Location::Custom { site, .. }) = &*self.0;
        site.as_deref()
    }
    pub fn is_space(&self) -> bool {
        matches!(*self.0, address::Location::Space { .. })
    }
    pub fn is_shared_space(&self) -> bool {
        self == Self::shared_space()
    }

    pub fn is_specific(&self) -> bool {
        self.site().is_some() || self.orbit_name().is_some() || self.custom_id().is_some()
    }
    pub fn planet_name(&self) -> Option<&str> {
        if let address::Location::Planet { name, .. } = &*self.0 {
            Some(name)
        } else {
            None
        }
    }
    pub fn orbit_name(&self) -> Option<&str> {
        if let address::Location::Space { orbit, .. } = &*self.0 {
            orbit.as_deref()
        } else {
            None
        }
    }
    pub fn environment(&self) -> (Option<&str>, Option<&'static str>) {
        (
            self.planet_name().or_else(|| self.orbit_name()),
            self.is_space().then_some(crate::planet::DEFAULT_PLATFORM),
        )
    }

    pub fn check(&self) -> Result<(), String> {
        if self.site().is_some_and(|s| s.trim().is_empty()) {
            return Err("站点名不能为空".into());
        }
        if self.environment().0.is_some_and(|s| s.trim().is_empty()) {
            return Err("星球或轨道名称不能为空".into());
        }
        Ok(())
    }

    pub fn natural_sources(
        &self,
        store: &metatorio_data::store::PrototypeStore,
    ) -> crate::planet::NaturalSources {
        if self.custom_id().is_some() {
            return crate::Processes::active(store)
                .worksite(self)
                .into_iter()
                .flat_map(|site| &site.deposits)
                .map(|name| crate::DualVar::entity(crate::IdWithQuality::from(name.as_str())))
                .collect();
        }
        let (body, surface) = self.environment();
        if let Some(body) = body {
            crate::planet::implicit_source_flows(store, body, surface)
        } else {
            crate::planet::space_source_flows(store)
        }
    }
}

impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &*self.0 {
            address::Location::Planet { name, .. } => f.write_str(name)?,
            address::Location::Custom { id, .. } => write!(f, "{id}")?,
            address::Location::Space {
                orbit: Some(body), ..
            } => write!(f, "{body} (orbit)")?,
            address::Location::Space { orbit: None, .. } => f.write_str("space")?,
        }
        if let Some(instance) = self.site() {
            write!(f, " / {instance}")?;
        }
        Ok(())
    }
}

/// An undirected physical connection. The load or drop determines which
/// inventory is debited. A platform in a specific orbit cannot receive a
/// rocket directly from a different planet. Shared pools have no such anchor.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrbitalLink<S = Location> {
    pub ground: S,
    pub platform: S,
}

impl OrbitalLink {
    pub fn shared(ground: Location) -> Self {
        Self {
            ground,
            platform: Location::space(),
        }
    }
    pub fn view(&self) -> OrbitalLink<&Location> {
        OrbitalLink {
            ground: &self.ground,
            platform: &self.platform,
        }
    }
}
impl OrbitalLink<&Location> {
    pub fn check(self) -> Result<(), String> {
        self.ground.check()?;
        self.platform.check()?;
        let name = self
            .ground
            .planet_name()
            .ok_or("轨道货运的地点必须是星球")?;
        if !self.platform.is_space() {
            return Err("货运平台必须位于太空".into());
        }
        if let Some(host) = self.platform.orbit_name()
            && name != host
        {
            return Err(format!("星球 {name} 与平台轨道 {host} 不匹配"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_json_is_strongly_tagged() {
        assert_eq!(
            serde_json::to_value(Location::planet("nauvis")).unwrap(),
            serde_json::json!({"kind": "planet", "name": "nauvis"})
        );
        assert_eq!(
            serde_json::to_value(Location::space()).unwrap(),
            serde_json::json!({"kind": "space"})
        );
    }
}
