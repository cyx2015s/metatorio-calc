//! 宇宙工厂的空间坐标与机制包装。
//!
//! 普通工厂只有单一的隐式环境；宇宙工厂同时规划多个地点，
//! 因此每条流和每个机制都必须显式携带所属位置。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dual_var::DualVar;
use crate::id::IdWithQuality;
use crate::mechanic::LocalActivity;

/// 物理规划位置。
///
/// `Planet(name)` 同时作为行星原型名与地表名（当前游戏数据不支持同星球多地表）；
/// `Space` 表示轨道/太空平台环境。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(tag = "kind", content = "name", rename_all = "kebab-case")]
pub enum Location {
    Planet(String),
    Space,
}

impl Location {
    pub fn planet(name: impl Into<String>) -> Self {
        Self::Planet(name.into())
    }

    pub fn space() -> Self {
        Self::Space
    }

    pub fn is_space(&self) -> bool {
        matches!(self, Self::Space)
    }

    pub fn planet_name(&self) -> Option<&str> {
        match self {
            Self::Planet(name) => Some(name),
            Self::Space => None,
        }
    }
}

impl std::fmt::Display for Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Planet(name) => write!(f, "{name}"),
            Self::Space => f.write_str("space"),
        }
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
            location: Location::Space,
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
            location: Location::Space,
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

impl Transport {
    pub fn at(self, planet: &Location, item: IdWithQuality) -> OrbitalCargoMechanic {
        OrbitalCargoMechanic {
            transport: self,
            location: planet.clone(),
            item,
        }
    }
}

/// The planet is the origin for an export and the destination for a drop.
/// Pricing needs only this payload, including the full item quality.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OrbitalCargoMechanic {
    #[serde(rename = "type")]
    pub transport: Transport,
    #[serde(default = "Location::space")]
    pub location: Location,
    #[serde(default)]
    pub item: IdWithQuality,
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
                #[serde(default, deserialize_with = "present")]
                item: Option<IdWithQuality>,
            }
        }
        let Row {
            kind,
            location,
            mechanic,
            item,
        } = Row::deserialize(de)?;
        if kind == "local" {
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
            serde_json::to_value(Location::Space).unwrap(),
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
                LocatedMechanic::Cargo(transport.at(&Location::Space, IdWithQuality::default()))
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
