use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum ZoneKind {
    Planet,
    Moon,
    Orbit,
    AsteroidBelt,
    AsteroidField,
    Anomaly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub id: u32,
    pub name: String,
    pub kind: ZoneKind,
    pub parent: Option<u32>,
    pub star: Option<u32>,
    /// The nearest star may be undiscovered; the computation belongs to
    /// the exporter, which has access to the entire universe.
    pub nearest: Option<u32>,
    pub x: f64,
    pub y: f64,
    pub solar: f64,
    pub day_ticks: Option<f64>,
    pub water: bool,
    pub deposits: Option<Vec<String>>,
    pub star_well: f64,
    pub planet_well: f64,
    pub radius: Option<f64>,
    pub discovered: bool,
    pub surface: Option<u32>,
    pub home: Option<bool>,
    pub resource: Option<String>,
    /// Channels with at least one built chest belonging to this force.
    pub links: Option<Vec<u32>>,
    /// Reachable normal (non-emergency) capsule jumps in this survey.
    pub jumps: Option<Vec<u32>>,
}

impl Zone {
    pub fn solid(&self) -> bool {
        matches!(self.kind, ZoneKind::Planet | ZoneKind::Moon)
    }

    pub fn location(&self) -> Location {
        // Only surface 1 shares the factory's original Nauvis inventory.
        // A force can move its home or rename a zone without moving materials.
        if self.surface == Some(1) && self.solid() {
            Location::planet("nauvis")
        } else {
            Location::custom(
                ResourceId::new(ID, REVISION, &self.id.to_string()).expect("numeric zone id"),
            )
        }
    }

    pub fn launch(&self) -> f64 {
        500. + self.radius.unwrap_or(50.)
    }

    fn depth(&self) -> f64 {
        self.star_well * 500. + self.planet_well * 100.
    }

    pub fn distance(&self, other: &Self) -> f64 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn travel(&self, other: &Self) -> f64 {
        if self.kind == ZoneKind::Anomaly {
            return if other.kind == ZoneKind::Anomaly {
                0.
            } else {
                10000. + other.depth()
            };
        }
        if other.kind == ZoneKind::Anomaly {
            return 10000. + self.depth();
        }
        if self.x != other.x || self.y != other.y {
            return 400. * self.distance(other) + self.depth() + other.depth();
        }
        if self.star_well == other.star_well {
            100. * (self.planet_well - other.planet_well).abs()
        } else {
            500. * (self.star_well - other.star_well).abs()
                + 100. * (self.planet_well + other.planet_well)
        }
    }

    pub fn cannon_reaches(&self, to: &Self) -> bool {
        use ZoneKind::*;
        // In particular a field can send to its nearest system. The reverse
        // and a jump between two fields are not permitted.
        self.id == to.id
            || (!matches!(to.kind, Anomaly | AsteroidField)
                && self.kind != Anomaly
                && to.star.is_some()
                && to.star
                    == if self.kind == AsteroidField {
                        self.nearest
                    } else {
                        self.star
                    })
    }

    pub fn orbit_of(&self, body: &Self) -> bool {
        self.kind == ZoneKind::Orbit && body.solid() && self.parent == Some(body.id)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct RocketResearch {
    pub cargo_loss: f64,
    pub survivability_loss: f64,
    pub reusability: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(deny_unknown_fields)]
pub struct Survey {
    pub version: u32,
    pub se: String,
    pub force: String,
    pub seed: u32,
    pub tick: u64,
    pub zones: Vec<Zone>,
    pub rocket: RocketResearch,
}

impl Survey {
    pub fn read(text: &str) -> Result<Self, String> {
        let survey: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("请选择 /metatorio-se 导出的星图：{e}"))?;
        survey.index()?;
        Ok(survey)
    }

    pub(crate) fn index(&self) -> Result<BTreeMap<u32, &Zone>, String> {
        if self.version != 1
            || !self.se.starts_with("0.7.")
            || self.force.trim().is_empty()
            || self.zones.is_empty()
        {
            return Err("需要伴随 Mod 导出的 SE 0.7 势力星图（格式 1）".into());
        }
        let r = self.rocket;
        if !(0. ..=1.).contains(&r.cargo_loss)
            || !(0. ..=1.).contains(&r.survivability_loss)
            || !(r.reusability.is_finite() && r.reusability >= 0.)
        {
            return Err("货运科技系数无效".into());
        }
        let mut zones = BTreeMap::new();
        let mut surfaces = std::collections::BTreeSet::new();
        for z in &self.zones {
            if z.id == 0
                || zones.insert(z.id, z).is_some()
                || z.name.is_empty()
                || z.name.trim() != z.name
                || z.name.contains(char::is_control)
                || z.surface.is_some_and(|v| v == 0 || !surfaces.insert(v))
                || z.parent == Some(z.id)
                || z.solid() != z.radius.is_some()
                || z.solid() != z.day_ticks.is_some()
                || z.day_ticks.is_some_and(|v| !v.is_finite() || v <= 0.)
                || z.water && !z.solid()
                || !z.solar.is_finite()
                || z.solar < 0.
                || z.radius.is_some_and(|v| !v.is_finite() || v <= 0.)
                || [z.x, z.y, z.star_well, z.planet_well]
                    .iter()
                    .any(|v| !v.is_finite())
                || z.star_well < 0.
                || z.planet_well < 0.
                || match z.kind {
                    ZoneKind::Anomaly => z.star.is_some(),
                    ZoneKind::AsteroidField => z.nearest.is_none() || z.star.is_some(),
                    _ => z.star.is_none() || z.parent.is_none(),
                }
            {
                return Err(format!(
                    "区域 {}（{}）的身份、表面或重力数据无效或重复",
                    z.name, z.id
                ));
            }
        }
        for z in zones.values() {
            if z.kind == ZoneKind::Orbit
                && let Some(body) = z.parent.and_then(|key| zones.get(&key))
                && (!body.solid() || body.star != z.star || body.x != z.x || body.y != z.y)
            {
                return Err(format!("{} 与所绕天体不匹配", z.name));
            }
        }
        Ok(zones)
    }
}
