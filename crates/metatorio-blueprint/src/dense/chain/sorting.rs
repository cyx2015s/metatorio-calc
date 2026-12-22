//! Banked direct-output machines. A plain chute can produce partial
//! stacks. Charge it one layer unless a real inventory-controlled hand
//! stands between the outlet and the collector.
use super::*;
use crate::layout::sorting::{Sorter, stock_limit};
use crate::schema::INVENTORY_BEACON_MODULES;
use serde_json::json;
pub(super) mod through;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Discharge {
    #[default]
    Full,
    Compact,
    Short,
}

fn stride(b: &BranchSpec, buffered: bool, hands: usize) -> Option<i32> {
    let height = b.footprint.1;
    let free = match (buffered, hands) {
        (true, 2) => (height + 1).max(3),
        (true, 3..) => height.max(6),
        _ => height.max(2),
    };
    let Some(g) = b.beacon.as_ref().and_then(|t| t.geometry) else {
        return Some(free);
    };
    if g.machine_pitch <= 0 || g.beacon_pitch <= 0 {
        return None;
    }
    let extra = (free - g.machine_pitch).max(0) as u32;
    let steps = extra.div_ceil(g.beacon_pitch as u32);
    g.machine_pitch
        .checked_add((steps as i32).checked_mul(g.beacon_pitch)?)
}

/// A heavily loaded belt can be shared by several lightly loaded
/// receivers. Compare the real axial spans before adding a receiver.
/// Advancing by a whole beacon pitch keeps the phase and the exposure.
pub(super) fn shorter<'a>(
    b: &'a BranchSpec,
    s: &Sorter<'a>,
    parts: &Parts<'_>,
    side: bool,
) -> Option<(Sorter<'a>, usize)> {
    if b.machine_count == 0 || !b.furnace_modes.is_empty() {
        return None;
    }
    let span = |hands: usize, n: usize| Some(i64::from(stride(b, true, hands)?) * (n as i64 - 1));
    let old = span(s.loads.len(), b.machine_count)?;
    (1..=if side { 2 } else { 1 })
        .filter_map(|hands| {
            // The final transport audit is independent of this allowance.
            // Keep ten percent spare stroke time for multiplexed stock.
            let (reduced, required) = s.reduced(b, parts.ports, parts.options, hands, 0.90)?;
            let n = required.max(b.machine_count);
            (n <= 1024 && (n == b.machine_count || span(hands, n)? < old)).then_some((reduced, n))
        })
        .min_by_key(|(s, n)| (*n, s.loads.len()))
}

pub(super) fn return_rate(b: &BranchSpec) -> Option<f64> {
    let ([(item, input)], [(returned, output)]) =
        (b.item_inputs.as_slice(), b.item_outputs.as_slice())
    else {
        return None;
    };
    (b.is_direct_drop
        && item == returned
        && *output > EPS
        && *input > *output + EPS
        && b.fluid_inputs.is_empty()
        && b.fluid_outputs.is_empty())
    .then_some(*output)
}

pub(super) fn partition(
    b: &BranchSpec,
    parts: &Parts<'_>,
    fraction: f64,
    minimum: usize,
) -> Result<(usize, usize)> {
    let sorter = Sorter::new(b, parts.ports, parts.options);
    let pitch = b
        .footprint
        .1
        .max(if sorter.as_ref().is_some_and(|s| s.buffer.is_some()) {
            6
        } else {
            2
        });
    capacity(
        b,
        parts,
        fraction,
        minimum,
        sorter.as_ref(),
        (36 / pitch).max(1) as usize,
    )
}

