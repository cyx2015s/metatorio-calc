//! A tower can stand astride a long-handed pickup lane. Pair adjacent
//! pickups at a machine boundary to expose a wider underground span.
use super::*;

struct Columns {
    left: Vec<i32>,
    right: Vec<i32>,
    top: i32,
    n: usize,
    reverse: bool,
    depth: i32,
    fractions: Vec<f64>,
}

fn picks(top: i32, n: usize, h: i32, rev: bool) -> Vec<i32> {
    (0..n)
        .map(|i| top + i as i32 * h + if (i % 2 == 0) ^ rev { h - 1 } else { 0 })
        .collect()
}

fn arrange(
    b: &BranchSpec,
    data: &Extracted,
    max_depth: i32,
    min: usize,
    through: bool,
) -> Option<Columns> {
    let base = b.beacon.as_ref()?;
    let geo = base.geometry?;
    let th = geo.beacon_size.1;
    let h = b.footprint.1;
    let third = b.item_inputs.len() > 2 && !through;
    let input = if third { 3 } else { 2 };
    if !(1..=10).contains(&th)
        || !(3..=10).contains(&h)
        || !(3..=64).contains(&geo.radius)
        || b.machine_count > 64
    {
        return None;
    }
    let mut len = max_depth;
    let mut best = None;
    for n in min..=b.machine_count {
        if h * n as i32 + input > len {
            break;
        }
        let feasible = |k: usize| {
            if k == base.count_per_machine {
                1.
            } else {
                data.exposures
                    .get(b.index)
                    .and_then(Option::as_ref)
                    .and_then(|p| p.ratio(base, k))
                    .unwrap_or(0.)
            }
        };
        let high = (h + 2 * geo.radius - 2).div_euclid(th) as usize + 2;
        let options = (0..=2 * high).map(feasible).collect::<Vec<_>>();
        if !options
            .iter()
            .any(|&f| f * n as f64 + 1e-10 >= b.exact_machines)
        {
            continue;
        }
        for top in input..=input + 2 * th {
            let base_end = top + h * n as i32;
            if base_end > len {
                break;
            }
            for reverse in [false, true].into_iter().take(1 + usize::from(third)) {
                let exposed = picks(top, n, h, reverse);
                let mut left = vec![];
                let mut anchor = if third { 1 } else { 2 };
                if third {
                    for &row in &exposed {
                        let mut x = anchor;
                        while x + th <= row {
                            if anchor >= 2 || x + th > top - geo.radius {
                                left.push(x);
                            }
                            x += th;
                        }
                        anchor = row + 1;
                    }
                }
                let mut end = anchor;
                for depth in base_end..=len {
                    while end + th <= depth {
                        left.push(end);
                        end += th;
                    }
                    for start in 0..th {
                        let right = (start..=depth - th)
                            .step_by(th as usize)
                            .collect::<Vec<_>>();
                        let mut gains = Vec::new();
                        let mut total = 0.;
                        for i in 0..n {
                            let y = top + i as i32 * h;
                            let hits = left
                                .iter()
                                .chain(&right)
                                .filter(|&&r| r + th > y - geo.radius && r < y + h + geo.radius)
                                .count();
                            let gain = options.get(hits).copied().unwrap_or(0.);
                            if gain <= 0. {
                                break;
                            }
                            gains.push(gain);
                            total += gain;
                        }
                        if gains.len() == n && total + 1e-10 >= b.exact_machines {
                            let fractions = gains.into_iter().map(|f| f / total).collect();
                            best = Some(Columns {
                                left: left.clone(),
                                right,
                                top,
                                n,
                                reverse,
                                depth,
                                fractions,
                            });
                            len = depth - 1;
                            break;
                        }
                    }
                    if depth > len {
                        break;
                    }
                }
            }
        }
    }
    best
}

/// A busy lane has fewer free drop positions near the outlet, even
/// when every arm has ample swing capacity. Give the last receiver
/// along the direction of travel a second drop on a free tile.
struct Discharge<'a> {
    name: &'a str,
    count: i32,
    limit: Option<u32>,
    busy: bool,
}

impl Discharge<'_> {
    fn place(&self, grid: &mut GridBuilder, x: i32, y: i32) -> Option<()> {
        grid.place_rect(self.name, x, y, 1, 1, Some(West), |e| {
            e.override_stack_size = self.limit
        })
        .ok()?;
        Some(())
    }
}

