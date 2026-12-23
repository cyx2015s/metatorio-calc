//! Fuse an exclusive producer / consumer link before allocating any
//! belt coordinates. Paired machines transfer the intermediate by hand.
//! Their outer faces remain available for all the other materials.
use super::*;

pub(super) fn fold(g: &mut Graph, data: &Extracted, parts: &Parts<'_>) -> bool {
    let Some(change) = match_links(g, false, |a, b, i| couple(a, b, i, &g.nets, data, parts))
    else {
        return false;
    };
    change.apply(g);
    true
}

/// On an internal cut with multiple senders the LP fixes the totals.
/// Only remove the cut if every sender has its own equal-rate receiver.
pub(super) fn serial(g: &Graph, data: &Extracted, parts: &Parts<'_>) -> Option<Graph> {
    let change = match_links(g, true, |a, b, i| {
        row_pair(a, b, i, &g.nets[i], data, parts)
    })?;
    let mut graph = g.clone();
    change.apply(&mut graph);
    Some(graph)
}

#[derive(Default)]
struct Merges {
    replaced: BTreeMap<usize, Cell>,
    consumed: BTreeSet<usize>,
    hidden: BTreeSet<usize>,
}

impl Merges {
    fn apply(mut self, g: &mut Graph) {
        g.cells = std::mem::take(&mut g.cells)
            .into_iter()
            .enumerate()
            .filter_map(|(i, c)| {
                (!self.consumed.contains(&i)).then(|| self.replaced.remove(&i).unwrap_or(c))
            })
            .collect();
        g.reindex(&self.hidden);
    }
}

fn match_links(
    g: &Graph,
    parallel: bool,
    pair: impl Fn(&Cell, &Cell, usize) -> Option<Cell>,
) -> Option<Merges> {
    let mut change = Merges::default();
    for (i, net) in g.nets.iter().enumerate() {
        if net.imports > EPS
            || net.has_tail()
            || net.pair.is_some()
            || net.sources.is_empty()
            || net.sources.len() != net.sinks.len()
            || !parallel && net.sources.len() != 1
            || net
                .sources
                .iter()
                .chain(&net.sinks)
                .any(|j| change.consumed.contains(j) || change.replaced.contains_key(j))
        {
            continue;
        }
        let mut matched = Vec::new();
        let mut used = BTreeSet::new();
        for &from in &net.sources {
            let Some((to, cell)) = net.sinks.iter().find_map(|&to| {
                if net.sources.contains(&to) || used.contains(&to) {
                    return None;
                }
                pair(&g.cells[from], &g.cells[to], i).map(|c| (to, c))
            }) else {
                break;
            };
            used.insert(to);
            matched.push((from, cell));
        }
        if matched.len() == net.sources.len() {
            change.hidden.insert(i);
            change.replaced.extend(matched);
            change.consumed.extend(used);
        }
    }
    (!change.hidden.is_empty()).then_some(change)
}

