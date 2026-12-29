//! A neighbouring tower need not appear on any planned branch. Keep the
//! physical inputs for channel checks even on bare blueprint imports.
use metatorio_data::{
    AgriculturalTowerComponent, BeaconComponent, CraftingMachineComponent, LabComponent,
    MiningDrillComponent, QualityComponent,
    store::{ForceRules, PrototypeGroup, PrototypeStore},
};
use metatorio_runtime::beacon_strategy::beacon_tile_radius;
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
    pub(in crate::fluid_ports) fn new(rules: ForceRules<'_>, store: &PrototypeStore) -> Self {
        let towers = store
            .query::<BeaconComponent>()
            .filter(|(r, _)| rules.has_channel_beacon(&r.name))
            .map(|(r, p)| {
                (
                    r.name.clone(),
                    Tower {
                        size: super::super::footprint(r),
                        base: (p.supply_area_distance <= 64)
                            .then_some(f64::from(p.supply_area_distance)),
                        quality_bonus: p.quality_affects_supply_area_distance,
                    },
                )
            })
            .collect();
        let mut bonuses: BTreeMap<_, _> = store
            .query::<QualityComponent>()
            .map(|(r, q)| (r.name.clone(), q.beacon_supply_area_distance_bonus()))
            .collect();
        bonuses
            .entry(metatorio_core::NORMAL_QUALITY.into())
            .or_insert(0.);
        let mut ignores = BTreeSet::new();
        let mut extra_receivers = BTreeMap::new();
        for r in store.group(PrototypeGroup::Entity) {
            let (effect, extra) = if let Some(c) = r.component::<CraftingMachineComponent>() {
                (
                    c.effect_receiver.as_ref(),
                    r.component::<metatorio_data::RocketSiloComponent>()
                        .is_some(),
                )
            } else if let Some(c) = r.component::<MiningDrillComponent>() {
                (c.effect_receiver.as_ref(), true)
            } else if let Some(c) = r.component::<AgriculturalTowerComponent>() {
                (c.effect_receiver.as_ref(), true)
            } else if let Some(c) = r.component::<LabComponent>() {
                (c.effect_receiver.as_ref(), true)
            } else {
                continue;
            };
            if effect.is_some_and(|e| !e.uses_beacon_effects) {
                ignores.insert(r.name.clone());
            } else if extra {
                extra_receivers.insert(r.name.clone(), super::super::footprint(r));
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
