//! Intermittent production with local disassembly. The same circulating
//! belt carries fresh inputs, intermediate products and returns. Keep the
//! original two LP rows for physical capacity and audit; net only the pins.
use super::*;
use crate::layout::{
    MixedFeed, MixedLoop,
    sorting::{Sorter, stock_limit},
};
use crate::schema::INVENTORY_BEACON_MODULES;
use serde_json::json;

pub(super) type Pairs = BTreeMap<usize, Vec<(usize, usize)>>;

/// Eliminate the internal edges only for the purpose of partitioning the
/// rest of the factory. Both real machine rows are reinstated in cell().
pub(super) fn project(
    plan: &FactoryPlan,
    parts: &Parts<'_>,
    share: bool,
) -> Option<(Vec<BranchSpec>, Pairs)> {
    if !parts.options.pace_recovery || !parts.ports.pulse_counter {
        return None;
    }
    let mut pairs = Pairs::new();
    let mut steps = plan.branches.clone();
    for a in &plan.branches {
        let [(p, rate)] = a.item_outputs.as_slice() else {
            continue;
        };
        if a.is_direct_drop
            || a.is_spoil_buffer
            || !a.fluid_inputs.is_empty()
            || !a.fluid_outputs.is_empty()
            || !(2..=a.footprint.1 as usize).contains(&a.item_inputs.len())
            || a.footprint.0 < 2
            || !a.catalyst_items.is_empty()
            || a.exact_machines > 1. + EPS
            || plan
                .external_items
                .iter()
                .chain(&plan.target_outputs)
                .chain(&plan.overflow_items)
                .chain(&plan.terrain_demand_items)
                .any(|(k, _)| k == p)
            || plan
                .branches
                .iter()
                .filter(|b| b.item_outputs.iter().any(|(k, _)| k == p))
                .count()
                != 1
            || parts.ports.spoil_ticks(p).is_some()
        {
            continue;
        }
        let mut sinks = plan
            .branches
            .iter()
            .filter(|b| b.item_inputs.iter().any(|(k, _)| k == p));
        let Some(b) = sinks.next() else { continue };
        if sinks.next().is_some()
            || !b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || b.item_inputs.len() != 1
            || (b.item_inputs[0].1 - rate).abs() > EPS
            || b.exact_machines > 1. + EPS
            || b.item_outputs.len() < 2
            || !b.catalyst_items.is_empty()
            || parts.ports.automatic_recipe(&b.machine, p) != Some(b.recipe.as_str())
            || b.item_outputs
                .iter()
                .any(|(q, r)| !a.item_inputs.iter().any(|(k, d)| k == q && d > &(r + EPS)))
            || a.item_inputs
                .iter()
                .any(|(q, _)| parts.ports.spoil_ticks(q).is_some())
            || !fits(a, b, parts)
        {
            continue;
        }
        let net = &mut steps[a.index];
        net.item_outputs.clear();
        for (key, rate) in &mut net.item_inputs {
            *rate -= b
                .item_outputs
                .iter()
                .filter(|(k, _)| k == key)
                .map(|(_, r)| r)
                .sum::<f64>();
        }
        pairs.insert(a.index, vec![(a.index, b.index)]);
    }
    if pairs.is_empty() {
        return None;
    }
    let mut remove: BTreeSet<_> = pairs.values().map(|q| q[0].1).collect();
    if share && parts.ports.filter_count(&parts.options.inserter_name) >= 2 {
        let mut choices = Vec::new();
        for (&i, p) in &pairs {
            for (&j, q) in pairs.range((i + 1)..) {
                let (a, b) = (&plan.branches[i], &plan.branches[j]);
                let (x, y) = (&plan.branches[p[0].1], &plan.branches[q[0].1]);
                if a.footprint != b.footprint
                    || a.beacon != b.beacon
                    || a.beacon
                        .as_ref()
                        .and_then(|b| b.geometry)
                        .is_some_and(|g| g.machine_pitch != a.footprint.1)
                {
                    continue;
                }
                let net = crate::layout::mixed::demand([&steps[i], &steps[j]]);
                if net.len() > 4 {
                    continue;
                }
                let gross = crate::layout::mixed::demand([a, b]);
                let Some((overlap, back)) = furnace::combine(x, y, parts) else {
                    continue;
                };
                let p_rate = a.item_outputs[0].1 + b.item_outputs[0].1;
                let stack = f64::from(parts.options.belt_stack_size);
                if sorter(&back, parts).is_none()
                    || !(parts.ports.arm_rate_with_limit(
                        &parts.options.inserter_name,
                        parts.options.tech_bonuses,
                        Some(1),
                    ) * 0.78
                        >= p_rate)
                    || net.iter().map(|s| s.1).sum::<f64>() + stack * p_rate > parts.speed * 0.38
                    || gross.iter().map(|s| s.1).sum::<f64>() + stack * p_rate > parts.speed * 0.49
                {
                    continue;
                }
                choices.push((std::cmp::Reverse(overlap), i, j, net));
            }
        }
        choices.sort_by_key(|x| (x.0, x.1, x.2));
        let mut used = BTreeSet::new();
        for (_, i, j, net) in choices {
            if used.contains(&i) || used.contains(&j) {
                continue;
            }
            used.extend([i, j]);
            remove.insert(j);
            steps[i].item_inputs = net;
            let other = pairs.remove(&j)?;
            pairs.get_mut(&i)?.extend(other);
        }
    }
    steps.retain(|b| !remove.contains(&b.index));
    Some((steps, pairs))
}

