//! Retune banks after their real belt cuts are known. Two banks from one
//! solved row may use different profiles. They still have to cover the same
//! gross flow, including their individual allocations to each belt.
use super::*;
use crate::extract::{Extracted, capacity::Curve};
use metatorio_runtime::{beacon_strategy::BeaconRow, document::BeaconLayoutStrategy};

/// A stacked bank feeds several receivers in bursts. Keep the same
/// pickup margin used to size its inserters instead of spending every
/// remaining cycle on a lower tower count. This is a routing heuristic,
/// separate from the material-balance certificate.
fn reserve(parts: &Parts<'_>) -> f64 {
    if parts.options.belt_stack_size > 1 {
        1. / towers::ARM_DUTY
    } else {
        1.
    }
}

fn adjust(b: &mut BranchSpec, curve: &Curve, parts: &Parts<'_>, grow: bool) -> Option<()> {
    let bc = b.beacon.as_ref()?;
    let g = bc.geometry?;
    let (w, h) = b.footprint;
    let template = BeaconRow::new(h, g.machine_pitch, g.beacon_size, g.radius, g.dual_sided);
    // Include endpoints in the estimate. Actual bank placement also
    // evaluates the sharing of complete columns with neighbouring banks.
    let size = |m: usize, geo: metatorio_runtime::beacon_strategy::ResolvedBeaconGeometry| {
        let rows = geo.tower_rows(h, m);
        let cols = 1 + i32::from(geo.dual_sided);
        let bottom = ((m as i32 - 1) * geo.machine_pitch + h)
            .max(rows.last().copied().unwrap_or(0) + geo.beacon_size.1);
        let top = rows.first().copied().unwrap_or(0).min(0);
        let width = w + 4 + geo.beacon_size.0 * cols;
        (
            i64::from(width) * i64::from(bottom - top),
            rows.len() * cols as usize,
            m,
        )
    };
    if g.count != bc.count_per_machine || g.count >= curve.ratios.len() {
        return None;
    }
    let mut best = size(b.machine_count, g);
    let mut choice = None;
    let mut options = vec![
        template.automatic(BeaconLayoutStrategy::SingleColumnDense),
        template.automatic(BeaconLayoutStrategy::SparseBeaconsDenseMachines),
    ];
    // Test alternate offsets without extrapolating a transmission profile.
    // One alignment may lose a single tower at each end of the finite row.
    for (count, &ratio) in curve.ratios.iter().take(g.count).enumerate().skip(2) {
        if let Some(r) = ratio
            && (b.machine_count + usize::from(grow)) as f64 * r + 1e-10 >= b.exact_machines
        {
            let per_side = count as f64
                / if g.dual_sided && count.is_multiple_of(2) {
                    2.
                } else {
                    1.
                };
            options.push(template.for_config(
                count,
                per_side * g.beacon_pitch as f64 / g.machine_pitch as f64,
            ));
        }
    }
    for alt in options.into_iter().flatten().filter(|a| a.count < g.count) {
        let Some(r) = curve.ratios[alt.count] else {
            continue;
        };
        let duty = b.exact_machines / r;
        let n = b
            .machine_count
            .max((duty * reserve(parts) - 1e-10).ceil() as usize);
        if n > b.machine_count + usize::from(grow) {
            continue;
        }
        let mut trial = b.clone();
        trial.exact_machines = duty;
        let bc = trial.beacon.as_mut()?;
        bc.geometry = Some(alt);
        bc.count_per_machine = alt.count;
        bc.share = alt.share;
        let Ok(n) = towers::installed(&trial, parts, 1., n) else {
            continue;
        };
        if n > b.machine_count + usize::from(grow) {
            continue;
        }
        trial.machine_count = n;
        let cost = size(n, alt);
        if cost < best {
            best = cost;
            choice = Some(trial);
        }
    }
    *b = choice?;
    Some(())
}

fn certify(c: &mut Candidate, data: &Extracted, blocks: &[Block]) -> Option<()> {
    if c.plan.branches.len() != blocks.len() {
        return None;
    }
    let mut groups = vec![vec![]; data.plan.branches.len()];
    for (i, block) in blocks.iter().enumerate() {
        groups
            .get_mut(block.branch.index)?
            .push((i, &c.plan.branches[i]));
    }
    for ((b, curve), served) in data.plan.branches.iter().zip(&data.curves).zip(groups) {
        let audit = balance::certificate(b, curve.as_ref(), served)?;
        if audit
            .receivers
            .iter()
            .any(|r| r.coverage != audit.planned_coverage)
        {
            c.layout.beacon_adjustments.push(audit);
        }
    }
    (!c.layout.beacon_adjustments.is_empty()).then_some(())
}

