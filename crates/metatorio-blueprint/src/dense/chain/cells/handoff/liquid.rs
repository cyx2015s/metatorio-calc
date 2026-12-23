//! Stack a fluid-only step between rows of transmitters. No belt
//! cuts cross this cell boundary. Its entire solved rate still has to
//! pass the receiver checks after the neighbouring rows are placed.
use super::*;

fn lateral(b: &BranchSpec, parts: &Parts<'_>) -> bool {
    let (w, h) = b.footprint;
    if w != h || w < 2 {
        return false;
    }
    for (input, fluids) in [(true, &b.fluid_inputs), (false, &b.fluid_outputs)] {
        for (i, (key, _)) in fluids.iter().enumerate() {
            let port = if input {
                parts
                    .ports
                    .input_port_for_recipe(&b.machine, &b.recipe, key, i)
            } else {
                parts
                    .ports
                    .output_port_for_recipe(&b.machine, &b.recipe, key, i)
            };
            let Some(p) = port else {
                return false;
            };
            let ((x, _), _) = crate::fluid_ports::external_pipe_tile(0, 0, w, h, East, p);
            if x != -1 && x != w {
                return false;
            }
        }
    }
    true
}

fn stack(index: usize, data: &Extracted, parts: &Parts<'_>, available: i32) -> Option<Cell> {
    let b = &data.plan.branches[index];
    if b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty()
        || !b.item_inputs.is_empty()
        || !b.item_outputs.is_empty()
        || b.beacon.is_some()
        || b.is_direct_drop
        || !b.furnace_modes.is_empty()
        || !lateral(b, parts)
    {
        return None;
    }
    let field = data.exposures.get(index)?.as_ref()?;
    let template = data.plan.branches.iter().find_map(|b| b.beacon.as_ref())?;
    let geo = template.geometry?;
    let (tw, th) = geo.beacon_size;
    let (w, h) = b.footprint;
    // In this range only the two adjacent rows can touch a receiver.
    // The final check also sees towers belonging to other cells.
    let pitch = h + th;
    if tw < 1 || !(1..=16).contains(&th) || geo.radius <= 0 || geo.radius > pitch {
        return None;
    }
    let mut best = None;
    for cols in 1..=(w / tw).min(32) {
        let Some(gain) = field.ratio(template, 2 * cols as usize) else {
            continue;
        };
        let n = (b.exact_machines / gain - 1e-9).ceil().max(1.) as i32;
        if n as usize > b.machine_count.min(crate::dense::MAX_BANKS) {
            continue;
        }
        let depth = n * pitch + th;
        if depth + pitch <= available {
            best = Some(best.map_or((depth, cols, n), |old: (i32, i32, i32)| {
                old.min((depth, cols, n))
            }));
        }
    }
    let (depth, cols, n) = best?;
    let mut a = empty_assembly(&data.plan);
    let mut row = b.clone();
    row.machine_count = n as usize;
    for i in 0..=n {
        let y = i * pitch;
        for j in 0..cols {
            let x = (w - cols * tw) / 2 + j * tw;
            let id = a
                .grid
                .place_rect(&template.beacon, x, y, tw, th, None, |e| {
                    e.quality = crate::dense::quality(&template.quality);
                    e.items = build_module_insert_plans(
                        &template.modules_per_beacon,
                        crate::schema::INVENTORY_BEACON_MODULES,
                    );
                })
                .ok()?;
            a.machines.push((id, tw, th));
            a.report.total_beacons += 1;
        }
        if i < n {
            machine(&mut a, &row, parts, 0, y + th, East).ok()?;
        }
    }
    record(&mut a, &row, 0, th, depth - th - 1);
    a.report.branch_layouts[0].beacon_count = a.report.total_beacons;
    if !crate::dense::power::accessible(&a, parts.options) {
        return None;
    }
    Some(Cell {
        a,
        wet: true,
        size: (w, depth),
        origin: (0, 0),
        sources: vec![index],
        pins: vec![],
        wires: vec![],
        margin: 0,
    })
}

/// Group by LP source, never just by machine or recipe name. A step
/// that also has a solid outlet or is already embedded in a handoff
/// cannot be reclaimed here.
pub(super) fn condense(g: &Graph, data: &Extracted, parts: &Parts<'_>) -> Option<Graph> {
    if data.exposures.is_empty() || g.cells.len() < 10 {
        return None;
    }
    let mut groups = BTreeMap::<usize, Vec<usize>>::new();
    for (i, c) in g.cells.iter().enumerate() {
        if let [j] = c.sources[..]
            && c.wet
            && c.pins.is_empty()
            && c.wires.is_empty()
            && c.a.report.metered_inputs.is_empty()
            && data.exposures.get(j).is_some_and(Option::is_some)
        {
            groups.entry(j).or_default().push(i);
        }
    }
    let mut copy = None;
    let mut retired = BTreeSet::new();
    for (j, idx) in groups {
        if idx.len() < 2 || g.cells.iter().filter(|c| c.sources.contains(&j)).count() != idx.len() {
            continue;
        }
        let old = idx.iter().map(|&i| g.cells[i].size.1 + 1).sum::<i32>();
        let Some(c) = stack(j, data, parts, old) else {
            continue;
        };
        copy.get_or_insert_with(|| g.clone()).cells[idx[0]] = c;
        retired.extend(idx.into_iter().skip(1));
    }
    let mut result = copy?;
    let mut j = 0;
    result.cells.retain(|_| {
        j += 1;
        !retired.contains(&(j - 1))
    });
    result.reindex(&BTreeSet::new());
    Some(result)
}
