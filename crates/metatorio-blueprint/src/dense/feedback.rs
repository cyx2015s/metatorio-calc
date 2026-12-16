//! One private return loop per producer. The second half of every
//! splitter joins the same export belt, including when a consumer follows.
//!
//! ```text
//!     S > > S > > ...    net product
//!     S G v S G v        priority return, gate, pickup
//!     ^ . v ^ . v
//!     M M M M M M
//! ```
//!
//! The south turn is a stop against the pickup hand. A passing hand on the
//! export belt could miss the only remaining seed at full belt speed.
use std::collections::HashMap;

use super::{Assembly, Candidate, Demand, Parts, pack::Row, pipes};
use crate::{
    Blueprint, FactoryPlan, FluidPortRegistry, LayoutOptions,
    schema::{
        BlueprintEntity,
        Direction::{self, East, North, South},
        ItemFilter, WIRE_CONNECTOR_CIRCUIT_RED as RED,
    },
    topology::{Tile, dir, step},
    verify::top_left,
};

const EPS: f64 = 1e-8;
const TOP: i32 = 3;

fn product_filter(item: &str) -> ItemFilter {
    let product = crate::layout::parse_item_signal(item);
    ItemFilter {
        index: 1,
        name: product.name,
        quality: product.quality,
    }
}

pub(super) fn filter(e: &mut BlueprintEntity, item: &str) {
    e.use_filters = Some(true);
    e.filters.push(product_filter(item));
}

// Read only the last tile, never the gate itself. A full stationary belt
// lets the hand keep taking the newest egg and leave older eggs to hatch.
fn reader() -> serde_json::Value {
    serde_json::json!({"circuit_contents_read_mode":1,"circuit_read_hand_contents":true})
}

fn gate(item: &str) -> serde_json::Value {
    serde_json::json!({
        "circuit_enabled":true,
        "circuit_condition":{"first_signal":crate::layout::parse_item_signal(item),"comparator":"<","constant":1},
        "circuit_contents_read_mode":0,"circuit_read_hand_contents":false
    })
}

/// Both hands must move the first item immediately. In particular a
/// wait-for-full-hand output must never wait for the second craft.
pub(super) fn cell(
    a: &mut Assembly,
    parts: &Parts<'_>,
    (x, top): (i32, i32),
    item: &str,
    gross: f64,
    recycle: f64,
) -> Option<[u32; 4]> {
    let spec = parts.options.effective_belt_spec();
    for (dx, pickup, unload, rate) in [(0, South, true, gross), (2, North, false, recycle)] {
        let (arm, _) = parts.hands(1, unload, item, rate)?;
        if parts
            .ports
            .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(1))
            + EPS
            < rate
            || (unload && !parts.ports.can_filter(arm))
        {
            return None;
        }
        a.grid
            .place_rect(arm, x + dx, top + 2, 1, 1, Some(pickup), |e| {
                e.override_stack_size = Some(1);
                // Keep spoiled fuel out of the seed pocket.
                if unload {
                    filter(e, item);
                }
            })
            .ok()?;
    }
    a.grid
        .place_rect(&spec.splitter_name, x, top, 1, 2, Some(East), |e| {
            e.input_priority = Some("right".into());
            e.output_priority = Some("right".into());
        })
        .ok()?;
    let entrance = a
        .grid
        .place_rect(&spec.belt_name, x + 1, top + 1, 1, 1, Some(East), |e| {
            e.control_behavior = Some(gate(item))
        })
        .ok()?;
    let pickup = a
        .grid
        .place_rect(&spec.belt_name, x + 2, top + 1, 1, 1, Some(South), |e| {
            e.control_behavior = Some(reader())
        })
        .ok()?;
    Some([entrance, RED, pickup, RED])
}

