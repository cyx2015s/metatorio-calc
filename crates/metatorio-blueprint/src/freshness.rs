//! Limit stock on perishable loops and wherever a slow intermediate
//! can monopolize a common input. All sensors and controls are part of
//! the exported blueprint and require no game scripts.
use super::{
    Blueprint, BusPlan, Direction, FluidPortRegistry, LayoutOptions, LayoutReport,
    parse_item_signal,
};
use crate::schema::WIRE_CONNECTOR_CIRCUIT_RED as RED;
use crate::topology::{dir, step};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const BELT_WIRE_REACH: f64 = 9.;

pub(super) struct ReturnBelt {
    pub gate: u32,
    pub readers: Vec<u32>,
    pub(super) outlet: Option<Vec<u32>>,
}

/// A splitter outlet can start with a tunnel. Follow that particular
/// routed net until there is a surface tile for a sensor. Never borrow
/// the nearest belt by distance: it can belong to an unrelated item.
pub(super) fn return_belt(
    grid: &super::GridBuilder,
    spec: &crate::BeltSpec,
    sol: &crate::segment_router::UnifiedSegmentSolution,
    stem: (i32, i32),
    fork: Option<[(i32, i32); 2]>,
    outlet: Option<(i32, i32)>,
) -> Option<ReturnBelt> {
    let leg = |pin| {
        sol.belt_nets
            .iter()
            .find(|n| n.steps.first().and_then(|step| step.placed_tiles().next()) == Some(pin))
            .into_iter()
            .flat_map(|n| n.steps.iter())
            .flat_map(|s| s.placed_tiles())
            .filter_map(|(x, y)| grid.entity_at(x, y).filter(|e| e.name == spec.belt_name))
    };
    let outlet = outlet.map(|pin| leg(pin).map(|e| e.entity_number).collect());
    let mut common = leg(stem);
    if let Some([left, right]) = fork {
        let tails = [leg(left).next()?, leg(right).next()?];
        let gate = common.find(|g| {
            tails.iter().all(|b| {
                (b.position.x - g.position.x).hypot(b.position.y - g.position.y) <= BELT_WIRE_REACH
            })
        })?;
        Some(ReturnBelt {
            outlet,
            gate: gate.entity_number,
            readers: tails.iter().map(|e| e.entity_number).collect(),
        })
    } else {
        Some(ReturnBelt {
            outlet,
            gate: common.next()?.entity_number,
            readers: vec![common.next()?.entity_number],
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MeteredFeed {
    /// Read just the handoff tile. This can be a perishable pickup
    /// immediately past a belt gate or the drop of a replenishing arm
    /// feeding multiple consumers. Other gates read the full belt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    pub item: String,
    pub gate: u32,
    pub readers: Vec<u32>,
    pub limit: u32,
    /// When set, pause unloading instead of stopping a belt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_arm: Option<String>,
    /// Also stop unloading a multiplying catalyst when its users back up.
    /// A separate circuit reads the splitter outlet, never the return legs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outlet: Option<OutletLimit>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OutletLimit {
    pub reader: u32,
    pub limit: u32,
    pub arms: Vec<(u32, String)>,
}

impl OutletLimit {
    pub(crate) fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        std::iter::once(self.reader).chain(self.arms.iter().map(|(id, _)| *id))
    }

    // Use the inserters themselves as relays for longer columns. A
    // disconnected group would leave unreachable arms permanently on.
    fn wires<'a>(
        &self,
        get: impl Fn(u32) -> Option<&'a crate::schema::BlueprintEntity>,
        belt: &str,
    ) -> Option<Vec<[u32; 4]>> {
        if self.arms.is_empty() || self.limit == 0 {
            return None;
        }
        let mut nodes = Vec::with_capacity(self.arms.len() + 1);
        let mut ids = BTreeSet::new();
        for (id, name) in std::iter::once((self.reader, belt))
            .chain(self.arms.iter().map(|(id, name)| (*id, name.as_str())))
        {
            let e = get(id)?;
            if !ids.insert(id) || e.name != name {
                return None;
            }
            nodes.push((id, e.position.x.floor() as i32, e.position.y.floor() as i32));
        }
        let wires = super::build_wire_forest(&nodes, BELT_WIRE_REACH, RED);
        (wires.len() == self.arms.len()).then_some(wires)
    }
}

/// Moving eggs only when their return path is short of stock can leave
/// a second, much longer queue on the way to the next recipe. Read this
/// queue past the splitter and pause all output arms together. Only the
/// surplus of a single-product branch can safely control these arms.
pub(super) fn outlet_limit(
    grid: &super::GridBuilder,
    ports: &FluidPortRegistry,
    candidates: &[u32],
    x: i32,
    ys: std::ops::Range<i32>,
) -> Option<OutletLimit> {
    let mut arms = Vec::new();
    for y in ys {
        for (ax, d) in [(x - 1, Direction::West), (x + 1, Direction::East)] {
            if let Some(e) = grid.entity_at(ax, y)
                && e.direction == Some(d.as_u8())
                && ports.inserter_reach(&e.name) == Some(1)
            {
                arms.push((e.entity_number, e.name.clone()));
            }
        }
    }
    // A few simultaneous output swings can already release another
    // batch. Keep only a small working stock ahead of the users.
    let mut control = OutletLimit {
        reader: 0,
        limit: 10,
        arms,
    };
    let get = |id: u32| grid.entities.get(id as usize - 1);
    for &id in candidates {
        control.reader = id;
        if control.wires(get, &get(id)?.name).is_some() {
            return Some(control);
        }
    }
    None
}

/// A large first draw on a shared raw material can keep filling an
/// intermediate belt for an hour while a later recipe gets nothing.
/// Limit stock only on slow, unique, single-output branches. A sensor on
/// the outgoing belt sees the whole unbranched run. Once a splitter is
/// needed it cannot see both queues, so share the raw input instead.
#[derive(Default)]
pub(super) struct FeedPolicy<'a> {
    pub buffers: BTreeMap<usize, (&'a str, u32)>,
    pub share: BTreeMap<usize, BTreeSet<&'a str>>,
}

impl<'a> FeedPolicy<'a> {
    pub fn new(plan: &'a BusPlan, belt_speed: f64) -> Self {
        let mut policy = Self::default();
        if !plan.cold_start_loops.is_empty() {
            return policy;
        }
        let mut makes = BTreeMap::<&str, usize>::new();
        let mut producer = BTreeMap::new();
        let mut users = BTreeMap::<&str, Vec<_>>::new();
        for b in &plan.branches {
            for (k, _) in &b.item_outputs {
                *makes.entry(k).or_default() += 1;
                producer.insert(k.as_str(), b);
            }
            for (k, rate) in &b.item_inputs {
                users.entry(k).or_default().push((b, *rate));
            }
        }
        let mut left: BTreeMap<_, _> = plan
            .external_items
            .iter()
            .filter(|(k, _)| !makes.contains_key(k.as_str()))
            .map(|(k, r)| (k.as_str(), *r))
            .collect();
        let exports: BTreeSet<_> = plan
            .target_outputs
            .iter()
            .chain(&plan.overflow_items)
            .chain(&plan.terrain_demand_items)
            .map(|(k, _)| k.as_str())
            .collect();
        // All producers inject on one side of an internal belt. A large
        // priority tap can run above its allocation for many minutes while
        // its output belt fills. If the rounded machines can consume the
        // entire spare lane capacity, feed both exits until the smaller
        // downstream queue fills. Keep imports, exports, reverse feeds,
        // and multi-band flows on their own distribution rules.
        let lane = crate::belt_lanes::lane_capacity(belt_speed);
        for (&key, taps) in &users {
            let Some(last_source) = producer.get(key) else {
                continue;
            };
            if taps.len() < 2
                || last_source.index >= taps[0].0.index
                || exports.contains(key)
                || plan.external_items.iter().any(|(item, _)| item == key)
            {
                continue;
            }
            let total: f64 = taps.iter().map(|(_, rate)| rate).sum();
            if total > lane + 1e-6 {
                continue;
            }
            let mut downstream = total;
            for &(branch, rate) in taps {
                downstream -= rate;
                if downstream <= 1e-6 || rate <= downstream + 1e-6 || branch.exact_machines <= 0. {
                    continue;
                }
                let peak = rate * branch.machine_count as f64 / branch.exact_machines;
                if peak - rate > lane - total + 1e-6 {
                    policy.share.entry(branch.index).or_default().insert(key);
                }
            }
        }
        // A wide sink has multiple rows competing for the same slow
        // intermediates. With whole bands assigned to each group, let
        // the splitter feed both ends from the first batch. Otherwise
        // the first row can fill a complete column before the last
        // row sees its first input.
        let aligned = matches!(
            plan.bus_opt.allocation,
            crate::bus_opt::Allocation::Aligned { .. }
        );
        let wide_sink = aligned
            && plan
                .target_outputs
                .iter()
                .any(|(key, _)| makes.get(key.as_str()).is_some_and(|n| *n > 1));
        let mut destinations = BTreeMap::<&str, Option<&str>>::new();
        if aligned {
            for b in &plan.branches {
                for (key, _) in &b.item_inputs {
                    let target = Some(b.recipe.as_str());
                    let known = destinations.entry(key.as_str()).or_insert(target);
                    if *known != target {
                        *known = None;
                    }
                }
            }
        }
        for b in &plan.branches {
            for (key, _) in &b.item_inputs {
                // Equal work on parallel rows should start together.
                // Favoring just the first of two smelters may leave
                // the other side of a matched group completely empty.
                if wide_sink
                    || plan.bus_opt.allocation == crate::bus_opt::Allocation::Dedicated
                    || (users[key.as_str()].len() > 1
                        && destinations.get(key.as_str()).is_some_and(Option::is_some))
                {
                    policy
                        .share
                        .entry(b.index)
                        .or_default()
                        .insert(key.as_str());
                }
            }
            // A later producer must get its share before this row can
            // work. Giving this tap unconditional priority can fill the
            // whole column with a common ingredient while it waits for
            // the other ingredient to come back on the reverse track.
            for (key, _) in &b.item_inputs {
                let Some(next) = producer.get(key.as_str()) else {
                    continue;
                };
                if next.index <= b.index || makes[key.as_str()] != 1 {
                    continue;
                }
                for (raw, _) in &b.item_inputs {
                    if next.item_inputs.iter().any(|(k, _)| k == raw) {
                        policy.share.entry(b.index).or_default().insert(raw);
                    }
                }
            }
            for (raw, take) in &b.item_inputs {
                let Some(remaining) = left.get_mut(raw.as_str()) else {
                    continue;
                };
                *remaining -= take;
                // A liquid product can prime an entire pipeline before
                // its row backs up. When this tap needs at most half of
                // a shared import, start the other consumers immediately.
                if !b.fluid_outputs.is_empty() && *take <= *remaining + 1e-6 {
                    policy.share.entry(b.index).or_default().insert(raw);
                }
                let [(key, rate)] = b.item_outputs.as_slice() else {
                    continue;
                };
                if *remaining <= 1e-6
                    || *take <= *remaining + 1e-6
                    || *rate > 2. + 1e-8
                    || b.is_direct_drop
                    || b.is_spoil_buffer
                    || !b.catalyst_items.is_empty()
                    || !b.fluid_outputs.is_empty()
                    || b.item_inputs.len() > 4
                    || exports.contains(key.as_str())
                    || makes[key.as_str()] != 1
                {
                    continue;
                }
                match users.get(key.as_str()).map(Vec::len) {
                    Some(1) => {
                        // Forty seconds covers the hand, belt travel and a
                        // few cycles. Keep room for a batch on very slow runs.
                        let limit = ((40. * rate + 1e-8).floor() + 1.).max(8.) as u32;
                        policy.buffers.insert(b.index, (key, limit));
                    }
                    Some(_) => {
                        policy
                            .share
                            .entry(b.index)
                            .or_default()
                            .insert(raw.as_str());
                    }
                    None => {}
                }
            }
        }
        policy
    }
}

/// Recovery lines draw several intermediates from one random stream.
/// If an early stage stockpiles all of a shared solution (or the plates
/// made from it), a later stage can sit empty for a long time. Pause
/// unloading, leaving the observed belt free to empty again.
pub(crate) fn shared_input_buffer<'a>(
    plan: &BusPlan,
    b: &'a crate::extract::BranchSpec,
) -> Option<(&'a str, u32)> {
    let [(key, rate)] = b.item_outputs.as_slice() else {
        return None;
    };
    if b.is_direct_drop
        || b.is_spoil_buffer
        || b.fluid_inputs.is_empty()
        || !b.catalyst_items.is_empty()
        || !b.fluid_outputs.is_empty()
        || plan
            .target_outputs
            .iter()
            .chain(&plan.overflow_items)
            .chain(&plan.terrain_demand_items)
            .any(|(item, _)| item == key)
        || plan
            .branches
            .iter()
            .filter(|p| p.item_outputs.iter().any(|(k, _)| k == key))
            .count()
            != 1
    {
        return None;
    }
    let mut shared = false;
    let mut direct = false;
    for other in &plan.branches {
        if other.index == b.index {
            continue;
        }
        let downstream = other.item_inputs.iter().any(|(k, _)| k == key);
        let fluid = b.fluid_inputs.iter().any(|(k, _)| {
            !plan.external_fluids.iter().any(|(x, _)| x == k)
                && other.fluid_inputs.iter().any(|(x, _)| x == k)
        });
        let ingredient = downstream
            && b.item_inputs.iter().any(|(k, _)| {
                !plan.external_items.iter().any(|(x, _)| x == k)
                    && other.item_inputs.iter().any(|(x, _)| x == k)
            });
        shared |= fluid || ingredient;
        direct |= fluid && downstream;
    }
    // Allow a minute of work between consecutive draws on the same
    // fluid. Give more distant branches an extra half-minute in transit.
    // Round strictly up so the '< limit' test includes the last batch.
    let seconds = if direct { 60. } else { 90. };
    shared.then(|| {
        (
            key.as_str(),
            ((seconds * rate + 1e-8).floor() + 1.).max(16.) as u32,
        )
    })
}

fn arm_condition(item: &str, limit: u32) -> serde_json::Value {
    serde_json::json!({
        "circuit_enabled": true,
        "circuit_mode_of_operation":0,
        "circuit_condition":{
            "first_signal":parse_item_signal(item),
            "comparator":"<",
            "constant":limit
        }
    })
}

impl MeteredFeed {
    fn wire(&self, reader: u32) -> [u32; 4] {
        [self.gate, RED, reader, RED]
    }
    fn sensor(&self) -> serde_json::Value {
        if self.terminal {
            serde_json::json!({"circuit_contents_read_mode":1,"circuit_read_hand_contents":true})
        } else {
            reader_settings()
        }
    }
    fn condition(&self) -> serde_json::Value {
        if self.output_arm.is_some() {
            return arm_condition(&self.item, self.limit);
        }
        serde_json::json!({
            "circuit_enabled": true,
            "circuit_condition":{
                "first_signal":parse_item_signal(&self.item),
                "comparator":"<",
                "constant":self.limit
            },
            "circuit_contents_read_mode":0,
            "circuit_read_hand_contents":false
        })
    }
}

// Factorio's entire_belt_hold measures a continuous belt, ending at the
// next splitter or side-loading junction. Read a shared stem separately.
fn reader_settings() -> serde_json::Value {
    serde_json::json!({
        "circuit_contents_read_mode":2,
        "circuit_read_hand_contents":true
    })
}

/// With several pickups, the last machine can be the only one able
/// to drain the head of the queue. If 7.5 machines were rounded to 8,
/// the first 7 can leave just half a machine's work for the last one.
/// Keep at least one quarter of shelf life for upstream transit and the
/// machine buffer. A lower allowance covers replenishment at the gate.
fn lane_buffer(life: f64, rate: f64, work: f64, installed: usize, allowance: f64) -> f64 {
    let refill = (120. * rate + 4.).min((life * rate / 8.).floor());
    if work <= 0. || installed == 0 {
        return refill.max(allowance);
    }
    let last = (work - installed.saturating_sub(1) as f64).clamp(0., 1.);
    let queued = (0.75 * life * rate * last / work + 1e-9).floor();
    refill.min(queued).max(allowance)
}

pub(crate) fn limit_inputs(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) {
    let items: BTreeSet<_> = plan
        .external_items
        .iter()
        .filter_map(|(key, rate)| {
            (*rate > 0.
                && ports.spoils_without_item(key)
                && !plan
                    .branches
                    .iter()
                    .any(|b| b.item_outputs.iter().any(|(k, _)| k == key)))
            .then_some(key.as_str())
        })
        .collect();
    if items.is_empty() && report.metered_inputs.is_empty() {
        return;
    }
    let spec = options.effective_belt_spec();
    let mut by_tile = HashMap::new();
    let mut indices = HashMap::new();
    for (i, e) in bp.entities.iter().enumerate() {
        if e.name != spec.belt_name {
            if ports.inserter_reach(&e.name).is_some() {
                indices.insert(e.entity_number, i);
            }
            continue;
        }
        let xy = (e.position.x.floor() as i32, e.position.y.floor() as i32);
        by_tile.insert(xy, i);
        indices.insert(e.entity_number, i);
    }
    let mut meters = std::mem::take(&mut report.metered_inputs);
    let mut unprotected: BTreeSet<_> = std::mem::take(&mut report.unmetered_inputs)
        .into_iter()
        .collect();
    let mut add = |key: &str, gate, reader, limit: f64| {
        let (Some(&i), Some(&j)) = (by_tile.get(&gate), by_tile.get(&reader)) else {
            return false;
        };
        meters.push(MeteredFeed {
            terminal: false,
            item: key.to_owned(),
            gate: bp.entities[i].entity_number,
            output_arm: None,
            outlet: None,
            readers: vec![bp.entities[j].entity_number],
            limit: limit.ceil().clamp(1., i32::MAX as f64) as u32,
        });
        true
    };
    // The entrance can have two tiles' worth of eggs queued around
    // the gate before the last machine can take any. At a slow target
    // rate, travel time alone then gives a permanently short last row.
    // Do not spend more than a quarter of the nominal shelf life on
    // this additional allowance, especially for very low-rate imports.
    let allowance = |key: &str, rate: f64, working: f64| {
        let life = ports.spoil_ticks(key).unwrap_or(0) as f64 / 60.;
        (16. * f64::from(options.belt_stack_size.max(1)) + working).min((life * rate / 4.).floor())
    };
    for lane in &report.bus_item_lanes {
        let key = lane.item.as_str();
        if !items.contains(key)
            || (!report.dense && (lane.x_start != 0 || lane.direction != Direction::East.as_u8()))
        {
            continue;
        }
        let length: i32 = lane
            .path
            .windows(2)
            .map(|p| (p[1].0 - p[0].0).abs() + (p[1].1 - p[0].1).abs())
            .sum();
        // Free routes report a terminal tile, not a centreline down
        // every branch. Budget at least the distance to the furthest
        // actual pickup. A one-tile path would cap a long supply line
        // at thirty seconds of work even when transit takes minutes.
        let length = if report.dense {
            plan.branches
                .iter()
                .zip(&report.branch_layouts)
                .filter(|(b, _)| b.item_inputs.iter().any(|(k, _)| k == key))
                .filter_map(|(_, r)| {
                    let (top, bottom) = r.machine_rows?;
                    Some(
                        (r.x_end - lane.x_start).abs()
                            + (top - lane.y).abs().max((bottom - lane.y).abs()),
                    )
                })
                .max()
                .unwrap_or(0)
                .max(length)
        } else {
            length
        };
        // Two travel times at planned consumption cover replenishment
        // and detours through the branch router. At least 30 seconds of
        // demand accommodates short lanes and batch crafting.
        let seconds =
            f64::from(length) * 8. * f64::from(options.belt_stack_size.max(1)) / spec.items_per_sec;
        let travel = (2. * seconds).max(30.) * lane.rate_per_sec + 2.;
        let limit = travel.max(allowance(
            key,
            lane.rate_per_sec,
            30. * lane.rate_per_sec + 1.,
        ));
        let (dx, dy) = Direction::from_u8(lane.direction)
            .unwrap_or(Direction::East)
            .delta();
        if !add(
            key,
            (lane.x_start, lane.y),
            (lane.x_start + dx, lane.y + dy),
            limit,
        ) {
            unprotected.insert(key.to_owned());
        }
    }
    for (&id, pair) in &report.mixed_belt_inputs {
        for (key, is_left) in [(&pair.left, true), (&pair.right, false)] {
            if !items.contains(key.as_str()) {
                continue;
            }
            let Some(&index) = indices.get(&id) else {
                unprotected.insert(key.clone());
                continue;
            };
            let stem = &bp.entities[index];
            let tile = (
                stem.position.x.floor() as i32,
                stem.position.y.floor() as i32,
            );
            let side = match (dir(stem), is_left) {
                (Direction::South, true) | (Direction::North, false) => Direction::East,
                (Direction::South, false) | (Direction::North, true) => Direction::West,
                _ => {
                    unprotected.insert(key.clone());
                    continue;
                }
            };
            let demand = report
                .mixed_input_branches
                .get(&id)
                .and_then(|&i| plan.branches.get(i))
                .and_then(|b| {
                    b.item_inputs
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, r)| (*r, b.exact_machines, b.machine_count))
                });
            let Some((rate, work, count)) = demand else {
                unprotected.insert(key.clone());
                continue;
            };
            let gate = step(tile, side, 1);
            // A whole bank can refill in a burst. At exact supply the
            // inlet cannot make up a missed delivery with an extra
            // batch. Budget two minutes at most, leaving most of the
            // shelf life available for transport and actual work.
            let life = ports.spoil_ticks(key).unwrap_or(0) as f64 / 60.;
            let refill = if report.circulating_inputs.contains(&id) {
                // The same items pass all the pickups again. Two full
                // tiles of stock suffice without priming the whole loop.
                (life * rate / 8.).floor().clamp(1., 16.)
            } else {
                lane_buffer(life, rate, work, count, allowance(key, rate, 2.))
            };
            if by_tile.get(&gate).map(|&i| dir(&bp.entities[i])) != Some(side.opposite())
                || !add(key, gate, tile, refill)
            {
                unprotected.insert(key.clone());
            }
        }
    }
    for mut meter in meters {
        let Some(&i) = indices.get(&meter.gate) else {
            unprotected.insert(meter.item);
            continue;
        };
        let gate = &bp.entities[i];
        if gate.name
            != meter
                .output_arm
                .as_ref()
                .unwrap_or(&spec.belt_name)
                .as_str()
            || gate.control_behavior.is_some()
            || meter.readers.is_empty()
            || meter.readers.iter().any(|id| {
                let Some(&j) = indices.get(id) else {
                    return true;
                };
                let e = &bp.entities[j];
                i == j
                    || e.name != spec.belt_name
                    || e.control_behavior.is_some()
                    || (e.position.x - gate.position.x).hypot(e.position.y - gate.position.y)
                        > BELT_WIRE_REACH
            })
        {
            unprotected.insert(meter.item);
            continue;
        }
        bp.entities[i].control_behavior = Some(meter.condition());
        for &reader in &meter.readers {
            bp.entities[indices[&reader]].control_behavior = Some(meter.sensor());
            bp.wires.push(meter.wire(reader));
        }
        // The return works independently. Preserve it even if compaction
        // or a pre-existing circuit prevents wiring the surplus outlet.
        if let Some(outlet) = meter.outlet.take() {
            let get = |id| {
                indices
                    .get(&id)
                    .map(|&j| &bp.entities[j])
                    .filter(|e| e.control_behavior.is_none())
            };
            if let Some(wires) = outlet.wires(get, &spec.belt_name) {
                bp.entities[indices[&outlet.reader]].control_behavior = Some(reader_settings());
                for (id, _) in &outlet.arms {
                    bp.entities[indices[id]].control_behavior =
                        Some(arm_condition(&meter.item, outlet.limit));
                }
                bp.wires.extend(wires);
                meter.outlet = Some(outlet);
            } else {
                unprotected.insert(meter.item.clone());
            }
        }
        report.metered_inputs.push(meter);
    }
    report.unmetered_inputs = unprotected.into_iter().collect();
    report.total_wires = bp.wires.len();
}

