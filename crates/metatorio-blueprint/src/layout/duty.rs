//! Meter competing recipes on a shared fluid segment. A full-strength
//! pump can preserve local stock but cannot distinguish a fast fractional
//! consumer from one that really needs an entire machine.
use super::{
    Blueprint, BlueprintEntity, Direction, FactoryPlan, FluidPortRegistry, GridBuilder,
    LayoutReport,
};
use crate::extract::BranchSpec;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const CLOCK: &str = "arithmetic-combinator";
const IN: u32 = 1;
const OUT: u32 = 3;
// Circuit addition wraps in Z/(2^32). An odd increment visits every
// value. The golden-angle step spreads the enabled ticks evenly, even
// for small fractions. Only one two-tile combinator is needed per group.
const STEP: i32 = 1_640_531_527;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkClock {
    pub clock: u32,
    /// Machine entity number to signed signal threshold.
    pub gates: BTreeMap<u32, i32>,
}

fn clock() -> Value {
    let t = json!({"type":"virtual","name":"signal-T"});
    json!({"arithmetic_conditions":{
        "first_signal":t,"operation":"+","second_constant":STEP,"output_signal":t
    }})
}

fn gate(limit: i32) -> Value {
    json!({"circuit_enabled":true,"circuit_condition":{
        "first_signal":{"type":"virtual","name":"signal-T"},
        "comparator":"<","constant":limit
    }})
}

fn threshold(duty: f64) -> i32 {
    ((duty - 0.5) * 4294967296.).round() as i32
}

/// Withdrawals from an exported product compete with delivery. Also
/// pace a pair of refiners that can block one another on a co-product
/// with no outlet. Their *ratio* matters as much as the total capacity.
fn metered(plan: &FactoryPlan, b: &BranchSpec, ports: &FluidPortRegistry) -> bool {
    if b.exact_machines >= b.machine_count as f64 - 1e-8
        || super::fluid_control::reserve(plan, b, ports).is_some()
    {
        return false;
    }
    if b.fluid_inputs.iter().any(|(k, _)| {
        !b.fluid_outputs.iter().any(|(out, _)| out == k)
            && plan
                .target_outputs
                .iter()
                .any(|(name, _)| name.strip_prefix("fluid:") == Some(k))
    }) {
        return true;
    }
    if b.fluid_outputs.len() < 2 {
        return false;
    }
    let outlets = plan.fluid_outlets();
    plan.branches.iter().any(|p| {
        p.recipe != b.recipe
            && p.fluid_outputs.len() >= 2
            && b.fluid_outputs.iter().any(|(k, _)| {
                !outlets.contains_key(k.as_str())
                    && p.fluid_outputs.iter().any(|(other, _)| other == k)
                    && b.fluid_outputs.iter().any(|(second, _)| {
                        second != k && p.fluid_outputs.iter().any(|(k, _)| k == second)
                    })
            })
    })
}

// A disposal recipe consumes part of an exported stream, but none of
// its products feed another machine or a target. Bound the dedicated
// utility inlet when possible. This remains effective on surfaces where
// a mod replaces the placed machine (and thereby its circuit network).
fn utility<'a>(
    plan: &'a FactoryPlan,
    b: &BranchSpec,
    ports: &FluidPortRegistry,
) -> Option<(&'a str, f64)> {
    if !b.item_outputs.is_empty()
        || b.fluid_outputs.is_empty()
        || !b.fluid_outputs.iter().all(|(k, _)| {
            plan.overflow_fluids.iter().any(|(out, _)| out == k)
                && !plan
                    .target_outputs
                    .iter()
                    .any(|(name, _)| name.strip_prefix("fluid:") == Some(k))
                && !plan.terrain_demand_fluids.iter().any(|(name, _)| name == k)
                && !plan
                    .branches
                    .iter()
                    .any(|p| p.fluid_inputs.iter().any(|(key, _)| key == k))
        })
    {
        return None;
    }
    ports.pump_wire_reach?;
    let cap = ports.available_pump_capacity()?;
    plan.external_fluids
        .iter()
        .find(|(name, rate)| {
            *rate > 0.
                && *rate < cap
                && b.fluid_inputs.iter().any(|(k, _)| k == name)
                && super::fluid_control::local_source(plan, name).is_none()
                && plan
                    .branches
                    .iter()
                    .all(|p| p.index == b.index || !p.fluid_inputs.iter().any(|(k, _)| k == name))
        })
        .map(|(k, r)| (k.as_str(), *r / cap))
}

