//! One template moves a single, unchanged item and quality. The active
//! table supplies the endpoint pairs, item catalog, grades and price weights.
//! Neither route discovery nor repricing calls back into the provider.
use super::{Process, ProcessKey, check_site, exact_amount};
use crate::{Location, OrbitalLink, dimensions::Dimensions};
use metatorio_data::store::PrototypeCatalog;
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouteEnd {
    Host,
    Peer,
}

impl RouteEnd {
    pub fn select<T>(self, host: T, peer: T) -> T {
        match self {
            Self::Host => host,
            Self::Peer => peer,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutePort {
    pub end: RouteEnd,
    #[serde(default, skip_serializing_if = "Dimensions::is_empty")]
    pub dimensions: Dimensions,
}

impl From<RouteEnd> for RoutePort {
    fn from(end: RouteEnd) -> Self {
        Self {
            end,
            dimensions: Dimensions::default(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedPair {
    pub host: Location,
    pub peer: Location,
}

/// Per item. The fixed fee is unweighted. The other multipliers apply to
/// the project's rates for mass, stack fraction and inverse spoil ticks.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RouteCharges {
    #[serde(deserialize_with = "amount")]
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub fixed: f64,
    #[serde(deserialize_with = "amount")]
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub kilograms: f64,
    #[serde(deserialize_with = "amount")]
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub stacks: f64,
    #[serde(deserialize_with = "amount")]
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub spoilage: f64,
}

fn amount<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    exact_amount(serde_json::Number::deserialize(d)?).map_err(serde::de::Error::custom)
}

fn one() -> f64 {
    1.
}

// An explicit null must never erase a placement or lift requirement.
// The wire fields are optional but non-null. Qualify the omission predicate:
// specta-serde 0.0.13 special-cases the short spelling by taking a nullable
// type from the field. For a non-null override it drops the field entirely.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemRoute {
    /// Items per second at one unit of activity. Each individual item
    /// still has to fit the lift. Static ports and power use their own rates.
    #[serde(default = "one", deserialize_with = "amount")]
    #[cfg_attr(feature = "specta", specta(type = f64))]
    pub rate: f64,
    /// Without a fixed pair, host is the ground and peer the platform of
    /// one orbital link, independently of the material direction.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "std::option::Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = FixedPair))]
    pub fixed: Option<FixedPair>,
    pub input: RoutePort,
    pub output: RoutePort,
    /// The item must fit whole. Its weight is debited once at this port.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "std::option::Option::is_none"
    )]
    #[cfg_attr(feature = "specta", specta(type = RoutePort))]
    pub lift: Option<RoutePort>,
    #[serde(default)]
    pub charges: RouteCharges,
}

impl ItemRoute {
    pub fn ports(&self) -> impl Iterator<Item = &RoutePort> {
        [&self.input, &self.output].into_iter().chain(&self.lift)
    }

    pub fn check_pair(&self, host: &Location, peer: &Location) -> Result<(), String> {
        if let Some(pair) = &self.fixed {
            if host != &pair.host || peer != &pair.peer {
                return Err(format!("该路线要求地点 {}，对端 {}", pair.host, pair.peer));
            }
            Ok(())
        } else {
            OrbitalLink {
                ground: host,
                platform: peer,
            }
            .check()
        }
    }

    pub(super) fn check(&self, catalog: &PrototypeCatalog) -> Result<(), String> {
        if !self.rate.is_finite() || self.rate <= 0. {
            return Err("物品运输速率必须为有限正数".into());
        }
        if self.input.end == self.output.end {
            return Err("物品路线必须连接相反的两端".into());
        }
        if let Some(pair) = &self.fixed {
            check_site(catalog, &pair.host)?;
            check_site(catalog, &pair.peer)?;
            if pair.host == pair.peer && self.input.dimensions == self.output.dimensions {
                return Err("物品路线的起点和终点不能是同一库存".into());
            }
        }
        let RouteCharges {
            fixed,
            kilograms,
            stacks,
            spoilage,
        } = self.charges;
        if [fixed, kilograms, stacks, spoilage]
            .into_iter()
            .any(|n| !n.is_finite() || n < 0.)
        {
            return Err("物品路线的费用系数必须有限且非负".into());
        }
        Ok(())
    }
}

const ID: &str = "orbital";
const REVISION: u32 = 1;
const EXPORT: &str = "rocket-export";
const DROP: &str = "orbital-drop";

pub fn orbital_export() -> ProcessKey {
    ProcessKey::new(ID, REVISION, &EXPORT.to_owned()).expect("static orbital key")
}

pub fn orbital_drop() -> ProcessKey {
    ProcessKey::new(ID, REVISION, &DROP.to_owned()).expect("static orbital key")
}

pub(super) fn family() -> super::Family {
    use super::Declaration;
    use RouteEnd::{Host, Peer};
    super::Family::compiled(
        ID,
        REVISION,
        "轨道货运",
        "按整件载重发运，按堆叠和保质期投送",
        |_| {
            let mode = |id: &str, title: &str, route| Declaration {
                id: id.into(),
                title: title.into(),
                facets: vec![],
                process: Process::<crate::DualVar> {
                    route: Some(route),
                    ..Default::default()
                },
            };
            Ok(vec![
                mode(
                    EXPORT,
                    "火箭发运",
                    ItemRoute {
                        rate: 1.,
                        fixed: None,
                        input: Host.into(),
                        output: Peer.into(),
                        lift: Some(Host.into()),
                        charges: RouteCharges {
                            kilograms: 1.,
                            ..Default::default()
                        },
                    },
                ),
                mode(
                    DROP,
                    "轨道投送",
                    ItemRoute {
                        rate: 1.,
                        fixed: None,
                        input: Peer.into(),
                        output: Host.into(),
                        lift: None,
                        charges: RouteCharges {
                            stacks: 1.,
                            spoilage: 1.,
                            ..Default::default()
                        },
                    },
                ),
            ])
        },
    )
}