/// Reader signals add on the same wire. Joining two otherwise correct
/// meters or omitting one side of a split would silently change the limit.
pub(crate) fn verify(
    bp: &Blueprint,
    report: &LayoutReport,
    indices: &HashMap<u32, usize>,
    belt_name: &str,
    ports: Option<&FluidPortRegistry>,
    errors: &mut Vec<String>,
) {
    for &id in &report.circulating_inputs {
        if !report.mixed_belt_inputs.get(&id).is_some_and(|pair| {
            report
                .metered_inputs
                .iter()
                .any(|m| m.item == pair.left && m.readers == [id])
        }) {
            errors.push(format!("易腐原料回流带缺少控制信号 (#{id})"));
        }
    }
    if report.metered_inputs.is_empty() {
        return;
    }
    let mut used = BTreeSet::new();
    let mut wires = BTreeSet::new();
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let belt = |id: &u32| {
        indices
            .get(id)
            .map(|&i| &bp.entities[i])
            .filter(|e| e.name == belt_name)
    };
    for m in &report.metered_inputs {
        let gate = indices
            .get(&m.gate)
            .map(|&i| &bp.entities[i])
            .filter(|e| e.name == m.output_arm.as_deref().unwrap_or(belt_name));
        let mut valid = m.limit > 0
            && !m.readers.is_empty()
            && used.insert(m.gate)
            && gate.is_some_and(|e| e.control_behavior.as_ref() == Some(&m.condition()));
        for &r in &m.readers {
            valid &= used.insert(r)
                && wires.insert(key(m.gate, r))
                && gate.zip(belt(&r)).is_some_and(|(g, b)| {
                    b.control_behavior.as_ref() == Some(&m.sensor())
                        && (!m.terminal || {
                            let (dx, dy) = dir(g).delta();
                            m.readers.len() == 1
                                && (m.limit == 1 || (m.limit == 2 && m.output_arm.is_none()))
                                && (m.output_arm.is_some()
                                    || (dir(g) == dir(b)
                                        && b.position.x - g.position.x == dx as f64
                                        && b.position.y - g.position.y == dy as f64))
                        })
                        && (m.output_arm.is_none()
                            || (m.readers.len() == 1
                                && ports
                                    .map_or(Some(1), |p| p.inserter_reach(&g.name))
                                    .is_some_and(|reach| {
                                        let (dx, dy) = dir(g).opposite().delta();
                                        (b.position.x - g.position.x, b.position.y - g.position.y)
                                            == (f64::from(dx * reach), f64::from(dy * reach))
                                    })))
                        && (b.position.x - g.position.x).hypot(b.position.y - g.position.y)
                            <= BELT_WIRE_REACH
                });
        }
        if let Some(outlet) = &m.outlet {
            let get = |id| indices.get(&id).map(|&i| &bp.entities[i]);
            valid &= outlet.wires(get, belt_name).is_some_and(|edges| {
                edges
                    .into_iter()
                    .all(|[a, _, b, _]| wires.insert(key(a, b)))
            });
            valid &= outlet.ids().all(|id| used.insert(id));
            valid &= belt(&outlet.reader)
                .is_some_and(|e| e.control_behavior.as_ref() == Some(&reader_settings()));
            let condition = arm_condition(&m.item, outlet.limit);
            valid &= outlet.arms.iter().all(|(id, _)| {
                get(*id).is_some_and(|e| e.control_behavior.as_ref() == Some(&condition))
            });
        }
        if !valid {
            errors.push(format!(
                "{} 限流器设置、传感器或红线距离异常 (#{} → {:?})",
                m.item, m.gate, m.readers
            ));
        }
    }
    for &[a, ac, b, bc] in &bp.wires {
        if ((ac == RED && used.contains(&a)) || (bc == RED && used.contains(&b)))
            && (ac != RED || bc != RED || !wires.remove(&key(a, b)))
        {
            errors.push(format!("限流器的红线多余或接错 (#{} ↔ #{})", a, b));
        }
    }
    for (a, b) in wires {
        errors.push(format!("限流器缺少红线 (#{a} ↔ #{b})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_refill_hand_reads_its_own_drop_even_if_the_belt_continues() {
        use crate::schema::BlueprintEntity;
        let m = MeteredFeed {
            terminal: true,
            item: "stone".into(),
            gate: 1,
            readers: vec![2],
            limit: 1,
            output_arm: Some("inserter".into()),
            outlet: None,
        };
        let mut arm = BlueprintEntity::new(1, "inserter", 0.5, 0.5);
        arm.direction = Some(Direction::West as u8);
        arm.control_behavior = Some(m.condition());
        let mut belt = BlueprintEntity::new(2, "transport-belt", 1.5, 0.5);
        belt.direction = Some(Direction::South as u8);
        belt.control_behavior = Some(m.sensor());
        let mut bp = Blueprint::new("refill", None, vec![]);
        bp.entities = vec![arm, belt];
        bp.wires = vec![m.wire(2)];
        let report = LayoutReport {
            metered_inputs: vec![m],
            ..Default::default()
        };
        let valid = |bp: &Blueprint| {
            let mut errors = vec![];
            verify(
                bp,
                &report,
                &HashMap::from([(1, 0), (2, 1)]),
                "transport-belt",
                None,
                &mut errors,
            );
            errors.is_empty()
        };
        assert!(valid(&bp));
        bp.entities[1].position.y += 1.;
        assert!(!valid(&bp));
        bp.entities[1].position.y -= 1.;
        bp.entities[1].control_behavior = Some(reader_settings());
        assert!(!valid(&bp));
    }
    #[test]
    fn a_dominant_tap_shares_a_nearly_full_internal_lane() {
        let mut plan = crate::tests::many_plan(2, 1);
        let base = plan.branches[0].clone();
        let mut src = base.clone();
        src.index = 0;
        src.item_outputs = vec![("shared".into(), 14.99)];
        let take = |i, rate, exact, count| {
            let mut b = base.clone();
            b.index = i;
            b.item_inputs = vec![("shared".into(), rate)];
            b.item_outputs = vec![(format!("part-{i}"), 1.)];
            b.exact_machines = exact;
            b.machine_count = count;
            b
        };
        plan.branches = vec![
            src,
            take(1, 1.59, 1., 1),
            take(2, 11.9, 2.975, 3),
            take(3, 1.5, 1., 1),
        ];
        let shares = |p: &BusPlan, speed| {
            FeedPolicy::new(p, speed)
                .share
                .get(&2)
                .is_some_and(|items| items.contains("shared"))
        };
        // Rounding can take 12/s, more than the spare 0.01/s.
        assert!(shares(&plan, 30.));
        assert!(!shares(&plan, 45.));
        assert!(!shares(&plan, 15.));
        plan.branches[2].exact_machines = 3.;
        assert!(!shares(&plan, 30.));
        plan.branches[2].exact_machines = 2.975;
        plan.branches.swap(0, 1);
        for (i, b) in plan.branches.iter_mut().enumerate() {
            b.index = i;
        }
        assert!(!shares(&plan, 30.));
    }

    #[test]
    fn a_shared_input_must_reach_the_producer_of_the_other_ingredient() {
        let mut plan = crate::tests::many_plan(2, 1);
        let common = plan.branches[0].item_inputs[0].clone();
        let mut supplier = plan.branches[0].clone();
        supplier.index = 1;
        supplier.recipe = "motor".into();
        supplier.item_inputs = vec![common.clone()];
        supplier.item_outputs = vec![("motor".into(), 0.1)];
        plan.branches[0].item_inputs.push(("motor".into(), 0.1));
        plan.external_items[0].1 += common.1;
        plan.branches.push(supplier);
        let policy = FeedPolicy::new(&plan, 30.);
        assert_eq!(
            policy.share[&0].iter().copied().collect::<Vec<_>>(),
            [common.0.as_str()]
        );
        plan.branches[1].item_outputs[0].0 = "unrelated".into();
        assert!(FeedPolicy::new(&plan, 30.).share.is_empty());
        plan.branches[0].fluid_outputs.push(("liquid".into(), 2.));
        assert!(FeedPolicy::new(&plan, 30.).share[&0].contains(common.0.as_str()));
        // Equal sharing cannot satisfy a first consumer drawing 2/3.
        plan.branches[0].item_inputs[0].1 *= 2.;
        plan.external_items[0].1 += common.1;
        assert!(FeedPolicy::new(&plan, 30.).share.is_empty());
    }
}

#[test]
fn perishable_queue_keeps_the_last_pickup_within_its_budget() {
    assert_eq!(lane_buffer(1800., 0.25, 7.5, 8, 18.), 22.);
    assert_eq!(lane_buffer(1800., 1. / 3., 10., 10, 18.), 44.);
    assert_eq!(lane_buffer(1800., 1. / 6., 5., 5, 18.), 24.);
    assert_eq!(lane_buffer(1800., 2. / 3., 20., 20, 18.), 45.);
    assert_eq!(lane_buffer(1800., 0.25, 7.5, 9, 18.), 18.);
}