fn sorter<'a>(b: &'a BranchSpec, parts: &'a Parts<'_>) -> Option<Sorter<'a>> {
    let mut s = Sorter::new(b, parts.ports, parts.options)?;
    if !s.resize(b, parts.ports, parts.options, 1, 0.76) {
        return None;
    }
    Some(s)
}

// A filtered pickup can use either configured short hand. Unlike
// unloading, its task is to drain the moving lane. Reserve swing time
// for the gaps between consecutive stacks of the selected ingredient.
fn pickup<'a>(parts: &Parts<'a>, item: &str, rate: f64) -> Option<(&'a str, u32)> {
    let o = parts.options;
    let stack = o.belt_stack_size.max(1);
    let max = parts.ports.hand_limit_for_item(item, None)?.min(64);
    [
        Some(o.inserter_name.as_str()),
        o.output_inserter_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|n| parts.ports.inserter_reach(n) == Some(1) && parts.ports.can_filter(n))
    .filter_map(|n| {
        let max = max.min(parts.ports.hand_capacity(n, o.tech_bonuses)?);
        let stacked = max >= stack;
        let swing = parts.ports.arm_rate_with_limit(n, o.tech_bonuses, Some(1));
        let mut choices = (1..=max)
            .filter(|q| !stacked || q % stack == 0)
            .filter(|&q| {
                parts
                    .ports
                    .stacked_arm_rate(n, o.tech_bonuses, Some(q), stack, parts.speed)
                    * 0.79
                    >= rate
            })
            .peekable();
        // Leave enough in a single pickup to tolerate one swing spent
        // waiting for the next occurrence of this particular item.
        let q = choices
            .clone()
            .find(|&q| f64::from(q) * swing >= 2. * rate)
            .or_else(|| choices.next())?;
        Some((f64::from(q) * swing < 2. * rate, n, q))
    })
    .min_by_key(|a| a.0)
    .map(|(_, n, q)| (n, q))
}

