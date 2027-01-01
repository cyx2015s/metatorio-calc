//! The native pump contributes a device calibration, one per quality.
//! Terrain is a separate activity argument, shared with scripted processes.
use super::{Mechanism, Physical, Process, ProcessKey, ProcessMechanic, Support, TileOutput};
use crate::{
    IdWithQuality, LocalActivity, NORMAL_QUALITY,
    energy::{PumpLoad, pump_load},
};
use metatorio_data::{
    OffshorePumpComponent, QualityComponent,
    store::{PrototypeCatalog, PrototypeGroup},
};
use serde::{Deserialize, Serialize};

/// The released tile-extract record and the historical process choice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    pub tile: String,
    pub machine: IdWithQuality,
}

pub const ID: &str = "offshore";
pub const REVISION: u32 = 1;
pub struct Pumps;

/// A rated throughput and all unavoidable working loads. A process may
/// add electrical demand but cannot replace these values with its own.
pub(super) fn load<'a>(
    store: &'a PrototypeCatalog,
    device: &IdWithQuality,
    pump: &'a OffshorePumpComponent,
) -> Result<PumpLoad<'a>, &'static str> {
    let multiplier = store
        .get(PrototypeGroup::Quality, &device.quality)
        .and_then(|r| r.component::<QualityComponent>())
        .map_or(1., QualityComponent::default_multiplier);
    pump_load(pump, multiplier)
}

impl Mechanism for Pumps {
    type Choice = IdWithQuality;
    type Output = Process;
    fn generate(&self, store: &PrototypeCatalog) -> Result<Vec<Self::Choice>, String> {
        if !super::terrain::has_products(store) {
            return Ok(vec![]);
        }
        let grades = store.quality_order();
        Ok(store
            .group(PrototypeGroup::Entity)
            .filter(|r| r.component::<OffshorePumpComponent>().is_some())
            .flat_map(|r| {
                grades
                    .iter()
                    .map(String::as_str)
                    .chain(grades.is_empty().then_some(NORMAL_QUALITY))
                    .map(move |grade| IdWithQuality::new(&r.name, grade))
            })
            .collect())
    }
    fn expand(&self, _: &PrototypeCatalog, machine: &Self::Choice) -> Result<Process, String> {
        Ok(Process {
            machine: Some(machine.clone()),
            tile_output: Some(TileOutput::Pumping(1.)),
            ..Process::default()
        })
    }
    fn title(&self, _: &Self::Choice) -> Option<String> {
        Some("地格抽取".into())
    }
}

impl Physical for Choice {
    fn freeze(self, store: &PrototypeCatalog) -> Result<Support, String> {
        let mut mode = Pumps.expand(store, &self.machine)?;
        mode.required_tile = Some(self.tile);
        mode.freeze(store)
    }
}

impl Choice {
    pub fn key(&self) -> ProcessKey {
        ProcessKey::new(ID, REVISION, &self.machine).expect("a pump machine round-trips")
    }
    /// Split only a canonical historical key. A new machine-only ID or an
    /// unrelated provider cannot accidentally acquire a tile argument.
    pub fn from_key(key: &ProcessKey) -> Option<Self> {
        if key.provider != ID || key.revision != REVISION {
            return None;
        }
        let choice: Self = serde_json::from_str(&key.id).ok()?;
        (ProcessKey::new(ID, REVISION, &choice).ok()?.id == key.id).then_some(choice)
    }
}

impl From<Choice> for super::ProcessPick {
    fn from(choice: Choice) -> Self {
        Self {
            key: choice.key(),
            tile: Some(choice.tile),
        }
    }
}
impl From<Choice> for LocalActivity {
    fn from(choice: Choice) -> Self {
        Self::process(ProcessMechanic {
            process: choice.key(),
            machine: Some(choice.machine),
            tile: Some(choice.tile),
            ..Default::default()
        })
    }
}
