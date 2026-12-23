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

fn arrange(b: &BranchSpec, data: &Extracted, max_depth: i32, min: usize) -> Option<Columns> {
    let base = b.beacon.as_ref()?;
    let geo = base.geometry?;
    let th = geo.beacon_size.1;
    let h = b.footprint.1;
    let third = b.item_inputs.len() > 2;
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
                data.exposures[b.index]
                    .as_ref()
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
                let mut anchor = if b.item_inputs.len() == 3 { 1 } else { 2 };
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

fn make(c: &Cell, data: &Extracted, parts: &Parts<'_>, nets: &[Net]) -> Option<Cell> {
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
    {
        return None;
    }
    geo.dual_sided = true;
    let (w, h) = b.footprint;
    let max = area(c) / (w + 4 + 2 * tw);
    let min = opt_count(&b, data);
    let layout = arrange(&b, data, max, min)?;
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
    if m == 3 {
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
    if drops > h {
        return None;
    }
    for (i, &pick) in exposed.iter().enumerate() {
        let y = top + h * i as i32;
        machine(&mut a, &b, parts, 0, y, North).ok()?;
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
        for y in y..y + drops {
            a.grid
                .place_rect(name, w, y, 1, 1, Some(West), |e| {
                    e.override_stack_size = limit
                })
                .ok()?;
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
    if m == 1 {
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
    run(g, &spec, (w + 1, 0), end, North).ok()?;
    for y in holes {
        g.release_outlet(w + 1, y);
    }
    let mut pins = c.pins.clone();
    let (l, t, r, d) = g.occupied_bounds()?;
    let size = (r - l + 1, d - t + 1);
    if t != 0 || d + 1 > layout.depth || size.0 * size.1 > area(c) {
        return None;
    }
    for pin in &mut pins {
        pin.offset = if pin.out {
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

pub(super) fn apply(g: &mut Graph, data: &Extracted, parts: &Parts<'_>) {
    for c in &mut g.cells {
        if let Some(t) = make(c, data, parts, &g.nets) {
            *c = t;
        }
    }
}
