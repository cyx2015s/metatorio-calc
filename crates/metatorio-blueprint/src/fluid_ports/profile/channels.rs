//! A neighbouring tower need not appear on any planned branch. Keep the
//! physical inputs for channel checks even on bare blueprint imports.
use crate::fluid_ports::CraftingEntity;
use metatorio_data::{QualityComponent, profile::Restrictions};
use metatorio_runtime::beacon_strategy::beacon_tile_radius;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
struct Tower {
    size: Option<(i32, i32)>,
    base: Option<f64>,
    quality_bonus: bool,
}

#[derive(Debug)]
pub(crate) struct ChannelLayout {
    towers: BTreeMap<String, Tower>,
    bonuses: BTreeMap<String, f64>,
    extra_receivers: BTreeMap<String, Option<(i32, i32)>>,
    ignores: BTreeSet<String>,
}

impl ChannelLayout {
    pub(super) fn new(rules: &Restrictions, dump: &Value) -> Self {
        let mut towers = BTreeMap::new();
        for (name, p) in dump["beacon"].as_object().into_iter().flatten() {
            if rules.has_channel_beacon(name) {
                towers.insert(
                    name.clone(),
                    Tower {
                        size: CraftingEntity::from_raw(p, "beacon").size,
                        base: p["supply_area_distance"]
                            .as_f64()
                            .filter(|d| d.fract() == 0. && (0.0..=64.0).contains(d)),
                        quality_bonus: p["quality_affects_supply_area_distance"] == true,
                    },
                );
            }
        }
        let mut bonuses = BTreeMap::new();
        for (name, p) in dump["quality"].as_object().into_iter().flatten() {
            if let Ok(q) = QualityComponent::deserialize(p) {
                bonuses.insert(name.clone(), q.beacon_supply_area_distance_bonus());
            }
        }
        if dump["quality"].get("normal").is_none() {
            bonuses.insert("normal".into(), 0.);
        }

        // Other effect receivers can occur on an imported blueprint but
        // must not become crafting machines for inserter or recipe checks.
        let mut ignores = BTreeSet::new();
        let mut extra_receivers = BTreeMap::new();
        for kind in [
            "assembling-machine",
            "furnace",
            "rocket-silo",
            "lab",
            "mining-drill",
            "agricultural-tower",
        ] {
            for (name, p) in dump[kind].as_object().into_iter().flatten() {
                if p["effect_receiver"]["uses_beacon_effects"] == false {
                    ignores.insert(name.clone());
                } else if !matches!(kind, "assembling-machine" | "furnace") {
                    extra_receivers.insert(name.clone(), CraftingEntity::from_raw(p, kind).size);
                }
            }
        }
        Self {
            towers,
            bonuses,
            extra_receivers,
            ignores,
        }
    }

    pub(crate) fn accepts(&self, name: &str) -> bool {
        !self.ignores.contains(name)
    }

    pub(crate) fn extra_receiver(&self, name: &str) -> bool {
        self.extra_receivers.contains_key(name)
    }

    pub(crate) fn size(&self, name: &str) -> Option<(i32, i32)> {
        self.towers
            .get(name)
            .and_then(|t| t.size)
            .or_else(|| self.extra_receivers.get(name).copied().flatten())
    }

    pub(crate) fn radius(&self, name: &str, quality: &str) -> Result<Option<i32>, String> {
        let Some(tower) = self.towers.get(name) else {
            return Ok(None);
        };
        let (Some(base), Some(_)) = (tower.base, tower.size) else {
            return Err(format!("无法核对插件塔 {name} 的尺寸或覆盖半径"));
        };
        let bonus = if tower.quality_bonus {
            *self
                .bonuses
                .get(quality)
                .ok_or_else(|| format!("无法核对插件塔 {name} 品质 {quality} 的覆盖半径"))?
        } else {
            0.
        };
        Ok(Some(beacon_tile_radius(base, bonus)))
    }
}