fn make(
    c: &Cell,
    data: &Extracted,
    parts: &Parts<'_>,
    nets: &[Net],
    through: bool,
) -> Option<Cell> {
    if c.wet || c.sources.len() != 1 || c.a.plan.branches.first()?.machine_count < 4 {
        return None;
    }
    let mut b = restore(c, data, parts)?;
    let m = b.item_inputs.len();
    let bc = b.beacon.as_mut()?;
    let geo = bc.geometry.as_mut()?;
    let (tw, th) = geo.beacon_size;
    if !(1..=3).contains(&m)
        || c.pins.len() != m + 1
        || c.pins.iter().filter(|p| p.out).count() != 1
        || !(1..=12).contains(&tw)
        || b.item_outputs[0].1 > parts.speed * 0.5 + EPS
        || (m > 1
            && b.item_inputs
                .iter()
                .take(if through { 3 } else { 2 })
                .any(|(_, r)| *r > parts.speed * 0.5 + EPS))
    {
        return None;
    }
    geo.dual_sided = true;
    let (w, h) = b.footprint;
    if through
        && (m != 3
            || h < 3
            || parts.options.effective_belt_spec().splitter_name.is_empty()
            || b.item_inputs.iter().any(|(k, _)| k == &b.item_outputs[0].0)
            || c.pins.iter().filter(|p| p.out).any(|p| {
                let n = &nets[p.net];
                !n.sinks.is_empty() || n.exports.is_none() || n.relief_only()
            }))
    {
        return None;
    }
    let max = area(c) / (w + 4 + 2 * tw);
    let min = opt_count(&b, data);
    let layout = arrange(&b, data, max, min, through)?;
    let mut a = empty_assembly(&data.plan);
    let spec = parts.options.effective_belt_spec();
    let n = layout.n;
    let top = layout.top;
    let end = top + n as i32 * h - 1;
    b.machine_count = n;
    let bc = b.beacon.as_ref()?;
    for (u, rows) in [(-tw - 2, &layout.left), (w + 2, &layout.right)] {
        for &v in rows {
            let id = a
                .grid
                .place_rect(&bc.beacon, u, v, tw, th, None, |e| {
                    e.quality = crate::dense::quality(&bc.quality);
                    e.items = build_module_insert_plans(
                        &bc.modules_per_beacon,
                        crate::schema::INVENTORY_BEACON_MODULES,
                    );
                })
                .ok()?;
            a.machines.push((id, tw, th));
            a.report.total_beacons += 1;
        }
    }
    let exposed = picks(top, n, h, layout.reverse);
    let max = layout.fractions.iter().copied().fold(0., f64::max);
    let worst = scaled_branch(&b, max, 1);
    // Every hand needs to serve the fastest receiver. Short, common
    // rates can share a branch only when their duties are identical.
    let long = &parts.options.long_inserter_name;
    if m == 3 && !through {
        let (k, r) = &worst.item_inputs[2];
        if parts.ports.inserter_reach(long) != Some(2)
            || parts.hands(2, false, k, *r / towers::ARM_DUTY)?.1 > 1
        {
            return None;
        }
    }
    let (key, rate) = &worst.item_outputs[0];
    let (name, drops) = towers::arms(parts, true, key, *rate)?;
    let limit = parts.hand_limit(name, true, drops, *rate);
    let outlet = Discharge {
        name,
        count: drops,
        limit,
        busy: drops == 1 && b.item_outputs[0].1 > parts.speed * 0.5 * towers::ARM_DUTY,
    };
    if drops > h {
        return None;
    }
    for (i, &pick) in exposed.iter().enumerate() {
        let y = top + h * i as i32;
        machine(&mut a, &b, parts, 0, y, North).ok()?;
        if through {
            through_hands(
                &mut a.grid,
                parts,
                &worst,
                y,
                i % 2 == 1,
                &outlet,
                i + 1 == n,
            )?;
            continue;
        }
        let mut first = y;
        if m >= 3 {
            a.grid
                .place_rect(long, -1, pick, 1, 1, Some(West), |_| {})
                .ok()?;
            first += i32::from(y == pick);
        }
        for item in 0..m.min(2) {
            first += towers::intake(&mut a.grid, parts, &worst, item, (-1, first), West).ok()?;
        }
        if first > y + h {
            return None;
        }
        // This outlet runs north, towards the first receiver.
        if outlet.busy && i == 0 && h > drops {
            outlet.place(&mut a.grid, w, y + drops)?;
        }
        for row in y..y + drops {
            outlet.place(&mut a.grid, w, row)?;
        }
    }
    let mut first = top;
    let mut sources = Vec::new();
    for group in layout.fractions.chunk_by(|a, b| a == b) {
        let span = group.len() as i32 * h;
        let block = scaled_branch(&b, group[0] * group.len() as f64, group.len());
        record(&mut a, &block, 0, first, first + span - 1);
        sources.push(b.index);
        first += span;
    }
    a.report.branch_layouts[0].beacon_count = a.report.total_beacons;
    let mut feeds = Vec::new();
    let g = &mut a.grid;
    if through {
        draw::pair(g, &spec, -2).ok()?;
        run(g, &spec, (-2, 2), end, South).ok()?;
        feeds.extend([-3, -1, w]);
        // Side-load from the west onto the near lane. The short
        // straight stem prevents this T from turning into a bend.
        belt(g, &spec, w, 0, South).ok()?;
        belt(g, &spec, w, 1, East).ok()?;
    } else if m == 1 {
        run(g, &spec, (-2, 0), end, South).ok()?;
        feeds.push(-2);
    } else if m == 2 {
        draw::pair(g, &spec, -2).ok()?;
        run(g, &spec, (-2, 2), end, South).ok()?;
        feeds.extend([-3, -1]);
    } else {
        draw::pair(g, &spec, -1).ok()?;
        belt(g, &spec, -1, 2, West).ok()?;
        run(g, &spec, (-2, 2), end, South).ok()?;
        feeds.extend([-2, 0]);
        feeds.push(-3);
        run(g, &spec, (-3, 0), *exposed.last()?, South).ok()?;
        if exposed.iter().any(|&y| {
            g.entity_at(-3, y)
                .is_none_or(|e| e.name != spec.belt_name && e.name != spec.underground_name)
        }) {
            return None;
        }
    }
    let holes = towers::pockets(g, parts, &spec, w + 1, top, end);
    if through {
        // Filter only the product to the open exit. The remaining
        // ingredient backs up, even if no machine is running.
        run(g, &spec, (w + 1, 0), layout.depth - 1, South).ok()?;
        splitter(g, &spec, w, layout.depth, South, Some("left"), Some(key)).ok()?;
        g.reserve_unused_outlet(w, layout.depth + 1);
        g.reserve_unused_outlet(w + 1, -1);
    } else {
        run(g, &spec, (w + 1, 0), end, North).ok()?;
    }
    for y in holes {
        g.release_outlet(w + 1, y);
    }
    let mut pins = c.pins.clone();
    let (l, t, r, d) = g.occupied_bounds()?;
    let size = (r - l + 1, d - t + 1);
    if t != 0 || d + 1 > layout.depth + i32::from(through) || size.0 * size.1 > area(c) {
        return None;
    }
    for pin in &mut pins {
        pin.offset = if pin.out {
            if through {
                pin.face = South;
            }
            w + 1
        } else {
            feeds[b
                .item_inputs
                .iter()
                .position(|(k, _)| k == &nets[pin.net].item)?]
        } - l;
    }
    if !crate::dense::power::accessible(&a, parts.options) {
        return None;
    }
    Some(Cell {
        a,
        pins,
        origin: (l, t),
        size,
        wet: false,
        sources,
        margin: 0,
        wires: vec![],
    })
}

