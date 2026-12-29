//! Meter competing recipes on a shared supply. A full-strength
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
    ports.pump_wire_reach()?;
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

// A raw input can be just as contested as a locally made intermediate.
// A long run past fractional consumers can feed their installed capacity
// rather than their planned share. Bound those consumers when the line
// cannot meet the peak and a downstream target needs more than a fair
// share. Keep margin for machine startup and discrete batches.
fn competing_imports(
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    options: &super::LayoutOptions,
) -> BTreeSet<usize> {
    let mut controls = BTreeSet::new();
    if !options.pace_recovery
        || ports.clock_lane_rates.is_empty()
        || plan.target_outputs.len() < 2
        || plan.branches.iter().any(|b| {
            b.beacon.is_some()
                || !b.fluid_inputs.is_empty()
                || !b.fluid_outputs.is_empty()
                || !b.is_direct_drop
                    && (b.item_outputs.len() != 1
                        || !plan
                            .target_outputs
                            .iter()
                            .any(|(k, _)| k == &b.item_outputs[0].0))
        })
    {
        return controls;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    for (k, rate) in &plan.external_items {
        let consumers: Vec<_> = plan
            .branches
            .iter()
            .filter_map(|b| {
                let (_, r) = b.item_inputs.iter().find(|(key, _)| key == k)?;
                Some((b, *r))
            })
            .collect();
        let supply = crate::boundary::minimum(*rate, speed) as f64 * speed;
        // A supplemental inlet is metered against the planned demand,
        // not a full belt. Its headroom belongs to local co-products.
        let supplemented = plan
            .branches
            .iter()
            .any(|b| b.is_direct_drop && b.item_outputs.iter().any(|(item, _)| item == k));
        if consumers.len() < 2
            || (!supplemented
                && (consumers
                    .iter()
                    .all(|(_, r)| *r * consumers.len() as f64 <= supply)
                    || consumers
                        .iter()
                        .map(|(b, r)| r * b.machine_count as f64 / b.exact_machines)
                        .sum::<f64>()
                        <= supply))
        {
            continue;
        }
        for (b, _) in consumers {
            if b.is_direct_drop {
                continue;
            }
            if b.exact_machines * 1.25 < b.machine_count as f64
                && ports
                    .crafting_entity(&b.machine)
                    .is_some_and(|m| m.wire_reach.is_some())
                && ports.is_furnace(&b.machine) != Some(true)
            {
                controls.insert(b.index);
            }
        }
    }
    controls
}

// A fast direct-drop producer can fill its output inventory with
// co-products behind a saturated port. The requested product then
// arrives in bursts even while crafting continues. If a closed product
// is topped up from a metered import, its total internal use is L + I,
// where L is planned local supply and I the supplemental inlet. Allow
// every local source at most 1 + I / (2 L) times its planned rate.
// Even if all reach that ceiling together, half of I remains available
// for fluctuations. The gate never cuts into the original LP rate.
fn source_margin(
    plan: &FactoryPlan,
    report: &LayoutReport,
    b: &BranchSpec,
    ports: &FluidPortRegistry,
) -> Option<f64> {
    if !b.is_direct_drop
        || b.item_outputs.len() < 2
        || b.beacon.is_some()
        || !b.furnace_modes.is_empty()
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || !b.catalyst_items.is_empty()
        || !b
            .item_outputs
            .iter()
            .any(|(item, _)| plan.target_outputs.iter().any(|(k, _)| k == item))
        || b.item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(k, _)| ports.spoil_ticks(k).is_some())
    {
        return None;
    }
    let [(raw, _)] = b.item_inputs.as_slice() else {
        return None;
    };
    if !plan.external_items.iter().any(|(k, _)| k == raw)
        || plan
            .branches
            .iter()
            .any(|p| p.item_outputs.iter().any(|(k, _)| k == raw))
    {
        return None;
    }
    ports.crafting_entity(&b.machine)?.wire_reach?;
    let mut factor = f64::INFINITY;
    for (key, _) in &b.item_outputs {
        if report
            .item_ports
            .iter()
            .any(|p| p.output && p.resource == *key)
        {
            continue;
        }
        if !report.metered_inputs.iter().any(|p| p.item == *key) {
            return None;
        }
        let (_, import) = plan.external_items.iter().find(|(k, _)| k == key)?;
        let local = plan
            .branches
            .iter()
            .flat_map(|unit| &unit.item_outputs)
            .filter(|(k, _)| k == key)
            .map(|p| p.1)
            .sum::<f64>();
        if local <= 0. || *import <= 0. {
            return None;
        }
        factor = factor.min(1. + 0.5 * import / local);
    }
    (factor >= 1.25 && factor * b.exact_machines < b.machine_count as f64).then_some(factor)
}

