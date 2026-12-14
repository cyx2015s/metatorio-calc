//! Smooth random recovery yields or protect a competing consumer by
//! putting a short queue on an export belt or a dedicated recovery feed.
//! A pair of arithmetic combinators forms a bounded counter. The modulo
//! output drives one belt and feeds back to the increment input.
//! Each step takes two ticks. No item is created, sampled or discarded here.
use super::{
    Blueprint, BlueprintEntity, BusPlan, Direction, FluidPortRegistry, GridBuilder, LayoutOptions,
    LayoutReport,
};
use crate::schema::{WIRE_CONNECTOR_CIRCUIT_RED as INPUT, WIRE_CONNECTOR_POLE_COPPER};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

const OUTPUT: u32 = 3;
const CLOCK: &str = "arithmetic-combinator";
const WIRE_REACH: f64 = 9.;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PacedOutput {
    pub item: String,
    pub rate_per_sec: f64,
    pub gate: u32,
    pub increment: u32,
    pub remainder: u32,
    pub open_ticks: u32,
    pub cycle_ticks: u32,
}

// Only use a duty cycle that represents the requested rate exactly.
// The belt itself is the buffer. It moves a whole number of ticks per
// cycle, so prefer the shortest period and small release batches.
fn schedule(rate: f64, lane: f64) -> Option<(u32, u32)> {
    if !rate.is_finite() || !lane.is_finite() || rate <= 0. || rate > lane * 0.5 {
        return None;
    }
    for open in 1..=24 {
        let period = (f64::from(open) * lane / rate).round();
        if period > 2400. * f64::from(open) {
            break;
        }
        if (rate * period - f64::from(open) * lane).abs() <= 1e-8 {
            return Some((2 * open, 2 * period as u32));
        }
    }
    None
}

// When a long rational period would lead to a burst, advance by
// the numerator instead. Exactly one two-tick pulse per wrap keeps
// the same duty cycle and limits the gap between releases.
fn clock_step(open: u32, cycle: u32) -> u32 {
    if cycle > 4800 { open / 2 } else { 1 }
}

fn clock(op: &str, operand: u32) -> Value {
    let signal = json!({"type":"virtual","name":"signal-T"});
    json!({"arithmetic_conditions":{
        "first_signal":signal,"operation":op,"second_constant":operand,"output_signal":signal
    }})
}

impl PacedOutput {
    fn condition(&self) -> Value {
        json!({"circuit_enabled":true,"circuit_condition":{
            "first_signal":{"type":"virtual","name":"signal-T"},
            "comparator":"<","constant":self.open_ticks/2
        }})
    }
    fn wires(&self) -> [[u32; 4]; 3] {
        [
            [self.increment, OUTPUT, self.remainder, INPUT],
            [self.remainder, OUTPUT, self.increment, INPUT],
            [self.remainder, OUTPUT, self.gate, INPUT],
        ]
    }

