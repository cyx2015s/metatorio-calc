//! Variable receiver loads. Model capacities as multiples of the LP
//! machine and keep each original row's gross material ports independent.
use super::super::balance;
use super::*;
use crate::extract::{capacity::Curve, scaled_branch};
use cover::{bits, touches};
use placement::Random;
use std::ops::Range;

struct Row<'a> {
    ids: Range<usize>,
    branch: &'a BranchSpec,
    curve: Option<&'a Curve>,
    nominal: usize,
    lane: f64,
}

impl Row<'_> {
    fn speed(&self, n: usize) -> Option<f64> {
        balance::rate(self.branch, self.curve, n)
    }

    fn cap(&self, n: usize) -> f64 {
        self.speed(n).unwrap_or(0.).min(self.lane)
    }

    /// Clip before adding: spare capacity behind an overloaded transfer
    /// cannot make up the shortfall of another receiver.
    fn total(&self, counts: &[usize]) -> f64 {
        self.ids.clone().map(|i| self.cap(counts[i])).sum()
    }

    fn ceiling(&self) -> usize {
        self.curve
            .and_then(|c| c.ratios.iter().rposition(Option::is_some))
            .unwrap_or(self.nominal)
    }
    fn unmet(&self, counts: &[usize]) -> u128 {
        if self.nominal == 0 {
            return 0;
        }
        let shortage = self.total(counts) + 1e-10 < self.branch.exact_machines;
        self.ids
            .clone()
            .filter(|&i| {
                self.speed(counts[i]).is_none()
                    || shortage && counts[i] < self.ceiling() && self.cap(counts[i]) < self.lane
            })
            .fold(0, |mask, i| mask | 1u128 << i)
    }
}

fn rows<'a>(p: &'a Problem<'_>, curves: &'a [Option<Curve>]) -> Vec<Row<'a>> {
    let mut first = 0;
    p.base
        .branches
        .iter()
        .zip(curves)
        .map(|(b, c)| {
            let peak = b
                .item_inputs
                .iter()
                .chain(&b.item_outputs)
                .map(|(_, v)| *v)
                .fold(0., f64::max);
            let lane = if peak > 0. {
                0.5 * p.parts.speed * b.exact_machines / peak
            } else {
                f64::INFINITY
            };
            let ids = first..first + b.machine_count;
            first = ids.end;
            Row {
                ids,
                branch: b,
                curve: c.as_ref(),
                nominal: b.beacon.as_ref().map_or(0, |b| b.count_per_machine),
                lane,
            }
        })
        .collect()
}

