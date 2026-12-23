//! Finite tower strips for rate-partitioned banks. A pair of ingredients
//! uses opposite lanes. A third can reach a short hand through a one-tile
//! gap in the paired belt: the two adjacent underground mouths remain
//! valid pickup sites for the first pair. No shared material leaves the
//! footprint to be returned through a second external interface.
use super::*;
use crate::schema::INVENTORY_BEACON_MODULES;
mod borrowed;
pub(super) mod inset;
pub(super) use borrowed::borrow;

pub(super) const ARM_DUTY: f64 = 0.94;

// A fully occupied face relies on power from the two ends.
fn needs_gap(parts: &Parts<'_>, count: usize, height: i32) -> bool {
    let reach = parts.options.supply_distance().floor().max(0.) as usize;
    count * height as usize > 2 * reach
}

pub(super) fn arms<'a>(
    parts: &Parts<'a>,
    output: bool,
    item: &str,
    load: f64,
) -> Option<(&'a str, i32)> {
    let o = parts.options;
    let hand = parts.ports.hand_limit_for_item(item, None);
    let choice = |name: &'a str| -> Option<(&'a str, i32)> {
        if parts.ports.inserter_reach(name) != Some(1)
            || output
                && !hand.is_some_and(|n| n < o.belt_stack_size)
                && parts.ports.arm_delivery_stack(name, o.tech_bonuses, hand) < o.belt_stack_size
        {
            return None;
        }
        let cap = parts.ports.stacked_arm_rate(
            name,
            o.tech_bonuses,
            hand,
            o.belt_stack_size,
            parts.speed,
        );
        (cap > 0.).then_some((
            name,
            ((load - EPS) / (cap * ARM_DUTY)).ceil().max(1.) as i32,
        ))
    };
    // Prefer the configured pickup for small batches. The fastest
    // stacking hand may also be the only way to fit a busy input.
    [
        Some(o.inserter_name.as_str()),
        o.output_inserter_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(choice)
    .min_by_key(|(_, n)| *n)
}

/// At a nearly full discharge a hand can put down a batch only as
/// empty positions arrive. Estimate their pitch by subtracting every
/// other hand's share. Stacked arms already budget a different pitch.
/// This may use an idle slot but never requires another machine.
fn contested(parts: &Parts<'_>, name: &str, item: &str, total: f64, per_hand: f64) -> bool {
    let lane = 0.5 * parts.speed;
    if parts.options.belt_stack_size > 1 || total <= lane * ARM_DUTY {
        return false;
    }
    let openings = (lane - total + per_hand).max(EPS);
    let limit = parts.ports.hand_limit_for_item(item, None);
    // moving_lane_rate takes a full (two-sided) belt rate.
    parts
        .ports
        .moving_lane_rate(name, parts.options.tech_bonuses, limit, 2. * openings)
        .is_some_and(|cap| cap * ARM_DUTY + EPS < per_hand)
}

// Keep the same discharge budget in strip construction and while
// selecting a phase that leaves each hand a reachable belt tile.
fn unload<'a>(
    parts: &Parts<'a>,
    b: &BranchSpec,
    key: &str,
    total: f64,
    first: bool,
) -> Option<(&'a str, i32)> {
    let n = b.machine_count;
    let rate = total / n as f64;
    let (name, count) = arms(parts, true, key, rate)?;
    // The discharge travels north. Only the last hand to join the
    // belt has to interleave with all the receivers downstream.
    let extra = first
        && n > 1
        && count < b.footprint.1
        && contested(parts, name, key, total, rate / f64::from(count));
    Some((name, count + i32::from(extra)))
}

/// The fourth ingredient can occupy the free lane at the third
/// ingredient's pickup. Keep the same swing reserve as a single input.
pub(super) fn shared_arm<'a>(parts: &Parts<'a>, b: &BranchSpec, share: f64) -> Option<&'a str> {
    let [_, _, (a, ra), (b, rb)] = b.item_inputs.as_slice() else {
        return None;
    };
    let o = parts.options;
    [
        Some(o.inserter_name.as_str()),
        o.output_inserter_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|name| parts.can_share(name, [(a, ra * share), (b, rb * share)], ARM_DUTY))
}