/// Adjacent machines take the first feed with short arms. A downstream
/// consumer may also take a second feed with a long arm on the same face.
/// Both belts tunnel beneath the shared fluid connections.
fn feed(
    a: &mut Assembly,
    parts: &Parts<'_>,
    item: &str,
    total: f64,
    reach: i32,
    rows: &[Row<'_>],
    taps: &[i32],
    width: i32,
) -> Option<()> {
    let spec = parts.options.effective_belt_spec();
    let y = TOP + rows[0].node.footprint.1;
    let mut last = None;
    for row in rows {
        let Some((_, rate)) = row.node.inputs.iter().find(|p| p.0 == item) else {
            continue;
        };
        let (arm, n) = parts.hands(reach, false, item, rate / row.x.len() as f64)?;
        for &left in &row.x {
            let mut remaining = n;
            for x in left..left + row.node.footprint.0 {
                if !a.grid.is_free(x, y) || taps.binary_search(&x).is_ok() {
                    continue;
                }
                a.grid
                    .place_rect(arm, x, y, 1, 1, Some(South), |_| {})
                    .ok()?;
                last = Some(x);
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
            if remaining != 0 {
                return None;
            }
        }
    }
    let last = last?;
    let belt = y + reach;
    let mut start = 0;
    for &x in taps.iter().take_while(|&&x| x < last) {
        if spec.max_underground_gap < 1 || x < 2 {
            return None;
        }
        for u in start..x - 1 {
            a.grid.place_belt_spec(&spec, u, belt, East).ok()?;
        }
        a.grid
            .place_underground_spec(&spec, x - 1, belt, East, "input")
            .ok()?;
        a.grid
            .place_underground_spec(&spec, x + 1, belt, East, "output")
            .ok()?;
        start = x + 2;
    }
    for u in start..=last {
        a.grid.place_belt_spec(&spec, u, belt, East).ok()?;
    }
    a.terminal(item, total, false, width, belt);
    Some(())
}

fn layout(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    direction: Direction,
) -> Option<Candidate> {
    let producer = &demand.nodes[0];
    let consumer = demand.nodes.get(1);
    let (w, h) = producer.footprint;
    let pitch = w + i32::from(direction == East);
    let (item, gross) = &producer.outputs[0];
    let recycle = producer.inputs.iter().find(|p| p.0 == *item)?.1;
    let count = producer.machine_count as i32;
    let end = count * pitch;
    let width = end + consumer.map_or(0, |n| n.machine_count as i32 * n.footprint.0);
    let height =
        TOP + h + 1 + demand.inputs.len() as i32 + i32::from(!producer.fluid_inputs.is_empty());
    if i64::from(width) * i64::from(height) > super::MAX_AREA {
        return None;
    }
    let mut a = Assembly::new(name, demand);
    let mut rows = vec![Row {
        node: producer,
        x: (0..count).map(|i| pitch * i).collect(),
        y: TOP,
        share: 1.,
    }];
    let mut taps = vec![];
    let mut wet = vec![];
    let mut wires = Vec::with_capacity(producer.machine_count);
    a.group(&rows[0], 0, Some(direction), false).ok()?;
    for &x in &rows[0].x {
        wires.push(cell(
            &mut a,
            parts,
            (x, 0),
            item,
            gross / f64::from(count),
            recycle / f64::from(count),
        )?);
        if !producer.fluid_inputs.is_empty() {
            let (port, _) = &producer.fluid_inputs[0];
            let def =
                parts
                    .ports
                    .input_port_for_recipe(&producer.machine, &producer.recipe, port, 0)?;
            let ((tap, _), _) =
                crate::fluid_ports::external_pipe_tile(x, TOP, w, h, direction, def);
            if !(x..x + pitch).contains(&tap) {
                return None;
            }
            taps.push(tap);
            wet.push(pipes::Consumer {
                node: producer,
                x,
                y: TOP,
                direction,
                mirror: false,
            });
        }
    }
    let spec = parts.options.effective_belt_spec();
    let mut exit = 0;
    if let Some(next) = consumer {
        let m = next.machine_count as i32;
        let (nw, _) = next.footprint;
        let next_row = Row {
            node: next,
            x: (0..m).map(|i| end + nw * i).collect(),
            y: TOP,
            share: 1.,
        };
        a.group(&next_row, 0, None, false).ok()?;
        let (arm, 1) = parts.hands(2, false, item, (gross - recycle) / f64::from(m))? else {
            return None;
        };
        let (product, rate) = &next.outputs[0];
        let (out, n) = parts.hands(1, true, product, rate / f64::from(m))?;
        if n >= nw || !parts.ports.can_filter(out) {
            return None;
        }
        for &x in &next_row.x {
            a.grid
                .place_rect(arm, x + nw - 1, 2, 1, 1, Some(North), |_| {})
                .ok()?;
            for dx in 0..n {
                a.grid
                    .place_rect(out, x + dx, 2, 1, 1, Some(South), |e| filter(e, product))
                    .ok()?;
            }
        }
        rows.push(next_row);
        exit = 1;
        for x in end..width {
            a.grid.place_belt_spec(&spec, x, exit, East).ok()?;
        }
    }
    for x in 1..width {
        if a.grid.is_free(x, 0) {
            // A straight end can hold eggs beyond the last long arm's
            // pickup. Turn the internal belt away from the product lane.
            let facing = if consumer.is_some() && x + 1 == width {
                North
            } else {
                East
            };
            a.grid.place_belt_spec(&spec, x, 0, facing).ok()?;
        }
    }
    let (product, rate) = &demand.outputs[0];
    a.terminal(product, *rate, true, width, exit);
    // Give the short arms to the heavier feed. This also handles a
    // solid catalyst with two additional inputs and no fluid connection.
    let mut inputs = demand.inputs.iter().collect::<Vec<_>>();
    inputs.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (i, (key, rate)) in inputs.into_iter().enumerate() {
        let reach = 1 + i as i32;
        if h < reach {
            return None;
        }
        feed(&mut a, parts, key, *rate, reach, &rows, &taps, width)?;
    }
    a.report.fluid_ports = pipes::route(
        &mut a.grid,
        &wet,
        width,
        height,
        &demand.fluids,
        parts.ports,
        parts.options,
    )?;
    let mut c = a.finish(demand, parts.options, width, height).ok()?;
    c.blueprint.wires.extend(wires);
    c.layout.total_wires = c.blueprint.wires.len();
    Some(c)
}

pub(super) fn build(name: &str, demand: &Demand, parts: &Parts<'_>) -> Result<Candidate, String> {
    let [p, rest @ ..] = demand.nodes.as_slice() else {
        return Err("缺少回供设备".into());
    };
    if rest.len() > 1
        || !p.has_return()
        || p.fluid_inputs.len() > 1
        || p.footprint.0 < 3
        || demand.inputs.len() > 2
        || demand.outputs.len() != 1
        || demand
            .nodes
            .iter()
            .any(|n| n.is_direct_drop || n.outputs.len() != 1 || n.machine_count == 0)
        || !demand.surplus.is_empty()
    {
        return Err("回供单元需要单一净产物、至多两种补料及一种输入流体".into());
    }
    let (item, gross) = &p.outputs[0];
    let recycle = p.inputs.iter().find(|i| &i.0 == item).unwrap().1;
    let net = gross - recycle;
    if parts
        .ports
        .recipe_output_stats(&p.recipe)
        .is_some_and(|s| s.var_per_craft > 0.)
    {
        return Err("随机产物不能保证每轮保留启动物料".into());
    }
    if net <= EPS
        || demand.inputs.iter().any(|i| i.1 > parts.speed + EPS)
        || [net, gross / p.machine_count as f64, demand.outputs[0].1]
            .iter()
            .any(|&r| r > parts.speed / 2. + EPS)
        || parts.options.belt_stack_size != 1
    {
        return Err("单侧回供需要正净产出且进出速率不能超过非堆叠带容量".into());
    }
    if let [c] = rest
        && (c.has_return()
            || c.footprint.1 != p.footprint.1
            || c.footprint.1 < 2
            || !c.fluid_inputs.is_empty()
            || !c
                .inputs
                .iter()
                .any(|i| &i.0 == item && (i.1 - net).abs() <= EPS))
    {
        return Err("下游需要完整消耗回供余量且设备等高".into());
    }
    // The extra pipe column is only needed if the full face is occupied
    // by hands, or the selected fluid port cannot face the input belts.
    layout(name, demand, parts, South)
        .or_else(|| {
            (p.footprint.0 == p.footprint.1 && !p.fluid_inputs.is_empty())
                .then(|| layout(name, demand, parts, East))
                .flatten()
        })
        .ok_or_else(|| "回供单元无法同时容纳机械臂、水管与供电".into())
}

/// A capacity proof alone also passes an *unprioritized* splitter. Check
/// that every producer has exclusive access to its seed before any export.
pub(crate) fn verify(
    bp: &Blueprint,
    plan: &FactoryPlan,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    tiles: &HashMap<Tile, &BlueprintEntity>,
) -> Result<(), String> {
    let mut feedback = plan
        .branches
        .iter()
        .filter(|b| {
            !b.is_direct_drop
                && b.item_inputs
                    .iter()
                    .any(|i| b.item_outputs.iter().any(|o| o.0 == i.0))
        })
        .peekable();
    if feedback.peek().is_none() {
        return Ok(());
    }
    // Cross-connecting two sensors adds their counts and can prevent an
    // empty machine from being replenished, even with both wires intact.
    let mut links = HashMap::<u32, Vec<u32>>::new();
    for &[a, ca, b, cb] in &bp.wires {
        if ca == RED && cb == RED {
            links.entry(a).or_default().push(b);
            links.entry(b).or_default().push(a);
        }
    }
    let isolated = |a, b| links.get(&a).is_some_and(|p| p.as_slice() == [b]);
    let arms: HashMap<_, _> = bp
        .entities
        .iter()
        .filter_map(|e| {
            let reach = ports.inserter_reach(&e.name)?;
            let (x, y, _, _) = top_left(e, (1, 1));
            Some(((x, y), (e, reach)))
        })
        .collect();
    let bins: HashMap<_, _> = bp
        .entities
        .iter()
        .filter(|e| e.name == "steel-chest")
        .map(|e| {
            let (x, y, _, _) = top_left(e, (1, 1));
            ((x, y), e)
        })
        .collect();
    let mut locked = HashMap::new();
    for b in feedback {
        let spec = options.effective_belt_spec();
        let [(item, _)] = b.item_outputs.as_slice() else {
            return Err(format!("dense: ambiguous return product at {}", b.recipe));
        };
        // Fuel can be shared by burners. It is verified as a flow, not
        // as one physical seed that must remain with its own producer.
        if !b.catalyst_items.contains(item)
            && !ports
                .recipe_catalysts(&b.recipe)
                .iter()
                .any(|s| s == item.split('@').next().unwrap())
            && plan
                .cold_start_loops
                .iter()
                .flat_map(|c| &c.seeds)
                .any(|s| {
                    s.fuel && s.item == *item && s.recipe == b.recipe && s.machine == b.machine
                })
        {
            continue;
        }
        let filter = product_filter(item);
        for machine in bp
            .entities
            .iter()
            .filter(|e| e.name == b.machine && e.recipe.as_ref() == Some(&b.recipe))
        {
            let (x, y, w, h) = top_left(machine, b.footprint);
            let error = || {
                format!(
                    "dense: missing private priority return at #{}",
                    machine.entity_number
                )
            };
            let tile = |dx, dy| tiles.get(&(x + dx, y + dy)).copied().ok_or_else(error);
            let arm = |dx| {
                arms.get(&(x + dx, y - 1))
                    .map(|&(e, _)| e)
                    .ok_or_else(error)
            };
            let (drop, pickup) = (arm(0)?, arm(2)?);
            let (split, input, stop) = (tile(0, -2)?, tile(1, -2)?, tile(2, -2)?);
            if [drop, pickup].into_iter().any(|e| {
                ports.inserter_reach(&e.name) != Some(1) || e.override_stack_size != Some(1)
            }) || dir(drop) != South
                || dir(pickup) != North
                || drop.use_filters != Some(true)
                || drop.filters.as_slice() != std::slice::from_ref(&filter)
                || input.name != spec.belt_name
                || dir(input) != East
                || input.control_behavior.as_ref() != Some(&gate(item))
                || stop.control_behavior.as_ref() != Some(&reader())
                || !isolated(input.entity_number, stop.entity_number)
                || !isolated(stop.entity_number, input.entity_number)
                || split.name != spec.splitter_name
                || dir(split) != East
                || split.filter.is_some()
                || split.input_priority.as_deref() != Some("right")
                || split.output_priority.as_deref() != Some("right")
                || tile(0, -3)?.entity_number != split.entity_number
                || stop.name != spec.belt_name
                || dir(stop) != South
            {
                return Err(error());
            }
            for mx in x..x + w {
                for my in y..y + h {
                    locked.insert((mx, my), (Some(drop.entity_number), Some(machine)));
                }
            }
            locked.insert((x, y - 2), (None, None));
            locked.insert((x + 1, y - 2), (None, None));
            locked.insert((x, y - 3), (None, None));
            locked.insert((x + 2, y - 2), (Some(pickup.entity_number), None));
        }
    }
    for (pos, (e, reach)) in arms {
        let source = step(pos, dir(e), reach);
        if let Some(&(allowed, machine)) = locked.get(&source)
            && allowed != Some(e.entity_number)
            && !machine
                .zip(bins.get(&step(pos, dir(e), -reach)))
                .is_some_and(|(from, to)| {
                    crate::verify::residue_only(e, Some(from), to, plan, ports)
                })
        {
            return Err(format!(
                "dense: inserter #{} bypasses priority return",
                e.entity_number
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dense::demand::{
            extract,
            tests::{DATA, scenario},
        },
        topology::verify_item_transport,
        verify_generated,
    };
    use metatorio_core::{IdWithQuality, ItemFuelMechanic, Mechanic};
    use metatorio_runtime::{
        document::MechanicEntry,
        solve::{MechanicSolution, SolveStatus},
    };

    // The biochamber burns 500 kW of 2 MJ nutrients in addition to the
    // recipe's 30 per cycle. Use real prototype flows for both ports.
    fn eggs(producers: f64, science: bool) -> Demand {
        let (store, ports) = &*DATA;
        let mut rows = vec![("pentapod-egg", producers)];
        if science {
            rows.push(("agricultural-science-pack", producers * 0.4));
        }
        let (mut factory, mut status) = scenario("biochamber", &rows);
        let mut fuel = MechanicEntry::default();
        fuel.id.0 = 3;
        fuel.mechanic = Mechanic::ItemFuel(ItemFuelMechanic {
            item: IdWithQuality::new("nutrients", "normal"),
        });
        let SolveStatus::Solved { mechanics, .. } = &mut status else {
            unreachable!()
        };
        let amount = rows.iter().map(|r| r.1).sum::<f64>() * 0.25;
        mechanics.push(MechanicSolution {
            mechanic: fuel.id,
            amount,
            rate: amount,
            scale: 1.,
            cost: 0.,
            is_virtual: false,
        });
        factory.mechanics.push(fuel);
        extract(&factory, &status, store, ports, &Default::default()).unwrap()
    }

    fn checked(demand: &Demand, bonus: u32) -> (LayoutOptions, Candidate) {
        let (store, ports) = &*DATA;
        let mut options = LayoutOptions::default();
        options.tech_bonuses.inserter_stack_size_bonus = bonus;
        let parts = Parts {
            options: &options,
            speed: options.effective_belt_spec().items_per_sec,
            ports,
        };
        let c = build("return", demand, &parts).unwrap();
        let report = verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports);
        assert!(report.passed, "{report:?}");
        (options, c)
    }

    #[test]
    fn parallel_returns_keep_full_internal_rates_but_export_only_the_excess() {
        let d = eggs(4., false);
        let (o, c) = checked(&d, 2);
        let b = &c.plan.branches[0];
        let spec = o.effective_belt_spec();
        assert_eq!(c.layout.total_machines, 4);
        assert_eq!(c.layout.bounding_box.2, 11);
        assert_eq!(c.layout.fluid_ports.len(), 1);
        assert_eq!(c.layout.item_ports.len(), 2);
        assert!((b.item_outputs[0].1 - 4. / 3.).abs() < EPS);
        assert!((c.plan.external_items[0].1 - 17.).abs() < EPS);
        assert!((c.plan.target_outputs[0].1 - 0.8).abs() < EPS);
        assert_eq!(
            c.blueprint
                .entities
                .iter()
                .filter(|e| e.name == spec.splitter_name)
                .count(),
            4
        );
    }

    #[test]
    fn zero_hand_bonus_leaves_three_contacts_for_feed_by_turning_the_water_port() {
        let (_, c) = checked(&eggs(1., false), 0);
        assert_eq!(c.layout.bounding_box.2, 3);
        assert_eq!(
            dir(c
                .blueprint
                .entities
                .iter()
                .find(|e| e.recipe.is_some())
                .unwrap()),
            East
        );
    }

    #[test]
    fn downstream_consumes_the_excess_and_shares_the_fuel_inlet() {
        let (_, c) = checked(&eggs(4., true), 2);
        assert_eq!(c.layout.total_machines, 6);
        assert_eq!(c.layout.item_ports.len(), 3);
        assert!(
            !c.layout
                .item_ports
                .iter()
                .any(|i| i.resource == "pentapod-egg")
        );
        assert_eq!(c.plan.target_outputs[0].0, "agricultural-science-pack");
        assert!((c.plan.target_outputs[0].1 - 1.2).abs() < EPS);
    }

    #[test]
    fn a_reachable_but_unprotected_return_fails_verification() {
        let (o, mut c) = checked(&eggs(1., false), 2);
        let spec = o.effective_belt_spec();
        let split = c
            .blueprint
            .entities
            .iter_mut()
            .find(|e| e.name == spec.splitter_name)
            .unwrap();
        split.output_priority = None;
        let errors = verify_item_transport(&c.blueprint, &c.plan, &c.layout, &DATA.1, &o);
        assert!(
            errors.iter().any(|s| s.contains("priority return")),
            "{errors:?}"
        );
    }

    #[test]
    fn crossing_two_return_sensor_wires_is_detected() {
        let (o, mut c) = checked(&eggs(2., false), 2);
        let readers: Vec<_> = c
            .blueprint
            .wires
            .iter()
            .filter(|w| w[1] == RED)
            .map(|w| w[2])
            .collect();
        assert_eq!(readers.len(), 2);
        c.blueprint.wires.push([readers[0], RED, readers[1], RED]);
        let errors = verify_item_transport(&c.blueprint, &c.plan, &c.layout, &DATA.1, &o);
        assert!(
            errors.iter().any(|s| s.contains("priority return")),
            "{errors:?}"
        );
    }
}