    pub(crate) fn verify(
        &self,
        bp: &Blueprint,
        indices: &HashMap<u32, usize>,
        plan: &BusPlan,
        layout: &LayoutReport,
        options: &LayoutOptions,
    ) -> bool {
        let connected = |id| [self.gate, self.increment, self.remainder].contains(&id);
        let Some(gate) = indices.get(&self.gate).map(|&i| &bp.entities[i]) else {
            return false;
        };
        let belt = options.effective_belt_spec();
        let lane = crate::belt_lanes::lane_capacity(
            belt.items_per_sec / options.belt_stack_size.max(1) as f64,
        );
        let export = layout.bus_item_lanes.iter().any(|t| {
            t.item == self.item
                && !t.is_overflow
                && (t.rate_per_sec - self.rate_per_sec).abs() < 1e-7
                && gate_tile(t, plan) == tile(gate)
        });
        let local = gate.direction == Some(Direction::North.as_u8())
            && plan
                .target_outputs
                .iter()
                .any(|(k, r)| k == &self.item && (*r - self.rate_per_sec).abs() < 1e-7)
            && local_gate(plan, layout, &self.item) == Some(tile(gate));
        if gate.name != belt.belt_name
            || gate.control_behavior.as_ref() != Some(&self.condition())
            || schedule(self.rate_per_sec, lane) != Some((self.open_ticks, self.cycle_ticks))
            || !(export
                || local
                || recovery_tap(bp, layout, plan, options, &self.item).is_some_and(|tap| {
                    tap.gates.contains(&tile(gate)) && (tap.rate - self.rate_per_sec).abs() < 1e-7
                }))
        {
            return false;
        }
        let valid = |id, op: &str, n| {
            indices.get(&id).is_some_and(|&i| {
                let e = &bp.entities[i];
                e.name == CLOCK
                    && e.direction == Some(Direction::East.as_u8())
                    && e.control_behavior.as_ref() == Some(&clock(op, n))
            })
        };
        if !valid(
            self.increment,
            "+",
            clock_step(self.open_ticks, self.cycle_ticks),
        ) || !valid(self.remainder, "%", self.cycle_ticks / 2)
        {
            return false;
        }
        let canonical = |[a, p, b, q]: [u32; 4]| {
            if (a, p) < (b, q) {
                [a, p, b, q]
            } else {
                [b, q, a, p]
            }
        };
        let mut wanted: BTreeSet<_> = self.wires().into_iter().map(canonical).collect();
        for &w in &bp.wires {
            if !connected(w[0]) && !connected(w[2]) {
                continue;
            }
            if !wanted.remove(&canonical(w)) {
                return false;
            }
            let a = &bp.entities[indices[&w[0]]].position;
            let b = &bp.entities[indices[&w[2]]].position;
            if (a.x - b.x).hypot(a.y - b.y) > WIRE_REACH {
                return false;
            }
        }
        wanted.is_empty()
    }
}

fn tile(e: &BlueprintEntity) -> (i32, i32) {
    (e.position.x.floor() as i32, e.position.y.floor() as i32)
}

struct Slot {
    x: i32,
    y: i32,
    // If the existing supply area falls short, add one leaf to the
    // copper tree. No extra backbone and no change in bounding box.
    post: Option<(i32, i32, u32)>,
}

fn find_slot(
    bp: &Blueprint,
    layout: &LayoutReport,
    gate: (i32, i32),
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
) -> Option<Slot> {
    let (x0, y0, x1, y1) = layout.bounding_box;
    let (gx, gy) = gate;
    let mut used = std::collections::HashSet::new();
    let mut poles = Vec::new();
    let mut degrees = HashMap::<u32, usize>::new();
    for &[a, p, b, q] in &bp.wires {
        if p == WIRE_CONNECTOR_POLE_COPPER && q == p {
            *degrees.entry(a).or_default() += 1;
            *degrees.entry(b).or_default() += 1;
        }
    }
    for e in &bp.entities {
        let (ex, ey) = tile(e);
        if e.name == options.pole_name {
            poles.push((e.entity_number, ex, ey));
        }
        let size = ports
            .crafting_entity(&e.name)
            .and_then(|p| p.size)
            .map(|(w, h)| {
                if matches!(
                    e.direction.and_then(Direction::from_u8),
                    Some(Direction::East | Direction::West)
                ) {
                    (h, w)
                } else {
                    (w, h)
                }
            })
            .unwrap_or_else(|| crate::verify::entity_size(e));
        let (x, y, w, h) = crate::verify::top_left(e, size);
        for tx in x..x + w {
            for ty in y..y + h {
                used.insert((tx, ty));
            }
        }
    }
    let free = |x: i32, y: i32| {
        (x0..=x1).contains(&x) && (y0..=y1).contains(&y) && !used.contains(&(x, y))
    };
    let mut places = Vec::new();
    for x in gx - 9..=gx + 8 {
        for y in gy - 10..=gy + 8 {
            let d2 = (2 * (x - gx) + 1).pow(2) + (2 * (y + 1 - gy)).pow(2);
            if f64::from(d2) <= 4. * WIRE_REACH.powi(2)
                && free(x, y)
                && free(x + 1, y)
                && free(x, y + 1)
                && free(x + 1, y + 1)
            {
                places.push((d2, x, y));
            }
        }
    }
    places.sort_unstable();
    let radius = options.pole_supply_radius;
    if radius < 1 {
        return None;
    }
    for &(_, x, y) in &places {
        if poles.iter().any(|&(_, px, py)| {
            px >= x - radius && px <= x + 1 + radius && py >= y + 1 - radius && py <= y + radius
        }) {
            return Some(Slot { x, y, post: None });
        }
    }
    for (_, x, y) in places {
        for (px, py) in [
            (x - 1, y),
            (x + 2, y),
            (x - 1, y + 1),
            (x + 2, y + 1),
            (x, y - 1),
            (x, y + 2),
        ] {
            if !free(px, py) || (radius < 2 && (py < y || py > y + 1)) {
                continue;
            }
            let prior = poles
                .iter()
                .filter(|&&(id, _, _)| degrees.get(&id).copied().unwrap_or(0) < 5)
                .map(|&(id, tx, ty)| ((px - tx).pow(2) + (py - ty).pow(2), id))
                .min();
            if let Some((d2, id)) = prior
                && f64::from(d2) <= options.pole_wire_reach.powi(2)
            {
                return Some(Slot {
                    x,
                    y,
                    post: Some((px, py, id)),
                });
            }
        }
    }
    None
}