pub(super) fn search(
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    skeleton: &(Vec<Block>, Links),
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    if !data.curves.iter().any(Option::is_some) {
        return;
    }
    let n = skeleton
        .0
        .iter()
        .map(|b| b.branch.machine_count)
        .sum::<usize>();
    let area: i64 = skeleton
        .0
        .iter()
        .map(|b| {
            i64::from(b.branch.footprint.0 * b.branch.footprint.1) * b.branch.machine_count as i64
        })
        .sum();
    // Skip strip templates when the floor is already close to a packed
    // row including its hands, two belts and field.
    if bound.get() <= area * 7 {
        return;
    }
    let multiple = banks::needed(&data.plan, parts);
    let stacked = parts.options.belt_stack_size > 1;
    let mut seen = BTreeSet::new();
    for (grow, bare) in [(false, false), (true, false), (false, true)] {
        let mut view = skeleton.clone();
        let mut extra = parts
            .options
            .search
            .max_extra_machines
            .unwrap_or(usize::MAX)
            .saturating_sub(n.saturating_sub(minimum));
        let mut changed = false;
        for block in &mut view.0 {
            let b = &mut block.branch;
            // A fully booked stacked lane cannot recover from a missed
            // pickup at the next fork. Preserve its burst capacity.
            if stacked
                && b.item_inputs
                    .iter()
                    .chain(&b.item_outputs)
                    .any(|(_, r)| *r + EPS >= 0.5 * parts.speed)
            {
                continue;
            }
            if let Some(curve) = &data.curves[b.index] {
                if bare
                    && let Some(r) = curve.ratios[0]
                    && b.machine_count as f64 * r + 1e-10 >= b.exact_machines * reserve(parts)
                {
                    b.exact_machines /= r;
                    b.beacon = None;
                    changed = true;
                    continue;
                }
                let before = b.machine_count;
                changed |= adjust(b, curve, parts, grow && extra > 0).is_some();
                extra -= b.machine_count - before;
            }
        }
        if !changed {
            continue;
        }
        let key: Vec<_> = view
            .0
            .iter()
            .map(|b| {
                (
                    b.branch.machine_count,
                    b.branch.beacon.as_ref().map(|bc| bc.count_per_machine),
                )
            })
            .collect();
        if !seen.insert(key) {
            continue;
        }
        for pad in 0..=i32::from(multiple && !stacked) {
            if let Ok(mut c) = layout(&data.plan, parts, pad, minimum, true, None, &view)
                && certify(&mut c, data, &view.0).is_some()
            {
                consider(Ok(c));
            }
        }
    }
}

/// Re-evaluate the field after the belt cuts are known, including a
/// bank assembled from two supply lanes. Exposure contains only counts
/// with unchanged gross material yields. A stronger field has to remove
/// a real machine after arm capacity and stack margins are accounted for.
pub(super) fn bank(block: &Block, links: &Links, parts: &Parts<'_>) -> Option<(Block, f64)> {
    let b = &block.branch;
    let field = links.exposures.get(b.index)?.as_ref()?;
    if b.is_direct_drop || b.is_spoil_buffer || b.item_outputs.len() > 1 || b.item_inputs.len() > 4
    {
        return None;
    }
    let base = b.beacon.as_ref().or(links.template.as_ref())?;
    let g = base.geometry?;
    let (w, h) = b.footprint;
    let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
    let active = b.beacon.as_ref().map_or(0, |s| s.count_per_machine);
    if b.machine_count >= 3 && !wet && b.item_inputs.len() <= 3 {
        let template = BeaconRow::new(
            h,
            h + i32::from(b.item_inputs.len() >= 3),
            g.beacon_size,
            g.radius,
            b.item_inputs.len() <= 2,
        );
        let mut best = None;
        let mut score = i64::MAX;
        for strategy in [
            BeaconLayoutStrategy::SingleColumnDense,
            BeaconLayoutStrategy::SparseBeaconsDenseMachines,
            BeaconLayoutStrategy::DualColumnSandwich,
        ] {
            let Some(alt) = template.automatic(strategy) else {
                continue;
            };
            if alt.count <= active {
                continue;
            }
            let Some(ratio) = field.ratio(base, alt.count) else {
                continue;
            };
            if ratio <= 1. + EPS {
                continue;
            }
            let mut copy = block.clone();
            let t = &mut copy.branch;
            let mut bc = base.clone();
            t.exact_machines = b.exact_machines / ratio;
            bc.geometry = Some(alt);
            bc.count_per_machine = alt.count;
            bc.share = alt.share;
            t.beacon = Some(bc);
            let Ok(n) = towers::installed(
                t,
                parts,
                1.,
                (t.exact_machines * reserve(parts) - 1e-9).ceil() as usize,
            ) else {
                continue;
            };
            if n >= b.machine_count {
                continue;
            }
            let rows = alt.tower_rows(h, n);
            let height = (rows.last()? + g.beacon_size.1)
                .max((n as i32 - 1) * alt.machine_pitch + h)
                - rows[0].min(0);
            let old = g.machine_pitch.max(h).min(h + 1) * b.machine_count as i32;
            let cost = i64::from(height)
                * i64::from(w + 4 + g.beacon_size.0 * (1 + i32::from(alt.dual_sided)));
            if height > old || cost >= score {
                continue;
            }
            t.machine_count = n;
            score = cost;
            best = Some((copy, ratio));
        }
        if best.is_some() {
            return best;
        }
    }
    let bc = b.beacon.as_ref()?;
    let mut copy = block.clone();
    adjust(&mut copy.branch, &field.curve(), parts, false)?;
    let ratio = field.ratio(bc, copy.branch.beacon.as_ref()?.count_per_machine)?;
    Some((copy, ratio))
}

