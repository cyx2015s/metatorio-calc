use super::*;
use crate::freight::{Dispatch, compile};
use metatorio_core::ProcessKey;
use std::collections::BTreeSet;

/// Save an itinerary and payload, not one mode per item × quality × pair of
/// zones. Adding a second service on the same leg is an independent choice.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct FlightPlan {
    pub survey: Survey,
    pub services: Vec<Service>,
    /// Explicit outposts without a scheduled service.
    pub stations: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub id: u32,
    pub name: String,
    pub from: u32,
    pub to: u32,
    /// Handling and infrastructure cost per equivalent operating line.
    pub cost: f64,
    pub vehicle: Vehicle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Vehicle {
    Rocket {
        seconds: f64,
        cargo: Vec<Parcel>,
        landing: Landing,
    },
    /// None makes every actual packaging recipe available as an alternative.
    Cannon {
        recipe: Option<String>,
        quality: String,
    },
    Elevator {
        seconds: f64,
        train: Train,
        up: Hold,
        down: Hold,
        cable_at_orbit: bool,
        /// Net power delivered through the closed switch. Positive to orbit.
        #[serde(default)]
        power_mw: f64,
    },
    Ship {
        seconds: f64,
        stress: f64,
        outbound: Leg,
        inbound: Leg,
    },
    Beam {
        injectors: u32,
        temperature: f64,
    },
    Capsule {
        seconds: f64,
        cargo: Vec<Parcel>,
        passenger_stacks: u32,
    },
    Linked {
        seconds: f64,
        cargo: Vec<Parcel>,
        channel: u32,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum Landing {
    /// Count material actually arriving in the receiving pad.
    Pad,
    /// Also assume collection from missed pods and the stranded capsule.
    Salvage,
    /// Deliberate delivery without a pad. No sections are recovered.
    Padless,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Parcel {
    pub item: IdWithQuality,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Liquid {
    pub name: String,
    pub amount: f64,
    pub temperature: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub cargo: Vec<Parcel>,
    pub liquids: Vec<Liquid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Train {
    pub engine: String,
    pub engines: u32,
    pub wagon: String,
    pub wagons: u32,
    pub tank: String,
    pub tanks: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Leg {
    pub load: Hold,
    pub booster: Booster,
    /// Measured fuel, ammunition, consumables and recharging per leg,
    /// exclusive of the launch, which is computed from integrity stress.
    pub stores: Hold,
    pub recharge_mj: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum Booster {
    Rocket,
    Ion,
    Antimatter,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Schedule {
    pub modes: Vec<ServicePreview>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ServicePreview {
    pub service: u32,
    pub process: ProcessKey,
    pub title: String,
    pub host: Location,
    pub seconds: f64,
    pub facts: Vec<Figure>,
    pub transfers: Vec<Transfer>,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Figure {
    pub label: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Transfer {
    pub zone: u32,
    pub flow: DualVar,
    /// A quantity per trip, signed from the perspective of this inventory.
    /// Energy is in joules. Divide by seconds for the corresponding LP port.
    pub amount: f64,
}

pub(crate) struct Cycle {
    pub seconds: f64,
    /// A continuous power connection has an accounting period but no trips.
    pub continuous: bool,
    pub facts: Vec<Figure>,
    pub transfers: Vec<Transfer>,
    pub notes: Vec<String>,
}
impl Cycle {
    pub fn new(seconds: f64) -> Result<Self, String> {
        if !seconds.is_finite() || seconds <= 0. {
            return Err("班次周期必须为正数，单位为秒".into());
        }
        Ok(Self {
            seconds,
            continuous: false,
            facts: vec![],
            transfers: vec![],
            notes: vec![],
        })
    }
    pub fn fact(&mut self, label: &str, value: f64, unit: &str) {
        self.facts.push(Figure {
            label: label.into(),
            value,
            unit: unit.into(),
        });
    }
    pub fn port(&mut self, zone: &Zone, flow: DualVar, amount: f64) {
        if amount == 0. {
            return;
        }
        self.transfers.push(Transfer {
            zone: zone.id,
            flow,
            amount,
        });
    }
    pub fn item(&mut self, zone: &Zone, id: &str, n: f64) {
        self.port(zone, DualVar::item(IdWithQuality::from(id)), n)
    }
    pub fn note(&mut self, text: &str) {
        self.notes.push(text.into());
    }

    /// Aggregate equal signed ports only after binding each stop. The same
    /// product can be cargo and a consumable, or a return and a delivery.
    fn aggregate(&mut self) {
        let mut seen = std::collections::HashMap::<_, usize>::new();
        let mut merged: Vec<Transfer> = Vec::new();
        for t in self.transfers.drain(..) {
            let key = (t.zone, t.flow.clone(), t.amount.is_sign_positive());
            if let Some(&i) = seen.get(&key) {
                merged[i].amount += t.amount;
            } else {
                seen.insert(key, merged.len());
                merged.push(t);
            }
        }
        self.transfers = merged;
    }
}

fn facet(key: &str, label: &str, value: impl ToString, text: &str) -> Facet {
    Facet {
        catalog: None,
        key: key.into(),
        label: label.into(),
        value: value.to_string(),
        text: text.into(),
    }
}

pub(crate) fn build(
    c: &PrototypeCatalog,
    plan: &FlightPlan,
) -> Result<(Manifest<Resource>, Schedule), String> {
    let equipment = c
        .resource::<Equipment>()
        .ok_or("未检测到太空探索物流设备")?;
    let zones = plan.survey.index()?;
    let zone = |id: u32| {
        zones
            .get(&id)
            .copied()
            .ok_or_else(|| format!("星图缺少区域 #{id}"))
    };
    let mut seen = BTreeSet::new();
    let mut active = BTreeSet::new();
    for &id in &plan.stations {
        zone(id)?;
        active.insert(id);
    }
    let mut modes = vec![];
    let mut previews = vec![];
    for s in &plan.services {
        if s.id == 0
            || !seen.insert(s.id)
            || s.name.trim().is_empty()
            || s.name.contains(char::is_control)
        {
            return Err("班次需要非空名称和唯一编号".into());
        }
        if s.from == s.to {
            return Err(format!("{}：两端必须为不同库存", s.name));
        }
        if !s.cost.is_finite() || s.cost < 0. {
            return Err("班次成本必须为有限非负数".into());
        }
        let a = zone(s.from)?;
        let b = zone(s.to)?;
        active.extend([a.id, b.id]);
        let flights =
            compile(c, equipment, &plan.survey, s, a, b).map_err(|e| format!("{}：{e}", s.name))?;
        for Dispatch {
            label,
            technology,
            variant,
            mut cycle,
        } in flights
        {
            cycle.aggregate();
            if !a.discovered || !b.discovered {
                cycle.note("包含未探索区域，按已发现假设规划。");
            }
            if a.surface.is_none() || b.surface.is_none() {
                cycle.note("含尚未生成的表面，按建站后的稳态计算。");
            }
            if cycle.facts.iter().any(|f| !f.value.is_finite()) {
                return Err(format!("{}：班次参数超出可计算范围", s.name));
            }
            let ports = cycle
                .transfers
                .iter()
                .map(|t| {
                    let at = zone(t.zone)?.location();
                    Ok::<_, String>((Resource::new(at, t.flow.clone()), t.amount / cycle.seconds))
                })
                .collect::<Result<_, _>>()?;
            let title = s.name.trim().to_owned();
            let mut facets = Vec::new();
            if let Some(round) = variant.as_ref().and_then(|id| equipment.rounds.get(id)) {
                facets.push(Facet {
                    catalog: Some(metatorio_data::store::PrototypeGroup::Item),
                    ..facet("payload", "货物", &round.item, &round.item)
                });
            }
            facets.extend([
                facet("vehicle", "方式", technology, label),
                facet("from", "发站", a.id, &a.name),
                facet("to", "到站", b.id, &b.name),
            ]);
            let id = serde_json::json!([s.id, variant]);
            let process = ProcessKey::new(ID, REVISION, &id)?;
            let host = a.location();
            modes.push(Declaration {
                id,
                title: title.clone(),
                facets,
                process: Process {
                    required_site: Some(host.clone()),
                    required_technology: Some(technology.to_owned()),
                    ports,
                    cycle_seconds: (!cycle.continuous).then_some(cycle.seconds),
                    base_cost: s.cost,
                    ..Default::default()
                },
            });
            previews.push(ServicePreview {
                service: s.id,
                process,
                title,
                host,
                seconds: cycle.seconds,
                transfers: cycle.transfers,
                facts: cycle.facts,
                notes: cycle.notes,
            });
        }
    }
    let mut inventory = Inventory::default();
    for id in active {
        let z = zone(id)?;
        if let Some(id) = z.location().custom_id() {
            let class = ResourceId::new(ID, REVISION, if z.solid() { "surface" } else { "space" })?;
            inventory.places.push(Place {
                id: id.clone(),
                class,
                title: z.name.clone(),
                requires: None,
            });
            // Witness terrain for a paved factory. Do not expose a distant
            // planet's fluids, or infer mining supplies from the zone icon.
            let mut tiles = vec![
                if z.solid() {
                    "stone-path"
                } else {
                    "se-space-platform-scaffold"
                }
                .into(),
            ];
            if z.water {
                tiles.push("water".into());
            }
            if matches!(z.kind, ZoneKind::AsteroidField | ZoneKind::AsteroidBelt) {
                tiles.push("se-asteroid".into());
            }
            inventory.worksites.push(Worksite {
                location: z.location(),
                tiles,
                solar_multiplier: z.solar,
                day_ticks: z.day_ticks,
                deposits: z.deposits.clone().unwrap_or_default(),
            });
        }
    }
    Ok((Manifest { inventory, modes }, Schedule { modes: previews }))
}