fn gate_tile(lane: &super::BusLaneSummary, plan: &BusPlan) -> (i32, i32) {
    if plan.target_outputs.len() == 2 {
        lane.path.first().copied().unwrap_or((lane.x_start, lane.y))
    } else {
        lane.path.last().copied().unwrap_or((lane.x_end, lane.y))
    }
}

pub(crate) struct RecoveryTap {
    pub splitter: usize,
    pub gates: Vec<(i32, i32)>,
    pub direct: bool,
    pub rate: f64,
}

/// A sorted drop or a filtered unstacked output feeds a dedicated lane.
/// Other materials in the consumer may use separate input lanes.
/// Match the last eastbound tap of the requested product to its sole consumer.
/// Never time the mixed chute itself or a relief outlet.
pub(crate) fn recovery_tap(
    bp: &Blueprint,
    layout: &LayoutReport,
    plan: &BusPlan,
    options: &LayoutOptions,
    item: &str,
) -> Option<RecoveryTap> {
    if !layout.dense
        || !plan
            .target_outputs
            .iter()
            .any(|(k, r)| k == item && *r > 1e-7)
    {
        return None;
    }
    let mut consumers = plan
        .branches
        .iter()
        .filter(|b| b.item_inputs.iter().any(|p| p.0 == item));
    let consumer = consumers.next()?;
    let (_, rate) = consumer.item_inputs.iter().find(|p| p.0 == item)?;
    let mut sources = plan
        .branches
        .iter()
        .filter(|b| b.item_outputs.iter().any(|p| p.0 == item));
    let source = sources.next()?;
    if consumers.next().is_some()
        || (!source.is_direct_drop && options.belt_stack_size > 1)
        || sources.next().is_some()
        || plan.external_items.iter().any(|p| p.0 == item)
    {
        return None;
    }
    let row = layout.branch_layouts.get(consumer.index)?;
    let lane = layout
        .bus_item_lanes
        .iter()
        .find(|l| l.item == item && !l.is_overflow)?;
    let belt = options.effective_belt_spec();
    let splitter = bp.entities.iter().position(|e| {
        let (x, y) = tile(e);
        e.name == belt.splitter_name
            && e.direction == Some(Direction::East.as_u8())
            && e.filter.is_none()
            && e.output_priority.as_deref() == Some("right")
            && y == lane.y + 1
            // Local handoffs can reserve either face of this consumer.
            && ((2..=4).contains(&(row.x_start - x - 1))
                || (2..=4).contains(&(x + 1 - row.x_end)))
    })?;
    let x = tile(&bp.entities[splitter]).0 + 1;
    // Timing a corner depends on which side of the belt carries the item.
    // Use a straight tile before the first pickup instead.
    let mut gates = vec![];
    // Prefer the splitter end. The factory end can reach a free slot
    // near the machine when the sorting field has no space for a clock.
    for y in lane.y + 1..row.machine_rows?.0 {
        if !bp.entities.iter().any(|e| {
            e.name == belt.belt_name
                && tile(e) == (x, y)
                && e.direction == Some(Direction::South.as_u8())
        }) {
            break;
        }
        if y >= lane.y + 2 {
            gates.push((x, y));
        }
    }
    if gates.len() > 2 {
        let last = gates.pop()?;
        gates.truncate(1);
        gates.push(last);
    }
    Some(RecoveryTap {
        splitter,
        gates,
        direct: source.is_direct_drop,
        rate: *rate,
    })
}

