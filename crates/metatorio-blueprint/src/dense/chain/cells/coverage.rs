//! Re-evaluate each machine after the neighbouring cells have been
//! placed. The flow of each belt cut and the allocation to each receiver
//! remain fixed. Only the duty changes, using the exact discrete exposure
//! profile calculated by the material expansion.
use super::*;
use crate::layout::{BeaconAdjustment, ReceiverLoad};

pub(super) fn certify(g: &Graph, a: &mut Assembly, data: &Extracted) -> Result<()> {
    let Some(template) = data.plan.branches.iter().find_map(|b| b.beacon.as_ref()) else {
        return Ok(());
    };
    let Some(geo) = template.geometry else {
        return Err("缺少辐射范围".into());
    };
    let mut towers = vec![];
    for b in a.plan.branches.iter().filter_map(|b| b.beacon.as_ref()) {
        if b.beacon != template.beacon
            || b.quality != template.quality
            || b.modules_per_beacon != template.modules_per_beacon
        {
            return Err("不同的信标配置不能合并覆盖".into());
        }
    }
    for e in &a.grid.entities {
        if e.name == template.beacon {
            towers.push(crate::verify::top_left(e, geo.beacon_size));
        }
    }
    let r = geo.radius;
    let branches = g.cells.iter().flat_map(|c| {
        c.sources
            .iter()
            .enumerate()
            .map(move |(local, &source)| (c, local, source))
    });
    for (i, (c, local, source)) in branches.enumerate() {
        let b = &mut a.plan.branches[i];
        let row = &mut a.report.branch_layouts[i];
        let mut hits = Vec::with_capacity(b.machine_count);
        for e in a
            .grid
            .entities
            .iter()
            .filter(|e| e.name == b.machine && row.contains_machine(e.position.x, e.position.y))
        {
            let (x, y, w, h) = crate::verify::top_left(e, b.footprint);
            hits.push(
                towers
                    .iter()
                    .filter(|&&(u, v, tw, th)| {
                        u - r < x + w && u + tw + r > x && v - r < y + h && v + th + r > y
                    })
                    .count(),
            );
        }
        if hits.len() != b.machine_count {
            return Err("机器数量与供需图不符".into());
        }
        let old = b.beacon.as_ref().map_or(0, |bc| bc.count_per_machine);
        if hits.iter().all(|&n| n == old) {
            continue;
        }
        if !b.furnace_modes.is_empty() {
            return Err("混合炉组需要保持原定信标覆盖".into());
        }
        let original = &data.plan.branches[source];
        let planned = original
            .beacon
            .as_ref()
            .map_or(0, |bc| bc.count_per_machine);
        let required =
            c.a.report
                .beacon_adjustments
                .iter()
                .find(|a| a.receivers.iter().any(|r| r.branch == local))
                .map_or(b.exact_machines, |audit| audit.required);
        let field = data.exposures.get(source).and_then(|f| f.as_ref());
        let mut audit = BeaconAdjustment {
            recipe: b.recipe.clone(),
            planned_coverage: planned,
            required,
            installed: 0.,
            receivers: vec![],
        };
        let low = *hits.iter().min().ok_or("空信标单元")?;
        let mut demand = 0.;
        for (ordinal, &n) in hits.iter().enumerate() {
            let ratio = if n == planned {
                1.
            } else {
                field
                    .and_then(|field| field.ratio(template, n))
                    .ok_or_else(|| format!("{} 的 {n} 塔覆盖不能保持物料比例", b.recipe))?
            };
            let duty = required / (b.machine_count as f64 * ratio);
            if !(duty > 0. && duty <= 1. + 1e-9) {
                return Err(format!("{} 的局部产能不足", b.recipe));
            }
            audit.receivers.push(ReceiverLoad {
                branch: i,
                ordinal,
                coverage: n,
                relative_capacity: ratio,
                utilization: duty,
            });
            demand += duty;
            audit.installed += ratio;
        }
        b.exact_machines = demand;
        row.exact_machines = demand;
        let mut field = b.beacon.take().unwrap_or_else(|| template.clone());
        // Record the floor in the bank. The witness contains the exact
        // coverage, including individual zero-hit receivers.
        field.count_per_machine = low;
        b.beacon = hits.iter().any(|&n| n != 0).then_some(field);
        a.report
            .beacon_adjustments
            .retain(|p| !p.receivers.iter().any(|l| l.branch == i));
        a.report.beacon_adjustments.push(audit);
    }
    Ok(())
}
