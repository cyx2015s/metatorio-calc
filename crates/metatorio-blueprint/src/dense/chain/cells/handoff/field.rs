//! Place supporting beacons in the pockets left by unequal rows. The
//! discrete exposure curve is measured with the original modules, quality,
//! productivity and recipe. Never interpolate across forbidden counts.
use super::*;
use crate::extract::BranchBeaconSpec;

type Bounds = (i32, i32, i32, i32);
struct Site {
    x: i32,
    y: i32,
    mask: u64,
}

fn accepts(b: &BranchSpec, data: &Extracted, field: &BranchBeaconSpec, k: usize) -> bool {
    let planned = b.beacon.as_ref().map_or(0, |v| v.count_per_machine);
    let ratio = if k == planned {
        1.
    } else if let Some(ratio) = data
        .exposures
        .get(b.index)
        .and_then(Option::as_ref)
        .and_then(|v| v.ratio(field, k))
    {
        ratio
    } else {
        return false;
    };
    ratio * b.machine_count as f64 + 1e-10 >= b.exact_machines
}

fn cover(
    sites: &[Site],
    initial: Bounds,
    size: Point,
    required: &[usize],
    penalty: i32,
) -> Option<(Bounds, Vec<usize>)> {
    let mut bounds = initial;
    let mut need = required.to_vec();
    let mut active = (0..sites.len()).collect::<Vec<_>>();
    let mut chosen = Vec::new();
    let (tw, th) = size;
    loop {
        let want = need
            .iter()
            .enumerate()
            .filter(|(_, k)| **k > 0)
            .fold(0u64, |mask, (i, _)| mask | (1 << i));
        if want == 0 {
            return Some((bounds, chosen));
        }
        let (l, t, r, b) = bounds;
        let delta = |s: &Site| {
            (
                l.min(s.x),
                t.min(s.y),
                r.max(s.x + tw - 1),
                b.max(s.y + th - 1),
            )
        };
        let &pick = active
            .iter()
            .filter(|&&i| sites[i].mask & want != 0)
            .min_by_key(|&&i| {
                let s = &sites[i];
                let (x, y, u, v) = delta(s);
                let growth = (u - x + 1) * (v - y + 1) - (r - l + 1) * (b - t + 1);
                let key = match penalty {
                    -1 => (s.x, -s.y),
                    -2 => (-s.x, s.y),
                    -3 => (-s.x, -s.y),
                    -4 => (s.y, s.x),
                    -5 => (-s.y, s.x),
                    _ => (s.x, s.y),
                };
                (
                    growth
                        - (if penalty < 0 { 120 } else { penalty })
                            * (s.mask & want).count_ones() as i32,
                    key,
                )
            })?;
        chosen.push(pick);
        let selected = &sites[pick];
        bounds = delta(selected);
        for (i, k) in need.iter_mut().enumerate() {
            if selected.mask & (1 << i) != 0 {
                *k = k.saturating_sub(1);
            }
        }
        active.retain(|&i| {
            (sites[i].x - selected.x).abs() >= tw || (sites[i].y - selected.y).abs() >= th
        });
    }
}