// A balanced splitter starves the heavier of two competing consumers
// until the lighter one's output backs up. Limit the lighter export to
// its contract. Neither consumer may be a source for the other.
fn competing_cells(plan: &BusPlan) -> Option<&(String, f64)> {
    let mut choices = Vec::new();
    for t in &plan.target_outputs {
        let mut makers = plan
            .branches
            .iter()
            .filter(|b| b.item_outputs.iter().any(|p| p.0 == t.0));
        let b = makers.next()?;
        if b.is_direct_drop
            || b.item_outputs.len() != 1
            || makers.next().is_some()
            || b.exact_machines + 1e-7 >= b.machine_count as f64
            || plan
                .branches
                .iter()
                .any(|n| n.item_inputs.iter().any(|p| p.0 == t.0))
        {
            continue;
        }
        for (k, r) in &b.item_inputs {
            if plan.external_items.iter().any(|p| p.0 == *k) {
                continue;
            }
            let mut others = plan
                .branches
                .iter()
                .filter(|n| n.index != b.index && n.item_inputs.iter().any(|p| p.0 == *k));
            let Some(other) = others.next() else { continue };
            if others.next().is_some()
                || !other
                    .item_outputs
                    .iter()
                    .any(|p| plan.target_outputs.iter().any(|t| t.0 == p.0))
            {
                continue;
            }
            let rival = other.item_inputs.iter().find(|p| p.0 == *k)?.1;
            if rival > *r + 1e-7 && *r > 0. {
                choices.push((rival / r, t))
            }
        }
    }
    choices
        .into_iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|p| p.1)
}

/// A rounded-up machine at the first tap can exhaust a shared intermediate
/// before the second export sees any of it. Trace the two products backwards
/// to their first common inputs. Pace only if the same export has the first
/// tap at every such fork. Independent products need no clock.
fn competing_export(plan: &BusPlan) -> Option<&(String, f64)> {
    let [a, b] = plan.target_outputs.as_slice() else {
        return None;
    };
    if plan
        .branches
        .iter()
        .any(|b| b.item_outputs.len() != 1 || b.is_direct_drop)
    {
        return None;
    }
    let mut producers = HashMap::<&str, Vec<_>>::new();
    for branch in &plan.branches {
        producers
            .entry(&branch.item_outputs[0].0)
            .or_default()
            .push(branch);
    }
    let mut owners = HashMap::<&str, u8>::new();
    for (target, bit) in [(a, 1), (b, 2)] {
        let mut todo = vec![target.0.as_str()];
        while let Some(item) = todo.pop() {
            let Some(rows) = producers.get(item) else {
                continue;
            };
            let mask = owners.entry(item).or_default();
            if *mask & bit != 0 {
                continue;
            }
            *mask |= bit;
            for row in rows {
                todo.extend(row.item_inputs.iter().map(|p| p.0.as_str()));
            }
        }
    }
    let mut taps = HashMap::new();
    for branch in &plan.branches {
        let Some(&side @ (1 | 2)) = owners.get(branch.item_outputs[0].0.as_str()) else {
            continue;
        };
        for (item, _) in &branch.item_inputs {
            if owners.get(item.as_str()) == Some(&3) {
                let first = taps.entry(item.as_str()).or_insert([usize::MAX; 2]);
                let index = &mut first[usize::from(side - 1)];
                *index = (*index).min(branch.index);
            }
        }
    }
    // Only an eastbound bus visits its taps in branch order.
    let mut east = HashMap::new();
    for track in &plan.bus_opt.item_tracks {
        *east.entry(track.resource.as_str()).or_insert(true) &=
            track.direction == Direction::East.as_u8();
    }
    let mut winner = None;
    for (item, first) in taps {
        if first.contains(&usize::MAX) {
            continue;
        }
        if east.get(item) != Some(&true) {
            return None;
        }
        let side = first[0] < first[1];
        if winner
            .replace(side)
            .is_some_and(|previous| previous != side)
        {
            return None;
        }
    }
    let target = if winner? { a } else { b };
    let [row] = producers.get(target.0.as_str())?.as_slice() else {
        return None;
    };
    (row.machine_count as f64 > row.exact_machines + 1e-7).then_some(target)
}

