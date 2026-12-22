//! Alternate receivers across a pair of straight tracks. Each receiver
//! covers one track and leaves a two-tile pocket on the other. The side
//! hand works across the pocket, the end hand works along the track. Both
//! can use the mouths of the tunnel under the next machine.
use super::*;
use crate::extract::capacity::Curve;
use crate::schema::INVENTORY_BEACON_MODULES;

#[derive(Clone, Copy)]
struct Hands<'a> {
    input: &'a str,
    output: &'a str,
    limit: Option<u32>,
}

fn hands<'a>(b: &BranchSpec, parts: &Parts<'a>, share: f64) -> Option<Hands<'a>> {
    let [(key, rate)] = b.item_outputs.as_slice() else {
        return None;
    };

    // End and side hands can fill the same lane. The paired intake uses
    // both lanes but only one arm, so charge it for both ingredients.
    if *rate > parts.speed * 0.5 + EPS {
        return None;
    }
    let (output, 1) = towers::arms(parts, true, key, rate * share)? else {
        return None;
    };
    let input = match b.item_inputs.as_slice() {
        [(key, rate)] if *rate <= parts.speed + EPS => {
            let (name, 1) = towers::arms(parts, false, key, rate * share)? else {
                return None;
            };
            name
        }
        [(a, u), (b, v)] if u.max(*v) <= parts.speed * 0.5 + EPS => {
            let name = parts.options.inserter_name.as_str();
            parts
                .can_share(name, [(a, u * share), (b, v * share)], towers::ARM_DUTY)
                .then_some(name)?
        }
        _ => return None,
    };
    Some(Hands {
        input,
        output,
        limit: parts.hand_limit(output, true, 1, rate * share),
    })
}

#[derive(Clone)]
struct Strip {
    n: usize,
    width: i32,
    height: i32,
    left: i32,
    top: i32,
    towers: Vec<(i32, i32)>,
    hits: Vec<usize>,
}

impl Strip {
    fn bare(b: &BranchSpec, n: usize) -> Self {
        let (w, h) = b.footprint;
        let top = if b.item_inputs.len() == 2 { 2 } else { 0 };
        let tail = if n % 2 == 1 { 2 } else { 0 };
        Self {
            n,
            width: w + 2,
            height: top + n as i32 * h + tail,
            left: 0,
            top,
            towers: vec![],
            hits: vec![0; n],
        }
    }

    fn area(&self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }

    // Peel off towers that stick out at either end. Some end receivers
    // can run more slowly because they share a single uninterrupted feed
    // and collector with the interior. Recompute the physical hits before
    // accepting the work allocation; a gap in the profile is never filled.
    fn crop(&self, b: &BranchSpec, head: bool, tail: bool) -> Option<Self> {
        let g = b.beacon.as_ref()?.geometry?;
        let (w, h) = b.footprint;
        let (tw, th) = g.beacon_size;
        let bare = Self::bare(b, self.n);
        let cut = if head { self.top - bare.top } else { 0 };
        let end = if tail {
            self.top + bare.height - bare.top
        } else {
            self.height
        };
        if cut == 0 && end == self.height {
            return None;
        }
        let mut s = self.clone();
        s.top -= cut;
        s.height = end - cut;
        s.towers.clear();
        for &(u, v) in &self.towers {
            if v >= cut && v + th <= end {
                s.towers.push((u, v - cut));
            } else {
                let r = g.radius;
                for (i, n) in s.hits.iter_mut().enumerate() {
                    let x = s.left + if i % 2 == 0 { 2 } else { 0 };
                    let y = self.top + i as i32 * h;
                    if u - r < x + w && u + tw + r > x && v - r < y + h && v + th + r > y {
                        *n -= 1;
                    }
                }
            }
        }
        (!s.towers.is_empty()).then_some(s)
    }

