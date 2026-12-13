//! Protect a shared fluid from a fast conversion with a long output
//! pipeline. The reader is on the actual recipe port, after compaction.
//! Every red network contains one pipe and one crafting machine.
use super::intakes::Intakes;
use crate::{
    Blueprint, BusPlan, FluidPortKind, FluidPortRegistry, LayoutOptions, LayoutReport,
    extract::BranchSpec,
    fluid_ports::external_pipe_tile_mirrored,
    schema::{BlueprintEntity, WIRE_CONNECTOR_CIRCUIT_RED as RED},
    topology::{Geometry, Tile, dir},
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FluidControl {
    pub branch: usize,
    pub gate: u32,
    pub reader: u32,
    pub fluid: String,
    pub limit: u32,
    /// A reserve watches the input. A stock limit watches the output.
    pub reserve_input: bool,
}

fn sensor() -> Value {
    // Read the entire continuous fluid segment.
    json!({"circuit_mode_of_operation":2})
}

impl FluidControl {
    fn condition(&self) -> Value {
        let op = if self.reserve_input { ">" } else { "<" };
        json!({"circuit_enabled":true,"circuit_condition":{
            "first_signal":{"type":"fluid","name":self.fluid},
            "constant":self.limit,"comparator":op
        }})
    }

    fn probe(
        &self,
        e: &BlueprintEntity,
        b: &BranchSpec,
        ports: &FluidPortRegistry,
        geometry: &Geometry,
    ) -> Option<Tile> {
        if e.name != b.machine || e.recipe.as_ref() != Some(&b.recipe) {
            return None;
        }
        let (reach, volume) = ports.pipe_sensor?;
        if self.limit == 0 || self.reserve_input && f64::from(self.limit) >= volume {
            return None;
        }
        let machine_reach = ports.crafting_entity(&e.name)?.wire_reach?;
        let (flows, kind) = if self.reserve_input {
            (&b.fluid_inputs, FluidPortKind::Input)
        } else {
            (&b.fluid_outputs, FluidPortKind::Output)
        };
        let i = flows.iter().position(|(k, _)| k == &self.fluid)?;
        let selected = ports.recipe_ports(&e.name, &b.recipe, &self.fluid, kind, i);
        // Placement routes the first connection for this storage.
        // Other boxes may accept the same recipe fluid without a pipe.
        let index = selected.first()?;
        let port = ports.ports_for(&e.name).get(*index)?;
        let (x, y, w, h) = geometry.rect(e);
        let (tile, _) =
            external_pipe_tile_mirrored(x, y, w, h, dir(e), e.mirror == Some(true), port);
        let distance =
            (e.position.x - f64::from(tile.0) - 0.5).hypot(e.position.y - f64::from(tile.1) - 0.5);
        (distance <= reach.min(machine_reach)).then_some(tile)
    }
}

fn rule<'a>(
    plan: &'a BusPlan,
    b: &'a BranchSpec,
    intakes: &Intakes,
    volume: f64,
) -> Option<(&'a str, u32, bool)> {
    let [(output, rate)] = b.fluid_outputs.as_slice() else {
        return None;
    };
    if !b.item_inputs.is_empty()
        || !b.item_outputs.is_empty()
        || b.is_direct_drop
        || !rate.is_finite()
        || *rate <= 0.
        || b.fluid_inputs.iter().any(|(key, _)| key == output)
    {
        return None;
    }
    if let Some(key) = intakes.competing_input(plan, b.index) {
        // The output of cracking also comes from the refinery. It
        // cannot identify which of them is using up the shared input.
        // Leave a fraction of ONE pipe for the priority consumer so
        // even a short inlet can reach the opening threshold.
        return Some((key, (volume * 0.8).floor() as u32, true));
    }
    // Small draw on an import also needed by another recipe, e.g.
    // the fraction converted to light oil in a recovery chain. Do
    // not gate a co-product or the producer of a requested fluid.
    if !b.fluid_inputs.iter().any(|(input, take)| {
        plan.external_fluids
            .iter()
            .any(|(key, supply)| key == input && 2. * take <= *supply)
            && plan.branches.iter().any(|other| {
                other.index != b.index && other.fluid_inputs.iter().any(|(k, _)| k == input)
            })
    }) || plan
        .external_fluids
        .iter()
        .chain(&plan.overflow_fluids)
        .chain(&plan.terrain_demand_fluids)
        .any(|(k, _)| k == output)
        || plan
            .target_outputs
            .iter()
            .any(|(k, _)| k.strip_prefix("fluid:") == Some(output))
        || plan.branches.iter().any(|other| {
            other.index != b.index && other.fluid_outputs.iter().any(|(k, _)| k == output)
        })
        || !plan.branches.iter().any(|other| {
            !other.item_outputs.is_empty() && other.fluid_inputs.iter().any(|(k, _)| k == output)
        })
    {
        return None;
    }
    // Keep a minute of consumption, or at least one pipe of stock.
    let limit = (60. * rate).ceil().max(volume);
    (limit <= f64::from(i32::MAX)).then_some((output, limit as u32, false))
}