pub(crate) fn utility_inlet(plan: &FactoryPlan, fluid: &str, ports: &FluidPortRegistry) -> bool {
    plan.target_outputs
        .iter()
        .any(|(k, _)| k.starts_with("fluid:"))
        && plan.branches.iter().any(|b| {
            metered(plan, b, ports)
                && utility(plan, b, ports).is_some_and(|(name, _)| name == fluid)
        })
}

struct Load {
    id: u32,
    index: usize,
    x: f64,
    y: f64,
    reach: f64,
    threshold: i32,
}

fn loads(
    entities: &[BlueprintEntity],
    plan: &FactoryPlan,
    report: &LayoutReport,
    ports: &FluidPortRegistry,
) -> Result<Vec<Load>, String> {
    let mut loads = vec![];
    if !plan
        .target_outputs
        .iter()
        .any(|(k, _)| k.starts_with("fluid:"))
    {
        return Ok(loads);
    }
    for (b, row) in plan.branches.iter().zip(&report.branch_layouts) {
        if !metered(plan, b, ports) {
            continue;
        }
        if let Some((fluid, fraction)) = utility(plan, b, ports) {
            let (x, y) = report
                .fluid_ports
                .iter()
                .find(|l| l.resource == fluid && !l.output)
                .map(|l| l.tile())
                .ok_or("调速入口未接入厂界")?;
            let (index, e) = entities
                .iter()
                .enumerate()
                .find(|(_, e)| {
                    e.name == "pump"
                        && e.direction == Some(Direction::East.as_u8())
                        && e.position.x == f64::from(x) + 1.
                        && e.position.y == f64::from(y) + 0.5
                })
                .ok_or("调速入口缺少供料泵")?;
            loads.push(Load {
                id: e.entity_number,
                index,
                x: e.position.x,
                y: e.position.y,
                reach: ports.pump_wire_reach.unwrap().min(9.),
                threshold: threshold(fraction),
            });
            continue;
        }
        let reach = ports
            .crafting_entity(&b.machine)
            .and_then(|m| m.wire_reach)
            .ok_or_else(|| format!("{} 无法接入负荷控制电路", b.machine))?
            .min(9.);
        let before = loads.len();
        let scheduled = report
            .beacon_adjustments
            .iter()
            .flat_map(|a| &a.receivers)
            .filter(|l| l.branch == b.index)
            .map(|l| (l.ordinal, l.utilization))
            .collect::<BTreeMap<_, _>>();
        for (index, e) in entities.iter().enumerate() {
            if e.name == b.machine
                && e.recipe.as_ref() == Some(&b.recipe)
                && row.contains_machine(e.position.x, e.position.y)
            {
                loads.push(Load {
                    id: e.entity_number,
                    index,
                    x: e.position.x,
                    y: e.position.y,
                    reach,
                    threshold: threshold(
                        scheduled
                            .get(&(loads.len() - before))
                            .copied()
                            .unwrap_or(b.exact_machines / b.machine_count as f64),
                    ),
                });
            }
        }
        if loads.len() - before != b.machine_count {
            return Err(format!("{} 调速时无法定位全部机器", b.recipe));
        }
    }
    Ok(loads)
}

impl WorkClock {
    pub(crate) fn wires(&self) -> impl Iterator<Item = [u32; 4]> + '_ {
        std::iter::once([self.clock, IN, self.clock, OUT])
            .chain(self.gates.keys().map(|&id| [self.clock, OUT, id, IN]))
    }
}

struct Slot {
    cost: (usize, u32),
    tile: (i32, i32),
    dimensions: (i32, i32),
    dir: Direction,
    gates: BTreeMap<u32, i32>,
}