// The bound above only holds if *all* fractional contributors to a
// closed product are bounded. Removing one source can invalidate the
// guarantee for a different product, so propagate exclusions to a fixed
// point. Whole, unboosted loads cannot exceed their planned capacity.
fn source_margins(
    plan: &FactoryPlan,
    report: &LayoutReport,
    ports: &FluidPortRegistry,
) -> BTreeMap<usize, f64> {
    let mut factors = plan
        .branches
        .iter()
        .filter_map(|b| Some((b.index, source_margin(plan, report, b, ports)?)))
        .collect::<BTreeMap<_, _>>();
    let closed = |key: &str| {
        !report
            .item_ports
            .iter()
            .any(|p| p.output && p.resource == key)
    };
    while !factors.is_empty() {
        let unbounded: BTreeSet<_> = plan
            .branches
            .iter()
            .filter(|b| {
                !factors.contains_key(&b.index)
                    && (b.exact_machines < b.machine_count as f64 - 1e-8
                        || b.beacon.is_some()
                        || !b.furnace_modes.is_empty())
            })
            .flat_map(|b| b.item_outputs.iter().map(|(k, _)| k))
            .filter(|k| closed(k))
            .collect();
        let before = factors.len();
        for b in &plan.branches {
            if b.item_outputs.iter().any(|(k, _)| unbounded.contains(k)) {
                factors.remove(&b.index);
            }
        }
        if factors.len() == before {
            break;
        }
    }
    factors
}