fn fits(a: &BranchSpec, b: &BranchSpec, parts: &Parts<'_>) -> bool {
    let rate = a.item_outputs[0].1;
    let feed = a.item_inputs.iter().map(|q| q.1).sum::<f64>();
    crate::layout::mixed::transfer(&a.item_outputs[0], parts.options, parts.ports).is_some()
        && rate * f64::from(parts.options.belt_stack_size) + feed <= parts.speed * 0.49
        && rate * f64::from(parts.options.belt_stack_size) + feed
            - b.item_outputs.iter().map(|r| r.1).sum::<f64>()
            <= parts.speed * 0.38
        && a.item_inputs
            .iter()
            .all(|(k, q)| pickup(parts, k, *q).is_some())
        && b.footprint.1 == 2
        && sorter(b, parts).is_some()
}

fn tower(a: &mut Assembly, b: &BranchSpec, x: i32, y: i32, count: usize) -> Result<usize> {
    let Some(t) = &b.beacon else { return Ok(0) };
    let g = t.geometry.ok_or("混带单元缺少信标几何")?;
    if g.dual_sided {
        return Err("混带单元没有双面信标走廊".into());
    }
    let (w, h) = g.beacon_size;
    let rows = g.tower_rows(b.footprint.1, count);
    for dy in &rows {
        let id = a
            .grid
            .place_rect(&t.beacon, x, y + dy, w, h, None, |e| {
                e.quality = super::super::super::quality(&t.quality);
                e.items =
                    build_module_insert_plans(&t.modules_per_beacon, INVENTORY_BEACON_MODULES);
            })
            .map_err(|e| e.to_string())?;
        a.machines.push((id, w, h));
    }
    Ok(rows.len())
}

fn height(b: &BranchSpec) -> i32 {
    b.beacon
        .as_ref()
        .and_then(|t| t.geometry)
        .and_then(|g| g.tower_rows(b.footprint.1, 1).first().copied())
        .map_or(3, |r| (-r).max(3))
}

fn filtered(e: &mut crate::schema::BlueprintEntity, key: &str, n: u32) {
    let signal = parse_item_signal(key);
    e.use_filters = Some(true);
    e.override_stack_size = Some(n);
    e.filters = vec![ItemFilter {
        index: 1,
        name: signal.name,
        quality: signal.quality,
    }];
}