/// A nominal fraction of an accelerated machine can exceed every arm
/// on its available face. Add whole receivers before distributing rates.
pub(super) fn installed(
    b: &BranchSpec,
    parts: &Parts<'_>,
    fraction: f64,
    minimum: usize,
) -> Result<usize> {
    let Some(bc) = &b.beacon else {
        return Ok(minimum);
    };
    let g = bc.geometry.ok_or("缺少信标几何")?;
    let h = b.footprint.1;
    if g.radius < 3
        || h < 3
        || g.machine_pitch < h
        || g.count != bc.count_per_machine
        || b.is_direct_drop
        || b.item_outputs.len() > 1
        || b.item_inputs.len() > 4
        || g.dual_sided && b.item_inputs.len() > 2
    {
        return Err(format!("{} 暂无可用的带塔供料面", b.recipe));
    }
    for n in minimum..=256 {
        let mut main = 0;
        let mut valid = true;
        for (i, (k, r)) in b.item_inputs.iter().enumerate() {
            let (_, count) =
                arms(parts, false, k, *r * fraction / n as f64).ok_or("信标机组缺少进料臂")?;
            if i < 2 {
                main += count;
            } else if count > 1 {
                valid = false;
            }
        }
        let limit = h - i32::from(
            b.item_inputs.len() >= 3
                || (needs_gap(parts, n, h) && g.machine_pitch == h && g.dual_sided),
        );
        if !valid || main > limit {
            continue;
        }
        if let Some((item, r)) = b.item_outputs.first() {
            let (_, count) =
                arms(parts, true, item, *r * fraction / n as f64).ok_or("信标机组缺少卸料臂")?;
            if count > h - i32::from(needs_gap(parts, n, h) && g.machine_pitch == h) {
                continue;
            }
        }
        return Ok(n);
    }
    Err(format!("{} 的机械臂运量不足", b.recipe))
}

pub(super) fn intake(
    grid: &mut GridBuilder,
    parts: &Parts<'_>,
    b: &BranchSpec,
    k: usize,
    at: (i32, i32),
    d: Direction,
) -> Result<i32> {
    let (item, rate) = &b.item_inputs[k];
    pickup(
        grid,
        parts,
        item,
        *rate / b.machine_count as f64,
        at,
        d,
        k < 2 && b.item_inputs.len() >= 2,
    )
}

pub(super) fn pickup(
    grid: &mut GridBuilder,
    parts: &Parts<'_>,
    item: &str,
    rate: f64,
    at: (i32, i32),
    d: Direction,
    paired: bool,
) -> Result<i32> {
    let (name, count) = arms(parts, false, item, rate).ok_or("缺少进料臂")?;
    if paired && !parts.ports.can_filter(name) {
        return Err("混带需要可筛选的进料臂".into());
    }
    for v in 0..count {
        grid.place_rect(name, at.0, at.1 + v, 1, 1, Some(d), |e| {
            if paired {
                let signal = parse_item_signal(item);
                e.use_filters = Some(true);
                e.filters = vec![ItemFilter {
                    index: 1,
                    name: signal.name,
                    quality: signal.quality,
                }];
            }
        })
        .map_err(|e| e.to_string())?;
    }
    Ok(count)
}

// Sharing is safe only for identical hardware and aligned rows. The
// final receiver audit also counts towers placed by adjacent operations.
fn previous(a: &Assembly, links: &Links) -> Option<usize> {
    (0..a.plan.branches.len())
        .rev()
        .find(|i| links.contacts.north.contains(i) == links.reflected)
}