fn install(
    a: &mut Assembly,
    machines: &[(&BranchSpec, i32, i32)],
    bounds: Bounds,
    data: &Extracted,
) -> Option<Bounds> {
    let Some(bc) = machines.iter().find_map(|(b, _, _)| b.beacon.as_ref()) else {
        // The global beacon audit has nothing to inspect in an
        // unlit factory. Check every local row before choosing its size.
        return machines
            .iter()
            .all(|(row, _, _)| row.exact_machines <= row.machine_count as f64 + 1e-10)
            .then_some(bounds);
    };
    let geo = bc.geometry?;
    let (tw, th) = geo.beacon_size;
    let radius = geo.radius;
    if tw <= 0 || th <= 0 || tw > 16 || th > 16 || radius <= 0 || machines.len() > 64 {
        return None;
    }
    let need = machines
        .iter()
        .map(|(b, _, _)| (usize::from(b.beacon.is_some())..=64).find(|&k| accepts(b, data, bc, k)))
        .collect::<Option<Vec<usize>>>()?;
    if need.iter().all(|&k| k == 0) {
        return Some(bounds);
    }
    let (l, t, r, b) = bounds;
    let mut sites = Vec::new();
    for x in l - tw..=r + 1 {
        for y in t - th..=b + 1 {
            // Leave all open sockets free above the first row. Protect
            // fluid outlets on the two ends of a liquid-fed machine.
            if !(x..x + tw).all(|u| {
                (y..y + th).all(|v| a.grid.is_free(u, v)) && (y >= t || a.grid.is_free(u, t))
            }) {
                continue;
            }
            let mut mask = 0;
            for (i, &(row, u, v)) in machines.iter().enumerate() {
                let (w, h) = row.footprint;
                if !row.fluid_inputs.is_empty()
                    && u < x + tw
                    && x < u + w
                    && y < v + h + 1
                    && y + th > v - 1
                {
                    mask = 0;
                    break;
                }
                if x < u + w + radius
                    && x + tw > u - radius
                    && y < v + h + radius
                    && y + th > v - radius
                {
                    mask |= 1 << i;
                }
            }
            if mask != 0 {
                sites.push(Site { x, y, mask });
            }
        }
    }
    // Pairs and short rows usually have one clear choice. On medium
    // groups try the other tie breaks too. On long rows bound the cost
    // of repeated set-cover passes.
    let extra = (8..=16).contains(&machines.len());
    let (end, chosen) = [12, 120, -1, -2, -3, -4, -5]
        .into_iter()
        .take(if extra { 7 } else { 2 })
        .filter_map(|p| cover(&sites, bounds, (tw, th), &need, p))
        .filter(|(_, chosen)| {
            machines.iter().enumerate().all(|(i, (row, _, _))| {
                let hits = chosen
                    .iter()
                    .filter(|&&j| sites[j].mask & (1 << i) != 0)
                    .count();
                accepts(row, data, bc, hits)
            })
        })
        .min_by_key(|&((l, t, r, b), ref c)| ((r - l + 1) * (b - t + 1), c.len()))?;
    a.report.total_beacons = chosen.len();
    a.report.branch_layouts[0].beacon_count = chosen.len();
    for i in chosen {
        let s = &sites[i];
        let id = a
            .grid
            .place_rect(&bc.beacon, s.x, s.y, tw, th, None, |e| {
                e.quality = crate::dense::quality(&bc.quality);
                e.items = build_module_insert_plans(
                    &bc.modules_per_beacon,
                    crate::schema::INVENTORY_BEACON_MODULES,
                );
            })
            .ok()?;
        a.machines.push((id, tw, th));
    }
    Some(end)
}

// Get a usable port for this particular fluid and recipe. A quarter
// turn of a rectangular producer would also change its contact face.
pub(super) fn direction(
    parts: &Parts<'_>,
    row: &BranchSpec,
    faces: &[Direction],
) -> Option<Direction> {
    let ports = parts.ports.recipe_ports(
        &row.machine,
        &row.recipe,
        &row.fluid_inputs.first()?.0,
        crate::FluidPortKind::Input,
        0,
    );
    let (w, h) = row.footprint;
    [North, South, East, West].into_iter().find(|&d| {
        (w == h || matches!(d, North | South))
            && ports.iter().any(|&i| {
                faces.contains(&crate::fluid_ports::rotate_direction(
                    parts.ports.ports_for(&row.machine)[i].direction,
                    d,
                ))
            })
    })
}

/// Extend the open belt ends through the leading edge of the field.
/// Row indices here are local. Keep their original LP indices until
/// the installed beacon field is certified on the final factory.
pub(super) fn finish(
    mut a: Assembly,
    loads: &[(&BranchSpec, i32, i32)],
    bounds: Bounds,
    sources: Vec<usize>,
    mut pins: Vec<Pin>,
    data: &Extracted,
    parts: &Parts<'_>,
) -> Option<Cell> {
    let (l, t, r, d) = install(&mut a, loads, bounds, data)?;
    let spec = parts.options.effective_belt_spec();
    for p in &mut pins {
        if t < 0 {
            run(
                &mut a.grid,
                &spec,
                (p.offset, t),
                -1,
                if p.out { North } else { South },
            )
            .ok()?;
        }
        if p.offset < l || p.offset > r || a.grid.entity_at(p.offset, t).is_none() {
            return None;
        }
        p.offset -= l;
        p.face = North;
    }
    if !crate::dense::power::accessible(&a, parts.options) {
        return None;
    }
    let wet = loads.iter().any(|(b, _, _)| !b.fluid_inputs.is_empty());
    Some(Cell {
        a,
        pins,
        origin: (l, t),
        size: (r - l + 1, d - t + 1),
        wet,
        sources,
        margin: 0,
        wires: vec![],
    })
}