// Only a terminal, single-sided, unstacked output can be timed from
// its lane speed. Do not throttle mixed belts, direct drops, feedback,
// fresh products or independent outputs with different contracts.
pub(crate) fn attach(
    bp: &mut Blueprint,
    layout: &mut LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<()> {
    if layout.paced_output.is_some()
        || !options.pace_recovery
        || !plan.cold_start_loops.is_empty()
        || !plan.bus_opt.lines.is_empty()
    {
        return None;
    }
    let (key, rate) = match plan.target_outputs.as_slice() {
        [target]
            if plan.branches.iter().any(|b| {
                b.is_direct_drop
                    && b.item_outputs.len() > 1
                    && ports
                        .recipe_output_stats(&b.recipe)
                        .is_some_and(|s| s.var_per_craft > 1e-9)
            }) =>
        {
            target
        }
        _ if layout.dense => competing_cells(plan)?,
        [_, _] => competing_export(plan)?,
        _ => return None,
    };
    if plan.branches.iter().any(|b| {
        b.item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(k, _)| ports.spoil_ticks(k).is_some())
            || b.item_inputs.iter().any(|(k, _)| k == key)
    }) {
        return None;
    }
    let mut makers = plan
        .branches
        .iter()
        .filter(|b| b.item_outputs.iter().any(|(k, _)| k == key));
    let maker = makers.next()?;
    let row = layout.branch_layouts.get(maker.index)?;
    if makers.next().is_some()
        || maker.is_direct_drop
        || row.is_double_row
        || maker.item_outputs.len() != 1
        || (maker.item_outputs[0].1 - rate).abs() > 1e-7
        || bp.entities.iter().any(|e| {
            row.contains_machine(e.position.x, e.position.y) && ports.arm_stack_limit(&e.name) > 1
        })
    {
        return None;
    }
    let mut lanes = layout.bus_item_lanes.iter().filter(|l| l.item == *key);
    let lane = lanes.next()?;
    if lanes.next().is_some() || lane.is_overflow || (lane.rate_per_sec - rate).abs() > 1e-7 {
        return None;
    }
    // At a competing export, avoid filling the entire outgoing track
    // before backpressure reaches the producer. Recovery instead needs
    // that buffer to absorb random variation.
    let point = gate_tile(lane, plan);
    install(bp, layout, ports, options, key, *rate, point)?;
    bp.description.get_or_insert_default().push_str(&format!(
        "\n{} output paced at {}/s. Keep both arithmetic combinators powered.",
        key, rate
    ));
    Some(())
}

pub(crate) fn timing(
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    rate: f64,
) -> Option<(u32, u32)> {
    if !options.pace_recovery || options.pole_size() != (1, 1) {
        return None;
    }
    let belt = options.effective_belt_spec();
    let lane_rate = crate::belt_lanes::lane_capacity(
        belt.items_per_sec / options.belt_stack_size.max(1) as f64,
    );
    if (ports.clock_lane_rates.get(&belt.belt_name)? - lane_rate).abs() > 1e-7 {
        return None;
    }
    schedule(rate, lane_rate)
}

