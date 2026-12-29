//! Protect a shared fluid from a fast conversion with a long output
//! pipeline. The reader is on the actual recipe port, after compaction.
//! Each red network contains one pipe and either a converter or a boundary pump.
use super::intakes::Intakes;
use crate::{
    Blueprint, FactoryPlan, FluidPortKind, FluidPortRegistry, LayoutOptions, LayoutReport,
    extract::BranchSpec,
    fluid_ports::external_pipe_tile_mirrored,
    schema::{BlueprintEntity, Direction, WIRE_CONNECTOR_CIRCUIT_RED as RED},
    topology::{Geometry, Tile, dir},
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FluidControl {
    /// For a controlled pump this is the first producer of the same fluid.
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
        let (reach, volume) = ports.pipe_sensor()?;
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

/// The first local producer identifies the protected network. The external
/// supply must only make up the shortfall after recycling its by-products.
pub(crate) fn local_source(plan: &FactoryPlan, fluid: &str) -> Option<usize> {
    plan.branches.iter().position(|b| {
        b.fluid_outputs
            .iter()
            .any(|(key, rate)| key == fluid && *rate > 1e-7)
    })
}

/// Pure exports need a pipe only. For a co-product with local demand,
/// retain a buffer on the production side before feeding the outlet.
/// For a local by-product with imports, admit only the missing supply.
pub(crate) fn terminal_direction(plan: &FactoryPlan, fluid: &str, rate: f64) -> Option<Direction> {
    local_source(plan, fluid)?;
    if rate.is_sign_negative() {
        plan.branches
            .iter()
            .any(|b| b.fluid_inputs.iter().any(|(k, r)| k == fluid && *r > 1e-7))
            .then_some(Direction::West)
    } else {
        Some(Direction::East)
    }
}

pub(crate) fn pump_count(rate: f64, ports: &FluidPortRegistry) -> Option<usize> {
    Some(crate::boundary::minimum(rate.abs(), ports.available_pump_capacity()?).max(1))
}

fn terminal_pumps(
    bp: &Blueprint,
    report: &LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    fluid: &str,
) -> Option<Vec<(usize, usize, FluidControl)>> {
    let branch = local_source(plan, fluid)?;
    let lane = report.fluid_ports.iter().find(|l| l.resource == fluid)?;
    let rate = if lane.output { -lane.rate } else { lane.rate };
    let direction = terminal_direction(plan, fluid, rate)?;
    let (reach, volume) = ports.pipe_sensor()?;
    let count = pump_count(rate, ports)?;
    if reach.min(ports.pump_wire_reach()?) < 1.5 || count > bp.entities.len() {
        return None;
    }
    let (x, y) = report.fluid_anchor(lane);
    let volumes = lane
        .output
        .then(|| crate::topology::pipe_volumes(bp, ports));
    (0..count)
        .map(|row| {
            let y = y.checked_add(i32::try_from(row).ok()?)?;
            if count > 1
                && !bp.entities.iter().any(|e| {
                    ports.pipes.is_pipe(&e.name)
                        && e.position.x == f64::from(x) + 0.5
                        && e.position.y == f64::from(y) + 0.5
                })
            {
                return None;
            }
            let x = x.checked_add(i32::from(count > 1))?;
            let gate = bp.entities.iter().position(|e| {
                ports.pipes.is_pump(&e.name)
                    && dir(e) == direction
                    && e.position.x == f64::from(x) + 1.
                    && e.position.y == f64::from(y) + 0.5
            })?;
            let reader = bp.entities.iter().position(|e| {
                ports.pipes.is_pipe(&e.name)
                    && e.position.x == f64::from(x) + 2.5
                    && e.position.y == f64::from(y) + 0.5
            })?;
            // The circuit reads the sum over the whole segment. A fixed
            // one-pipe reserve lets a fast export pump starve consumers on
            // a long line. Keep a quarter full, still attainable on one pipe.
            let control = FluidControl {
                branch,
                gate: bp.entities[gate].entity_number,
                reader: bp.entities[reader].entity_number,
                fluid: fluid.into(),
                limit: if rate.is_sign_negative() {
                    (volume * 0.8)
                        .max(volumes.as_ref()?.get(&bp.entities[reader].entity_number)? * 0.25)
                        .floor()
                } else {
                    volume.floor()
                } as u32,
                reserve_input: rate.is_sign_negative(),
            };
            Some((gate, reader, control))
        })
        .collect()
}

pub(crate) fn attach_terminals(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
) -> Result<(), String> {
    for (fluid, rate) in plan.fluid_terminals() {
        if terminal_direction(plan, &fluid, rate).is_none() {
            continue;
        }
        for (gate, reader, control) in terminal_pumps(bp, report, plan, ports, &fluid)
            .ok_or_else(|| format!("{fluid} 共用管网缺少可控边界泵或读数管道"))?
        {
            if bp.entities[reader].control_behavior.is_some() {
                return Err(format!("{fluid} 边界泵读数管道已占用"));
            }
            bp.entities[reader].control_behavior = Some(sensor());
            bp.entities[gate].control_behavior = Some(control.condition());
            bp.wires.push([control.gate, RED, control.reader, RED]);
            report.fluid_controls.push(control);
        }
    }
    report.total_wires = bp.wires.len();
    Ok(())
}

/// A converter competes with a downstream process when it consumes
/// one co-product to make another co-product from that same source.
/// This is a material dependency, independent of the pipe routing.
pub(crate) fn competing<'a>(plan: &'a FactoryPlan, b: &'a BranchSpec) -> Option<&'a str> {
    let [(output, _)] = b.fluid_outputs.as_slice() else {
        return None;
    };
    if !b.item_inputs.is_empty() || !b.item_outputs.is_empty() {
        return None;
    }
    for (input, _) in &b.fluid_inputs {
        if input == output || plan.external_fluids.iter().any(|(k, _)| k == input) {
            continue;
        }
        if plan.branches.iter().any(|source| {
            source.fluid_outputs.iter().any(|(k, _)| k == input)
                && source.fluid_inputs.iter().any(|(k, _)| k == input)
        }) {
            return Some(input);
        }
        let coupled = plan.branches.iter().any(|source| {
            source.fluid_outputs.iter().any(|(k, _)| k == input)
                && source.fluid_outputs.iter().any(|(k, _)| k == output)
        });
        if coupled
            && plan.branches.iter().any(|sink| {
                sink.fluid_inputs.iter().any(|(k, _)| k == input)
                    && !sink.fluid_outputs.iter().any(|(k, _)| k == output)
            })
        {
            return Some(input);
        }
    }
    None
}

/// A shared liquid with an independent consumer must keep a readable
/// reserve on every competing converter. A partial set still lets the
/// remaining machines drain the producer. Machines with no compatible
/// circuit connection are not eligible for this construction.
pub(crate) fn reserve<'a>(
    plan: &'a FactoryPlan,
    b: &'a BranchSpec,
    ports: &FluidPortRegistry,
) -> Option<&'a str> {
    ports.pipe_sensor()?;
    if plan
        .cold_start_loops
        .iter()
        .any(|c| !c.loop_items.is_empty())
        || !ports.recipe_fluid_catalysts(&b.recipe).is_empty()
    {
        return None;
    }
    let key = competing(plan, b)?;
    ports.crafting_entity(&b.machine)?.wire_reach?;
    let slot = b.fluid_inputs.iter().position(|(k, _)| k == key)?;
    (ports
        .recipe_ports(&b.machine, &b.recipe, key, FluidPortKind::Input, slot)
        .len()
        == 1)
        .then_some(key)
}