/// Greedy multicover with an exact stopping test. A neighbouring receiver
/// may accept an extra hit even after its row is satisfied. Re-evaluate
/// the whole curve after each placement, including any loss of speed.
fn cover_rows(
    p: &Problem<'_>,
    rows: &[Row<'_>],
    f: &mut Floor,
    rng: &mut Random,
) -> Option<Vec<usize>> {
    let mut sites = cover::sites(p, f, rng)?;
    let mut counts = vec![0; p.units.len()];
    let max: Vec<_> = rows
        .iter()
        .flat_map(|r| std::iter::repeat_n(r.ceiling(), r.ids.len()))
        .collect();
    let mut saturated = 0u128;
    let mut selected = vec![];
    loop {
        let need = rows.iter().fold(0, |mask, row| mask | row.unmet(&counts));
        if need == 0 {
            break;
        }
        let mut best = None;
        let mut score = 0;
        for site in &sites {
            let hits = (site.hits & need).count_ones();
            if hits == 0 {
                continue;
            }
            let value = hits * 1024 + site.hits.count_ones() * 8 + 255 - site.penalty.min(255);
            if value > score {
                best = Some(*site);
                score = value;
            }
        }
        let chosen = best?;
        for i in bits(chosen.hits) {
            counts[i] += 1;
            if counts[i] == max[i] {
                saturated |= 1u128 << i;
            }
        }
        sites.retain(|s| s.hits & saturated == 0 && !touches(s.rect, chosen.rect, 0));
        selected.push(chosen);
    }
    // Remove sites made redundant by later sharing. Recheck the actual
    // remaining counts; no monotonicity assumption on modded profiles.
    for s in selected.into_iter().rev() {
        for i in bits(s.hits) {
            counts[i] -= 1;
        }
        if rows
            .iter()
            .any(|r| r.unmet(&counts) != 0 || r.total(&counts) + 1e-10 < r.branch.exact_machines)
        {
            for i in bits(s.hits) {
                counts[i] += 1;
            }
            f.towers.push((s.hits.trailing_zeros() as usize, s.rect));
        }
    }
    Some(counts)
}

/// If v(k) = r(k) v(LP) and q is the LP quantity, give i the fraction
/// s_i = min(r_i,lane) / sum_j min(r_j,lane). Then u_i = q s_i / r_i
/// is at most one, and sum_i u_i v(k_i) = q v(LP), port by port.
fn allocate(base: &FactoryPlan, rows: &[Row<'_>], counts: &[usize]) -> Option<FactoryPlan> {
    let mut plan = base.clone();
    plan.branches.clear();
    let mut changed = false;
    for row in rows {
        let total = row.total(counts);
        if total + 1e-10 < row.branch.exact_machines || !total.is_finite() || total <= 0. {
            return None;
        }
        for i in row.ids.clone() {
            let n = counts[i];
            let speed = row.speed(n)?;
            let share = row.cap(n) / total;
            let mut unit = scaled_branch(row.branch, share, 1);
            unit.exact_machines /= speed;
            if !unit.exact_machines.is_finite()
                || unit.exact_machines > 1. + 1e-9
                || unit.exact_machines <= 0.
            {
                return None;
            }
            if n != row.nominal {
                changed = true;
                if n == 0 {
                    unit.beacon = None;
                } else {
                    let b = unit.beacon.as_mut()?;
                    b.count_per_machine = n;
                    b.geometry.as_mut()?.count = n;
                }
            }
            unit.index = i;
            plan.branches.push(unit);
        }
    }
    changed.then_some(plan)
}

/// Verify the materialized rows after any lane balancing and record their
/// witness. Geometry and actual module inventories are independently
/// checked on the emitted blueprint by verify_generated.
fn certify(c: &mut Candidate, rows: &[Row<'_>]) -> Option<()> {
    for r in rows {
        let units = c.plan.branches.get(r.ids.clone())?;
        if units.iter().any(|u| u.machine_count != 1) {
            return None;
        }
        let audit = balance::certificate(r.branch, r.curve, r.ids.clone().zip(units))?;
        if audit.receivers.iter().any(|u| u.coverage != r.nominal) {
            c.layout.beacon_adjustments.push(audit);
        }
    }
    Some(())
}

fn extra(
    p: &Problem<'_>,
    curves: &[Option<Curve>],
    minimum: usize,
    variant: usize,
) -> Option<FactoryPlan> {
    let mut available = p
        .parts
        .options
        .search
        .max_extra_machines
        .unwrap_or(usize::MAX)
        .saturating_sub(p.units.len().saturating_sub(minimum));
    available = available.min(MAX_FLOOR_MACHINES - p.units.len());
    let mut gains = vec![];
    for (i, b) in p.base.branches.iter().enumerate() {
        let Some(curve) = &curves[i] else {
            continue;
        };
        let exposures = |m: usize| {
            curve
                .ratios
                .iter()
                .enumerate()
                .find(|(_, v)| v.is_some_and(|r| r * m as f64 + 1e-10 >= b.exact_machines))
                .map(|(k, _)| m * k)
        };
        let n = b.machine_count;
        if let Some(gain) = exposures(n)?.checked_sub(exposures(n + 1)?)
            && gain > 0
        {
            gains.push((gain, i));
        }
    }
    if available == 0 || gains.is_empty() {
        return None;
    }
    gains.sort_unstable_by_key(|&(g, _)| std::cmp::Reverse(g));
    let mut plan = p.base.clone();
    if variant == 0 {
        plan.branches[gains[0].1].machine_count += 1;
    } else {
        for &(_, i) in gains.iter().take(available.min(2)) {
            plan.branches[i].machine_count += 1;
        }
    }
    Some(plan)
}

/// Try a smaller floor when the evaluated profile really can replace
/// a receiver. The subsequent cover must achieve it on this exact floor.
fn fewer(p: &Problem<'_>, curves: &[Option<Curve>]) -> Option<FactoryPlan> {
    let mut plan = p.base.clone();
    let mut changed = false;
    for (b, row) in plan.branches.iter_mut().zip(rows(p, curves)) {
        if b.machine_count < 2 || b.is_direct_drop {
            continue;
        }
        if (row.nominal + 1..=row.ceiling())
            .any(|n| row.cap(n) * (b.machine_count - 1) as f64 + 1e-10 >= b.exact_machines)
        {
            b.machine_count -= 1;
            changed = true;
        }
    }
    changed.then_some(plan)
}

/// Spend the same placement budget across fixed loads, shared coverage
/// and selected receivers outside all beacon fields. Keep the latter two
/// independent: a useful route sometimes needs an extra tower to reduce
/// the number of arms on a particular face.
pub(super) fn explore(
    p: &Problem<'_>,
    curves: &[Option<Curve>],
    minimum: usize,
    bound: &Cell<i64>,
    trials: usize,
    consider: &mut impl FnMut(Result<Candidate>),
    late: &mut Finalists,
) -> usize {
    if trials < 2 || p.units.len() > 32 || p.stream.is_some() || !curves.iter().any(Option::is_some)
    {
        return trials;
    }
    let mut covered = curves.to_vec();
    let mut optional = false;
    for c in covered.iter_mut().flatten() {
        optional |= c.ratios[0].take().is_some();
    }
    let budget = trials.div_ceil(2);
    let first = search(p, curves, minimum, bound, budget, consider, late);
    let more = if optional { trials / 4 } else { 0 };
    let second = (more > 0)
        .then(|| search(p, &covered, minimum, bound, more, consider, late))
        .flatten();
    // A new outline may cut through a tower. Let both families finish
    // before lowering the area bound with this more expensive pass.
    for (route, source) in [first, second].into_iter().flatten() {
        if let Some(original) = Problem::new(&source, p.parts) {
            repack(
                &original,
                curves,
                minimum,
                bound,
                route,
                consider,
                Some(late),
            );
        }
    }
    trials - budget - more
}

fn search(
    p: &Problem<'_>,
    curves: &[Option<Curve>],
    minimum: usize,
    bound: &Cell<i64>,
    trials: usize,
    consider: &mut impl FnMut(Result<Candidate>),
    late: &mut Finalists,
) -> Option<(Replay, FactoryPlan)> {
    let mut rng = Random::new(p.parts.options.search.seed);
    let alternatives: Vec<_> = (0..2)
        .filter_map(|v| extra(p, curves, minimum, v))
        .chain(fewer(p, curves))
        .collect();
    let variants: Vec<_> = alternatives
        .iter()
        .filter_map(|plan| Problem::new(plan, p.parts))
        .collect();
    let mut pressure = vec![0; p.nets.len() + 1];
    let mut routes = 0;
    let mut attempts = 0;
    let mut pending = Alternatives::new();
    let mut incumbent = None;
    for trial in 0..trials {
        let p = if !variants.is_empty() && trial % 3 == 2 {
            &variants[(trial / 3) % variants.len()]
        } else {
            p
        };
        let grouped = p.units.len() > 20;
        let mut shape = if grouped {
            placement::grouped(p, &mut rng, trial, trial % 3 == 0, false)
        } else if trial % 5 == 4 {
            let Some(f) = beacon::cluster(p, &mut rng, trial) else {
                continue;
            };
            f
        } else {
            placement::sample(p, &mut rng, trial, trial % 3 == 1)
        };
        if trial % 5 != 4 && trial % 4 != 0 {
            // Leave the search room to put a transmitter outside the
            // machine hull. The squeeze pass can take those tiles back.
            let x = rng.index(4) as i32;
            let y = rng.index(4) as i32;
            for r in &mut shape.rects {
                r.p.0 += x;
                r.p.1 += y;
            }
            shape.w += x + rng.index(4) as i32;
            shape.h += y + rng.index(4) as i32;
        }
        if shape.area() > bound.get().min(8000) {
            continue;
        }
        let targets = rows(p, curves);
        let Some(counts) = cover_rows(p, &targets, &mut shape, &mut rng) else {
            continue;
        };
        let Some(plan) = allocate(p.base, &targets, &counts) else {
            continue;
        };
        let Some(actual) = Problem::new(&plan, p.parts) else {
            continue;
        };
        pressure.resize(actual.nets.len() + 1, 0);
        attempts += 1;
        if let Some(mut t) = route_trial(
            &actual,
            shape,
            &mut pressure,
            &mut rng,
            minimum,
            &mut routes,
        ) && let Ok(c) = &mut t.result
            && certify(c, &targets).is_some()
            && let Some(next) = pending.offer(t, (plan, p), bound, consider)
        {
            incumbent = Some(next);
        }
        if grouped && attempts >= 70 {
            break;
        }
    }
    let compact = |route: &mut Replay,
                   plan: &FactoryPlan,
                   source: &Problem<'_>,
                   area: &Cell<i64>,
                   submit: &mut dyn FnMut(Result<Candidate>)| {
        let actual = Problem::new(plan, source.parts)?;
        let targets = rows(source, curves);
        route.squeeze(&actual, minimum, area, 60, &mut |r| {
            if let Ok(mut c) = r
                && certify(&mut c, &targets).is_some()
            {
                submit(Ok(c));
            }
        });
        Some(())
    };
    pending.refine(late, |mut route, (plan, source), area, submit| {
        if compact(&mut route, &plan, source, area, submit).is_some() {
            repack(source, curves, minimum, area, route, submit, None);
        }
    });
    let (mut route, (plan, source)) = incumbent?;
    compact(&mut route, &plan, source, bound, consider)?;
    late.retry(&route, bound, |mut other, local, submit| {
        compact(&mut other, &plan, source, local, submit);
    });
    Some((route, source.base.clone()))
}

/// A fixed reroute can only close gaps that contain no building. Try cuts
/// through the transmitters as well, retaining the receiver coordinates on
/// either side. Reconstruct the entire field and reallocate the solved
/// loads before considering any new route.
pub(super) fn repack(
    p: &Problem<'_>,
    curves: &[Option<Curve>],
    minimum: usize,
    bound: &Cell<i64>,
    mut replay: Replay,
    consider: &mut dyn FnMut(Result<Candidate>),
    mut late: Option<&mut Finalists>,
) {
    if p.stream.is_some() || p.units.len() > 32 || !curves.iter().any(Option::is_some) {
        return;
    }
    let targets = rows(p, curves);
    let mut rng = replay.seed;
    let mut routes = 0;
    let mut budget = if p.units.len() > 20 { 16 } else { 48 };
    'next: loop {
        replay.shape.towers.clear();
        for mut g in placement::cuts(&replay.shape) {
            if g.area() >= bound.get() {
                continue;
            }
            if budget == 0 {
                break;
            }
            budget -= 1;
            let Some(counts) = cover_rows(p, &targets, &mut g, &mut rng) else {
                continue;
            };
            let Some(plan) = allocate(p.base, &targets, &counts) else {
                continue;
            };
            let Some(problem) = Problem::new(&plan, p.parts) else {
                continue;
            };
            let mut pressure = replay.pressure.clone();
            pressure.resize(problem.nets.len() + 1, 0);
            let mut seed = replay.seed;
            if let Some(t) =
                route_trial(&problem, g, &mut pressure, &mut seed, minimum, &mut routes)
                && let Ok(mut c) = t.result
                && certify(&mut c, &targets).is_some()
            {
                if let Some(queued) = &mut late
                    && matches!(t.route.pass, items::Pass::Contacts)
                {
                    queued.keep(c);
                    continue;
                }
                let old = bound.get();
                consider(Ok(c));
                if bound.get() < old {
                    replay = t.route;
                    continue 'next;
                }
            }
        }
        return;
    }
}