fn capacity(
    b: &BranchSpec,
    parts: &Parts<'_>,
    fraction: f64,
    minimum: usize,
    sorter: Option<&Sorter<'_>>,
    rows: usize,
) -> Result<(usize, usize)> {
    let (key, input) = match b.item_inputs.as_slice() {
        [one] => one,
        [one, _] if b.furnace_modes.len() == 2 => one,
        _ => return Err(format!("{} 直排需要一条原料带", b.recipe)),
    };
    if b.item_outputs.is_empty() || !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty() {
        return Err(format!("{} 缺少独立出料面", b.recipe));
    }
    let o = parts.options;
    let out = b.item_outputs.iter().map(|v| v.1).sum::<f64>();
    // Keep the reserve already allocated for random product yields
    // while splitting the solved work, even for fully stacked inputs.
    let mut n = minimum.max((b.machine_count as f64 * fraction - EPS).ceil() as usize);
    if let Some(s) = sorter {
        let cap = parts.ports.stacked_arm_rate(
            s.arm,
            o.tech_bonuses,
            Some(s.hand),
            o.belt_stack_size,
            parts.speed,
        ) * towers::ARM_DUTY;
        if !cap.is_finite() || cap <= 0. {
            return Err("缺少堆叠机械臂".into());
        }
        for load in &s.loads {
            n = n.max(((load * fraction - EPS) / cap).ceil() as usize);
        }
    } else if o.belt_stack_size > 1 {
        return Err(format!("{} 缺少可控的满手堆叠出口", b.recipe));
    }
    let height = b.footprint.1;
    let n = (n..=1024)
        .find(|&n| {
            towers::arms(parts, false, key, input * fraction / n as f64)
                .is_some_and(|(_, m)| m <= height)
        })
        .ok_or("直排设备进料面不足")?;
    // The straight arm fills the far lane. The other two arms feed
    // the near lane via side loads. Cost the busier side at its actual
    // share, not half of the recipe's total production.
    let peak = sorter.map_or(out, peak_lane);
    let pieces = n
        .div_ceil(rows)
        .max(((peak * fraction - EPS) / (0.49 * parts.speed)).ceil() as usize);
    if pieces > super::super::MAX_BANKS {
        return Err(format!("{} 需要 {pieces} 条混合收集带", b.recipe));
    }
    Ok((n, pieces))
}

fn both_lanes(s: &Sorter<'_>) -> bool {
    s.buffer.is_some() && s.loads.len() > 1
}

fn peak_lane(s: &Sorter<'_>) -> f64 {
    let total = s.loads.iter().sum::<f64>();
    if both_lanes(s) {
        s.loads[0].max(total - s.loads[0])
    } else {
        total
    }
}

fn hands(
    a: &mut Assembly,
    links: &mut Links,
    s: &Sorter<'_>,
    spec: &BeltSpec,
    stock: u32,
    compact: bool,
    dy: i32,
    x: i32,
    y: i32,
) -> Result<()> {
    for i in 0..s.loads.len() {
        // For a buffered split, place the collector directly under
        // the east arm. The upper and lower arms keep their short
        // feeder belts. Move the third filter bias across the collector.
        let (ax, ay, dir, bx, by) = if s.buffer.is_none() {
            (x, y, West, x, y + 1)
        } else {
            let (sx, sy, dir, bx, by) = match i {
                0 => (x + 1, y, West, x + 1, y - 1),
                1 if compact => (x, y - 1, South, x - 1, if dy == 0 { y - 1 } else { y + 1 }),
                1 => (x, y - 1, South, x + 1, y + 1),
                _ => (x, y + 1, North, x + 3, y + 1),
            };
            let row = 2 * sy - y;
            let collector = x + 3 - i32::from(both_lanes(s) || compact);
            for col in (2 * sx - x)..collector {
                belt(&mut a.grid, spec, col, row, East)?;
            }
            (sx, sy, dir, bx, by)
        };
        controlled_hand(a, links, s, i, stock, (ax, ay, dir), (bx, by))?;
    }
    Ok(())
}
fn controlled_hand(
    a: &mut Assembly,
    links: &mut Links,
    s: &Sorter<'_>,
    i: usize,
    stock: u32,
    (ax, ay, dir): (i32, i32, Direction),
    (bx, by): (i32, i32),
) -> Result<()> {
    let hand = a
        .grid
        .place_rect(s.arm, ax, ay, 1, 1, Some(dir), |e| {
            e.use_filters = Some(true);
            e.override_stack_size = Some(s.hand);
            e.control_behavior = Some(json!({"circuit_set_filters":true}));
        })
        .map_err(|e| e.to_string())?;
    let bias = a
        .grid
        .place_rect("constant-combinator", bx, by, 1, 1, None, |e| {
            e.control_behavior = Some(s.selector(i));
        })
        .map_err(|e| e.to_string())?;
    links
        .wires
        .extend([[hand, 1, stock, 1], [hand, 2, bias, 2]]);
    Ok(())
}

