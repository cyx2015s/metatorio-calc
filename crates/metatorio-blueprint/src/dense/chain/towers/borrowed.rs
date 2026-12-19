//! A receiver can use the spillover from a neighbour's existing towers.
//! Keep the original gross flow of this particular cut. Only the machine
//! count and the operating fraction are allowed to change.
use super::*;
use crate::layout::{BeaconAdjustment, ReceiverLoad};

fn from_column(
    a: &Assembly,
    col: i32,
    y: i32,
    h: i32,
    bc: &crate::extract::BranchBeaconSpec,
) -> Option<usize> {
    let g = bc.geometry?;
    let mut towers = BTreeSet::new();
    for row in y - g.radius..y + h + g.radius {
        if let Some(e) = a.grid.entity_at(col, row)
            && e.name == bc.beacon
        {
            towers.insert(e.entity_number);
        }
    }
    Some(towers.len())
}

struct Fit<'a> {
    count: usize,
    top: i32,
    hits: usize,
    ratio: f64,
    exact: f64,
    pickup: &'a str,
    ins: i32,
    unload: &'a str,
    outs: i32,
}

pub(in super::super) fn borrow(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    start: i32,
    level: i32,
) -> Option<(i32, i32)> {
    let b = &block.branch;
    let [(input, r_in)] = b.item_inputs.as_slice() else {
        return None;
    };
    let [(product, r_out)] = b.item_outputs.as_slice() else {
        return None;
    };
    if b.is_direct_drop
        || b.is_spoil_buffer
        || block.channels.is_empty()
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || parts.ports.spoil_ticks(input).is_some()
        || parts.ports.spoil_ticks(product).is_some()
    {
        return None;
    }
    let field = links.exposures.get(b.index)?.as_ref()?;
    let prev = a.report.branch_layouts.last()?;
    let mut bc = a.plan.branches.last()?.beacon.clone()?;
    let g = bc.geometry?;
    let col = prev.x_end + 3;
    let (w, h) = b.footprint;
    let x = col + g.beacon_size.0 + 2;
    if g.radius < 3 || x < start || x > start + 2 {
        return None;
    }
    let aligned = prev.machine_rows?.0.max(level);
    let planned = b.beacon.as_ref().map_or(0, |t| t.count_per_machine);
    let mut best: Option<Fit<'_>> = None;
    for top in [level, aligned] {
        let hits = from_column(a, col, top, h, &bc)?;
        if hits <= planned {
            continue;
        }
        let Some(ratio) = field.ratio(&bc, hits) else {
            continue;
        };
        let required = b.exact_machines / ratio;
        let low = (required - 1e-9).ceil().max(1.) as usize;
        for count in low..=b.machine_count {
            let (pickup, ins) = arms(parts, false, input, *r_in / count as f64)?;
            let (unload, outs) = arms(parts, true, product, *r_out / count as f64)?;
            if ins > h || outs > h {
                continue;
            }
            // A later tower may change this prediction. Final verification
            // recounts every physical hit and checks its module inventory.
            if (1..count).any(|j| from_column(a, col, top + j as i32 * h, h, &bc) != Some(hits)) {
                break;
            }
            let key = (count, top);
            if best.as_ref().is_none_or(|v| key < (v.count, v.top)) {
                best = Some(Fit {
                    count,
                    top,
                    hits,
                    ratio,
                    exact: required,
                    pickup,
                    ins,
                    unload,
                    outs,
                });
            }
            break;
        }
    }
    let Fit {
        count,
        top,
        hits,
        ratio,
        exact,
        pickup,
        ins,
        unload,
        outs,
    } = best?;
    let bottom = top + h * count as i32 - 1;
    let s = parts.options.effective_belt_spec();
    let mut draft = links.clone();
    let mark = a.grid.placement_mark();
    let machines = a.machines.len();
    let built = (|| -> Result<i32> {
        for i in 0..count as i32 {
            let y = top + i * h;
            machine(a, b, parts, x, y, North)?;
            for j in 0..ins {
                a.grid
                    .place_rect(pickup, x - 1, y + j, 1, 1, Some(West), |_| {})
                    .map_err(|e| e.to_string())?;
            }
            let hand = parts.hand_limit(unload, true, outs, *r_out / count as f64);
            for j in 0..outs {
                a.grid
                    .place_rect(unload, x + w, y + j, 1, 1, Some(West), |e| {
                        e.override_stack_size = hand
                    })
                    .map_err(|e| e.to_string())?;
            }
        }
        draft.supply(a, &s, block, input, x - 2, bottom)?;
        let edge = draft.get(product, block.lane(product));
        emit(&mut a.grid, &s, edge, x + w + 1, bottom)?;
        let end = (x + w + 2).max(edge.from.unwrap_or(0) + 1);
        if draft
            .edges
            .values()
            .any(|e| e.from.is_some_and(|i| !a.grid.belt_tile_is_free(i, e.y)))
        {
            return Err("未接续的带头被遮挡".into());
        }
        Ok(end)
    })();
    let Ok(end) = built else {
        a.grid.undo_placement(mark);
        a.machines.truncate(machines);
        return None;
    };
    bc.count_per_machine = hits;
    bc.geometry = Some(metatorio_runtime::beacon_strategy::ResolvedBeaconGeometry {
        count: hits,
        machine_pitch: h,
        dual_sided: false,
        ..g
    });
    let actual = BranchSpec {
        beacon: Some(bc),
        exact_machines: exact,
        machine_count: count,
        ..b.clone()
    };
    let branch = a.plan.branches.len();
    record(a, &actual, x, top, bottom);
    a.report.beacon_adjustments.push(BeaconAdjustment {
        recipe: b.recipe.clone(),
        planned_coverage: planned,
        required: b.exact_machines,
        installed: ratio * count as f64,
        receivers: (0..count)
            .map(|ordinal| ReceiverLoad {
                branch,
                ordinal,
                coverage: hits,
                relative_capacity: ratio,
                utilization: exact / count as f64,
            })
            .collect(),
    });
    *links = draft;
    Some((end, bottom))
}
