//! Optional placement facts omitted by the production schema. Read during
//! import, before publication. Recipe storage kinds, filters, machine power,
//! collision boxes and limits remain on their ordinary typed components.
use super::{Annotation, CatalogBuilder, Entity, World};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct LayoutConstants {
    pub default_pipeline_extent: Option<i32>,
    pub virtual_signals: BTreeSet<String>,
}
impl Annotation for LayoutConstants {}

pub(super) fn install_constants(builder: &mut CatalogBuilder<'_>) {
    let source = builder.source();
    let constants = LayoutConstants {
        default_pipeline_extent: source["utility-constants"]["default"]["default_pipeline_extent"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|&n| n > 0),
        virtual_signals: source["virtual-signal"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, signal)| signal.is_object())
            .map(|(key, _)| key.clone())
            .collect(),
    };
    builder
        .attach_resource(constants)
        .expect("first catalog pass");
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlacementFlags {
    pub not_blueprintable: bool,
    pub not_rotatable: bool,
    pub not_on_map: bool,
    pub off_grid: bool,
    pub not_selectable: bool,
    pub circuit_connector: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct RobotBase {
    pub electric: bool,
    pub construction_radius: f64,
    pub connection_distance: f64,
    pub robot_slots: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct Combinator {
    pub electric: bool,
    pub circuit_wire_max_distance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    Normal,
    Underground,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowDirection {
    Input,
    Output,
    Both,
    Invalid,
}

type Point = (f64, f64);
#[derive(Debug, Clone)]
pub struct PipeConnection {
    pub kind: ConnectionType,
    pub default_category: bool,
    pub direction: Option<u8>,
    pub position: Option<Point>,
    pub positions: Option<Box<[Option<Point>; 4]>>,
    pub has_alternative: bool,
    pub flow: FlowDirection,
    pub max_underground_distance: Option<i32>,
}

fn point(p: &Value) -> Option<Point> {
    if let Some([x, y]) = p.as_array().map(Vec::as_slice) {
        Some((x.as_f64()?, y.as_f64()?))
    } else {
        Some((p["x"].as_f64()?, p["y"].as_f64()?))
    }
}

impl PipeConnection {
    fn read(p: &Value) -> Self {
        Self {
            kind: match p.get("connection_type").map(Value::as_str) {
                None | Some(Some("normal")) => ConnectionType::Normal,
                Some(Some("underground")) => ConnectionType::Underground,
                _ => ConnectionType::Other,
            },
            default_category: p.get("connection_category").is_none_or(|c| {
                c == "default"
                    || c.as_array()
                        .is_some_and(|v| v.iter().any(|s| s == "default"))
            }),
            direction: p["direction"].as_u64().and_then(|d| u8::try_from(d).ok()),
            position: point(&p["position"]),
            positions: p
                .get("positions")
                .map(|positions| Box::new(std::array::from_fn(|i| point(&positions[i])))),
            has_alternative: ["linked_connection_id", "alt_position", "alt_direction"]
                .iter()
                .any(|&k| p.get(k).is_some()),
            flow: match p.get("flow_direction").map(Value::as_str) {
                None | Some(Some("input-output")) => FlowDirection::Both,
                Some(Some("input")) => FlowDirection::Input,
                Some(Some("output")) => FlowDirection::Output,
                _ => FlowDirection::Invalid,
            },
            max_underground_distance: p["max_underground_distance"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok()),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BoxContacts {
    pub volume: Option<f64>,
    pub connections: Vec<PipeConnection>,
}

impl BoxContacts {
    fn read(v: &Value) -> Self {
        Self {
            volume: v["volume"].as_f64().filter(|v| v.is_finite() && *v > 0.),
            connections: v["pipe_connections"]
                .as_array()
                .into_iter()
                .flatten()
                .map(PipeConnection::read)
                .collect(),
        }
    }
}

/// Each vector position belongs to the original fluid box, including
/// storage without externally exposed connections. Never compact it.
#[derive(Debug, Clone, Default)]
pub struct FluidContacts {
    pub recipe: Vec<BoxContacts>,
    pub primary: Option<Box<BoxContacts>>,
    pub output: Option<Box<BoxContacts>>,
    pub energy: Option<Box<BoxContacts>>,
    pub spent: Option<Box<BoxContacts>>,
}

pub(super) fn install(world: &mut World, id: Entity, kind: &str, p: &Value) {
    let flag = |name: &str| {
        p["flags"]
            .as_array()
            .is_some_and(|v| v.iter().any(|s| s == name))
    };
    let flags = PlacementFlags {
        not_blueprintable: flag("not-blueprintable"),
        not_rotatable: flag("not-rotatable"),
        not_on_map: flag("not-on-map"),
        off_grid: flag("placeable-off-grid"),
        not_selectable: flag("not-selectable-in-game"),
        circuit_connector: !p["circuit_connector"].is_null(),
    };
    if flags != PlacementFlags::default() {
        world.insert(id, flags);
    }
    let energy = &p["energy_source"];
    let electric = energy["type"] == "electric";
    match kind {
        "roboport" => {
            world.insert(
                id,
                RobotBase {
                    electric,
                    construction_radius: p["construction_radius"].as_f64().unwrap_or_default(),
                    connection_distance: p["logistics_connection_distance"]
                        .as_f64()
                        .or_else(|| p["logistics_radius"].as_f64())
                        .unwrap_or_default(),
                    robot_slots: p["robot_slots_count"].as_u64().unwrap_or_default(),
                },
            );
        }
        "arithmetic-combinator" | "decider-combinator" | "constant-combinator" => {
            world.insert(
                id,
                Combinator {
                    electric,
                    circuit_wire_max_distance: p["circuit_wire_max_distance"]
                        .as_f64()
                        .unwrap_or_default(),
                },
            );
        }
        _ => {}
    }
    let contacts = |v: &Value, name: &str| v.get(name).map(|b| Box::new(BoxContacts::read(b)));
    let boxes = FluidContacts {
        recipe: p["fluid_boxes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(BoxContacts::read)
            .collect(),
        primary: contacts(p, "fluid_box"),
        output: contacts(p, "output_fluid_box"),
        energy: contacts(energy, "fluid_box"),
        spent: contacts(energy, "output_fluid_box"),
    };
    if !boxes.recipe.is_empty()
        || boxes.primary.is_some()
        || boxes.output.is_some()
        || boxes.energy.is_some()
        || boxes.spent.is_some()
    {
        world.insert(id, boxes);
    }
}