fn rule<'a>(
    plan: &'a FactoryPlan,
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
    if let Some(key) = intakes
        .competing_input(plan, b.index)
        .or_else(|| competing(plan, b))
    {
        // The output of cracking also comes from the refinery. It
        // cannot identify which of them is using up the shared input.
        // Leave a fraction of ONE pipe for the priority consumer so
        // even a short inlet can reach the opening threshold.
        // A fast converter can take several batches before a low
        // reading propagates back. At 80% fill a long network lets
        // it starve its sibling even if both have spare capacity.
        let threshold = 0.95;
        return Some((key, (volume * threshold).floor() as u32, true));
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

pub(crate) fn attach(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) {
    let Some((_, volume)) = ports.pipe_sensor() else {
        return;
    };
    if plan
        .cold_start_loops
        .iter()
        .any(|c| !c.loop_items.is_empty())
    {
        return;
    }
    let intakes = Intakes::new(plan, ports.available_pump_capacity());
    let geometry = Geometry::new(plan, options);
    let pipes: HashMap<_, _> = bp
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| ports.pipes.is_pipe(&e.name))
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
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    indices: &HashMap<u32, usize>,
    errors: &mut Vec<String>,
) {
    let mut pumps = HashMap::new();
    for branch in &plan.branches {
        let Some(fluid) = reserve(plan, branch, ports) else {
            continue;
        };
        let controls: HashSet<_> = report
            .fluid_controls
            .iter()
            .filter(|c| c.branch == branch.index && c.fluid == fluid && c.reserve_input)
            .map(|c| c.gate)
            .collect();
        if controls.len() != branch.machine_count {
            errors.push(format!(
                "{} 缺少 {} 余量控制，只有 {}/{} 台受控",
                branch.recipe,
                fluid,
                controls.len(),
                branch.machine_count
            ));
        }
    }
    for (fluid, rate) in plan.fluid_terminals() {
        if terminal_direction(plan, &fluid, rate).is_none() {
            continue;
        }
        if let Some(rows) = terminal_pumps(bp, report, plan, ports, &fluid) {
            for (_, _, expected) in rows {
                pumps.insert(expected.gate, expected);
            }
        } else {
            errors.push(format!("{fluid} 共用管网缺少边界泵控制"));
        }
    }
    if report.fluid_controls.is_empty() && pumps.is_empty() {
        return;
    }
    let geometry = Geometry::new(plan, options);
    let get = |id| indices.get(&id).map(|&i| &bp.entities[i]);
    for c in &report.fluid_controls {
        let mut matches = || {
            let gate = get(c.gate)?;
            let pipe = get(c.reader)?;
            let located = if ports.pipes.is_pump(&gate.name) {
                pumps.remove(&c.gate).as_ref() == Some(c)
            } else {
                let b = plan.branches.get(c.branch)?;
                let row = report.branch_layouts.get(c.branch)?;
                let tile = c.probe(gate, b, ports, &geometry)?;
                row.contains_machine(gate.position.x, gate.position.y)
                    && (
                        pipe.position.x.floor() as i32,
                        pipe.position.y.floor() as i32,
                    ) == tile
            };
            let mut wires = bp.wires.iter().filter(|w| {
                [c.gate, c.reader].contains(&w[0]) || [c.gate, c.reader].contains(&w[2])
            });
            let wire = *wires.next()?;
            Some(
                located
                    && ports.pipes.is_pipe(&pipe.name)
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
    for pump in pumps.values() {
        errors.push(format!("{} 共用管网缺少边界泵控制", pump.fluid));
    }
}