fn loads(
    entities: &[BlueprintEntity],
    plan: &FactoryPlan,
    report: &LayoutReport,
    ports: &FluidPortRegistry,
    options: &super::LayoutOptions,
) -> Result<Vec<Load>, String> {
    let mut loads = vec![];
    let solids = competing_imports(plan, ports, options);
    let fluids = plan
        .target_outputs
        .iter()
        .any(|(k, _)| k.starts_with("fluid:"));
    let sources = if options.pace_recovery
        && !ports.clock_lane_rates.is_empty()
        && !report.metered_inputs.is_empty()
        && plan.cold_start_loops.is_empty()
        && report.mixed_loops.is_empty()
    {
        source_margins(plan, report, ports)
    } else {
        BTreeMap::new()
    };
    if !fluids && solids.is_empty() && sources.is_empty() {
        return Ok(loads);
    }
    for (b, row) in plan.branches.iter().zip(&report.branch_layouts) {
        let solid = solids.contains(&b.index);
        let source = sources.get(&b.index).copied();
        if source.is_none() && !solid && !(fluids && metered(plan, b, ports)) {
            continue;
        }
        if let Some((fluid, fraction)) = utility(plan, b, ports) {
            let (x, y) = report
                .fluid_ports
                .iter()
                .find(|l| l.resource == fluid && !l.output)
                .map(|l| report.fluid_anchor(l))
                .ok_or("调速入口未接入厂界")?;
            let (index, e) = entities
                .iter()
                .enumerate()
                .find(|(_, e)| {
                    ports.pipes.is_pump(&e.name)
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
                reach: ports.pump_wire_reach().unwrap().min(9.),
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
                && (e.recipe.as_ref() == Some(&b.recipe) || source.is_some() && e.recipe.is_none())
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
                            .unwrap_or(b.exact_machines / b.machine_count as f64)
                            * source.unwrap_or(if solid { 1.25 } else { 1. }),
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
    cost: (bool, usize, u32),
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
    options: &super::LayoutOptions,
    bounds: (i32, i32),
    power: Option<&super::power::Coverage>,
) -> Result<(), String> {
    let mut pending = loads(&grid.entities, plan, report, ports, options)?;
    while let Some(first) = pending.first() {
        if ports.clock_lane_rates.is_empty() {
            return Err("共用流体出口缺少算术运算器".into());
        }
        let (cx, cy) = (first.x.floor() as i32, first.y.floor() as i32);
        let mut best: Option<Slot> = None;
        let free = |x, y| {
            if power.is_some() {
                grid.belt_tile_is_free(x, y)
            } else {
                grid.is_free(x, y)
            }
        };
        for y in (cy - 9).max(0)..=(cy + 9).min(bounds.1 - 1) {
            for x in (cx - 9).max(0)..=(cx + 9).min(bounds.0 - 1) {
                if !free(x, y) {
                    continue;
                }
                for (w, h, dir) in [(2, 1, Direction::East), (1, 2, Direction::North)] {
                    if x + w > bounds.0 || y + h > bounds.1 || !free(x + w - 1, y + h - 1) {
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
                    let remote = power.is_some_and(|p| p.suppliers((x, y, w, h)).next().is_none());
                    let key = (remote, 4 - gates.len(), (cost * 1000.).round() as u32);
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
    options: &super::LayoutOptions,
    indices: &HashMap<u32, usize>,
) -> bool {
    let Ok(required) = loads(&bp.entities, plan, report, ports, options) else {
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
    fn contested_import_clocks_are_required_and_wires_are_verified() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "virtual-signal":{"signal-T":{}},
            "assembling-machine":{"press":{"circuit_connector":{},"circuit_wire_max_distance":9}},
            "arithmetic-combinator":{"arithmetic-combinator":{"collision_box":[[-0.4,-0.9],[0.4,0.9]],
                "energy_source":{"type":"electric"},"circuit_wire_max_distance":9}},
            "transport-belt":{"carrier":{"circuit_wire_max_distance":9,"speed":0.03125}}
        }));
        let mut options = crate::LayoutOptions {
            pace_recovery: true,
            ..Default::default()
        };
        let speed = options.effective_belt_spec().items_per_sec;
        let mut plan = FactoryPlan {
            external_items: vec![("feed".into(), 0.8 * speed)],
            ..Default::default()
        };
        let mut grid = GridBuilder::new();
        let mut layout = LayoutReport::default();
        for (i, rate) in [0.7, 0.1].into_iter().enumerate() {
            let item = format!("target-{i}");
            let row:BranchSpec=serde_json::from_value(json!({
                "index":i,"recipe":item,"recipe_quality":"normal","machine":"press","machine_quality":"normal",
                "exact_machines":rate,"machine_count":1,"footprint":[3,3],"machine_modules":[],
                "item_inputs":[["feed",rate*speed]],"item_outputs":[[item,rate]],"fluid_inputs":[],"fluid_outputs":[]
            })).unwrap();
            let x = 2 + 4 * i as i32;
            grid.place_rect("press", x, 2, 3, 3, None, |e| e.recipe = Some(item.clone()))
                .unwrap();
            plan.target_outputs.push((item.clone(), rate));
            layout
                .branch_layouts
                .push(crate::layout::BranchLayoutSummary {
                    recipe: item,
                    machine: "press".into(),
                    machine_count: 1,
                    exact_machines: rate,
                    beacon_count: 0,
                    x_start: x,
                    x_end: x + 2,
                    rotated: false,
                    machine_rows: Some((2, 4)),
                    is_double_row: false,
                    used_free_routing: false,
                });
            plan.branches.push(row);
        }
        place(
            &mut grid,
            &plan,
            &mut layout,
            &ports,
            &options,
            (12, 8),
            None,
        )
        .unwrap();
        assert_eq!(layout.work_clocks.len(), 1);
        assert_eq!(layout.work_clocks[0].gates.len(), 2);
        let mut bp = Blueprint::new("", None, vec![]);
        bp.entities = grid.entities;
        bp.wires = layout.work_clocks[0].wires().collect();
        let indices = bp
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.entity_number, i))
            .collect();
        let ok =
            |bp: &Blueprint, l: &LayoutReport| verify(bp, l, &plan, &ports, &options, &indices);
        assert!(ok(&bp, &layout));
        let mut stripped = layout.clone();
        stripped.work_clocks.clear();
        assert!(!ok(&bp, &stripped));
        let mut altered = bp.clone();
        altered.entities[1].control_behavior = Some(gate(threshold(0.4)));
        assert!(!ok(&altered, &layout));
        bp.wires.pop();
        assert!(!ok(&bp, &layout));
        options.pace_recovery = false;
        assert!(competing_imports(&plan, &ports, &options).is_empty());
        options.pace_recovery = true;
        // A balanced share on a belt with room to spare needs no clock.
        for b in &mut plan.branches {
            b.item_inputs[0].1 = b.exact_machines * speed * 0.4;
        }
        plan.external_items[0].1 = 0.32 * speed;
        assert!(competing_imports(&plan, &ports, &options).is_empty());
        // A second, local source has to be allowed to drain.
        let mut local = plan.branches[0].clone();
        local.index = 2;
        local.is_direct_drop = true;
        local.item_inputs = vec![("scrap".into(), speed * 0.1)];
        local.item_outputs = vec![("feed".into(), speed * 0.1)];
        plan.external_items[0].1 -= speed * 0.1;
        plan.branches.push(local);
        assert_eq!(
            competing_imports(&plan, &ports, &options),
            BTreeSet::from([0, 1])
        );
    }

    #[test]
    fn shared_direct_drops_need_headroom_on_every_closed_product() {
        let ports = FluidPortRegistry::from_raw_dump(&json!({
            "furnace":{"extractor":{"circuit_connector":{},"circuit_wire_max_distance":9}}
        }));
        let mut plan = FactoryPlan {
            external_items: vec![("feed".into(), 3.), ("a".into(), 4.), ("b".into(), 2.)],
            target_outputs: vec![("sale".into(), 3.)],
            ..Default::default()
        };
        let mut layout = LayoutReport::default();
        for k in ["a", "b"] {
            layout.metered_inputs.push(
                serde_json::from_value(json!({
                    "item":k,"gate":4,"readers":[5],"limit":8
                }))
                .unwrap(),
            );
        }
        layout.item_ports.push(crate::layout::ProductionPort {
            resource: "sale".into(),
            x: 0,
            y: 0,
            side: Direction::West,
            output: true,
            rate: 3.,
        });
        for (i, outputs) in [vec!["sale", "a"], vec!["sale", "a", "b"], vec!["sale", "b"]]
            .into_iter()
            .enumerate()
        {
            let products = outputs.into_iter().map(|k| (k, 1.)).collect::<Vec<_>>();
            plan.branches.push(serde_json::from_value(json!({
                "index":i,"recipe":format!("separate-{i}"),"recipe_quality":"normal",
                "machine":"extractor","machine_quality":"normal","is_direct_drop":true,
                "exact_machines":0.2,"machine_count":1,"footprint":[3,2],"machine_modules":[],
                "item_inputs":[["feed",1.]],"item_outputs":products,"fluid_inputs":[],"fluid_outputs":[]
            })).unwrap());
        }
        let margins = |p: &FactoryPlan| source_margins(p, &layout, &ports);
        assert_eq!(
            margins(&plan),
            BTreeMap::from([(0, 2.), (1, 1.5), (2, 1.5)])
        );
        // If the last source can run at five times its planned rate,
        // neither the b nor the a group can certify its headroom.
        plan.branches[2].is_direct_drop = false;
        assert!(margins(&plan).is_empty());
        plan.branches[2].exact_machines = 1.;
        assert_eq!(margins(&plan), BTreeMap::from([(0, 2.), (1, 1.5)]));
        layout.metered_inputs.pop();
        assert!(source_margins(&plan, &layout, &ports).is_empty());
    }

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