/// Split a signal from a northbound mixture and side-load a collector
/// at y. Adjacent one-tile levels alternate sign. At the last product
/// there is nothing left to filter, so a turn replaces the splitter.
/// Return the exact landing column, which must remain above ground.
pub(super) fn tap(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    (x, y): (i32, i32),
    sign: i32,
    pitch: i32,
    filter: Option<&str>,
) -> Result<i32> {
    debug_assert!(matches!(sign, -1 | 1) && matches!(pitch, 1 | 2));
    let dir = if sign > 0 { East } else { West };
    if filter.is_some() {
        splitter(
            grid,
            spec,
            x + sign.min(0),
            y + 2,
            North,
            Some(if sign > 0 { "right" } else { "left" }),
            filter,
        )?;
        if pitch == 2 {
            belt(grid, spec, x, y + 1, North)?;
        }
    } else {
        belt(grid, spec, x, y + 2, dir)?;
        belt(grid, spec, x + sign, y + 2, North)?;
    }
    let col = x + 3 * sign;
    belt(grid, spec, x + sign, y + 1, dir)?;
    belt(grid, spec, x + 2 * sign, y + 1, dir)?;
    belt(grid, spec, col, y + 1, North)?;
    Ok(col)
}

fn outlet(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    links: &mut Links,
    block: &Block,
    x: i32,
    bottom: i32,
) -> Result<()> {
    run(grid, spec, (x, 0), bottom, North)?;
    for (key, _) in &block.branch.item_outputs {
        let channel = links.track(key, block.lane(key));
        links
            .edges
            .get_mut(&channel)
            .ok_or("分拣机缺少物料出口")?
            .track = Track::Pin(x);
    }
    Ok(())
}

