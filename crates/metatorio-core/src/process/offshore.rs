//! Water, lava and other shore intakes. The tile supplies the fluid,
//! equipment supplies flow, power, drain and emissions. The identity
//! carries no cached coefficients. All hosts use the same choice codec.
use super::{FrozenProcess, Mechanism, Physical, ProcessKey, ProcessMechanic, Support, Terrain};
use crate::{DualVar, Flow, LocalActivity, NORMAL_QUALITY, Temperature, energy::pump_load};
use metatorio_data::{
    OffshorePumpComponent, QualityComponent, TileComponent,
    store::{PrototypeCatalog, PrototypeGroup},
};

use serde::{Deserialize, Serialize};
/// 地格抽取组件：在指定地格上放抽取机械，产出**该地格对应的流体**。
///
/// 地格决定产出什么（`TileComponent.fluid`：water / lava / heavy-oil / …），
/// 机械决定产出多少（`OffshorePumpComponent.pumping_speed`）。原版里
/// offshore-pump 的 `fluid_box` 没有 filter——抽什么由地格决定——所以这两件事
/// 必须分开配置。原版 offshore-pump 的 `energy_source` 是 `void`（不耗电）。
// The legacy tile-extract decoder uses this record before it builds a
// ProcessKey. An extra modern "process" field must not disappear in that step.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    /// 地格名（决定产出的流体）。
    pub tile: String,
    /// 抽取机械（决定速率）。
    pub machine: crate::IdWithQuality,
}

pub const ID: &str = "offshore";
pub const REVISION: u32 = 1;

pub struct Pumps;

fn multiplier(store: &PrototypeCatalog, quality: &str) -> f64 {
    store
        .get(PrototypeGroup::Quality, quality)
        .and_then(|r| r.component::<QualityComponent>())
        .map_or(1., QualityComponent::default_multiplier)
}

impl Mechanism for Pumps {
    type Choice = Choice;
    type Output = Choice;

    fn generate(&self, store: &PrototypeCatalog) -> Result<Vec<Choice>, String> {
        let grades = store.quality_order();
        let mut machines = Vec::new();
        for record in store.group(PrototypeGroup::Entity) {
            let Some(_) = record.component::<OffshorePumpComponent>() else {
                continue;
            };
            for grade in grades
                .iter()
                .map(String::as_str)
                .chain(grades.is_empty().then_some(NORMAL_QUALITY))
            {
                machines.push(crate::IdWithQuality::new(&record.name, grade));
            }
        }
        let mut out = Vec::new();
        if machines.is_empty() {
            return Ok(out);
        }
        for record in store.group(PrototypeGroup::Tile) {
            let Some(tile) = record.component::<TileComponent>() else {
                continue;
            };
            let Some((_, fluid)) = crate::planet::tile_fluid(store, tile) else {
                continue;
            };
            if Temperature::range([fluid.default_temperature; 2]).is_none() {
                continue;
            }
            out.extend(machines.iter().map(|machine| Choice {
                tile: record.name.clone(),
                machine: machine.clone(),
            }));
        }
        Ok(out)
    }

    fn expand(&self, _: &PrototypeCatalog, choice: &Choice) -> Result<Self::Output, String> {
        Ok(choice.clone())
    }

    fn title(&self, _: &Choice) -> Option<String> {
        Some("地格抽取".into())
    }
}

impl Physical for Choice {
    fn freeze(self, store: &PrototypeCatalog) -> Result<Support, String> {
        if !super::quality(store, &self.machine.quality) {
            return Err("抽取设备品质不存在".into());
        }
        let tile = store
            .get(PrototypeGroup::Tile, &self.tile)
            .and_then(|r| r.component::<TileComponent>())
            .ok_or("找不到抽取地格")?;
        let (name, fluid) = crate::planet::tile_fluid(store, tile).ok_or("地格没有可抽取的流体")?;
        let temperature =
            Temperature::range([fluid.default_temperature; 2]).ok_or("抽取流体温度无效")?;
        let pump = store
            .entity(&self.machine.id)
            .and_then(|r| r.component::<OffshorePumpComponent>())
            .ok_or("没有可用的抽取设备")?;
        let unavailable = |reason: &str| Support::Unsupported {
            device: self.machine.id.clone(),
            reason: format!("海上泵 {} 未参与自动规划，{reason}。", self.machine.id),
        };
        let load = match pump_load(pump, multiplier(store, &self.machine.quality)) {
            Ok(load) => load,
            Err(reason) => return Ok(unavailable(reason)),
        };
        let mut net = Flow::default();
        let rate = load.rate;
        net.insert(
            DualVar::Fluid {
                name: name.into(),
                temperature,
            },
            rate,
        );
        load.add_energy(&mut net);
        if !net.values().all(|rate| rate.is_finite()) {
            return Ok(unavailable("抽取的流量或能量无效"));
        }
        Ok(Support::Ready(FrozenProcess {
            machine: self.machine,
            title: String::new(),
            facets: Box::new([]),
            research: None,
            net: net.into(),
            items_per_second: 0.,
            terrain: Some(Terrain {
                tile: self.tile,
                intake_rate: Some(rate),
            }),
            returns: Box::new([]),
        }))
    }
}

impl Choice {
    pub fn key(&self) -> ProcessKey {
        ProcessKey::new(ID, REVISION, self).expect("strings in a pump choice round-trip")
    }
    /// Decompose saved references even when the original catalog is offline.
    pub fn from_key(key: &ProcessKey) -> Option<Self> {
        (key.provider == ID && key.revision == REVISION)
            .then(|| serde_json::from_str(&key.id).ok())
            .flatten()
    }
}

impl From<Choice> for LocalActivity {
    fn from(choice: Choice) -> Self {
        let process = choice.key();
        Self::process(ProcessMechanic {
            process,
            machine: choice.machine,
        })
    }
}
