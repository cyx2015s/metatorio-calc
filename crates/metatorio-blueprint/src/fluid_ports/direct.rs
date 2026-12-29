//! Fixed fluid boxes, independent of crafting fluidbox indices. The typed
//! data store intentionally skips pipe_connections. Read every physical
//! face before accepting a unit for direct contact.
use super::{Direction, FluidPortDef, FluidPortKind, FluidPortRegistry};
use crate::PortRole;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct DeviceBox {
    pub role: PortRole,
    /// Whether this box supplies the machine (negative activity port) or
    /// receives a product. Contacts on an inlet may still be bidirectional.
    pub output: bool,
    pub filter: Option<String>,
    pub extent: Option<i32>,
    pub faces: Vec<FluidPortDef>,
}

impl FluidPortRegistry {
    /// A missing entry is not evidence that a device has no fluid ports.
    pub fn device_boxes(&self, name: &str) -> Option<&[DeviceBox]> {
        self.physical.direct.get(name).map(Vec::as_slice)
    }
}

fn face(conn: &Value) -> Option<FluidPortDef> {
    if conn.get("connection_type").is_some_and(|v| v != "normal")
        || conn
            .get("connection_category")
            .is_some_and(|v| v != "default")
        || [
            "positions",
            "alt_position",
            "alt_direction",
            "linked_connection_id",
        ]
        .iter()
        .any(|key| conn.get(key).is_some())
        || conn.get("max_underground_distance").is_some_and(|v| v != 0)
    {
        return None;
    }
    let direction = Direction::from_u8(conn["direction"].as_u64()?.try_into().ok()?)?;
    let kind = match conn.get("flow_direction").map(Value::as_str) {
        None | Some(Some("input-output")) => FluidPortKind::InputOutput,
        Some(Some("input")) => FluidPortKind::Input,
        Some(Some("output")) => FluidPortKind::Output,
        _ => return None,
    };
    let p = &conn["position"];
    let position = if let Some([x, y]) = p.as_array().map(Vec::as_slice) {
        (x.as_f64()?, y.as_f64()?)
    } else {
        (p["x"].as_f64()?, p["y"].as_f64()?)
    };
    Some(FluidPortDef {
        kind,
        position,
        direction,
    })
}

fn parse(raw: &Value, role: PortRole, output: bool) -> Option<DeviceBox> {
    let expected = if output { "output" } else { "input" };
    if raw["production_type"].as_str()? != expected {
        return None;
    }
    let faces = raw["pipe_connections"]
        .as_array()?
        .iter()
        .map(face)
        .collect::<Option<Vec<_>>>()?;
    let extent = match raw.get("max_pipeline_extent") {
        None => None,
        Some(value) => Some(value.as_i64()?.try_into().ok()?),
    };
    (!faces.is_empty()).then_some(DeviceBox {
        role,
        output,
        filter: match raw.get("filter") {
            None => None,
            Some(v) => Some(v.as_str()?)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        },
        extent,
        faces,
    })
}

pub(super) fn load(dump: &Value) -> HashMap<String, Vec<DeviceBox>> {
    let mut result = HashMap::new();
    for cat in ["generator", "boiler"] {
        let Some(devices) = dump[cat].as_object() else {
            continue;
        };
        result.extend(devices.iter().filter_map(|(name, raw)| {
            let mut boxes = Vec::new();
            let mut add = |device: &Value, role, separate: bool| -> Option<()> {
                boxes.push(parse(&device["fluid_box"], role, false)?);
                if separate && let Some(out) = device.get("output_fluid_box") {
                    boxes.push(parse(out, role, true)?);
                }
                Some(())
            };
            // BoilerPrototype requires an output_fluid_box even when it is
            // unused. In-box heating is the default if mode is absent.
            let separate = cat != "boiler" || raw["mode"] == "output-to-separate-pipe";
            add(raw, PortRole::Operation, separate)?;
            let source = &raw["energy_source"];
            if source["type"] == "fluid" {
                add(source, PortRole::Fuel, true)?;
            }
            Some((name.clone(), boxes))
        }));
    }
    // Burner generators use item fuel and have no fluid connection. Record
    // the positive evidence, distinct from an unsupported/unknown port.
    if let Some(raw) = dump["burner-generator"].as_object() {
        for (name, generator) in raw {
            if generator.get("fluid_box").is_none() && generator.get("output_fluid_box").is_none() {
                result.insert(name.clone(), Vec::new());
            }
        }
    }
    result
}