pub(super) fn place(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    start: i32,
    level: i32,
) -> Result<(i32, i32)> {
    let b = &block.branch;
    let spec = parts.options.effective_belt_spec();
    let (w, h) = b.footprint;
    let center = (f64::from(w) / 2., f64::from(h) / 2.);
    let (_, dy) = parts
        .ports
        .direct_drop_tile(&b.machine, center, East)
        .filter(|&(col, row)| col == w && (0..h).contains(&row))
        .ok_or("直排设备出口没有对齐东侧")?;
    let dy = if links.reflected { h - 1 - dy } else { dy };
    let paired = !b.furnace_modes.is_empty();
    let (input, rate) = match b.item_inputs.as_slice() {
        [one] if !paired => one,
        [one, _] if paired && h >= 2 => one,
        _ => return Err("直排机器缺少独立进料端".into()),
    };
    let pins = matches!(
        links.edges[&links.track(input, block.lane(input))].track,
        Track::Pin(_)
    );
    let mut sorter = Sorter::new(b, parts.ports, parts.options);
    let mut compact = false;
    let mut n = b.machine_count;
    let short = pins && b.item_outputs.len() >= 4 && links.discharge == Discharge::Short;
    if pins
        && b.item_outputs.len() >= 4
        && let Some(s) = sorter.as_mut()
    {
        let side = dy == 0 || dy == h - 1;
        if short && let Some((smaller, receivers)) = shorter(b, s, parts, side) {
            *s = smaller;
            n = receivers;
            compact = true;
        } else if links.discharge == Discharge::Compact {
            compact = s.resize(b, parts.ports, parts.options, 1, 0.84)
                || side && s.resize(b, parts.ports, parts.options, 2, 0.84);
        }
    }
    // Only the installed count changes. Exact machines, per-material
    // rates, module loadout and assigned channels stay on the LP branch.
    let mut adjusted;
    let b = if n != b.machine_count {
        adjusted = b.clone();
        adjusted.machine_count = n;
        &adjusted
    } else {
        b
    };
    let (pickup, count) = if paired {
        (parts.options.inserter_name.as_str(), 2)
    } else {
        towers::arms(parts, false, input, rate / n as f64)
            .filter(|(_, c)| *c <= h)
            .ok_or("直排设备进料臂不足")?
    };
    let buffer = sorter.as_ref().and_then(|s| s.buffer);
    let pitch = stride(
        b,
        buffer.is_some(),
        if compact {
            sorter.as_ref().map_or(0, |s| s.loads.len())
        } else {
            3
        },
    )
    .ok_or("直排设备信标节距无效")?;
    let mut x = start + 2;
    let mut top = if compact { level + 1 } else { level + 3 };
    if paired {
        top += 2;
    }
    let mut extent = top;
    let mut towers = 0;
    if let Some(t) = &b.beacon {
        let mut g = t.geometry.ok_or("缺少直排设备的信标几何")?;
        if g.dual_sided || g.radius < 3 || g.beacon_pitch <= 0 || g.machine_pitch <= 0 {
            return Err("直排设备缺少独立信标面".into());
        }
        g.machine_pitch = pitch;
        let rows = g.tower_rows(h, n);
        let (tw, th) = g.beacon_size;
        x += tw;
        let overhang = -rows.first().copied().unwrap_or(0).min(0);
        // The first beacon can already reserve the headroom needed
        // by the north-facing hand. Avoid paying for this space twice.
        if short && !paired && overhang + dy >= 2 {
            top = level;
        }
        top += overhang;
        for r in rows {
            let id = a
                .grid
                .place_rect(&t.beacon, start, top + r, tw, th, None, |e| {
                    e.quality = super::super::quality(&t.quality);
                    e.items =
                        build_module_insert_plans(&t.modules_per_beacon, INVENTORY_BEACON_MODULES);
                })
                .map_err(|e| e.to_string())?;
            extent = extent.max(top + r + th - 1);
            a.machines.push((id, tw, th));
            towers += 1;
        }
    }
    let chute = x + w;
    let dual = sorter.as_ref().is_some_and(both_lanes);
    let col = chute
        + if buffer.is_some() {
            3 - i32::from(dual || compact)
        } else {
            i32::from(sorter.is_some())
        };
    let bottom = top + pitch * (n as i32 - 1) + h - 1;
    for j in 0..n as i32 {
        let y = top + j * pitch;
        machine(a, b, parts, x, y, East)?;
        let stock = if let Some((name, _)) = buffer {
            a.grid
                .place_rect(name, chute, y + dy, 1, 1, None, |_| {})
                .map_err(|e| e.to_string())?
        } else {
            let entity = a.grid.entities.last_mut().ok_or("缺少直排设备")?;
            if sorter.is_some() {
                entity.control_behavior = Some(json!({"read_contents":true}));
            }
            entity.entity_number
        };
        for k in 0..count {
            let choice = if paired {
                let (key, r) = &b.item_inputs[k as usize];
                let hand =
                    cells::furnace::hand(parts, key, *r / n as f64).ok_or("混合炉组进料臂不足")?;
                Some((parse_item_signal(key), hand))
            } else {
                None
            };
            let id = a
                .grid
                .place_rect(pickup, x - 1, y + k, 1, 1, Some(West), |e| {
                    if let Some((item, hand)) = choice {
                        e.use_filters = Some(true);
                        e.override_stack_size = Some(hand);
                        e.filters = vec![ItemFilter {
                            index: 1,
                            name: item.name,
                            quality: item.quality,
                        }];
                    }
                    if let Some((_, stop)) = buffer {
                        e.control_behavior = Some(stock_limit(stop));
                    }
                })
                .map_err(|e| e.to_string())?;
            if buffer.is_some() {
                links.wires.push([id, 1, stock, 1]);
            }
        }
        if let Some(s) = &sorter {
            hands(a, links, s, &spec, stock, compact, dy, chute, y + dy)?;
        }
    }
    let feed = bottom - h + 1 + dy + if buffer.is_some() && !compact { 3 } else { 0 };
    if pins && return_rate(b).is_some() {
        let u = x - 2;
        if top < 4 || rate > &(parts.speed + EPS) {
            return Err("返料列需独立入口".into());
        }
        // Return on the near side, where the feeding hands collect
        // first. The other side remains available to the net supply.
        links.get(input, block.lane(input)).track = Track::Pin(u - 1);
        run(&mut a.grid, &spec, (u - 1, 0), 1, South)?;
        belt(&mut a.grid, &spec, u - 1, 2, East)?;
        belt(&mut a.grid, &spec, u, 2, South)?;
        run(&mut a.grid, &spec, (col, 3), feed, North)?;
        run(&mut a.grid, &spec, (u + 1, 2), col, West)?;
        run(&mut a.grid, &spec, (u, 3), bottom, South)?;
    } else {
        if paired {
            if !pins {
                return Err("混合炉需要独立给料口".into());
            }
            let mid = x - 2;
            for ((key, _), (dx, d)) in b.item_inputs.iter().zip([(-1, East), (1, West)]) {
                links.get(key, block.lane(key)).track = Track::Pin(mid + dx);
                belt(&mut a.grid, &spec, mid + dx, 0, South)?;
                belt(&mut a.grid, &spec, mid + dx, 1, d)?;
            }
            run(&mut a.grid, &spec, (mid, 1), bottom, South)?;
        } else {
            links.supply(a, &spec, block, input, x - 2, bottom)?;
        }
        if pins {
            outlet(&mut a.grid, &spec, links, block, col, feed)?;
        } else {
            collect_by(&mut a.grid, &spec, links, (col, feed), b, dual, |key| {
                block.lane(key)
            })?;
        }
    }
    record(a, b, x, top, bottom);
    a.report.total_beacons += towers;
    a.report.branch_layouts.last_mut().unwrap().beacon_count = towers;
    Ok((
        col + 5,
        extent
            .max(bottom)
            .max(feed + i32::from(sorter.is_some() && buffer.is_none())),
    ))
}