pub(crate) fn place(
    grid: &mut GridBuilder,
    plan: &FactoryPlan,
    report: &mut LayoutReport,
    ports: &FluidPortRegistry,
    bounds: (i32, i32),
) -> Result<(), String> {
    let mut pending = loads(&grid.entities, plan, report, ports)?;
    while let Some(first) = pending.first() {
        if ports.clock_lane_rates.is_empty() {
            return Err("共用流体出口缺少算术运算器".into());
        }
        let (cx, cy) = (first.x.floor() as i32, first.y.floor() as i32);
        let mut best: Option<Slot> = None;
        for y in (cy - 9).max(0)..=(cy + 9).min(bounds.1 - 1) {
            for x in (cx - 9).max(0)..=(cx + 9).min(bounds.0 - 1) {
                if !grid.is_free(x, y) {
                    continue;
                }
                for (w, h, dir) in [(2, 1, Direction::East), (1, 2, Direction::North)] {
                    if x + w > bounds.0 || y + h > bounds.1 || !grid.is_free(x + w - 1, y + h - 1) {
                        continue;
                    }
                    let distance = |m: &Load| {
                        (f64::from(x) + f64::from(w) * 0.5 - m.x)
                            .hypot(f64::from(y) + f64::from(h) * 0.5 - m.y)
                    };
                    if distance(first) > first.reach - 0.5 {
                        continue;
                    }
                    let mut gates = BTreeMap::new();
                    let mut cost = 0.;
                    // One connector is needed for feedback. Four other
                    // connections can share this clock without repeaters.
                    for m in pending
                        .iter()
                        .filter(|m| distance(m) <= m.reach - 0.5)
                        .take(4)
                    {
                        cost += distance(m);
                        gates.insert(m.id, m.threshold);
                    }
                    let key = (4 - gates.len(), (cost * 1000.).round() as u32);
                    if best.as_ref().is_none_or(|s| key < s.cost) {
                        best = Some(Slot {
                            cost: key,
                            tile: (x, y),
                            dimensions: (w, h),
                            dir,
                            gates,
                        });
                    }
                }
            }
        }
        let Slot {
            tile: (x, y),
            dimensions: (w, h),
            dir,
            gates,
            ..
        } = best.ok_or("共用流体出口缺少可接线的运算器位置")?;
        let id = grid
            .place_rect(CLOCK, x, y, w, h, Some(dir), |e| {
                e.control_behavior = Some(clock())
            })
            .map_err(|e| e.to_string())?;
        for m in &pending {
            if let Some(limit) = gates.get(&m.id) {
                let e = &mut grid.entities[m.index];
                if e.control_behavior.is_some() {
                    return Err(format!("{} 需要两种不同的开机控制", e.name));
                }
                e.control_behavior = Some(gate(*limit));
            }
        }
        pending.retain(|l| !gates.contains_key(&l.id));
        report.work_clocks.push(WorkClock { clock: id, gates });
    }
    Ok(())
}

/// Derive all gates again from the solved loads and actual machines. A
/// deleted control record must not hide an unregulated consumer.
pub(crate) fn verify(
    bp: &Blueprint,
    report: &LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    indices: &HashMap<u32, usize>,
) -> bool {
    let Ok(required) = loads(&bp.entities, plan, report, ports) else {
        return false;
    };
    let mut needs: BTreeMap<_, _> = required.into_iter().map(|l| (l.id, l)).collect();
    let mut used = BTreeSet::new();
    let mut wires = BTreeSet::new();
    for control in &report.work_clocks {
        let Some(&i) = indices.get(&control.clock) else {
            return false;
        };
        let c = &bp.entities[i];
        if c.name != CLOCK
            || c.control_behavior.as_ref() != Some(&clock())
            || !used.insert(control.clock)
            || !(1..=4).contains(&control.gates.len())
        {
            return false;
        }
        for (&id, &limit) in &control.gates {
            let Some(m) = needs.remove(&id) else {
                return false;
            };
            if limit != m.threshold
                || !used.insert(id)
                || bp.entities[m.index].control_behavior.as_ref() != Some(&gate(limit))
                || (m.x - c.position.x).hypot(m.y - c.position.y) > m.reach - 0.5
            {
                return false;
            }
        }
        wires.extend(control.wires());
    }
    needs.is_empty()
        && bp.wires.iter().all(|&wire| {
            !used.contains(&wire[0]) && !used.contains(&wire[2])
                || wires.remove(&wire)
                || wires.remove(&[wire[2], wire[3], wire[0], wire[1]])
        })
        && wires.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_accumulator_approximates_partial_loads_without_long_pauses() {
        for load in [0.01, 0.125, 0.5, 0.764705882, 0.998] {
            let mut t = 0i32;
            let mut enabled = 0;
            for tick in 1..=72_000 {
                t = t.wrapping_add(STEP);
                enabled += i32::from(t < threshold(load));
                assert!((f64::from(enabled) - load * f64::from(tick)).abs() < 6.);
            }
        }
    }
}