/// Two unboosted rows with one feed each can use a one-tile transfer
/// face. Keep both original footprints, counts, qualities and loadouts.
fn row_pair(
    l: &Cell,
    r: &Cell,
    link: usize,
    net: &Net,
    data: &Extracted,
    parts: &Parts<'_>,
) -> Option<Cell> {
    let a = restore(l, data)?;
    let b = restore(r, data)?;
    let [(feed, feed_rate)] = a.item_inputs.as_slice() else {
        return None;
    };
    let [(ingredient, need)] = b.item_inputs.as_slice() else {
        return None;
    };
    let (item, rate) = &a.item_outputs[0];
    let (product, yield_rate) = &b.item_outputs[0];
    let n = a.machine_count;
    let (wa, h) = a.footprint;
    let (wb, hb) = b.footprint;
    if n == 0
        || n != b.machine_count
        || h != hb
        || h < 1
        || wa < 1
        || wb < 1
        || [(&a, l), (&b, r)].into_iter().any(|(branch, c)| {
            branch.beacon.is_some()
                || !branch.catalyst_items.is_empty()
                || !branch.furnace_modes.is_empty()
                || !c.wires.is_empty()
                || c.pins.len() != 2
                || c.pins.iter().filter(|p| p.out).count() != 1
        })
        || *item != net.item
        || ingredient != item
        || (need - rate).abs() > EPS * rate.max(1.)
        || feed == product
        || [feed, item, product]
            .iter()
            .any(|k| parts.ports.spoil_ticks(k).is_some())
    {
        return None;
    }
    let p = l.pins.iter().find(|p| !p.out)?;
    let q = r.pins.iter().find(|p| p.out)?;
    let send = l.pins.iter().find(|p| p.out)?;
    let receive = r.pins.iter().find(|p| !p.out)?;
    if p.net == link
        || q.net == link
        || send.net != link
        || receive.net != link
        || (send.rate - rate).abs() > EPS
        || (receive.rate - need).abs() > EPS
        || (p.rate - feed_rate).abs() > EPS
        || (q.rate - yield_rate).abs() > EPS
    {
        return None;
    }
    let (link_hand, transfer) = parts.direct_hands(1, item, rate / n as f64)?;
    let per_machine = yield_rate / n as f64;
    let (unload, drops) = towers::arms(parts, true, product, per_machine)?;
    let limit = parts.hand_limit(unload, true, drops, per_machine);
    if transfer > h || drops > h {
        return None;
    }
    let mut built = empty_assembly(&data.plan);
    let spec = parts.options.effective_belt_spec();
    let middle = 2 + wa;
    let right = middle + 1;
    let out = right + wb + 1;
    let height = h.checked_mul(i32::try_from(n).ok()?)?;
    run(&mut built.grid, &spec, (0, 0), height - 1, South).ok()?;
    run(&mut built.grid, &spec, (out, 0), height - 1, North).ok()?;
    for i in 0..n as i32 {
        let y = i * h;
        machine(&mut built, &a, parts, 2, y, North).ok()?;
        machine(&mut built, &b, parts, right, y, North).ok()?;
        if towers::intake(&mut built.grid, parts, &a, 0, (1, y), West).ok()? > h {
            return None;
        }
        for dy in 0..transfer {
            built
                .grid
                .place_rect(link_hand, middle, y + dy, 1, 1, Some(West), |_| {})
                .ok()?;
        }
        for dy in 0..drops {
            built
                .grid
                .place_rect(unload, out - 1, y + dy, 1, 1, Some(West), |e| {
                    e.override_stack_size = limit
                })
                .ok()?;
        }
    }
    record(&mut built, &a, 2, 0, height - 1);
    record(&mut built, &b, right, 0, height - 1);
    Some(Cell {
        a: built,
        wires: vec![],
        pins: vec![
            Pin {
                branch: 0,
                offset: 0,
                face: North,
                ..*p
            },
            Pin {
                branch: 1,
                offset: out,
                face: North,
                ..*q
            },
        ],
        origin: (0, 0),
        size: (out + 1, height),
        wet: false,
        sources: vec![l.sources[0], r.sources[0]],
        margin: 0,
    })
}

fn restore(c: &Cell, data: &Extracted) -> Option<BranchSpec> {
    if c.wet || c.sources.len() != 1 || !c.a.report.metered_inputs.is_empty() {
        return None;
    }
    let mut b = c.a.plan.branches.first()?.clone();
    if b.item_outputs.len() != 1 || b.is_direct_drop || b.is_spoil_buffer {
        return None;
    }
    b.beacon = data.plan.branches[c.sources[0]].beacon.clone();
    if let Some(a) = c.a.report.beacon_adjustments.first() {
        b.exact_machines = a.required;
    }
    Some(b)
}