    fn covered(
        b: &BranchSpec,
        n: usize,
        sides: i32,
        (low, high): (i32, i32),
        bound: i64,
    ) -> Option<Self> {
        let g = b.beacon.as_ref()?.geometry?;
        let (tw, th) = g.beacon_size;
        let r = g.radius;
        let (w, h) = b.footprint;
        // A short-range transmitter can only serve the receivers on
        // its own side. Those are two independent interval problems.
        let shared = r > 2;
        if (!shared && sides < 2)
            || !(1..=256).contains(&r)
            || !(1..=64).contains(&tw)
            || !(1..=64).contains(&th)
        {
            return None;
        }
        let channels = if shared { sides } else { 1 };
        let mut strip = Self::bare(b, n);
        let margin = (((low - 1) / channels) * th + 1 - h - r).max(0);
        let tail = (strip.height - strip.top - n as i32 * h).max(margin);
        strip.top = strip.top.max(margin);
        strip.left = (sides - 1) * tw;
        strip.width += sides * tw;
        if i64::from(strip.width) * i64::from(n as i32 * h) > bound {
            return None;
        }
        let y = |i: usize| strip.top + i as i32 * h;
        let range = |i| (y(i) - r - th + 1, y(i) + h + r, low, high);
        let right = strip.left + w + 2;
        // At most one additional tower pitch to resolve opposing
        // phases at the finite ends. Keep the shortest feasible board.
        'size: for extra in 0..th {
            strip.height = y(n) + tail + extra;
            strip.towers.clear();
            let stride = if shared { 1 } else { 2 };
            for first in 0..stride {
                let receivers = (first..n).step_by(stride);
                let Some(starts) =
                    columns::pack(strip.height, th, channels, receivers.clone().map(range))
                else {
                    continue 'size;
                };
                for i in receivers {
                    let (l, u, _, _) = range(i);
                    strip.hits[i] =
                        starts.partition_point(|&v| v < u) - starts.partition_point(|&v| v < l);
                }
                for (i, v) in starts.into_iter().enumerate() {
                    let left = first == 1 || (channels == 2 && i % 2 == 1);
                    strip.towers.push((if left { 0 } else { right }, v));
                }
            }
            return Some(strip);
        }
        None
    }
}

pub(in crate::dense) fn search(
    base: &FactoryPlan,
    b: &BranchSpec,
    curve: Option<&Curve>,
    parts: &Parts<'_>,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    if b.machine_count < 2
        || b.is_direct_drop
        || b.is_spoil_buffer
        || !b.catalyst_items.is_empty()
        || !b.furnace_modes.is_empty()
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(key, _)| parts.ports.spoil_ticks(key).is_some())
    {
        return;
    }

    let (w, h) = b.footprint;
    if !(2..=64).contains(&w)
        || !(3..=64).contains(&h)
        || h + 1 > parts.options.effective_belt_spec().max_underground_gap
    {
        return;
    }
    let mut strips = vec![];
    if let Some(bc) = &b.beacon {
        // Only capacity breakpoints change the feasible hit counts.
        // Never interpolate across a gap in a mod's discrete profile.
        let mut counts = BTreeSet::from([b.machine_count]);
        if let Some(c) = curve {
            for speed in c.ratios.iter().flatten() {
                counts.insert(((b.exact_machines / speed - 1e-10).ceil() as usize).max(2));
            }
        }
        for n in counts {
            if n > 1024
                || n.saturating_sub(b.machine_count)
                    > parts
                        .options
                        .search
                        .max_extra_machines
                        .unwrap_or(usize::MAX)
            {
                continue;
            }
            if hands(b, parts, 1. / n as f64).is_none() {
                continue;
            }
            let ok = |k| {
                balance::rate(b, curve, k).is_some_and(|v| b.exact_machines <= n as f64 * v + 1e-10)
            };
            if ok(0) {
                strips.push(Strip::bare(b, n));
            }
            let limit = bc
                .count_per_machine
                .max(curve.map_or(0, |c| c.ratios.len().saturating_sub(1)))
                .min(64);
            let mut k = 1;
            while k <= limit {
                if !ok(k) {
                    k += 1;
                    continue;
                }
                let low = k;
                while k < limit && ok(k + 1) {
                    k += 1;
                }
                for sides in 1..=2 {
                    if let Some(s) =
                        Strip::covered(b, n, sides, (low as i32, k as i32), bound.get())
                    {
                        if curve.is_some() {
                            for (head, tail) in [(true, true), (false, true), (true, false)] {
                                if let Some(trim) = s.crop(b, head, tail) {
                                    strips.push(trim);
                                }
                            }
                        }
                        strips.push(s);
                    }
                }
                k += 1;
            }
        }
    } else {
        strips.push(Strip::bare(b, b.machine_count));
    }
    strips.sort_by_key(|s| (s.area(), s.n, s.towers.len()));
    for s in strips {
        if s.area() > bound.get() {
            break;
        }
        let Some(rates) = s
            .hits
            .iter()
            .map(|&k| balance::rate(b, curve, k))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let total = rates.iter().sum::<f64>();
        if total + 1e-10 < b.exact_machines || total <= 0. {
            continue;
        }
        let share = rates.iter().copied().fold(0., f64::max) / total;
        if let Some(arms) = hands(b, parts, share) {
            consider(emit(base, b, curve, parts, arms, s, total));
        }
    }
}