pub(super) fn search(
    base: &FactoryPlan,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) -> bool {
    if !base.branches.iter().any(|b| b.is_direct_drop)
        || (parts.options.belt_stack_size <= 1
            && !base
                .external_items
                .iter()
                .any(|(_, r)| *r > 16. * parts.speed))
    {
        return false;
    }
    let Ok(steps) = ordered_rows(base, parts) else {
        return false;
    };
    let mut seen = BTreeSet::new();
    for paired in [true, false] {
        let mut s = match banks::split(base, &steps, parts, paired) {
            Ok(v) => v,
            Err(reason) => {
                consider(Err(reason));
                continue;
            }
        };
        if !seen.insert(s.0.len()) {
            continue;
        }
        s.1.tight = false;
        // A group of successive drops can be sorted before any of
        // the fluid producers when its external inputs are known.
        if s.0.iter().filter(|b| b.branch.is_direct_drop).all(|b| {
            b.branch.item_inputs.iter().all(|(k, _)| {
                base.branches
                    .iter()
                    .filter(|c| c.item_outputs.iter().any(|(key, _)| key == k))
                    .all(|c| c.is_direct_drop)
            })
        }) {
            s.0.sort_by_key(|b| !b.branch.is_direct_drop);
        }
        // Prefer stable cuts on the material axis. Reordering independent
        // recovery machines can cause an early drain to win every merge.
        // For high-flow pipes spanning a segment, keep a second order
        // that groups consumers around fluid producers.
        let mut sites = BTreeMap::<&str, (usize, usize, f64)>::new();
        for (i, b) in s.0.iter().enumerate() {
            for (k, r) in b.branch.fluid_inputs.iter().chain(&b.branch.fluid_outputs) {
                let run = sites.entry(k).or_insert((i, i, 0.));
                run.1 = i;
                run.2 += r;
            }
        }
        let cross_segment = sites.values().any(|(first, last, flow)| {
            *flow > 2. * parts.ports.pump_capacity()
                && (last - first) * 16 > parts.ports.pipeline_extent().max(0) as usize
        });
        if cross_segment {
            banks::localize_fluids(&mut s.0, &s.1, true, parts, 16);
        }
        towers::pair(&mut s.0);
        for e in s.1.edges.values_mut() {
            e.near = e.imports > 0.;
        }
        if s.0.len() >= 12 {
            let before = bound.get();
            let mut folded = s.clone();
            folded.1.contour = Some(banks::TrackOrder::Height);
            folded.1.service = Some(Service::Paired);
            let reach = parts.options.wire_reach().floor().clamp(4., 64.) as i32;
            // Allow a pole gap or a whole service interval beside the
            // opposite bank. Keep a one-sided layout for tall collectors.
            let extra = 2 * parts.options.pole_size().1;
            let interval = Service::Paired.interval(parts);
            let mut rooms = vec![reach + extra, reach + interval, 2 * reach];
            if s.0.len() < 24 {
                rooms.push((reach - extra).max(1));
                rooms.push(reach);
            }
            rooms.sort_unstable();
            rooms.dedup();
            for room in rooms.into_iter().chain([0]) {
                folded.1.opposite = room;
                consider(layout(base, parts, 0, minimum, true, None, &folded));
            }
            if bound.get() < before {
                return true;
            }
        }
        for service in [Some(Service::Paired), Some(Service::Separate), None] {
            s.1.service = service;
            for pad in [1, 3] {
                let before = bound.get();
                consider(layout(base, parts, pad, minimum, true, None, &s));
                if bound.get() < before {
                    return true;
                }
            }
        }
    }
    true
}