pub(super) fn certify_bank(
    a: &mut Assembly,
    original: &BranchSpec,
    actual: &BranchSpec,
    ratio: f64,
) {
    use crate::layout::{BeaconAdjustment, ReceiverLoad};
    let n = actual.machine_count;
    let branch = a.plan.branches.len() - 1;
    a.report.beacon_adjustments.push(BeaconAdjustment {
        recipe: original.recipe.clone(),
        planned_coverage: original.beacon.as_ref().map_or(0, |b| b.count_per_machine),
        required: original.exact_machines,
        installed: ratio * n as f64,
        receivers: (0..n)
            .map(|ordinal| ReceiverLoad {
                branch,
                ordinal,
                coverage: actual.beacon.as_ref().unwrap().count_per_machine,
                relative_capacity: ratio,
                utilization: actual.exact_machines / n as f64,
            })
            .collect(),
    });
}

// A finite row need not reproduce the infinite lattice beyond its ends.
// Enumerate all dense offsets. Keep the endpoint machines independently
// feasible at the assigned per-machine rate. Re-check actual hits after
// placing neighbouring cells, as extra coverage can be non-monotone.
pub(super) fn shorten(
    b: &BranchSpec,
    links: &Links,
    pitch: i32,
    rows: &mut Vec<i32>,
) -> Option<()> {
    let beacon = b.beacon.as_ref()?;
    let geo = beacon.geometry?;
    let profile = links.exposures.get(b.index)?.as_ref()?;
    let n = i32::try_from(b.machine_count).ok()?;
    let h = b.footprint.1;
    let th = geo.beacon_size.1;
    if n < 1 || th <= 0 || b.is_direct_drop || !b.furnace_modes.is_empty() || rows.is_empty() {
        return None;
    }
    let height = (n - 1) * pitch + h;
    let sides = 1 + usize::from(geo.dual_sided);
    let need = profile.ratio(beacon, beacon.count_per_machine)? * b.exact_machines / f64::from(n);
    let start = *rows.first()?;
    let end = *rows.last()? + th;
    let original = height.max(end) - 0.min(start);
    if original <= height {
        return None;
    }
    let mut best = (original, 0, 0);
    let mut choice = None;
    // The first tower must touch the first machine. The last machine
    // is covered by a suffix with the same pitch.
    for y in (1 - geo.radius - th).max(height - original)..(h + geo.radius).min(original) {
        let limit = (original - 1 + y.min(0) - y) / th;
        for count in (1.max((height - h - geo.radius - y).div_euclid(th) + 1))..=limit {
            let depth = height.max(y + th * count) - 0.min(y);
            if depth >= original || depth > best.0 {
                continue;
            }
            let mut hits = 0;
            let mut ok = true;
            for i in 0..n {
                let v = i * pitch;
                let first = (v - geo.radius - y).div_euclid(th).max(0);
                let last = (v + h + geo.radius - 1 - y).div_euclid(th).min(count - 1);
                let k = (last - first + 1).max(0);
                if !profile
                    .ratio(beacon, k as usize * sides)
                    .is_some_and(|r| r + 1e-10 >= need)
                {
                    ok = false;
                    break;
                }
                hits += k;
            }
            let score = (depth, -hits, count);
            if ok && score < best {
                best = score;
                choice = Some((y, count));
            }
        }
    }
    let (y, count) = choice?;
    *rows = (0..count).map(|j| y + j * th).collect();
    Some(())
}