fn shares_edge(a: &Assembly, links: &Links, block: &Block, start: i32, level: i32) -> bool {
    let Some(b) = &block.branch.beacon else {
        return false;
    };
    let Some(g) = b.geometry else {
        return false;
    };
    let Some(i) = previous(a, links) else {
        return false;
    };
    let Some(previous) = a.plan.branches[i].beacon.as_ref() else {
        return false;
    };
    block.branch.item_inputs.len() <= 2
        && previous.beacon == b.beacon
        && previous.quality == b.quality
        && previous.modules_per_beacon == b.modules_per_beacon
        && previous.geometry.is_some_and(|other| {
            other.beacon_size == g.beacon_size
                && other.beacon_pitch == g.beacon_pitch
                && other.radius == g.radius
        })
        && a.report
            .branch_layouts
            .get(i)
            .is_some_and(|prev| prev.x_end + 3 == start - g.beacon_size.0)
        && a.grid
            .entity_at(start - g.beacon_size.0, level + 2)
            .is_some_and(|e| e.name == b.beacon)
}

// A fluid-fed source has two unloaded faces. Sharing a receiver
// between distinct output lanes is safe for cuts of a single solved
// column: the module load, fuel and productivity are identical.
pub(super) fn twins(a: &Block, b: &Block) -> bool {
    let p = &a.branch;
    p.index == b.branch.index
        && p.recipe == b.branch.recipe
        && p.machine == b.branch.machine
        && p.beacon.is_some()
        && p.item_inputs.is_empty()
        && p.item_outputs.len() == 1
        && !p.is_direct_drop
        && a.lane(&p.item_outputs[0].0) != b.lane(&p.item_outputs[0].0)
}

pub(super) fn pair(blocks: &mut [Block]) {
    let mut i = 0;
    while i + 1 < blocks.len() {
        if let Some(j) = (i + 1..blocks.len()).find(|&j| twins(&blocks[i], &blocks[j])) {
            // No item prerequisites. Move a producer forward, never
            // move it past a consumer.
            blocks[i + 1..=j].rotate_right(1);
            i += 1;
        }
        i += 1;
    }
}

/// Start of a service bank in the current working frame.
#[derive(Clone, Copy)]
pub(super) struct Site {
    start: i32,
    level: i32,
    pad: i32,
}

impl Site {
    pub(super) fn new(start: i32, level: i32, pad: i32) -> Self {
        Self { start, level, pad }
    }
}

pub(super) fn place(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    site: Site,
    peer: Option<&Block>,
) -> Result<(i32, i32)> {
    let mut merged;
    let block = if let Some(other) = peer {
        let b = &block.branch;
        let sum = b.exact_machines + other.branch.exact_machines;
        // Several unloaders contend for the last belt gaps. Keep the
        // stacked hand margin when replacing two rows by a single one.
        let capacity = if parts.options.belt_stack_size > 1 && links.opposite > 0 {
            ARM_DUTY
        } else {
            1.
        };
        let count = ((sum / capacity - 1e-8).ceil() as usize)
            .min(b.machine_count + other.branch.machine_count)
            .max(b.machine_count)
            .max(other.branch.machine_count);
        merged = block.clone();
        merged.branch = crate::extract::scaled_branch(b, sum / b.exact_machines, count);
        &merged
    } else {
        block
    };
    let second = peer.map(|other| {
        let (key, flow) = &other.branch.item_outputs[0];
        (other.lane(key), *flow)
    });
    if let Some(bounds) = adjusted(a, links, parts, block, site, second) {
        return Ok(bounds);
    }
    aligned(a, links, parts, block, site, second)
}

/// Try a different beacon field without committing any changes until
/// every feed and discharge is connected. The original bank remains a
/// fallback, even when it has no towers.
pub(super) fn adjusted(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts,
    block: &Block,
    site: Site,
    second: Option<(usize, f64)>,
) -> Option<(i32, i32)> {
    if links.opposite == 0 {
        return None;
    }
    let (new, ratio) = retune::bank(block, links, parts)?;
    let mark = a.grid.placement_mark();
    let machines = a.machines.len();
    let beacons = a.report.total_beacons;
    let mut draft = links.clone();
    match aligned(a, &mut draft, parts, &new, site, second) {
        Ok(bounds) => {
            *links = draft;
            retune::certify_bank(a, &block.branch, &new.branch, ratio);
            Some(bounds)
        }
        Err(_) => {
            a.grid.undo_placement(mark);
            a.machines.truncate(machines);
            a.report.total_beacons = beacons;
            None
        }
    }
}