pub(super) fn attach(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) {
    let Some((_, volume)) = ports.pipe_sensor else {
        return;
    };
    if !plan.cold_start_loops.is_empty() || plan.bus_fluids.is_empty() {
        return;
    }
    let intakes = Intakes::new(plan, ports.available_pump_capacity());
    let geometry = Geometry::new(plan, options);
    let pipes: HashMap<_, _> = bp
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.name == "pipe")
        .map(|(i, e)| {
            (
                (e.position.x.floor() as i32, e.position.y.floor() as i32),
                i,
            )
        })
        .collect();
    for (b, row) in plan.branches.iter().zip(&report.branch_layouts) {
        let Some((fluid, limit, reserve_input)) = rule(plan, b, &intakes, volume) else {
            continue;
        };
        if !ports.recipe_fluid_catalysts(&b.recipe).is_empty() {
            continue;
        }
        let mut controls = Vec::new();
        let mut taken = HashSet::new();
        for (i, e) in bp.entities.iter().enumerate() {
            if e.name != b.machine
                || e.control_behavior.is_some()
                || !row.contains_machine(e.position.x, e.position.y)
            {
                continue;
            }
            let mut control = FluidControl {
                branch: b.index,
                gate: e.entity_number,
                reader: 0,
                fluid: fluid.into(),
                limit,
                reserve_input,
            };
            let Some(tile) = control.probe(e, b, ports, &geometry) else {
                continue;
            };
            let Some(&j) = pipes.get(&tile) else {
                continue;
            };
            if bp.entities[j].control_behavior.is_some() || !taken.insert(j) {
                continue;
            }
            control.reader = bp.entities[j].entity_number;
            controls.push((i, j, control));
        }
        // A partial set would leave one or more unregulated converters.
        if controls.len() != b.machine_count {
            continue;
        }
        for (i, j, control) in controls {
            bp.entities[j].control_behavior = Some(sensor());
            bp.entities[i].control_behavior = Some(control.condition());
            bp.wires.push([control.gate, RED, control.reader, RED]);
            report.fluid_controls.push(control);
        }
    }
    report.total_wires = bp.wires.len();
}

pub(crate) fn verify(
    bp: &Blueprint,
    report: &LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    indices: &HashMap<u32, usize>,
    errors: &mut Vec<String>,
) {
    if report.fluid_controls.is_empty() {
        return;
    }
    let geometry = Geometry::new(plan, options);
    let get = |id| indices.get(&id).map(|&i| &bp.entities[i]);
    for c in &report.fluid_controls {
        let matches = || {
            let gate = get(c.gate)?;
            let pipe = get(c.reader)?;
            let b = plan.branches.get(c.branch)?;
            let row = report.branch_layouts.get(c.branch)?;
            let tile = c.probe(gate, b, ports, &geometry)?;
            let mut wires = bp.wires.iter().filter(|w| {
                [c.gate, c.reader].contains(&w[0]) || [c.gate, c.reader].contains(&w[2])
            });
            let wire = *wires.next()?;
            Some(
                row.contains_machine(gate.position.x, gate.position.y)
                    && pipe.name == "pipe"
                    && (
                        pipe.position.x.floor() as i32,
                        pipe.position.y.floor() as i32,
                    ) == tile
                    && gate.control_behavior.as_ref() == Some(&c.condition())
                    && pipe.control_behavior.as_ref() == Some(&sensor())
                    && (wire == [c.gate, RED, c.reader, RED]
                        || wire == [c.reader, RED, c.gate, RED])
                    && wires.next().is_none(),
            )
        };
        if matches() != Some(true) {
            errors.push(format!(
                "{} 管道 #{} 与机器 #{} 的流量控制或接线异常",
                c.fluid, c.reader, c.gate
            ));
        }
    }
}