pub(crate) fn install(
    bp: &mut Blueprint,
    layout: &mut LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    key: &str,
    rate: f64,
    point: (i32, i32),
) -> Option<()> {
    if layout
        .paced_output
        .iter()
        .chain(&layout.branch_clocks)
        .any(|c| c.item == key)
    {
        return None;
    }
    let belt = options.effective_belt_spec();
    let (open_ticks, cycle_ticks) = timing(ports, options, rate)?;
    let i = bp.entities.iter().position(|e| {
        e.name == belt.belt_name && tile(e) == point && e.control_behavior.is_none()
    })?;
    let gate = bp.entities[i].entity_number;
    if bp.wires.iter().any(|w| w[0] == gate || w[2] == gate) {
        return None;
    }
    let Slot { x, y, post } = find_slot(bp, layout, point, options, ports)?;
    // Stage the additions off the production grid. A layout without
    // room or a suitable electrical connection keeps its free output.
    let mut patch = GridBuilder::new();
    patch.next_id = bp
        .entities
        .iter()
        .map(|e| e.entity_number)
        .max()?
        .checked_add(1)?;
    let increment = patch
        .place_rect(CLOCK, x, y, 2, 1, Some(Direction::East), |e| {
            e.control_behavior = Some(clock("+", clock_step(open_ticks, cycle_ticks)))
        })
        .ok()?;
    let remainder = patch
        .place_rect(CLOCK, x, y + 1, 2, 1, Some(Direction::East), |e| {
            e.control_behavior = Some(clock("%", cycle_ticks / 2))
        })
        .ok()?;
    let pacing = PacedOutput {
        item: key.to_owned(),
        rate_per_sec: rate,
        gate,
        increment,
        remainder,
        open_ticks,
        cycle_ticks,
    };
    if let Some((px, py, neighbor)) = post {
        let pole = patch.place_pole(&options.pole_name, px, py).ok()?;
        bp.wires.push([
            pole,
            WIRE_CONNECTOR_POLE_COPPER,
            neighbor,
            WIRE_CONNECTOR_POLE_COPPER,
        ]);
        layout.total_poles += 1;
    }
    bp.entities[i].control_behavior = Some(pacing.condition());
    bp.entities.extend(patch.entities);
    bp.wires.extend(pacing.wires());
    if layout.paced_output.is_none() {
        layout.paced_output = Some(pacing);
    } else {
        layout.branch_clocks.push(pacing);
    }
    layout.total_wires = bp.wires.len();
    layout.total_entities = bp.entities.len();
    Some(())
}

// An export taken off a single unstacked output face has a straight
// northbound tile just before it enters the routing field. Stopping it
// here bounds inventory even if the final port is on the distant edge.
pub(crate) fn local_gate(plan: &BusPlan, report: &LayoutReport, key: &str) -> Option<(i32, i32)> {
    if !report.dense
        || plan
            .branches
            .iter()
            .any(|b| b.item_inputs.iter().any(|p| p.0 == key))
    {
        return None;
    }
    let mut makers = plan
        .branches
        .iter()
        .filter(|b| b.item_outputs.iter().any(|p| p.0 == key));
    let b = makers.next()?;
    if makers.next().is_some()
        || b.is_direct_drop
        || b.item_outputs.len() != 1
        || b.item_inputs.len() > 3
        || !b.fluid_outputs.is_empty()
        || plan.overflow_items.iter().any(|p| p.0 == key)
    {
        return None;
    }
    let row = report.branch_layouts.get(b.index)?;
    Some((row.x_end + 2, row.machine_rows?.0 - 1))
}

#[cfg(test)]
mod tests {
    use super::schedule;

    #[test]
    fn exact_duty_cycles_with_bounded_waits() {
        assert_eq!(schedule(1., 30.), Some((2, 60)));
        assert_eq!(schedule(2., 30.), Some((2, 30)));
        assert_eq!(schedule(0.75, 22.5), Some((2, 60)));
        assert_eq!(schedule(0.9, 30.), Some((6, 200)));
        assert_eq!(schedule(1., 7.5), Some((4, 30)));
        assert_eq!(schedule(0.19, 22.5), Some((38, 4500)));
        let (open, cycle) = schedule(4. / 75., 22.5).unwrap();
        assert_eq!((open, cycle), (16, 6750));
        let step = super::clock_step(open, cycle);
        let pulses: Vec<_> = (0..cycle / 2)
            .filter(|i| i * step % (cycle / 2) < open / 2)
            .collect();
        assert_eq!(pulses.len(), 8);
        assert!(
            pulses
                .windows(2)
                .all(|p| (421..=422).contains(&(p[1] - p[0])))
        );
        for f in [0., f64::NAN, -0.1, 0.001, 2.333_456, 29.] {
            assert_eq!(schedule(f, 30.), None);
        }
    }
}