/// Split only at a change in actual coverage. Each subrow gets exactly
/// its fraction of the LP input and output vector. All hands are sized
/// for the fastest receiver, not the mean.
fn allocate(
    a: &mut Assembly,
    b: &BranchSpec,
    curve: Option<&Curve>,
    s: &Strip,
    total: f64,
) -> Result<()> {
    let (_, h) = b.footprint;
    let mut i = 0;
    for group in s.hits.chunk_by(|a, b| a == b) {
        let k = group[0];
        let speed = balance::rate(b, curve, k).ok_or("无有效信标覆盖速率")?;
        let mut unit =
            crate::extract::scaled_branch(b, group.len() as f64 * speed / total, group.len());
        unit.exact_machines /= speed;
        if k == 0 {
            unit.beacon = None;
        } else if let Some(field) = &mut unit.beacon {
            field.count_per_machine = k;
            if let Some(g) = &mut field.geometry {
                g.count = k;
            }
        }
        let x = s.left + if group.len() == 1 && i % 2 == 0 { 2 } else { 0 };
        let y = s.top + i as i32 * h;
        record(a, &unit, x, y, y + group.len() as i32 * h - 1);
        if group.len() > 1 {
            a.report.branch_layouts.last_mut().unwrap().x_end += 2;
        }
        i += group.len();
    }
    if b.beacon.is_some() {
        let proof = balance::certificate(b, curve, a.plan.branches.iter().enumerate())
            .ok_or("交错机排不能保持物料比例")?;
        if proof
            .receivers
            .iter()
            .any(|r| r.coverage != proof.planned_coverage)
        {
            a.report.beacon_adjustments.push(proof);
        }
    }
    Ok(())
}