/// A third ingredient and the product use opposite sides of one belt.
/// Filter the input hand and keep the output drops on the far lane.
/// Alternating the free end of each machine also leaves pole pockets.
fn through_hands(
    grid: &mut GridBuilder,
    parts: &Parts<'_>,
    worst: &BranchSpec,
    y: i32,
    lower: bool,
    outlet: &Discharge<'_>,
    last: bool,
) -> Option<()> {
    let drops = outlet.count;
    let (w, h) = worst.footprint;
    let [(a, u), (b, v), (third, rate)] = worst.item_inputs.as_slice() else {
        return None;
    };
    let pick = &parts.options.inserter_name;
    if !parts.ports.waits_for_hand(pick)
        && parts.can_share(pick, [(a, *u), (b, *v)], towers::ARM_DUTY)
    {
        grid.place_rect(
            pick,
            -1,
            y + if lower { h - 1 } else { 0 },
            1,
            1,
            Some(West),
            |_| {},
        )
        .ok()?;
    } else {
        let mut first = y;
        for item in 0..2 {
            first += towers::intake(grid, parts, worst, item, (-1, first), West).ok()?;
        }
        if first > y + h {
            return None;
        }
    }
    if drops >= h {
        return None;
    }
    let start = y + if lower { h - 1 - drops } else { 0 };
    let count = towers::pickup(grid, parts, third, *rate, (w, start), East, true).ok()?;
    if start + count + drops > y + h {
        return None;
    }
    if last && outlet.busy && count + drops < h {
        outlet.place(grid, w, if lower { y } else { y + h - 1 })?;
    }
    for row in start + count..start + count + drops {
        outlet.place(grid, w, row)?;
    }
    Some(())
}

pub(super) fn apply(g: &mut Graph, data: &Extracted, parts: &Parts<'_>, through: bool) -> bool {
    let mut changed = false;
    for c in &mut g.cells {
        let normal = make(c, data, parts, &g.nets, false);
        if through
            && let Some(both) = make(c, data, parts, &g.nets, true)
            && (both.size.1 <= normal.as_ref().unwrap_or(c).size.1
                || area(&both) < area(normal.as_ref().unwrap_or(c)))
        {
            *c = both;
            changed = true;
        } else if let Some(t) = normal {
            *c = t;
        }
    }
    changed
}