fn couple(
    left: &Cell,
    right: &Cell,
    link: usize,
    nets: &[Net],
    data: &Extracted,
    parts: &Parts<'_>,
) -> Option<Cell> {
    let mut a = restore(left, data)?;
    let mut b = restore(right, data)?;
    if a.item_inputs
        .iter()
        .chain(&b.item_inputs)
        .any(|(k, _)| parts.ports.spoil_ticks(k).is_some())
        || !(1..=3).contains(&a.item_inputs.len())
        || !(2..=3).contains(&b.item_inputs.len())
        || a.footprint.1 != b.footprint.1
        || a.footprint.1 < 3
        || b.footprint.0 < 3
    {
        return None;
    }
    let bc = a.beacon.as_ref().or(b.beacon.as_ref())?.clone();
    let geo = bc.geometry?;
    let (tw, th) = geo.beacon_size;
    let gap = th.max(3);
    let h = a.footprint.1;
    if tw < 1 || th < 1 || geo.radius <= gap - th {
        return None;
    }
    let (item, rate) = a.item_outputs.first()?.clone();
    let spent = b.item_inputs.iter().find(|(k, _)| k == &item)?.1;
    if (rate - spent).abs() > rate * EPS || item != nets[link].item {
        return None;
    }
    let width = 4 + a.footprint.0 + 1 + b.footprint.0 + 3;
    // One column for a third feed and a second column for the
    // opposite turn of a mixed pickup line disappear on simpler inputs.
    let trim = 3 - a.item_inputs.len() as i32;
    let original = left.size.0 * left.size.1 + right.size.0 * right.size.1;
    let limit = (a.machine_count + b.machine_count) / 2;
    let mut side = b.clone();
    side.item_inputs.retain(|(k, _)| k != &item);
    let compatible = |src: usize, branch: &BranchSpec, capacity: usize, n: usize| {
        if branch
            .beacon
            .as_ref()
            .is_some_and(|b| b.count_per_machine == capacity)
        {
            return branch.exact_machines <= n as f64 + EPS;
        }
        data.exposures
            .get(src)
            .and_then(Option::as_ref)
            .and_then(|q| q.ratio(&bc, capacity))
            .is_some_and(|r| branch.exact_machines <= r * n as f64 + EPS)
    };
    let consumer = 4 + a.footprint.0 + 1;
    for n in 2..=limit {
        let height = 2 + (n as i32 - 1) * (h + gap) + h;
        if height * (width - trim) >= original {
            return None;
        }
        a.machine_count = n;
        b.machine_count = n;
        side.machine_count = n;
        let (drop, hand_count) = towers::arms(
            parts,
            true,
            &b.item_outputs[0].0,
            b.item_outputs[0].1 / n as f64,
        )?;
        let first_out = consumer + b.footprint.0 - hand_count;
        let start = 3.max(consumer - geo.radius - tw + 1);
        let last = (first_out - tw).min(consumer - 2 + geo.radius);
        if last < start {
            continue;
        }
        let count = (1 + (last - start) / tw) as usize;
        if !compatible(left.sources[0], &a, count, n) || !compatible(right.sources[0], &b, count, n)
        {
            continue;
        }
        let options = parts.options;
        let Some((name, hands)) = [
            Some(options.inserter_name.as_str()),
            options.output_inserter_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|name| parts.ports.inserter_reach(name) == Some(1))
        .filter_map(|name| {
            let capacity = parts.ports.direct_arm_rate(
                name,
                options.tech_bonuses,
                parts.ports.hand_limit_for_item(&item, None),
            );
            (capacity > 0.).then(|| {
                (
                    name,
                    ((rate / n as f64 - EPS) / (capacity * towers::ARM_DUTY)).ceil() as i32,
                )
            })
        })
        .filter(|&(_, k)| k > 0 && k <= h)
        .min_by_key(|&(_, k)| k) else {
            continue;
        };
        let mut pins = vec![];
        for (j, c, inputs) in [(0, left, &a.item_inputs), (1, right, &side.item_inputs)] {
            for p in c.pins.iter().filter(|p| p.net != link) {
                let x = if p.out {
                    width - 1
                } else {
                    let index = inputs.iter().position(|(k, _)| k == &nets[p.net].item)?;
                    match (j, inputs.len(), index) {
                        (0, 1, _) => 2,
                        (0, _, 0) => 1,
                        (0, _, 1) => 3,
                        (0, _, 2) => 0,
                        (1, 1, _) => width - 2,
                        (1, _, 0) => width - 4,
                        (1, _, 1) => width - 2,
                        _ => return None,
                    }
                };
                pins.push(Pin {
                    // Rebuilding the pair creates a new north-facing
                    // header even when the previous pickup was lateral.
                    face: North,
                    offset: x - trim,
                    branch: j,
                    ..*p
                });
            }
        }
        let mut assembled = empty_assembly(&data.plan);
        let faces = Faces {
            source: &a,
            sink: &b,
            side: &side,
            transfer: (name, hands),
            unload: (drop, hand_count),
            beacon: &bc,
            towers: (start, count),
            width,
        };
        let result = build(&mut assembled, parts, faces);
        if result.is_err() {
            continue;
        }
        return Some(Cell {
            a: assembled,
            wires: vec![],
            pins,
            origin: (trim, 0),
            size: (width - trim, height),
            wet: false,
            sources: vec![left.sources[0], right.sources[0]],
            margin: 0,
        });
    }
    None
}

