//! Factorio 2.1 Blueprint JSON schema and blueprint string (`0eNr...`) codec.

use std::io::{Read, Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};

/// Factorio 2.1.22 encoded map version: `(2 << 48) | (1 << 32) | (22 << 16)`.
pub const FACTORIO_2_1_VERSION: u64 = (2u64 << 48) | (1u64 << 32) | (22u64 << 16);

/// Factorio 2.0/2.1 16-way direction encoding (cardinal directions are multiples of 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    North = 0,
    East = 4,
    South = 8,
    West = 12,
}

impl Direction {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::North),
            4 => Some(Self::East),
            8 => Some(Self::South),
            12 => Some(Self::West),
            _ => None,
        }
    }

    pub fn delta(self) -> (i32, i32) {
        match self {
            Self::North => (0, -1),
            Self::East => (1, 0),
            Self::South => (0, 1),
            Self::West => (-1, 0),
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::East => Self::West,
            Self::South => Self::North,
            Self::West => Self::East,
        }
    }
}

/// Factorio 2.0/2.1 `defines.wire_connector_id.pole_copper`.
pub const WIRE_CONNECTOR_POLE_COPPER: u32 = 5;
pub const WIRE_CONNECTOR_CIRCUIT_RED: u32 = 1;

/// Factorio 2.0/2.1 `defines.inventory` IDs for module slots.
pub const INVENTORY_BEACON_MODULES: u32 = 1;
pub const INVENTORY_ASSEMBLING_MACHINE_MODULES: u32 = 4;
pub const INVENTORY_FURNACE_MODULES: u32 = 4;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlueprintWrapper {
    pub blueprint: Blueprint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Blueprint {
    pub item: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<Icon>,
    #[serde(default)]
    pub entities: Vec<BlueprintEntity>,
    /// Factorio 2.0/2.1 wire format: `[source_entity_number, source_wire_id, target_entity_number, target_wire_id]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wires: Vec<[u32; 4]>,
    pub version: u64,
}

impl Blueprint {
    pub fn new(label: impl Into<String>, description: Option<String>, icons: Vec<Icon>) -> Self {
        Self {
            item: "blueprint".to_string(),
            label: Some(label.into()),
            description,
            icons,
            entities: Vec::new(),
            wires: Vec::new(),
            version: FACTORIO_2_1_VERSION,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Icon {
    pub index: u32,
    pub signal: SignalId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalId {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub signal_type: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlueprintEntity {
    pub entity_number: u32,
    pub name: String,
    pub position: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirror: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_quality: Option<String>,
    /// For underground belts: `"input"` or `"output"`.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub io_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_priority: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "splitter_filter"
    )]
    pub filter: Option<SignalId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_filters: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub override_stack_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<ItemFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<InsertPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infinity_settings: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_behavior: Option<serde_json::Value>,
}

// The same signal can appear in an icon and in a splitter. Only the
// splitter expects an item condition: importing a qualified signal
// without the comparison operator rejects the entire blueprint.
fn splitter_filter<S: serde::Serializer>(
    filter: &Option<SignalId>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Exact<'a> {
        #[serde(flatten)]
        signal: &'a SignalId,
        comparator: &'static str,
    }
    match filter {
        Some(signal) if signal.quality.is_some() => Exact {
            signal,
            comparator: "=",
        }
        .serialize(serializer),
        _ => filter.serialize(serializer),
    }
}

impl BlueprintEntity {
    pub(crate) fn new(entity_number: u32, name: &str, x: f64, y: f64) -> Self {
        Self {
            entity_number,
            name: name.to_owned(),
            position: Position { x, y },
            direction: None,
            mirror: None,
            quality: None,
            recipe: None,
            recipe_quality: None,
            io_type: None,
            input_priority: None,
            output_priority: None,
            filter: None,
            use_filters: None,
            override_stack_size: None,
            filters: Vec::new(),
            items: Vec::new(),
            infinity_settings: None,
            control_behavior: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InsertPlan {
    pub id: ItemAndQualityId,
    pub items: ItemsInInventory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemAndQualityId {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemsInInventory {
    pub in_inventory: Vec<InventoryPosition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InventoryPosition {
    pub inventory: u32,
    // Keep the physical index intact until it is checked against
    // Factorio's uint16 ItemStackIndex at the JSON boundary.
    #[serde(with = "stack_index")]
    pub stack: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

mod stack_index {
    use super::*;

    pub fn serialize<S: serde::Serializer>(slot: &usize, s: S) -> Result<S::Ok, S::Error> {
        let index = u16::try_from(*slot).map_err(|_| {
            serde::ser::Error::custom(format!(
                "inventory slot {slot} exceeds Factorio ItemStackIndex"
            ))
        })?;
        s.serialize_u16(index)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
        u16::deserialize(d).map(usize::from)
    }
}

#[derive(Debug)]
pub enum CodecError {
    Json(serde_json::Error),
    Io(std::io::Error),
    Base64(base64::DecodeError),
    InvalidVersionPrefix(String),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => write!(f, "blueprint JSON error: {e}"),
            Self::Io(e) => write!(f, "blueprint zlib I/O error: {e}"),
            Self::Base64(e) => write!(f, "blueprint base64 error: {e}"),
            Self::InvalidVersionPrefix(p) => write!(f, "invalid blueprint version prefix: {p}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Encode a `Blueprint` into a Factorio 2.1 blueprint string (`"0" + base64(zlib(json))`).
pub fn encode_blueprint_string(blueprint: &Blueprint) -> Result<String, CodecError> {
    let wrapper = BlueprintWrapper {
        blueprint: blueprint.clone(),
    };
    let json = serde_json::to_vec(&wrapper).map_err(CodecError::Json)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(&json).map_err(CodecError::Io)?;
    let compressed = encoder.finish().map_err(CodecError::Io)?;
    let mut out = String::with_capacity(1 + compressed.len() * 4 / 3 + 4);
    out.push('0');
    BASE64.encode_string(&compressed, &mut out);
    Ok(out)
}

/// Decode a Factorio 2.0/2.1 blueprint string back into a `Blueprint`.
pub fn decode_blueprint_string(encoded: &str) -> Result<Blueprint, CodecError> {
    let trimmed = encoded.trim();
    if !trimmed.starts_with('0') {
        return Err(CodecError::InvalidVersionPrefix(
            trimmed.chars().take(4).collect(),
        ));
    }
    let compressed = BASE64.decode(&trimmed[1..]).map_err(CodecError::Base64)?;
    let mut decoder = ZlibDecoder::new(compressed.as_slice());
    let mut json = Vec::new();
    decoder.read_to_end(&mut json).map_err(CodecError::Io)?;
    let wrapper: BlueprintWrapper = serde_json::from_slice(&json).map_err(CodecError::Json)?;
    Ok(wrapper.blueprint)
}

/// Build Factorio 2.0/2.1 `InsertPlan` list from `(item_name, quality)` slots.
pub fn build_module_insert_plans(
    modules: &[(String, String)],
    inventory_id: u32,
) -> Vec<InsertPlan> {
    // Group identical (name, quality) pairs into one InsertPlan with explicit stack indices.
    let mut grouped: Vec<(String, String, Vec<usize>)> = Vec::new();
    for (slot_idx, (name, quality)) in modules.iter().enumerate() {
        if let Some(entry) = grouped
            .iter_mut()
            .find(|(n, q, _)| n == name && q == quality)
        {
            entry.2.push(slot_idx);
        } else {
            grouped.push((name.clone(), quality.clone(), vec![slot_idx]));
        }
    }
    grouped
        .into_iter()
        .map(|(name, quality, stacks)| InsertPlan {
            id: ItemAndQualityId {
                name,
                quality: if quality == "normal" || quality.is_empty() {
                    None
                } else {
                    Some(quality)
                },
            },
            items: ItemsInInventory {
                in_inventory: stacks
                    .into_iter()
                    .map(|stack| InventoryPosition {
                        inventory: inventory_id,
                        stack,
                        count: Some(1),
                    })
                    .collect(),
            },
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ItemFilter {
    pub index: u32,
    pub name: String,
    pub quality: Option<String>,
}

impl Serialize for ItemFilter {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer
            .serialize_struct("ItemFilter", if self.quality.is_some() { 4 } else { 2 })?;
        s.serialize_field("index", &self.index)?;
        s.serialize_field("name", &self.name)?;
        if let Some(q) = &self.quality {
            s.serialize_field("quality", q)?;
            s.serialize_field("comparator", "=")?;
        }
        s.end()
    }
}