fn emit(
    base: &FactoryPlan,
    b: &BranchSpec,
    curve: Option<&Curve>,
    parts: &Parts<'_>,
    arms: Hands<'_>,
    s: Strip,
    total: f64,
) -> Result<Candidate> {
    let mut a = empty_assembly(base);
    allocate(&mut a, b, curve, &s, total)?;
    let Strip {
        n,
        top,
        left,
        width,
        height,
        towers,
        ..
    } = s;
    let (w, h) = b.footprint;
    for i in 0..n {
        let y = top + i as i32 * h;
        let x = left + if i % 2 == 0 { 2 } else { 0 };
        machine(&mut a, b, parts, x, y, North)?;
        let mut arm = |x, y, dir, output| {
            let name = if output { arms.output } else { arms.input };
            a.grid
                .place_rect(name, x, y, 1, 1, Some(dir), |e| {
                    if output {
                        e.override_stack_size = arms.limit;
                    }
                })
                .map_err(|e| e.to_string())
        };
        if i % 2 == 0 {
            arm(x - 1, y + h - 2, West, false)?;
            arm(x + w - 1, y + h, North, true)?;
        } else {
            arm(x, y - 1, North, false)?;
            arm(x + w, y + 2, West, true)?;
        }
    }
    let row = &mut a.report.branch_layouts[0];
    if let Some(bc) = &b.beacon {
        let (tw, th) = bc.geometry.ok_or("缺少信标几何")?.beacon_size;
        let modules = build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
        for (x, y) in towers {
            let id = a
                .grid
                .place_rect(&bc.beacon, x, y, tw, th, None, |e| {
                    e.quality = super::super::quality(&bc.quality);
                    e.items = modules.clone();
                })
                .map_err(|e| e.to_string())?;
            a.machines.push((id, tw, th));
            row.beacon_count += 1;
        }
        a.report.total_beacons = row.beacon_count;
    }
    let s = &parts.options.effective_belt_spec();
    let mut start = 0;
    for (i, (key, rate)) in b.item_inputs.iter().enumerate() {
        let x = left + 2 * i as i32;
        a.connector(key, *rate, false, (x, 0), South);
        if b.item_inputs.len() == 2 {
            belt(&mut a.grid, s, x, 0, South)?;
            belt(&mut a.grid, s, x, 1, if i == 0 { East } else { West })?;
            start = 2;
        }
    }
    if start > 0 {
        belt(&mut a.grid, s, left + 1, 1, South)?;
        belt(&mut a.grid, s, left + 1, 2, West)?;
    }
    // An even pair shares the last right-hand pocket. A lone final
    // receiver has a pocket of its own.
    let last = top + (if n % 2 == 0 { n - 1 } else { n }) as i32 * h - 2;
    run(&mut a.grid, s, (left, start), last, South)?;
    let exit = left + w + 1;
    run(&mut a.grid, s, (exit, top + h + 1), height - 1, South)?;
    let (key, rate) = &b.item_outputs[0];
    a.connector(key, *rate, true, (exit, height - 1), South);
    a.complete(b.machine_count, parts.options, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::tests::DATA;
    use crate::extract::BranchBeaconSpec;
    use metatorio_runtime::beacon_strategy::ResolvedBeaconGeometry;

    fn example(radius: i32, tower: (i32, i32), coverage: usize) -> FactoryPlan {
        let mut base = crate::tests::many_plan(1, 8);
        base.branches[0].beacon = Some(BranchBeaconSpec {
            beacon: "field".into(),
            quality: "normal".into(),
            modules_per_beacon: vec![],
            count_per_machine: coverage,
            share: 3.,
            geometry: Some(ResolvedBeaconGeometry {
                radius,
                beacon_size: tower,
                count: coverage,
                share: 3.,
                machine_pitch: 3,
                beacon_pitch: 3,
                offset: 1,
                dual_sided: false,
            }),
        });
        base
    }

    #[test]
    fn short_range_towers_only_serve_the_near_half_of_the_receivers() {
        let p = example(2, (2, 2), 1);
        let b = &p.branches[0];
        assert!(Strip::covered(b, 8, 1, (1, 1), 500).is_none());
        let s = Strip::covered(b, 8, 2, (1, 1), 500).unwrap();
        assert_eq!(s.hits, [1; 8]);
        for i in 0..8 {
            let x = s.left + if i % 2 == 0 { 2 } else { 0 };
            let y = s.top + 3 * i;
            assert_eq!(
                s.towers
                    .iter()
                    .filter(|&&(u, v)| u - 2 < x + 3 && u + 4 > x && v - 2 < y + 3 && v + 4 > y)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn changing_the_ends_requires_a_material_equivalent_point_for_every_hit() {
        let mut p = example(3, (3, 3), 4);
        let b = &mut p.branches[0];
        b.exact_machines = 6.;
        let b = &p.branches[0];
        let s = Strip::covered(b, 8, 1, (4, 4), 500).unwrap();
        let trimmed = s.crop(b, true, true).unwrap();
        assert!(trimmed.area() < s.area());
        assert!(trimmed.hits.iter().any(|&k| k < 4));
        let mut a = empty_assembly(&p);
        assert!(allocate(&mut a, b, None, &trimmed, 8.).is_err());
        let curve = Curve {
            ratios: vec![None, Some(0.5), Some(0.75), Some(0.9), Some(1.)],
        };
        let total = trimmed.hits.iter().map(|&n| curve.ratios[n].unwrap()).sum();
        let mut a = empty_assembly(&p);
        allocate(&mut a, b, Some(&curve), &trimmed, total).unwrap();
        assert_eq!(a.report.beacon_adjustments.len(), 1);
        let witness = &a.report.beacon_adjustments[0];
        assert_eq!(witness.receivers.len(), 8);
        assert!((witness.required - 6.).abs() < 1e-9);
        assert!(
            (a.plan
                .branches
                .iter()
                .map(|r| r.item_outputs[0].1)
                .sum::<f64>()
                - 1.)
                .abs()
                < 1e-9
        );
        assert!(
            a.plan
                .branches
                .iter()
                .all(|r| r.exact_machines <= r.machine_count as f64)
        );
    }

    #[test]
    fn alternating_pockets_require_both_arm_time_and_a_complete_underground_span() {
        let mut p = crate::tests::many_plan(2, 8);
        let b = &mut p.branches[0];
        let mut options = LayoutOptions {
            belt_tier: crate::BeltTier::Yellow,
            ..Default::default()
        };
        options.belt_spec = Some(options.effective_belt_spec().with_max_underground_gap(3));
        let try_build = |b: &BranchSpec, o: &LayoutOptions| {
            let mut made = vec![];
            let parts = Parts {
                options: o,
                ports: &DATA.1,
                speed: o.effective_belt_spec().items_per_sec,
            };
            let base = crate::tests::many_plan(2, 8);
            search(
                &base,
                b,
                None,
                &parts,
                &std::cell::Cell::new(10000),
                &mut |r| made.push(r.unwrap()),
            );
            made
        };
        assert!(try_build(b, &options).is_empty());
        options.belt_spec = None;
        let c = try_build(b, &options).pop().unwrap();
        assert_eq!(c.layout.dimensions(), (5, 26));
        assert!(crate::boundary::measure(&c.plan, &c.layout, &options).is_minimal());
        b.item_inputs[0].1 = 8.;
        assert!(try_build(b, &options).is_empty());
    }
}