pub(super) fn cell(
    data: &Extracted,
    parts: &Parts<'_>,
    block: &Block,
    pairs: &[(usize, usize)],
    links: &Links,
    nets: &BTreeMap<(String, usize), usize>,
) -> Result<Cell> {
    let fraction =
        block.branch.exact_machines / data.plan.branches[block.branch.index].exact_machines;
    let scaled = |i: usize| crate::extract::scaled_branch(&data.plan.branches[i], fraction, 1);
    let makers: Vec<_> = pairs.iter().map(|&(k, _)| scaled(k)).collect();
    let maker = &makers[0];
    let mut back = scaled(pairs[0].1);
    let double = makers.len() > 1;
    if double {
        let next = scaled(pairs[1].1);
        back = furnace::combine(&back, &next, parts)
            .ok_or("混带炉无法切换配方")?
            .1;
    }
    let inputs = crate::layout::mixed::demand(&makers);
    let mut a = empty_assembly(&data.plan);
    let mut wires = vec![];
    let mut pins = vec![];
    let spec = parts.options.effective_belt_spec();
    let arm = &parts.options.inserter_name;
    let (w, h) = maker.footprint;
    let x = maker
        .beacon
        .as_ref()
        .and_then(|t| t.geometry)
        .map_or(0, |g| g.beacon_size.0);
    let y = height(maker).max(if double { 4 } else { 3 });
    let l = x + w + 1;
    let r = l + inputs.len() as i32 + 1;
    let u = r + 2;
    let v = height(&back);
    let top = 1;
    let bottom = (y + h * makers.len() as i32 + 2).max(v + 4);
    let (bw, bh) = back.footprint;
    if parts.ports.direct_drop_tile(
        &back.machine,
        (f64::from(bw) * 0.5, f64::from(bh) * 0.5),
        West,
    ) != Some((-1, 1))
    {
        return Err("混带回料口朝向不符".into());
    }
    let towers = tower(&mut a, maker, 0, y, makers.len())?;
    for (i, b) in makers.iter().enumerate() {
        let v = y + i as i32 * h;
        machine(&mut a, b, parts, x, v, North)?;
        record(&mut a, b, x, v, v + h - 1);
    }
    a.report.branch_layouts[0].beacon_count = towers;
    a.report.total_beacons += towers;
    let towers = tower(&mut a, &back, u + bw, v, 1)?;
    machine(&mut a, &back, parts, u, v, West)?;
    record(&mut a, &back, u, v, v + bh - 1);
    a.report.branch_layouts[makers.len()].beacon_count = towers;
    a.report.total_beacons += towers;
    // Count every occupied tile exactly once. Entire-belt readers stop
    // at the side-loads, which would hide part of this loop.
    let mut ring = BTreeMap::new();
    let mut tiles = vec![];
    // A second maker increases the load on the outer lane. Extend
    // the return bend under the buffer, landing its stacks on the
    // inner lane without crossing the common feeds.
    let inside = double
        || inputs.iter().map(|v| v.1).sum::<f64>()
            + maker.item_outputs[0].1 * f64::from(parts.options.belt_stack_size)
            > parts.speed * 0.36;
    let right = r + if inside { 2 } else { 0 };
    let bend = v + 3;
    let path = (l..r)
        .map(|x| (x, top, if x == l { South } else { West }))
        .chain((top..=bend).map(|y| (r, y, if y == top { West } else { North })))
        .chain((r + 1..=right).map(|x| (x, bend, West)))
        .chain((bend + 1..bottom).map(|y| (right, y, North)))
        .chain(
            (l + 1..=right)
                .rev()
                .map(|x| (x, bottom, if x == right { North } else { East })),
        )
        .chain(
            (top + 1..=bottom)
                .rev()
                .map(|y| (l, y, if y == bottom { East } else { South })),
        );
    for (px, py, d) in path {
        let id = a
            .grid
            .place_rect(&spec.belt_name, px, py, 1, 1, Some(d), |e| {
                e.control_behavior = Some(crate::layout::mixed::sensor());
            })
            .map_err(|e| e.to_string())?;
        if let Some(&last) = tiles.last() {
            wires.push([last, 1, id, 1]);
        }
        tiles.push(id);
        ring.insert((px, py), id);
    }
    let mut feeds = Vec::new();
    for (j, (item, rate)) in inputs.iter().enumerate() {
        let px = l + 1 + j as i32;
        let limit = crate::layout::mixed::limit(*rate, parts.options, tiles.len(), false);
        let gate = a
            .grid
            .place_rect(&spec.belt_name, px, 0, 1, 1, Some(South), |e| {
                e.control_behavior = Some(crate::layout::mixed::gate(item, limit, false));
            })
            .map_err(|e| e.to_string())?;
        wires.push([gate, 1, ring[&(px, top)], 1]);
        let net = *nets
            .get(&links.track(item, block.lane(item)))
            .ok_or("混带缺少外部端口")?;
        let (_, amount) = block
            .branch
            .item_inputs
            .iter()
            .find(|(k, _)| k == item)
            .ok_or("混带进料缺少净流量")?;
        pins.push(Pin {
            branch: makers
                .iter()
                .position(|a| a.item_inputs.iter().any(|(k, _)| k == item))
                .ok_or("混带缺少原料消耗者")?,
            net,
            face: North,
            offset: px,
            out: false,
            rate: *amount,
        });
        feeds.push(MixedFeed {
            item: item.clone(),
            gate,
            limit,
        });
    }
    let mut releases = Vec::new();
    for (i, producer) in makers.iter().enumerate() {
        let pos = y + i as i32 * h;
        for (j, (key, rate)) in producer.item_inputs.iter().enumerate() {
            let (pick, hand) = pickup(parts, key, *rate).ok_or("混带进料机械臂不足")?;
            a.grid
                .place_rect(pick, l - 1, pos + j as i32, 1, 1, Some(East), |e| {
                    filtered(e, key, hand)
                })
                .map_err(|e| e.to_string())?;
        }
        let product = &producer.item_outputs[0];
        let px = l - 3;
        let (arm_y, py, dir) = if i == 0 && double {
            (pos - 1, pos - 2, South)
        } else {
            (pos + h, pos + h + 1, North)
        };
        let batch = crate::layout::mixed::transfer(product, parts.options, parts.ports)
            .ok_or("混带中间产物交接超载")?;
        let cap =
            crate::layout::mixed::limit(product.1, parts.options, tiles.len(), true).max(batch);
        let hand = a
            .grid
            .place_rect(arm, px, arm_y, 1, 1, Some(dir), |e| {
                filtered(e, &product.0, batch);
                e.control_behavior = Some(crate::layout::mixed::gate(&product.0, cap, true));
            })
            .map_err(|e| e.to_string())?;
        wires.push([hand, 1, ring[&(l, arm_y)], 1]);
        run(&mut a.grid, &spec, (px, py), l - 1, East)?;
        let gate = a
            .grid
            .entity_at(l - 2, py)
            .ok_or("混带缺少出料带")?
            .entity_number;
        releases.push(crate::layout::MixedMaker {
            branch: i,
            release: MixedFeed {
                item: product.0.clone(),
                limit: cap,
                gate: hand,
            },
            product_belt: gate,
        });
    }
    let sensor = MixedLoop {
        makers: releases,
        receiver: makers.len(),
        tiles,
        feeds,
    };
    a.report.mixed_loops.push(sensor);
    let s = sorter(&back, parts).ok_or("回料机械臂不足")?;
    let (chest, stop) = s.buffer.ok_or("回料缺少箱子")?;
    let bin = a
        .grid
        .place_rect(chest, r + 1, v + 1, 1, 1, None, |_| {})
        .map_err(|e| e.to_string())?;
    let batch = if double {
        1
    } else {
        crate::layout::mixed::transfer(&maker.item_outputs[0], parts.options, parts.ports)
            .ok_or("混带接收超载")?
    };
    let pickup = a
        .grid
        .place_rect(arm, r + 1, v, 1, 1, Some(West), |e| {
            e.use_filters = Some(true);
            e.override_stack_size = Some(batch);
            e.filters = makers
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let signal = parse_item_signal(&a.item_outputs[0].0);
                    ItemFilter {
                        index: i as u32 + 1,
                        name: signal.name,
                        quality: signal.quality,
                    }
                })
                .collect();
            e.control_behavior = Some(stock_limit(stop));
        })
        .map_err(|e| e.to_string())?;
    let send = a
        .grid
        .place_rect(s.arm, r + 1, v + 2, 1, 1, Some(North), |e| {
            e.use_filters = Some(true);
            e.override_stack_size = Some(s.hand);
            e.control_behavior = Some(json!({"circuit_set_filters":true}));
        })
        .map_err(|e| e.to_string())?;
    let bias = a
        .grid
        .place_rect("constant-combinator", r + 2, v + 2, 1, 1, None, |e| {
            e.control_behavior = Some(s.selector(0));
        })
        .map_err(|e| e.to_string())?;
    wires.extend([[pickup, 1, bin, 1], [send, 1, bin, 1], [send, 2, bias, 2]]);
    if !inside {
        belt(&mut a.grid, &spec, r + 1, v + 3, West)?;
    }
    let (left, first, right, last) = a.grid.occupied_bounds().ok_or("混带单元为空")?;
    if first != 0 || left != 0 {
        return Err("混带单元越界".into());
    }
    Ok(Cell {
        sources: makers.iter().map(|a| a.index).chain([back.index]).collect(),
        a,
        wires,
        pins,
        origin: (0, 0),
        size: (right + 1, last + 1),
        wet: false,
        margin: 0,
    })
}
