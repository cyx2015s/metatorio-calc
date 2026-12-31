//! Portable placement and transport declarations. Runtime addresses resolve
//! into sites, separate from the prototype of their physical environment.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

use crate::dual_var::DualVar;
use crate::id::IdWithQuality;
use crate::mechanic::LocalActivity;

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
    pub fn is_specific(&self) -> bool {
        self.site().is_some() || self.orbit_name().is_some() || self.custom_id().is_some()
    }
    pub fn is_shared_space(&self) -> bool {
        matches!(
            &*self.0,
            address::Location::Space {
                orbit: None,
                site: None
            }
        )
    }

    /// Ground only. A platform anchored above a planet has its own surface.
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
            return Default::default();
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

/// 附带空间位置的流坐标。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct LocatedDualVar {
    pub location: Location,
    pub flow: DualVar,
}

impl Default for LocatedDualVar {
    fn default() -> Self {
        Self {
            location: Location::space(),
            flow: DualVar::default(),
        }
    }
}

impl LocatedDualVar {
    pub fn new(location: Location, flow: DualVar) -> Self {
        Self { location, flow }
    }
}

/// 放置于某一宇宙位置的普通机制。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalLocatedMechanic {
    pub location: Location,
    pub mechanic: LocalActivity,
}

impl Default for LocalLocatedMechanic {
    fn default() -> Self {
        Self {
            location: Location::space(),
            mechanic: LocalActivity::recipe(Default::default()),
        }
    }
}

/// Direction is shared by the document component, pricing and the public wire tag.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Transport {
    RocketExport,
    OrbitalDrop,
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
impl<'a> OrbitalLink<&'a Location> {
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
    /// On this connection there is one way to supply (or remove)
    /// material at either endpoint.
    pub fn direction(self, at: &Location, supply: bool) -> Transport {
        debug_assert!(at == self.platform || at == self.ground);
        if (at == self.platform) == supply {
            Transport::RocketExport
        } else {
            Transport::OrbitalDrop
        }
    }

    pub fn endpoints(self, transport: Transport) -> (&'a Location, &'a Location) {
        match transport {
            Transport::RocketExport => (self.ground, self.platform),
            Transport::OrbitalDrop => (self.platform, self.ground),
        }
    }
    pub fn ship(self, transport: Transport, item: IdWithQuality) -> OrbitalCargoMechanic {
        OrbitalCargoMechanic {
            transport,
            location: self.ground.clone(),
            platform: self.platform.clone(),
            item,
        }
    }
}
impl Transport {
    pub fn at(self, planet: &Location, item: IdWithQuality) -> OrbitalCargoMechanic {
        OrbitalLink {
            ground: planet,
            platform: Location::shared_space(),
        }
        .ship(self, item)
    }
}

/// The planet is the origin for an export and the destination for a drop.
/// Pricing needs only this payload, including the full item quality.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrbitalCargoMechanic {
    #[serde(rename = "type")]
    pub transport: Transport,
    #[serde(default = "Location::space")]
    pub location: Location,
    #[serde(
        default = "Location::space",
        skip_serializing_if = "Location::is_shared_space"
    )]
    pub platform: Location,
    #[serde(default)]
    pub item: IdWithQuality,
}

impl OrbitalCargoMechanic {
    pub fn link(&self) -> OrbitalLink<&Location> {
        OrbitalLink {
            ground: &self.location,
            platform: &self.platform,
        }
    }
}

/// Only local activities have a machine configuration. The final variant
/// takes its existing file tag directly from the transport component.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum LocatedMechanic {
    Local(LocalLocatedMechanic),
    #[serde(untagged)]
    Cargo(OrbitalCargoMechanic),
}

// Only the tag has two possible vocabularies. Retrying the entire row
// as an untagged enum buffers all fields and erases errors inside the local
// template (including the name of a constraint we cannot preserve).
impl<'de> Deserialize<'de> for LocatedMechanic {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
            de: D,
        ) -> Result<Option<T>, D::Error> {
            T::deserialize(de).map(Some)
        }
        metatorio_json::json_record! {
            struct Row {
                #[serde(rename = "type")]
                kind: String,
                #[serde(default = "Location::space")]
                location: Location,
                #[serde(default, deserialize_with = "present")]
                mechanic: Option<LocalActivity>,
                #[serde(default, deserialize_with="present")]
                platform: Option<Location>,
                #[serde(default, deserialize_with = "present")]
                item: Option<IdWithQuality>,
            }
        }
        let Row {
            kind,
            location,
            mechanic,
            platform,
            item,
        } = Row::deserialize(de)?;
        if kind == "local" {
            if platform.is_some() {
                return Err(D::Error::unknown_field(
                    "platform",
                    &["location", "mechanic"],
                ));
            }
            if item.is_some() {
                return Err(D::Error::unknown_field("item", &["location", "mechanic"]));
            }
            return Ok(Self::Local(LocalLocatedMechanic {
                location,
                mechanic: mechanic.unwrap_or_else(|| LocalActivity::recipe(Default::default())),
            }));
        }
        let transport =
            Transport::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(kind))?;
        if mechanic.is_some() {
            return Err(D::Error::unknown_field("mechanic", &["location", "item"]));
        }
        Ok(Self::Cargo(OrbitalCargoMechanic {
            transport,
            location,
            platform: platform.unwrap_or_else(Location::space),
            item: item.unwrap_or_default(),
        }))
    }
}

impl Default for LocatedMechanic {
    fn default() -> Self {
        Self::Local(LocalLocatedMechanic::default())
    }
}

impl LocatedMechanic {
    pub fn sites(&self) -> impl Iterator<Item = &Location> {
        let platform = match self {
            Self::Local(_) => None,
            Self::Cargo(cargo) => Some(&cargo.platform),
        };
        std::iter::once(self.location()).chain(platform)
    }
    pub fn location(&self) -> &Location {
        match self {
            Self::Local(mechanic) => &mechanic.location,
            Self::Cargo(mechanic) => &mechanic.location,
        }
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

    #[test]
    fn a_location_has_one_tag_and_a_cargo_always_has_a_direction() {
        for (tag, transport) in [
            ("rocket-export", Transport::RocketExport),
            ("orbital-drop", Transport::OrbitalDrop),
        ] {
            let job = transport.at(&Location::planet("a"), IdWithQuality::new("rock", "rare"));
            let row = LocatedMechanic::Cargo(job.clone());
            let wire = serde_json::json!({
                "type":tag, "location":{"kind":"planet","name":"a"}, "item":{"id":"rock","quality":"rare"}
            });
            assert_eq!(serde_json::to_value(&row).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<LocatedMechanic>(wire).unwrap(),
                row
            );
            let draft = serde_json::json!({"type":tag});
            assert_eq!(
                serde_json::from_value::<LocatedMechanic>(draft).unwrap(),
                LocatedMechanic::Cargo(transport.at(&Location::space(), IdWithQuality::default()))
            );
        }
        let local = LocatedMechanic::default();
        let wire = serde_json::to_value(&local).unwrap();
        assert_eq!(wire["type"], "local");
        assert_eq!(
            serde_json::from_value::<LocatedMechanic>(wire).unwrap(),
            local
        );
        for bad in [
            serde_json::json!({}),
            serde_json::json!({"type":"cargo"}),
            serde_json::json!({"type":"rocket"}),
        ] {
            assert!(serde_json::from_value::<LocatedMechanic>(bad).is_err());
        }
    }
}
