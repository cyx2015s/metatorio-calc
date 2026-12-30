//! Native placeable components. These records describe the installed
//! prefab, not a particular production process or an inferred layout.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Original BuildMode, independent of the icon or construction menu.
    pub mode: i32,
    pub build_in_gas: bool,
}

/// The original timing fields are *not* a throughput claim. Distance,
/// target inventories and research determine the actual transfer rate.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inserter {
    pub grade: i32,
    pub sttf: f32,
    pub delayf: f32,
    pub can_stack: bool,
    pub stack_size: i32,
}

/// Native zero-payload markers. A four-way splitter and a fluid tank
/// both have four anchors. Only the former carries a splitter component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Splitter {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piler {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tank {
    pub fluid_storage_count: i32,
}

/// A station is an additional path, independent of belt anchors. A
/// device can also be a miner. Limits are nominal, before research.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Station {
    pub stellar: bool,
    pub max_item_count: i32,
    pub max_item_kinds: i32,
    pub max_drone_count: i32,
    pub max_ship_count: i32,
    pub max_energy_acc: i64,
    pub collector: bool,
    pub collect_speed: i32,
    pub vein_collector: bool,
}