fn aligned(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts,
    block: &Block,
    site: Site,
    second: Option<(usize, f64)>,
) -> Result<(i32, i32)> {
    let Site { start, level, pad } = site;
    // A preceding fork may occupy the next corner. Try the narrow
    // alignment first and only move this bank if its own edge is blocked.
    if pad == 0 {
        for (dx, shared) in [(0, true), (0, false), (1, false)] {
            if shared && !shares_edge(a, links, block, start, level) {
                continue;
            }
            let mark = a.grid.placement_mark();
            let machines = a.machines.len();
            let count = a.report.total_beacons;
            let mut trial = links.clone();
            if let Ok(bounds) = strip(
                a,
                &mut trial,
                parts,
                block,
                Site {
                    start: start + dx,
                    ..site
                },
                shared,
                second,
            ) {
                *links = trial;
                return Ok(bounds);
            }
            a.grid.undo_placement(mark);
            a.machines.truncate(machines);
            a.report.total_beacons = count;
        }
    }
    strip(
        a,
        links,
        parts,
        block,
        Site {
            start: start + if pad == 0 { 2 } else { 0 },
            ..site
        },
        false,
        second,
    )
}

fn strip(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    site: Site,
    shared: bool,
    other_output: Option<(usize, f64)>,
) -> Result<(i32, i32)> {
    let Site { start, level, pad } = site;
    let b = &block.branch;
    let bc = b.beacon.as_ref().ok_or("缺少信标")?;
    let mut g = bc.geometry.ok_or("缺少信标几何")?;
    let (w, h) = b.footprint;
    let n = b.machine_count;
    let m = b.item_inputs.len();
    // A local socket needs only the actual side-loading turn and
    // the first beacon. There is no through belt above the first hand.
    let trim = links
        .edges
        .first_key_value()
        .is_some_and(|(_, e)| matches!(e.track, Track::Pin(_)));
    let level = if trim { 0 } else { level };
    let s = &parts.options.effective_belt_spec();
    let wet = !(b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty());
    if wet && pad >= 3 {
        g.machine_pitch += g.beacon_pitch;
    }
    let (tw, th) = g.beacon_size;
    let inset = if trim && g.radius < 3 {
        if shared || other_output.is_some() {
            return Err("短程信标需要独立出料面".into());
        }
        Some(inset::choose(b, parts).ok_or("出料口避不开信标")?)
    } else {
        None
    };
    let reach = &parts.options.long_inserter_name;
    let bridge = links.compact_ends
        && trim
        && !shared
        && !g.dual_sided
        && inset.is_none()
        && !wet
        && (m == 3 || m == 4)
        && n >= 2
        && h >= 3
        && parts.ports.inserter_reach(reach) == Some(2)
        && match &b.item_inputs[2..] {
            [(k, v)] => parts
                .hands(2, false, k, *v / (n as f64 * ARM_DUTY))
                .is_some_and(|(_, cnt)| cnt == 1),
            [(u, r), (v, q)] => {
                b.item_inputs[2..]
                    .iter()
                    .all(|(_, r)| *r <= parts.speed * 0.5 + EPS)
                    && parts.shared_duty_fits(
                        reach,
                        [(u, *r / n as f64), (v, *q / n as f64)],
                        ARM_DUTY,
                    )
            }
            _ => false,
        };
    let mut ys = inset
        .as_ref()
        .map_or_else(|| g.tower_rows(h, n), |p| p.offsets.clone());
    if links.compact_ends && inset.is_none() && trim {
        retune::shorten(b, links, g.machine_pitch, &mut ys);
    }
    let rise = ys.first().ok_or("无有效塔位")?.min(&0);
    let top = if trim {
        let input = if bridge || m >= 4 && n == 1 {
            3
        } else if m >= 2 {
            2
        } else {
            0
        };
        // A second column covers the outer feed. Both its socket and
        // its turn must clear the first tower, even when that tower
        // starts several tiles before the first machine.
        let leading = if inset.is_some() {
            1
        } else if g.dual_sided {
            input
        } else {
            0
        };
        (leading - *rise).max(input).max(i32::from(wet) * 2)
    } else {
        level + 2 - *rise
    };
    let bottom = top + (n as i32 - 1) * g.machine_pitch + h - 1;
    // Put the deeper turn at the left of a pair. The second track
    // can then arrive above the first splitter with no crossing.
    let track = |i: usize| {
        let key = &b.item_inputs[i].0;
        links.index(key, block.lane(key))
    };
    // A second pair feeds the short spur under each receiver. It must
    // remain on opposite lanes all the way to the last splitter.
    let dual = m == 4 && n > 1;
    let packed = pad == 0;
    let (first, second) = if packed && m >= 2 && track(0).y < track(1).y {
        (1, 0)
    } else {
        (0, 1)
    };
    let lane = if packed { 3 } else { 4 };
    let far = if dual {
        // One tile for a splitter and one for a tunnel to resurface.
        lane + 5
    } else if m < 3 {
        lane
    } else if !packed {
        7
    } else if trim || track(first).y < track(2).y {
        4
    } else if track(first).taps <= 1 && track(first).exports.is_none() {
        5
    } else {
        6
    };
    let x = start
        + if dual {
            far
        } else if shared {
            2
        } else if g.dual_sided {
            tw + 2
        } else if packed {
            (far - 1).max(g.radius)
        } else {
            far
        };
    let output = x + w + 1;
    let right = g.dual_sided || !shared;
    let mut end = if right {
        x + w + 2 + tw
    } else {
        x + w + g.radius.max(4)
    };
    let mut towers = 0;
    let left = x - tw - 2;
    for col in [
        right.then_some(x + w + if inset.is_some() { g.radius - 1 } else { 2 }),
        (shared || g.dual_sided).then_some(left),
    ]
    .into_iter()
    .flatten()
    {
        for &v in &ys {
            if shared
                && col == left
                && let Some(e) = a.grid.entity_at(col, top + v)
            {
                if e.name != bc.beacon
                    || e.position.x != f64::from(col) + 0.5 * f64::from(tw)
                    || e.position.y != f64::from(top + v) + 0.5 * f64::from(th)
                {
                    return Err("塔位没有对齐".into());
                }
                continue;
            }
            towers += 1;
            let id = a
                .grid
                .place_rect(&bc.beacon, col, top + v, tw, th, None, |e| {
                    e.quality = super::super::quality(&bc.quality);
                    e.items =
                        build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
                })
                .map_err(|e| e.to_string())?;
            a.machines.push((id, tw, th));
        }
    }
    a.report.total_beacons += towers;

    let dir = if wet
        && parts
            .ports
            .ports_for(&b.machine)
            .first()
            .is_some_and(|port| matches!(port.direction, East | West))
    {
        East
    } else {
        North
    };
    if dir == East && w != h {
        return Err("不旋转非方形设备".into());
    }
    for i in 0..n {
        let y = top + i as i32 * g.machine_pitch;
        machine(a, b, parts, x, y, dir)?;
        let mut next = y;
        for k in 0..m.min(2) {
            next += intake(&mut a.grid, parts, b, k, (x - 1, next), West)?;
        }
        if shared
            && (g.machine_pitch == h || wet && g.machine_pitch == h + 1)
            && needs_gap(parts, n, h)
            && next >= y + h
        {
            return Err("整面机械臂没有供电间隙".into());
        }
        if bridge {
            a.grid
                .place_rect(reach, x - 1, y + h - 1, 1, 1, Some(West), |_| {})
                .map_err(|e| e.to_string())?;
        } else if dual {
            let name = shared_arm(parts, b, 1. / n as f64).ok_or("双料支线超出机械臂吞吐")?;
            a.grid
                .place_rect(name, x - 1, y + h - 1, 1, 1, Some(West), |_| {})
                .map_err(|e| e.to_string())?;
        } else if m >= 3 {
            intake(&mut a.grid, parts, b, 2, (x - 1, y + h - 1), West)?;
        }
        if m == 4 && !dual {
            intake(&mut a.grid, parts, b, 3, (x + 1, y - 1), North)?;
        }
        if let Some((key, r)) = b.item_outputs.first() {
            for (col, dir, total) in
                std::iter::once((output - 1, West, *r - other_output.map_or(0., |p| p.1)))
                    .chain(other_output.map(|(_, flow)| (x - 1, East, flow)))
            {
                let rate = total / n as f64;
                let (name, count) = unload(parts, b, key, total, i == 0).ok_or("缺少卸料臂")?;
                let hand = parts.hand_limit(name, true, count, rate);
                for j in 0..count {
                    let row = inset.as_ref().map_or(j, |q| q.unload[i][j as usize]);
                    a.grid
                        .place_rect(name, col, y + row, 1, 1, Some(dir), |e| {
                            e.override_stack_size = hand
                        })
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    let feed = |links: &mut Links, a: &mut Assembly, k: usize, col: i32, last: i32| {
        let (key, _) = &b.item_inputs[k];
        links.supply(a, s, block, key, col, last)
    };
    if bridge {
        // Approach the outer input through the first free column.
        // Joining the inner pair one column inward leaves room to turn.
        if m == 4 {
            for (i, col, d) in [(2, x - 4, East), (3, x - 2, West)] {
                feed(links, a, i, col, 0)?;
                belt(&mut a.grid, s, col, 1, d)?;
            }
            run(&mut a.grid, s, (x - 3, 1), bottom, South)?;
        } else {
            feed(links, a, 2, x - 3, bottom)?;
        }
        let center = x - if m == 4 { 0 } else { 1 };
        for (i, col, d) in [(0, center - 1, East), (1, center + 1, West)] {
            if b.item_inputs[i].1 > parts.speed * 0.5 + EPS {
                return Err("共用带道流量过高".into());
            }
            feed(links, a, i, col, 0)?;
            belt(&mut a.grid, s, col, 1, d)?;
        }
        belt(&mut a.grid, s, center, 1, South)?;
        for u in x - 1..=center {
            belt(&mut a.grid, s, u, 2, West)?;
        }
        run(&mut a.grid, s, (x - 2, 2), bottom, South)?;
    } else if m >= 3 {
        let inlet = if dual {
            let order = if track(2).y < track(3).y {
                [3, 2]
            } else {
                [2, 3]
            };
            for (k, dx, d) in [(order[0], 0, East), (order[1], 2, West)] {
                if b.item_inputs[k].1 > parts.speed * 0.5 + EPS {
                    return Err("双料支线超过单侧带速".into());
                }
                feed(links, a, k, x - far + dx, level)?;
                belt(&mut a.grid, s, x - far + dx, level + 1, d)?;
            }
            belt(&mut a.grid, s, x - far + 1, level + 1, South)?;
            x - far + 1
        } else {
            feed(links, a, 2, x - far, level + 1)?;
            x - far
        };
        run(&mut a.grid, s, (inlet, level + 2), x - 5, East)?;
        run(&mut a.grid, s, (x - 4, level + 2), top + h - 3, South)?;
        let mut row = top + h - 2;
        for i in 0..n {
            let y = top + i as i32 * g.machine_pitch + h - 1;
            if i + 1 == n {
                run(&mut a.grid, s, (x - 4, row), y - 1, South)?;
                belt(&mut a.grid, s, x - 4, y, East)?;
            } else {
                run(&mut a.grid, s, (x - 4, row), y - 2, South)?;
                a.grid
                    .place_rect(&s.splitter_name, x - 4, y - 1, 2, 1, Some(South), |_| {})
                    .map_err(|e| e.to_string())?;
                row = y;
            }
            for col in x - 3..=x - 2 {
                belt(&mut a.grid, s, col, y, East)?;
            }
        }
    }
    if m >= 2 && !bridge {
        let join = level + 1;
        for (i, col, d) in [(first, x - lane, East), (second, x - 1, West)] {
            if b.item_inputs[i].1 > parts.speed * 0.5 + EPS {
                return Err("混带输入超过单侧带速".into());
            }
            feed(links, a, i, col, join - 1)?;
            belt(&mut a.grid, s, col, join, d)?;
        }
        if lane == 4 {
            belt(&mut a.grid, s, x - 3, join, East)?;
        }
        // The opposed side loads must meet an ordinary straight belt.
        belt(&mut a.grid, s, x - 2, join, South)?;
        if m >= 3 {
            run(&mut a.grid, s, (x - 2, join + 1), bottom - 2, South)?;
            belt(&mut a.grid, s, x - 2, bottom - 1, East)?;
        } else {
            run(&mut a.grid, s, (x - 2, join + 1), bottom, South)?;
        }
    } else if m == 1 {
        feed(links, a, 0, x - 2, bottom)?;
    }
    if m == 4 && !dual {
        feed(links, a, 3, x + 2, top - 3)?;
        belt(&mut a.grid, s, x + 2, top - 2, West)?;
        belt(&mut a.grid, s, x + 1, top - 2, South)?;
    }
    if let Some((key, _)) = b.item_outputs.first() {
        if let Some((lane, _)) = other_output {
            emit(&mut a.grid, s, links.get(key, lane), x - 2, bottom)?;
        }
        let can_bury = links.compact_ends && trim && !wet && inset.is_none() && top >= 0;
        let edge = links.get(key, block.lane(key));
        // Stop on the final exposed drop. Extending the belt past
        // it might force the last tunnel to end under a beacon.
        let last = if let Some(p) = inset {
            bottom - h
                + 1
                + p.unload
                    .last()
                    .and_then(|v| v.last())
                    .ok_or("缺少末端卸料位")?
        } else {
            bottom
        };
        let opened = if can_bury && matches!(edge.track, Track::Pin(_)) {
            pockets(&mut a.grid, parts, s, output, top, last)
        } else {
            Vec::new()
        };
        emit(&mut a.grid, s, edge, output, last)?;
        for y in opened {
            a.grid.release_outlet(output, y);
        }
        end = end.max(edge.from.unwrap_or(output) + 1);
    }
    // The first belt of each open track still has to be placed.
    // A nearby turn may otherwise consume that tile, only to surface
    // as a routing failure several machine banks further downstream.
    if links.edges.values().any(|e| e.head_blocked(&a.grid)) {
        return Err("相邻机组占用了未接续的带头".into());
    }
    record(a, b, x, top, bottom);
    a.report.branch_layouts.last_mut().unwrap().beacon_count = towers;
    Ok((end, bottom.max(top + ys.last().unwrap() + th - 1)))
}

// An idle pair of arm positions beside a discharge can share
// its footprint with a pole. Use the two hoods for the adjacent
// drops. No pickup point or discharge arm may be buried.
pub(super) fn pockets(
    g: &mut GridBuilder,
    parts: &Parts<'_>,
    s: &BeltSpec,
    x: i32,
    top: i32,
    last: i32,
) -> Vec<i32> {
    let (w, h) = parts.options.pole_size();
    let span = parts.options.supply_distance().floor() as i32;
    let mut free = Vec::new();
    if w != 2
        || h <= 0
        || s.max_underground_gap < h
        || s.underground_name.is_empty()
        || last - top + 1 < span
        || !(top..=last).all(|y| g.belt_tile_is_free(x, y))
    {
        return free;
    }
    let mut y = top + 1;
    let stride = (span / 2).max(h + 2);
    while y + h <= last {
        if (y..y + h).all(|row| g.belt_tile_is_free(x - 1, row)) {
            for v in y..y + h {
                g.reserve_unused_outlet(x, v);
                free.push(v);
            }
            y += stride;
        } else {
            y += 1;
        }
    }
    free
}

/// Repartition consecutive cuts with identical belt contacts. With an odd
/// number of banks the last column of beacons can face the next operation.
/// Keep both the installed count and the solved work on each channel.
pub(super) fn redistribute(
    source: &(Vec<Block>, Links),
    limit: i32,
) -> Option<(Vec<Block>, Links)> {
    let (blocks, links) = source;
    let mut next = links.clone();
    let mut result = vec![];
    let mut i = 0;
    while i < blocks.len() {
        let first = &blocks[i];
        let b = &first.branch;
        let pitch = b
            .beacon
            .as_ref()
            .and_then(|c| c.geometry)
            .map_or(0, |g| g.machine_pitch);
        if pitch <= 0
            || b.is_direct_drop
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
            || b.item_inputs.len() != 1
            || b.item_outputs.len() != 1
            || first.channels.is_empty()
        {
            result.push(first.clone());
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < blocks.len()
            && blocks[end].branch.index == b.index
            && blocks[end].channels == first.channels
        {
            end += 1;
        }
        let count = blocks[i..end]
            .iter()
            .map(|v| v.branch.machine_count)
            .sum::<usize>();
        let work = blocks[i..end]
            .iter()
            .map(|v| v.branch.exact_machines)
            .sum::<f64>();
        let pieces = count.div_ceil((limit / pitch).max(1) as usize);
        if pieces < end - i {
            let input = &b.item_inputs[0].0;
            let edge = next.get(input, first.lane(input));
            edge.taps = edge.taps.checked_sub(end - i - pieces)?;
            for j in 0..pieces {
                let n = count / pieces + usize::from(j < count % pieces);
                let mut block = first.clone();
                block.branch = crate::extract::scaled_branch(
                    b,
                    work * n as f64 / (count as f64 * b.exact_machines),
                    n,
                );
                result.push(block);
            }
        } else {
            result.extend_from_slice(&blocks[i..end]);
        }
        i = end;
    }
    (result.len() < blocks.len()).then_some((result, next))
}

/// A fluid-only bank can unload one half-belt from each side. Two
/// dedicated, non-exported tracks supplied exclusively by these two
/// hands can travel together without a lane changer or another port.
pub(super) fn share_tracks(blocks: &[Block], links: &mut Links) {
    let mut sources = BTreeMap::<(&str, usize), usize>::new();
    for b in blocks {
        for (k, _) in &b.branch.item_outputs {
            *sources.entry((k.as_str(), b.lane(k))).or_default() += 1;
        }
    }
    let mut skip = false;
    for pair in blocks.windows(2) {
        if skip {
            skip = false;
            continue;
        }
        let a = &pair[0];
        let b = &pair[1];
        if !twins(a, b) {
            continue;
        }
        skip = true;
        let k = &a.branch.item_outputs[0].0;
        let (i, j) = (a.lane(k), b.lane(k));
        if [i, j].iter().any(|&n| {
            let e = links.index(k, n);
            e.exports.is_some() || e.imports > EPS || sources[&(k.as_str(), n)] != 1
        }) {
            continue;
        }
        let key = (k.clone(), j);
        let other = links.edges.remove(&key).unwrap();
        links.get(k, i).taps += other.taps;
        links.duplex.entry(key.0).or_default().insert(j, i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_only_open_positions_at_the_end_of_a_busy_lane() {
        let ports = crate::FluidPortRegistry::from_raw_dump(&serde_json::json!({
            "inserter": {"loader": {"energy_source":{"type":"electric"},"stack_size_bonus":2,
                "rotation_speed":0.05, "extension_speed":0.1,
                "pickup_position":[0,-1],"insert_position":[0,1]}}
        }));
        let options = LayoutOptions::default();
        let busy = |speed, total| {
            contested(
                &Parts {
                    ports: &ports,
                    options: &options,
                    speed,
                },
                "loader",
                "sheet",
                total,
                5.625,
            )
        };
        // Two machines, two hands each. The ordinary throughput per
        // hand looks sufficient until the other three take their share.
        assert!(busy(45., 22.5));
        assert!(!busy(60., 22.5));
        assert!(!busy(45., 18.));
    }
}
