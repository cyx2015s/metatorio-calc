//! Limit stock on perishable loops and wherever a slow intermediate
//! can monopolize a common input. All sensors and controls are part of
//! the exported blueprint and require no game scripts.
use super::{
    Blueprint, FactoryPlan, FluidPortRegistry, LayoutOptions, LayoutReport, parse_item_signal,
};
use crate::schema::WIRE_CONNECTOR_CIRCUIT_RED as RED;
use crate::topology::dir;
use std::collections::{BTreeSet, HashMap};

const BELT_WIRE_REACH: f64 = 9.;
#[path = "freshness/segmented.rs"]
pub(crate) mod segmented;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MeteredFeed {
    /// Read individual tiles in hold mode. A local handoff normally
    /// covers one tile. Between two perishable pickups it covers the
    /// continuous window after a gate. Other meters read the full belt.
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

/// Recovery lines draw several intermediates from one random stream.
/// If an early stage stockpiles all of a shared solution (or the plates
/// made from it), a later stage can sit empty for a long time. Pause
/// unloading, leaving the observed belt free to empty again.
pub(crate) fn shared_input_buffer<'a>(
    plan: &FactoryPlan,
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

/// Count the occupied and buried tiles seen from an unloading arm up to
/// the next splitter or side-loading junction. A turn with a single
/// incoming belt belongs to the same line. Never follow a cycle twice.
fn delivery_span(
    grid: &super::GridBuilder,
    spec: &crate::BeltSpec,
    start: crate::topology::Tile,
) -> u32 {
    use crate::belt_routing::BeltPort;
    use crate::schema::Direction::*;
    use crate::topology::{step, underground_partner};
    let at = |(x, y)| grid.entity_at(x, y);
    let mut seen = std::collections::HashSet::new();
    let mut tile = start;
    let mut span = 0;
    while let Some(belt) = at(tile)
        && let Some(kind) = BeltPort::from_entity(belt, spec)
        && kind != BeltPort::Splitter
        && seen.insert(belt.entity_number)
    {
        span += 1;
        let d = dir(belt);
        if kind == BeltPort::UndergroundInput {
            let Some(exit) = underground_partner(belt, tile, spec.max_underground_span(), at)
            else {
                break;
            };
            let next = (
                exit.position.x.floor() as i32,
                exit.position.y.floor() as i32,
            );
            span += next.0.abs_diff(tile.0) + next.1.abs_diff(tile.1) - 1;
            tile = next;
            continue;
        }
        tile = step(tile, d, 1);
        let Some(dest) = at(tile) else { break };
        let Some(next) = BeltPort::from_entity(dest, spec) else {
            break;
        };
        if next == BeltPort::Splitter || !kind.connects_to(d, next, dir(dest)) {
            break;
        }
        if [North, East, South, West].into_iter().any(|other| {
            other != d
                && at(step(tile, other, -1)).is_some_and(|e| {
                    dir(e) == other
                        && BeltPort::from_entity(e, spec)
                            .is_some_and(|source| source.connects_to(other, next, dir(dest)))
                })
        }) {
            break;
        }
    }
    span
}

/// The sensor sums items *in transit*. A fixed stock ceiling below
/// rate × transit time turns this safety valve into a rate limiter.
/// Keep the compact line budget when a single batch is already enough.
pub(crate) fn output_buffer(
    grid: &super::GridBuilder,
    options: &LayoutOptions,
    reader: crate::topology::Tile,
    rate: f64,
    limit: u32,
) -> u32 {
    let spec = options.effective_belt_spec();
    let span = delivery_span(grid, &spec, reader);
    let transit = travel_seconds(span, &spec, options);
    let short = limit.min(((rate * 30.).ceil() as u32).max(16));
    // Allow two tiles for unloading bursts; a single full hand can
    // arrive on the same tick that the far end takes its first item.
    let inflight = (rate * transit).ceil() as u32;
    let burst = 16u32.saturating_mul(options.belt_stack_size.max(1));
    short
        .max(inflight.saturating_add(burst.min(short / 2)))
        .min(i32::MAX as u32)
}

/// Locate the first wired tile on a straight run out of a merger. A
/// tunnel can start directly under the splitter's output. Follow its
/// actual partner, never a surface crossing over the buried lane.
pub(crate) fn supplement_reader(
    grid: &super::GridBuilder,
    options: &LayoutOptions,
    merger: crate::topology::Tile,
    rate: f64,
    reserve: u32,
) -> Option<(u32, u32, u32)> {
    use crate::belt_routing::BeltPort;
    use crate::schema::Direction::East;
    use crate::topology::{step, underground_partner};
    let spec = options.effective_belt_spec();
    let at = |(x, y)| grid.entity_at(x, y);
    let gate = at(step(merger, East, -1))?;
    if gate.name != spec.belt_name || dir(gate) != East {
        return None;
    }
    let start = step(merger, East, 1);
    let mut pos = start;
    let reader = loop {
        if f64::from(pos.0 - merger.0 + 1) > BELT_WIRE_REACH {
            return None;
        }
        let e = at(pos)?;
        match BeltPort::from_entity(e, &spec)? {
            BeltPort::UndergroundInput if dir(e) == East => {
                let exit = underground_partner(e, pos, spec.max_underground_span(), at)?;
                pos = (exit.position.x.floor() as i32 + 1, pos.1);
            }
            _ if e.name == spec.belt_name && dir(e) == East => break e,
            _ => return None,
        }
    };
    // A delivery may traverse hundreds of tiles before the first
    // pickup. Keep the in-flight stock separate from the pickup tail.
    let span = delivery_span(grid, &spec, start);
    let travel = travel_seconds(span, &spec, options);
    let limit = reserve
        .saturating_add((rate * travel.max(2.)).ceil() as u32)
        .min(i32::MAX as u32);
    Some((gate.entity_number, reader.entity_number, limit))
}

fn travel_seconds(length: u32, spec: &crate::BeltSpec, options: &LayoutOptions) -> f64 {
    f64::from(length) * 8. * f64::from(options.belt_stack_size.max(1)) / spec.items_per_sec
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

// Also used before power placement to decide whether competing
// non-perishable supplies need pacing. A stalled co-ingredient can
// strand an otherwise well-metered perishable input indefinitely.
pub(crate) fn inlet_limit(
    lane: &super::ProductionPort,
    report: &LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> f64 {
    let spec = options.effective_belt_spec();
    let key = lane.resource.as_str();
    // The entrance can have two tiles' worth of eggs queued around
    // the gate before the last machine can take any. At a slow target
    // rate, travel time alone then gives a permanently short last row.
    // Do not spend more than a quarter of the nominal shelf life on
    // this additional allowance, especially for very low-rate imports.
    let allowance = |key: &str, rate: f64, working: f64| {
        let life = ports.spoil_ticks(key).unwrap_or(0) as f64 / 60.;
        (16. * f64::from(options.belt_stack_size.max(1)) + working).min((life * rate / 4.).floor())
    };

    // Free routes report a terminal tile, not a centreline down
    // every branch. Budget at least the distance to the furthest
    // actual pickup. A one-tile path would cap a long supply line
    // at thirty seconds of work even when transit takes minutes.
    let length = plan
        .branches
        .iter()
        .zip(&report.branch_layouts)
        .filter(|(b, _)| b.item_inputs.iter().any(|(k, _)| k == key))
        .filter_map(|(_, r)| {
            let (top, bottom) = r.machine_rows?;
            Some((r.x_end - lane.x).abs() + (top - lane.y).abs().max((bottom - lane.y).abs()))
        })
        .max()
        .unwrap_or(0);
    // Two travel times at planned consumption cover replenishment
    // and detours through the branch router. At least 30 seconds of
    // demand accommodates short lanes and batch crafting.
    let seconds = travel_seconds(length as u32, &spec, options);
    let travel = (2. * seconds).max(30.) * lane.rate + 2.;
    // A whole-line reader also sees the stacks queued at the gate.
    // Leave enough credit for both inlet tiles to start moving.
    let limit = travel
        .max(allowance(key, lane.rate, 30. * lane.rate + 1.))
        .max(16. * f64::from(options.belt_stack_size.max(1)) + 1.);

    limit
}

pub(crate) fn limit_inputs(
    bp: &mut Blueprint,
    report: &mut LayoutReport,
    plan: &FactoryPlan,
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
    let perishable: BTreeSet<_> = plan
        .external_items
        .iter()
        .filter_map(|(k, r)| {
            (*r > 0.
                && ports.spoil_ticks(k).is_some()
                && !plan
                    .branches
                    .iter()
                    .any(|b| b.item_outputs.iter().any(|(item, _)| item == k)))
            .then_some(k.as_str())
        })
        .collect();
    if perishable.is_empty() && report.metered_inputs.is_empty() {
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
    let first_inlet = meters.len();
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
    for lane in &report.item_ports {
        let key = lane.resource.as_str();
        if !perishable.contains(key) || lane.output {
            continue;
        }
        let limit = inlet_limit(lane, report, plan, ports, options);
        let (dx, dy) = lane.travel().delta();
        // Products with no solid spoil result (e.g. hatching eggs)
        // require a working regulator at every entry. For other ageing
        // imports use a free straight segment when one exists.
        if !add(key, (lane.x, lane.y), (lane.x + dx, lane.y + dy), limit) && items.contains(key) {
            unprotected.insert(key.to_owned());
        }
    }
    let end_inlet = meters.len();
    // An inserter can keep choosing fresh arrivals while the leading
    // stack at a dead end ages indefinitely. Clear the pickup completely
    // before the next pulse, including on single-machine and split lines.
    for (item, gate, reader) in
        crate::topology::pickup_tips(bp, plan, report, ports, options, &perishable)
    {
        // On a two- or three-tile feed the entrance meter occupies
        // the pickup gate itself. Its whole-line budget can exceed the
        // length of the entire lane. Move that gate to the penultimate
        // tile and read the pickup only. A queue behind the gate moves
        // in FIFO order; a stack on the pickup can be skipped forever.
        if let Some(inlet) = meters[first_inlet..end_inlet].iter_mut().find(|m| {
            m.item == item && (m.readers == [gate] || (m.gate == gate && m.readers == [reader]))
        }) {
            inlet.gate = gate;
            inlet.readers = vec![reader];
            inlet.terminal = true;
            inlet.limit = 1;
            continue;
        }
        if meters.iter().any(|m| {
            [gate, reader]
                .into_iter()
                .any(|id| m.gate == id || m.readers.contains(&id))
        }) {
            continue;
        }
        meters.push(MeteredFeed {
            item,
            terminal: true,
            gate,
            readers: vec![reader],
            limit: 1,
            output_arm: None,
            outlet: None,
        });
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
    if report.metered_inputs.is_empty() {
        return;
    }
    let mut used = BTreeSet::new();
    let mut wires = BTreeSet::new();
    let mut exclusive = BTreeSet::new();
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let belt = |id: &u32| {
        indices
            .get(id)
            .map(|&i| &bp.entities[i])
            .filter(|e| e.name == belt_name)
    };
    for m in &report.metered_inputs {
        if report.segmented_inputs.contains(&m.item) {
            exclusive.insert(m.gate);
            exclusive.extend(m.readers.iter().copied());
        }
        let gate = indices
            .get(&m.gate)
            .map(|&i| &bp.entities[i])
            .filter(|e| e.name == m.output_arm.as_deref().unwrap_or(belt_name));
        let mut valid = m.limit > 0
            && !m.readers.is_empty()
            && used.insert(m.gate)
            && gate.is_some_and(|e| e.control_behavior.as_ref() == Some(&m.condition()));
        for (pos, &r) in m.readers.iter().enumerate() {
            valid &= used.insert(r)
                && wires.insert(key(m.gate, r))
                && gate.zip(belt(&r)).is_some_and(|(g, b)| {
                    b.control_behavior.as_ref() == Some(&m.sensor())
                        && (!m.terminal || {
                            let (dx, dy) = dir(g).delta();
                            let n = (pos + 1) as f64;
                            (m.readers.len() == 1 || report.segmented_inputs.contains(&m.item))
                                && (m.limit == 1 || (m.limit == 2 && m.output_arm.is_none()))
                                && (m.output_arm.is_some()
                                    || (dir(g) == dir(b)
                                        && b.position.x - g.position.x == n * dx as f64
                                        && b.position.y - g.position.y == n * dy as f64))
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
        if (exclusive.contains(&a)
            || exclusive.contains(&b)
            || (ac == RED && used.contains(&a))
            || (bc == RED && used.contains(&b)))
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
    fn stock_covers_tunnels_but_stops_at_the_first_junction() {
        use crate::schema::Direction::*;
        let o = LayoutOptions::default();
        let s = o.effective_belt_spec();
        let mut g = crate::layout::GridBuilder::new();
        g.place_belt_spec(&s, 0, 0, East).unwrap();
        g.place_underground_spec(&s, 1, 0, East, "input").unwrap();
        g.place_underground_spec(&s, 5, 0, East, "output").unwrap();
        // A different belt crossing the tunnel cannot cut the reading.
        g.place_belt_spec(&s, 3, 0, North).unwrap();
        g.place_belt_spec(&s, 6, 0, South).unwrap();
        g.place_belt_spec(&s, 6, 1, South).unwrap();
        g.place_belt_spec(&s, 6, 2, South).unwrap();
        assert_eq!(delivery_span(&g, &s, (0, 0)), 9);
        g.place_belt_spec(&s, 5, 1, East).unwrap();
        assert_eq!(delivery_span(&g, &s, (0, 0)), 7);
        g.place_rect(&s.splitter_name, 6, 3, 2, 1, Some(South), |_| {})
            .unwrap();
        assert_eq!(delivery_span(&g, &s, (6, 2)), 1);
        assert_eq!(output_buffer(&g, &o, (0, 0), 2., 120), 60);
    }

    #[test]
    fn supplemental_input_reads_past_a_tunnel_and_reserves_material_in_flight() {
        use crate::schema::Direction::*;
        let options = LayoutOptions::default();
        let spec = options.effective_belt_spec();
        let mut g = crate::layout::GridBuilder::new();
        let gate = g.place_belt_spec(&spec, 0, 0, East).unwrap();
        g.place_rect(&spec.splitter_name, 1, 0, 1, 2, Some(East), |_| {})
            .unwrap();
        g.place_underground_spec(&spec, 2, 0, East, "input")
            .unwrap();
        g.place_belt_spec(&spec, 3, 0, South).unwrap();
        g.place_underground_spec(&spec, 4, 0, East, "output")
            .unwrap();
        let read = |g: &crate::layout::GridBuilder| supplement_reader(g, &options, (1, 0), 1., 20);
        assert_eq!(read(&g), None);
        let regular = g.place_belt_spec(&spec, 5, 0, East).unwrap();
        for x in 6..202 {
            g.place_belt_spec(&spec, x, 0, East).unwrap();
        }
        let expected = travel_seconds(200, &spec, &options).ceil() as u32;
        assert_eq!(read(&g), Some((gate, regular, 20 + expected)));
        let mut far = crate::layout::GridBuilder::new();
        far.place_belt_spec(&spec, 0, 0, East).unwrap();
        for i in [2, 5, 8] {
            far.place_underground_spec(&spec, i, 0, East, "input")
                .unwrap();
            far.place_underground_spec(&spec, i + 2, 0, East, "output")
                .unwrap();
        }
        far.place_belt_spec(&spec, 11, 0, East).unwrap();
        assert_eq!(read(&far), None);
    }

    #[test]
    fn a_slow_long_belt_can_carry_more_than_thirty_seconds_of_work() {
        use crate::schema::Direction::East;
        let o = LayoutOptions {
            belt_tier: super::super::BeltTier::Turbo,
            ..Default::default()
        };
        let s = o.effective_belt_spec();
        let mut g = super::super::GridBuilder::new();
        for x in 0..253 {
            g.place_belt_spec(&s, x, 0, East).unwrap();
        }
        let v = output_buffer(&g, &o, (0, 0), 23.75, 1426);
        assert_eq!(v, 818);
        assert_eq!(output_buffer(&g, &o, (200, 0), 23.75, 1426), 713);
        let stacked = LayoutOptions {
            belt_stack_size: 4,
            ..o
        };
        assert_eq!(output_buffer(&g, &stacked, (0, 0), 23.75, 1426), v + 48);
    }

    #[test]
    fn a_refill_hand_reads_its_own_drop_even_if_the_belt_continues() {
        use crate::schema::{BlueprintEntity, Direction};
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
}