/// The producer, hand-off and consumer are adjacent. The consumer's
/// side feed omits only the intermediate that arrives by hand. Every
/// other ingredient and every receiver still has its original rate.
struct Faces<'a> {
    source: &'a BranchSpec,
    sink: &'a BranchSpec,
    side: &'a BranchSpec,
    transfer: (&'a str, i32),
    unload: (&'a str, i32),
    beacon: &'a crate::extract::BranchBeaconSpec,
    towers: (i32, usize),
    width: i32,
}
fn build(a: &mut Assembly, parts: &Parts<'_>, faces: Faces<'_>) -> Result<()> {
    let Faces {
        source,
        sink,
        side,
        transfer: (link, hands),
        unload: (drop, outputs),
        beacon: bc,
        towers: (first, count),
        width,
    } = faces;
    let spec = &parts.options.effective_belt_spec();
    let h = source.footprint.1;
    let (tw, th) = bc.geometry.ok_or("缺少信标几何")?.beacon_size;
    let pitch = h + th.max(3);
    let top = 2;
    let x = 4;
    let right = x + source.footprint.0 + 1;
    let n = source.machine_count;
    let feed = width - 2;
    let bottom = top + (n as i32 - 1) * pitch + h - 1;
    let enter = source.item_inputs.len();
    let lane = parts.speed * 0.5;
    if source
        .item_inputs
        .iter()
        .take(2)
        .chain(&side.item_inputs)
        .any(|(_, r)| *r > lane + EPS)
        || h < 3
    {
        return Err("直插单元的单侧输入超限".into());
    }
    if enter == 1 {
        run(&mut a.grid, spec, (2, 0), bottom, South)?;
    } else {
        for (col, dir) in [(1, East), (3, West)] {
            belt(&mut a.grid, spec, col, 0, South)?;
            belt(&mut a.grid, spec, col, 1, dir)?;
        }
        belt(&mut a.grid, spec, 2, 1, South)?;
    }
    let mut start = 0;
    for i in 0..n {
        let y = top + i as i32 * pitch;
        let end = y + h - 1;
        machine(a, source, parts, x, y, North)?;
        machine(a, sink, parts, right, y, North)?;
        let mut row = y;
        for k in 0..enter.min(2) {
            row += towers::intake(&mut a.grid, parts, source, k, (3, row), West)?;
        }
        if row > y + h - i32::from(enter == 3) {
            return Err("直插单元进料面过短".into());
        }
        if enter == 3 {
            if towers::intake(&mut a.grid, parts, source, 2, (3, end), West)? != 1 {
                return Err("支线需要多台机械臂".into());
            }
            if i + 1 == n {
                run(&mut a.grid, spec, (0, start), end - 1, South)?;
                belt(&mut a.grid, spec, 0, end, East)?;
            } else {
                run(&mut a.grid, spec, (0, start), end - 2, South)?;
                a.grid
                    .place_rect(&spec.splitter_name, 0, end - 1, 2, 1, Some(South), |_| {})
                    .map_err(|e| e.to_string())?;
                start = end;
            }
            for col in 1..=2 {
                belt(&mut a.grid, spec, col, end, East)?;
            }
        }
        for v in y..y + hands {
            a.grid
                .place_rect(link, right - 1, v, 1, 1, Some(West), |_| {})
                .map_err(|e| e.to_string())?;
        }
        let mut row = y + i32::from(i == 0 && side.item_inputs.len() == 2);
        for k in 0..side.item_inputs.len() {
            row += towers::intake(&mut a.grid, parts, side, k, (feed - 1, row), East)?;
        }
        if row > y + h {
            return Err("次要进料面过短".into());
        }
        // Unload across the outer ingredient feed. Its underground
        // mouths stay off the pickup tiles and the output stays inline.
        let hand = parts.hand_limit(drop, true, outputs, sink.item_outputs[0].1 / n as f64);
        // Use both sides of a common drop segment at the last gap.
        // Opposing hands can unload into its two distinct lanes.
        let last = i + 1 == n;
        let (row, dir) = if last {
            (y - 1, South)
        } else {
            (end + 1, North)
        };
        for col in feed - 1 - outputs..feed - 1 {
            a.grid
                .place_rect(drop, col, row, 1, 1, Some(dir), |e| {
                    e.override_stack_size = hand
                })
                .map_err(|e| e.to_string())?;
        }
        if last {
            // On a taller modded beacon the two landing rows do not
            // coincide. Bring both to the same output spine.
            if th > 3 {
                run(&mut a.grid, spec, (feed - 1 - outputs, y - 2), feed, East)?;
            }
            continue;
        }
        run(&mut a.grid, spec, (feed - 1 - outputs, end + 2), feed, East)?;
        for j in 0..count {
            let col = first + j as i32 * tw;
            let id = a
                .grid
                .place_rect(&bc.beacon, col, end + 1, tw, th, None, |e| {
                    e.quality = super::super::super::quality(&bc.quality);
                    e.items = build_module_insert_plans(
                        &bc.modules_per_beacon,
                        crate::schema::INVENTORY_BEACON_MODULES,
                    );
                })
                .map_err(|e| e.to_string())?;
            a.machines.push((id, tw, th));
        }
    }
    if enter == 3 {
        run(&mut a.grid, spec, (2, 2), bottom - 2, South)?;
        belt(&mut a.grid, spec, 2, bottom - 1, East)?;
    } else if enter == 2 {
        run(&mut a.grid, spec, (2, 2), bottom, South)?;
    }
    if side.item_inputs.len() == 2 {
        for (col, d) in [(feed - 2, East), (feed, West)] {
            belt(&mut a.grid, spec, col, 0, South)?;
            belt(&mut a.grid, spec, col, 1, d)?;
        }
        belt(&mut a.grid, spec, feed - 1, 1, South)?;
        belt(&mut a.grid, spec, feed - 1, 2, East)?;
        run(&mut a.grid, spec, (feed, 2), bottom, South)?;
    } else {
        run(&mut a.grid, spec, (feed, 0), bottom, South)?;
    }
    run(&mut a.grid, spec, (feed + 1, 0), bottom - h - 1, North)?;
    record(a, source, x, top, bottom);
    record(a, sink, right, top, bottom);
    a.report.total_beacons = count * (n - 1);
    a.report.branch_layouts[0].beacon_count = a.report.total_beacons;
    Ok(())
}
