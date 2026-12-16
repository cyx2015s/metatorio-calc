//! A productive fuel cycle and a separate material catalyst can coexist.
//! One small return lane keeps the burners alive. The other outlet feeds
//! the expensive consumers without circulating their whole load through
//! the fuel loop. The catalyst still has a private return per receiver.
//! Recognize roles by material incidence, including the startup fuel.
use super::super::feedback;
use super::*;
use crate::layout::freshness::OutletLimit;

type Flow = (String, f64);
fn rate(items: &[Flow], key: &str) -> f64 {
    items.iter().find(|(k, _)| k == key).map_or(0., |v| v.1)
}
fn consumes(b: &BranchSpec, k: &str) -> bool {
    rate(&b.item_inputs, k) > EPS
}
fn makes(b: &BranchSpec, k: &str) -> bool {
    rate(&b.item_outputs, k) > EPS
}

struct Source<'a> {
    branch: &'a BranchSpec,
    product: &'a Flow,
    residual: &'a Flow,
}

struct Cycle<'a> {
    fuel: &'a str,
    intermediate: &'a str,
    catalyst: &'a str,
    sources: Vec<Source<'a>>,
    convert: &'a BranchSpec,
    renew: &'a BranchSpec,
    propagate: &'a BranchSpec,
    finish: &'a BranchSpec,
    drain: Option<&'a BranchSpec>,
}

impl<'a> Cycle<'a> {
    fn find(plan: &'a FactoryPlan, parts: &Parts<'_>) -> Option<Self> {
        let bs = &plan.branches;
        if parts.options.belt_stack_size != 1
            || !plan.overflow_fluids.is_empty()
            || !plan.terrain_demand_fluids.is_empty()
            || bs.iter().any(|b| {
                b.is_spoil_buffer
                    || b.beacon.is_some()
                    || b.machine_count == 0
                    || b.machine_count > 64
                    || !b.fluid_outputs.is_empty()
                    || b.footprint.0 < 2
                    || b.footprint.1 < 2
            })
        {
            return None;
        }
        let fuel = plan
            .cold_start_loops
            .iter()
            .flat_map(|c| &c.seeds)
            .find(|s| s.fuel)?
            .item
            .as_str();
        let renew = bs.iter().find(|b| consumes(b, fuel) && makes(b, fuel))?;
        let intermediate = renew.item_inputs.iter().find(|v| v.0 != fuel)?.0.as_str();
        let convert = bs
            .iter()
            .find(|b| makes(b, intermediate) && consumes(b, fuel))?;
        let propagate = bs.iter().find(|b| {
            consumes(b, fuel)
                && b.item_outputs
                    .iter()
                    .any(|(k, _)| k != fuel && consumes(b, k))
        })?;
        let catalyst = propagate.item_outputs.first()?.0.as_str();
        let finish = bs
            .iter()
            .find(|b| consumes(b, fuel) && consumes(b, intermediate) && consumes(b, catalyst))?;
        let drain = bs.iter().find(|b| b.is_direct_drop && consumes(b, fuel));
        let mut sources = Vec::new();
        for (k, _) in &convert.item_inputs {
            if k == fuel {
                continue;
            }
            let branch = bs.iter().find(|b| makes(b, k))?;
            if branch.item_inputs.len() != 1
                || branch.item_outputs.len() != 2
                || branch.is_direct_drop
                || !branch.fluid_inputs.is_empty()
                || rate(&plan.external_items, &branch.item_inputs[0].0) <= EPS
            {
                return None;
            }
            let product = branch.item_outputs.iter().find(|v| &v.0 == k)?;
            let residual = branch.item_outputs.iter().find(|v| &v.0 != k)?;
            sources.push(Source {
                branch,
                product,
                residual,
            });
        }
        let (w, h) = convert.footprint;
        if w < 3
            || h < 3
            || !(1..=2).contains(&sources.len())
            || renew.item_inputs.len() != 2
            || propagate.item_inputs.len() != 2
            || !consumes(propagate, catalyst)
            || propagate.fluid_inputs.len() > 1
            || finish.item_inputs.len() != 3
            || [convert, renew, propagate, finish].iter().any(|b| {
                b.item_outputs.len() != 1
                    || b.footprint.0 < 3
                    || b.footprint.1 != h
                    || b.is_direct_drop
            })
            || [convert, renew, finish]
                .iter()
                .any(|b| !b.fluid_inputs.is_empty())
            || drain.is_some_and(|b| {
                b.item_inputs.len() != 1
                    || b.item_outputs.len() != 1
                    || b.machine_count != 1
                    || !b.fluid_inputs.is_empty()
            })
            || parts
                .ports
                .recipe_output_stats(&propagate.recipe)
                .is_some_and(|s| s.var_per_craft > 0.)
            || rate(&propagate.item_outputs, catalyst)
                <= rate(&propagate.item_inputs, catalyst) + EPS
        {
            return None;
        }
        let mut used = BTreeSet::from([convert.index, renew.index, propagate.index, finish.index]);
        if let Some(b) = drain {
            used.insert(b.index);
        }
        for s in &sources {
            used.insert(s.branch.index);
        }
        if used.len() != bs.len() {
            return None;
        }
        sources.sort_by(|a, b| a.product.1.total_cmp(&b.product.1));
        Some(Self {
            fuel,
            intermediate,
            catalyst,
            sources,
            convert,
            renew,
            propagate,
            finish,
            drain,
        })
    }
}

fn hand(
    a: &mut Assembly,
    parts: &Parts<'_>,
    at: (i32, i32),
    dir: Direction,
    reach: i32,
    product: &str,
    output: bool,
    load: f64,
) -> Result<u32> {
    let (arm, count) = parts
        .hands(reach, output, product, load)
        .ok_or("缺少循环供料臂")?;
    if count != 1 || output && !parts.ports.can_filter(arm) {
        return Err(format!("{product} 臂位运量不足 {load}"));
    }
    let one = parts
        .ports
        .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(1));
    a.grid
        .place_rect(arm, at.0, at.1, 1, 1, Some(dir), |e| {
            if load <= one + EPS {
                e.override_stack_size = Some(1);
            }
            if output {
                feedback::filter(e, product);
            }
        })
        .map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
enum Pocket {
    Return,
    Through,
    Finish { relay: bool },
}

// The two devices on opposite sides of a maintenance gap may share one
// bin. Do not count its contents towards the measured product output.
fn row(
    a: &mut Assembly,
    b: &BranchSpec,
    parts: &Parts<'_>,
    start: i32,
    y: i32,
    dir: Direction,
    shares: &[f64],
    residue: &str,
    inset: Option<Pocket>,
) -> Result<Vec<i32>> {
    let (w, h) = b.footprint;
    let mut sites = Vec::new();
    let n = shares.len();
    let mut x = start;
    for (i, &share) in shares.iter().enumerate() {
        let part = crate::extract::scaled_branch(b, share, 1);
        machine(a, &part, parts, x, y, dir)?;
        record(a, &part, x, y, y + h - 1);
        sites.push(x);
        if let Some(pocket) = inset {
            // A short tunnel hides the bin under an existing approach.
            // Only move the contacts when both ends remain usable.
            // At the last receiver move the bin to the outside so
            // that the gate and the reader use two ordinary belt tiles.
            let (face, col) = match pocket {
                Pocket::Return => (North, x + i32::from(i != 0)),
                Pocket::Through => (South, x + 1),
                Pocket::Finish { relay } => (
                    South,
                    x + 1 + i32::from(i + 1 == n) - i32::from(i == 0 && relay),
                ),
            };
            let (contact, bin) = if face == South {
                (y + h, y + h + 1)
            } else {
                (y - 1, y - 2)
            };
            hand(
                a,
                parts,
                (col, contact),
                face.opposite(),
                1,
                residue,
                true,
                0.,
            )?;
            a.grid
                .place_rect("steel-chest", col, bin, 1, 1, None, |_| {})
                .map_err(|e| e.to_string())?;
            a.report.cleanup_chests += 1;
            let gap = match pocket {
                // Leave a normal belt tile before the final fuel contact.
                Pocket::Through => (n - i).is_multiple_of(2),
                _ => face == South && i % 2 == 0 && i + 1 < n,
            };
            x += w + i32::from(gap);
            continue;
        }
        let right = i % 2 == 0;
        let col = if right { x + w } else { x - 1 };
        let side = if right { West } else { East };
        hand(a, parts, (col, y + 1), side, 1, residue, true, 0.)?;
        if right {
            a.grid
                .place_rect("steel-chest", col + 1, y + 1, 1, 1, None, |_| {})
                .map_err(|e| e.to_string())?;
            a.report.cleanup_chests += 1;
        }
        x += w + if right { 3 } else { 0 };
    }
    Ok(sites)
}

fn after(sites: &[i32], b: &BranchSpec, inset: bool) -> i32 {
    sites.last().unwrap() + b.footprint.0 + if inset || sites.len() % 2 == 0 { 0 } else { 2 }
}

fn terminal_feed(
    a: &mut Assembly,
    parts: &Parts<'_>,
    key: &str,
    (x, y): (i32, i32),
    dir: Direction,
    limit: u32,
) -> Result<()> {
    terminal_buffer(a, parts, key, (x, y), dir, limit, None)
}

fn terminal_buffer(
    a: &mut Assembly,
    parts: &Parts<'_>,
    key: &str,
    (x, y): (i32, i32),
    dir: Direction,
    limit: u32,
    outlet: Option<OutletLimit>,
) -> Result<()> {
    if parts.ports.spoil_ticks(key).is_none() {
        return Ok(());
    }
    let (dx, dy) = dir.delta();
    let id = |x, y| {
        a.grid
            .entity_at(x, y)
            .map(|e| e.entity_number)
            .ok_or("易腐物末端缺少传送带")
    };
    a.report
        .metered_inputs
        .push(crate::layout::freshness::MeteredFeed {
            terminal: true,
            item: key.to_owned(),
            gate: id(x - dx, y - dy)?,
            readers: vec![id(x, y)?],
            limit,
            output_arm: None,
            outlet,
        });
    Ok(())
}

fn source(a: &mut Assembly, parts: &Parts<'_>, src: &Source<'_>, x: i32, port: i32) -> Result<i32> {
    let s = parts.options.effective_belt_spec();
    let b = src.branch;
    let (w, h) = b.footprint;
    let n = b.machine_count;
    let y = port - h * n as i32;
    let input = &b.item_inputs[0];
    let main = x + w + 1;
    for i in 0..n {
        let v = y + h * i as i32;
        machine(a, b, parts, x, v, North)?;
        hand(
            a,
            parts,
            (x - 1, v + h - 1),
            West,
            1,
            &input.0,
            false,
            input.1 / n as f64,
        )?;
        hand(
            a,
            parts,
            (x + w, v),
            West,
            1,
            &src.product.0,
            true,
            src.product.1 / n as f64,
        )?;
        hand(
            a,
            parts,
            (x + w, v + h - 1),
            West,
            2,
            &src.residual.0,
            true,
            src.residual.1 / n as f64,
        )?;
    }
    record(a, b, x, y, port - 1);
    run(&mut a.grid, &s, (x - 2, 0), port - 1, South)?;
    a.connector(&input.0, input.1, false, (x - 2, 0), South);
    terminal_feed(a, parts, &input.0, (x - 2, port - 1), South, 1)?;
    run(&mut a.grid, &s, (main + 1, 0), port - 1, North)?;
    a.connector(&src.residual.0, src.residual.1, true, (main + 1, 0), North);
    run(&mut a.grid, &s, (main, y), port - 1, South)?;
    Ok(main)
}

/// Two facing columns reuse the raw and residual lanes in the gap.
/// Each has its own short discharge onto one outer lane. This avoids
/// concentrating all devices behind a single pickup side.
fn faced_source(
    a: &mut Assembly,
    parts: &Parts<'_>,
    src: &Source<'_>,
    x: i32,
    port: i32,
) -> Result<i32> {
    let spec = parts.options.effective_belt_spec();
    let b = src.branch;
    let (w, h) = b.footprint;
    let input = &b.item_inputs[0];
    let n = b.machine_count;
    let per = n as f64;
    let raw = x + w + 1;
    let seed = raw + 1;
    let left = x - 2;
    let right = seed + w + 3;
    for (count, base, arm, side, main, dx, reach) in [
        (n.div_ceil(2), x, raw - 1, West, left, 1, 1),
        (n / 2, seed + 2, seed + 1, East, right, -1, 2),
    ] {
        let y = port - h * count as i32;
        let part = crate::extract::scaled_branch(b, count as f64 / per, count);
        for i in 0..count {
            let v = y + h * i as i32;
            machine(a, &part, parts, base, v, North)?;
            hand(
                a,
                parts,
                (arm, v + h - 1),
                side.opposite(),
                reach,
                &input.0,
                false,
                input.1 / per,
            )?;
            hand(
                a,
                parts,
                (arm, v),
                side,
                3 - reach,
                &src.residual.0,
                true,
                src.residual.1 / per,
            )?;
            hand(
                a,
                parts,
                (main + dx, v),
                side.opposite(),
                1,
                &src.product.0,
                true,
                src.product.1 / per,
            )?;
        }
        record(a, &part, base, y, port - 1);
        run(&mut a.grid, &spec, (main, y), port - 1, South)?;
    }
    run(&mut a.grid, &spec, (raw, 0), port - 1, South)?;
    terminal_feed(a, parts, &input.0, (raw, port - 1), South, 1)?;
    a.connector(&input.0, input.1, false, (raw, 0), South);
    run(&mut a.grid, &spec, (seed, 0), port - h, North)?;
    a.connector(&src.residual.0, src.residual.1, true, (seed, 0), North);
    // Keep the import isolated from the processed item immediately below.
    run(&mut a.grid, &spec, (left, port), raw - 2, East)?;
    a.grid
        .place_underground_spec(&spec, raw - 1, port, East, "input")
        .map_err(|e| e.to_string())?;
    a.grid
        .place_underground_spec(&spec, raw + 1, port, East, "output")
        .map_err(|e| e.to_string())?;
    run(&mut a.grid, &spec, (raw + 2, port), right - 1, East)?;
    Ok(right)
}

fn direct(
    a: &mut Assembly,
    parts: &Parts<'_>,
    b: &BranchSpec,
    x: i32,
    y: i32,
    floor: i32,
) -> Result<i32> {
    let (w, h) = b.footprint;
    let (key, load) = &b.item_inputs[0];
    machine(a, b, parts, x, y, East)?;
    record(a, b, x, y, y + h - 1);
    let exit = if floor == 0 { North } else { South };
    let intake = if exit == North { y + h } else { y - 1 };
    hand(a, parts, (x, intake), exit.opposite(), 1, key, false, *load)?;
    let (col, v) = parts
        .ports
        .direct_drop_tile(
            &b.machine,
            (x as f64 + 0.5 * w as f64, y as f64 + 0.5 * h as f64),
            East,
        )
        .ok_or("缺少泄料落点")?;
    if col < x + w || v < y || v >= y + h {
        return Err(format!("{key} 回收落点越界"));
    }
    let s = parts.options.effective_belt_spec();
    run(&mut a.grid, &s, (col, v.min(floor)), floor.max(v), exit)?;
    let (product, r) = &b.item_outputs[0];
    a.connector(product, *r, true, (col, floor), exit);
    Ok(col + 1)
}

/// The starting positions of two countercurrent flows. No global set of
/// lanes is reserved: the feed toward the final machines starts only
/// once the renewal bank has collected the output of its actual arms.
struct ReturnPorts {
    first: i32,
    export: i32,
    x: i32,
    tail: bool,
}
struct Supply {
    feed: i32,
    turn: i32,
    discharge: Option<((i32, i32), Vec<u32>)>,
}

// Size the working inventory for one transit of a fully loaded belt.
// A hand can start its last swing before the sensor sees the batch.
// Don't throttle an almost saturated line that needs this headroom.
fn inventory(
    a: &Assembly,
    parts: &Parts<'_>,
    reader: (i32, i32),
    ids: Vec<u32>,
    tiles: i32,
    rate: f64,
) -> Option<OutletLimit> {
    let positions = 8 * tiles as u32;
    let limit = (f64::from(positions) * rate / parts.speed).ceil() as u32;
    if limit + 4 * ids.len() as u32 >= positions {
        return None;
    }
    Some(OutletLimit {
        reader: a.grid.entity_at(reader.0, reader.1)?.entity_number,
        limit,
        arms: ids
            .into_iter()
            .map(|id| (id, a.grid.entities[id as usize - 1].name.clone()))
            .collect(),
    })
}

struct Arrangement<'a> {
    m: &'a Cycle<'a>,
    parts: &'a Parts<'a>,
    residue: &'a str,
    dir: Direction,
    pairs: usize,
    upper: bool,
    lower: bool,
    outlet: bool,
    y: i32,
    bottom: i32,
    floor: i32,
}

impl<'a> Arrangement<'a> {
    fn new(
        m: &'a Cycle<'a>,
        parts: &'a Parts<'a>,
        dir: Direction,
        pairs: usize,
        inset: u8,
        apron: i32,
    ) -> Result<Self> {
        let upper = inset & 1 != 0;
        let lower = inset & 2 != 0;
        let outlet = inset & 4 != 0;

        let residue = parts
            .ports
            .spoil_result(m.fuel)
            .ok_or("再生燃料没有腐坏产物")?;
        parts.ports.cleanup_arm(1).ok_or("缺少清理设备")?;
        let h = m.convert.footprint.1;
        let y = m
            .sources
            .iter()
            .enumerate()
            .map(|(i, src)| {
                let n = src.branch.machine_count;
                let rows = if pairs & (1 << i) != 0 {
                    n.div_ceil(2)
                } else {
                    n
                };
                rows as i32 * src.branch.footprint.1 - h - (m.sources.len() - i) as i32
            })
            .max()
            .unwrap()
            .max(3);
        let bottom = y + h;
        let floor = bottom + apron;

        Ok(Self {
            m,
            parts,
            dir,
            pairs,
            upper,
            lower,
            outlet,
            y,
            bottom,
            floor,
            residue,
        })
    }

    // If rounding leaves almost all of a machine idle, the first
    // pickups can fill the entire output buffer before the last machine
    // uses even one ingredient batch. Let a single-item swing pace the
    // penultimate machine when the remaining contacts can cover the
    // difference. Leave the first one busy so both input lanes keep moving.
    fn conversion_shares(&self, count: usize) -> Vec<f64> {
        let Self { m, parts, .. } = *self;
        let b = m.convert;
        let equal = || vec![1. / count as f64; count];
        let residual = b.exact_machines - (count - 1) as f64;
        if count < 2 || residual <= EPS {
            return equal();
        }
        let feeds = || {
            m.sources
                .iter()
                .enumerate()
                .map(|(i, s)| ((m.sources.len() - i) as i32, &s.product.0, s.product.1))
        };
        let limit = feeds()
            .filter_map(|(reach, key, rate)| {
                let (arm, _) = parts.hands(reach, false, key, rate / count as f64)?;
                let share =
                    parts
                        .ports
                        .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(1))
                        / rate;
                (share * b.exact_machines >= 2. * residual && share * (count as f64) < 1.)
                    .then_some(share)
            })
            .max_by(f64::total_cmp);
        let Some(limited) = limit else {
            return equal();
        };
        let rest = (1. - limited) / (count - 1) as f64;
        let can_feed = |share: f64| {
            share * b.exact_machines <= 1. + EPS
                && feeds().all(|(reach, key, rate)| {
                    parts
                        .hands(reach, false, key, rate * share)
                        .is_some_and(|(_, n)| n == 1)
                })
        };
        if !can_feed(rest) {
            return equal();
        }
        let mut shares = vec![rest; count];
        shares[count - 2] = limited;
        // Keep one of the four item positions available on each lane
        // upstream. Transfer only the resulting deficit to the last
        // contact, and only when both the machine and its arms have room.
        if count > 2 {
            let upstream = feeds()
                .filter_map(|(reach, key, rate)| {
                    let (arm, _) = parts.hands(reach, false, key, rate * rest)?;
                    Some(
                        parts
                            .ports
                            .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(3))
                            / rate,
                    )
                })
                .fold(rest, f64::min);
            let last = rest + (count - 2) as f64 * (rest - upstream);
            if upstream > limited && can_feed(last) {
                shares[..count - 2].fill(upstream);
                shares[count - 1] = last;
            }
        }
        shares
    }

    fn convert(&self, a: &mut Assembly) -> Result<ReturnPorts> {
        let Self {
            parts,
            m,
            residue,
            y,
            bottom,
            floor,
            upper,
            pairs,
            ..
        } = *self;
        let s = parts.options.effective_belt_spec();
        let export = if upper { 2 } else { 1 };
        let mut x = 2;
        let mut origin = Vec::new();
        for (i, src) in m.sources.iter().enumerate() {
            let reach = (m.sources.len() - i) as i32;
            let port = bottom + reach;
            let paired = pairs & (1 << i) != 0;
            let main = if paired {
                faced_source(a, parts, src, x, port)?
            } else {
                source(a, parts, src, x, port)?
            };
            origin.push((main, port, reach));
            x = main + if paired { 3 } else { 4 };
        }
        let b = m.convert;
        // Upstream rounding can add a whole standby machine. A shared
        // feed can leave it stalled with perishable ingredients inside.
        let required = (b.exact_machines - EPS).ceil() as usize;
        let count = if required >= 2 {
            required
        } else {
            b.machine_count
        };
        let shares = self.conversion_shares(count);
        let inputs = row(
            a,
            b,
            parts,
            x,
            y,
            North,
            &shares,
            residue,
            upper.then_some(Pocket::Return),
        )?;
        let tail = *shares.last().unwrap();
        for (src, (col, v, reach)) in m.sources.iter().zip(origin) {
            for (&site, &share) in inputs.iter().zip(&shares) {
                let rate = src.product.1 * share;
                let id = hand(
                    a,
                    parts,
                    (site + reach - 1, bottom),
                    South,
                    reach,
                    &src.product.0,
                    false,
                    rate,
                )?;
                // Three consecutive short hands can empty the same
                // four-position belt tile before the final hand swings.
                // Long hands have a longer cycle and need full batches
                // when the entire conversion row is near capacity.
                let competing = reach == 1 && count >= 3;
                if site != *inputs.last().unwrap()
                    && (competing || shares.iter().any(|q| *q + EPS < tail))
                {
                    // A swing that clears the last four positions of one
                    // lane can leave the other pickup idle until a full
                    // reload. Leave at least one position on this feed.
                    let arm = &mut a.grid.entities[id as usize - 1];
                    if arm.override_stack_size.is_none()
                        && parts.ports.arm_rate_with_limit(
                            &arm.name,
                            parts.options.tech_bonuses,
                            Some(3),
                        ) + EPS
                            >= rate
                    {
                        arm.override_stack_size = Some(3);
                    }
                }
            }
            run(
                &mut a.grid,
                &s,
                (col, v),
                inputs.last().unwrap() + reach - 1,
                East,
            )?;
            // At most one extra position allows a busy hand to collect
            // an entire swing without leaving the lane head stationary.
            let (arm, _) = parts
                .hands(reach, false, &src.product.0, src.product.1 * tail)
                .ok_or("缺少原料臂")?;
            let pair = parts
                .ports
                .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(2));
            let limit = 1 + u32::from(src.product.1 * tail > pair + EPS);
            terminal_feed(
                a,
                parts,
                &src.product.0,
                (inputs.last().unwrap() + reach - 1, v),
                East,
                limit,
            )?;
        }
        let first = inputs[0];
        for (&site, &share) in inputs.iter().zip(&shares) {
            hand(
                a,
                parts,
                (site + i32::from(upper && site == first), y - 1),
                North,
                1,
                m.fuel,
                false,
                rate(&b.item_inputs, m.fuel) * share,
            )?;
            hand(
                a,
                parts,
                (site + export, y - 1),
                South,
                2,
                m.intermediate,
                true,
                // Pace at the intake only. A small share still produces
                // an entire batch and must clear its output before the
                // next one arrives.
                b.item_outputs[0].1 * share.max(1. / count as f64),
            )?;
        }
        x = after(&inputs, b, upper);
        // Route a compatible sink to the free face of the last fuel
        // pickup. Every batch it consumes must pass all local users.
        let mut tail = false;
        if let Some(d) = m.drain {
            let top = y - 3 - d.footprint.1;
            if top >= 1 {
                direct(a, parts, d, first + i32::from(upper), top, 0)?;
                tail = true;
            } else {
                x = direct(a, parts, d, x, y, floor)?;
            }
        }
        Ok(ReturnPorts {
            first,
            export,
            x,
            tail,
        })
    }

    fn replenish(
        &self,
        a: &mut Assembly,
        ReturnPorts {
            first,
            export,
            x,
            tail,
        }: ReturnPorts,
    ) -> Result<Supply> {
        let Self {
            parts,
            m,
            residue,
            y,
            bottom,
            ..
        } = *self;
        let s = parts.options.effective_belt_spec();
        let b = m.renew;
        let process = rate(&m.propagate.item_inputs, m.fuel) + rate(&m.finish.item_inputs, m.fuel);
        let back = b.item_outputs[0].1 - process;
        if !(0.0..=parts.speed + EPS).contains(&process)
            || back <= EPS
            || back > parts.speed * 0.5 + EPS
        {
            return Err(format!("双向供料容量不足 {process} / {back}"));
        }
        let twin = process > parts.speed * 0.5 + EPS;
        let count = (b.machine_count..=64)
            .find(|&n| {
                if twin && n % 2 == 1 {
                    return false;
                }
                let hand = parts.hands(1, true, m.fuel, process / n as f64);
                hand.is_some_and(|(_, v)| v <= b.footprint.0)
                    && parts
                        .hands(
                            2,
                            false,
                            m.intermediate,
                            rate(&b.item_inputs, m.intermediate) / n as f64,
                        )
                        .is_some_and(|(_, v)| v == 1)
            })
            .ok_or("燃料机组运量不足")?;
        let suppliers = row(
            a,
            b,
            parts,
            x,
            y,
            North,
            &vec![1. / count as f64; count],
            residue,
            None,
        )?;
        let n = suppliers.len() as f64;
        let peak = |b: &BranchSpec| {
            rate(&b.item_inputs, m.fuel) * b.machine_count as f64 / b.exact_machines
        };
        let both = count == 1 && peak(m.propagate) + peak(m.finish) > parts.speed * 0.5 + EPS;
        let group = if twin { count / 2 } else { count };
        let mut feeds = Vec::new();
        for (i, &site) in suppliers.iter().enumerate() {
            hand(
                a,
                parts,
                (site, y - 1),
                North,
                1,
                m.fuel,
                false,
                rate(&b.item_inputs, m.fuel) / n,
            )?;
            let intake = rate(&b.item_inputs, m.intermediate) / n;
            let id = hand(
                a,
                parts,
                (site + 1, y - 1),
                North,
                2,
                m.intermediate,
                false,
                intake,
            )?;
            // The final supplier may have to fill its side alone. Earlier
            // suppliers keep their nominal swing so the final one still
            // receives enough fresh input to cycle its fuel.
            if group > 1 && (i + 1) % group == 0 {
                let arm = &parts.options.long_inserter_name;
                let e = &mut a.grid.entities[id as usize - 1];
                e.override_stack_size = (1..=2).find(|&limit| {
                    parts
                        .ports
                        .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(limit))
                        + EPS
                        >= intake * group as f64
                });
            }
            // The recycling sink can run faster than its nominal share. The
            // return hand must retain its full swing capacity through startup.
            let (arm, hands) = parts
                .hands(1, true, m.fuel, back / n)
                .ok_or("缺少燃料回供臂")?;
            if hands > 1 || !parts.ports.can_filter(arm) {
                return Err("燃料回供臂运力不足".into());
            }
            a.grid
                .place_rect(arm, site + 2, y - 1, 1, 1, Some(South), |e| {
                    feedback::filter(e, m.fuel)
                })
                .map_err(|e| e.to_string())?;
            let (_, arms) = parts
                .hands(1, true, m.fuel, process / n)
                .ok_or("缺少卸料臂")?;
            let arms = if both { arms.max(2) } else { arms };
            for dx in 0..arms {
                let dx = if both && dx == arms - 1 {
                    b.footprint.0 - 1
                } else {
                    dx
                };
                feeds.push(hand(
                    a,
                    parts,
                    (site + dx, bottom),
                    North,
                    1,
                    m.fuel,
                    true,
                    process / n / f64::from(arms),
                )?);
            }
        }
        let end = first + i32::from(self.upper);
        run(
            &mut a.grid,
            &s,
            (end, y - 2),
            suppliers.last().unwrap() + 2,
            West,
        )?;
        let joint = twin && group > 1 && m.drain.is_some();
        // A sink sharing the last tile must be free to draw a batch
        // without delaying the adjacent machine's next fuel pickup.
        if !tail {
            terminal_feed(a, parts, m.fuel, (end, y - 2), West, 1)?;
        }
        if m.drain.is_none() {
            for &site in &suppliers {
                let gate = a.grid.entity_at(site + 2, y - 1).ok_or("缺少燃料卸料臂")?;
                let reader = a
                    .grid
                    .entity_at(site + 2, y - 2)
                    .ok_or("缺少燃料库存传感器")?;
                a.report
                    .metered_inputs
                    .push(crate::layout::freshness::MeteredFeed {
                        terminal: false,
                        item: m.fuel.to_owned(),
                        gate: gate.entity_number,
                        readers: vec![reader.entity_number],
                        limit: 1,
                        output_arm: Some(gate.name.clone()),
                        outlet: None,
                    });
            }
        }
        let mut turn = after(&suppliers, b, false);
        let feed = if twin || both {
            // Join opposing half-belts into the two distinct lanes of one
            // straight belt. A split, turn and collector all stay in the box.
            let middle = if both {
                suppliers[0] + 2
            } else {
                suppliers[count / 2]
            };
            let far = suppliers[count - 1] + b.footprint.0;
            run(
                &mut a.grid,
                &s,
                (suppliers[0], bottom + 1),
                middle - 2,
                East,
            )?;
            belt(&mut a.grid, &s, middle - 1, bottom + 1, South)?;
            for col in middle..far {
                belt(&mut a.grid, &s, col, bottom + 1, West)?;
            }
            run(&mut a.grid, &s, (middle - 1, bottom + 2), far - 1, East)?;
            belt(&mut a.grid, &s, far, bottom + 2, North)?;
            turn = turn.max(far + 2);
            far
        } else {
            suppliers[0]
        };
        run(&mut a.grid, &s, (first + export, y - 3), turn - 1, East)?;
        run(&mut a.grid, &s, (turn, y - 3), bottom + 1, South)?;
        Ok(Supply {
            feed,
            turn,
            discharge: joint.then(|| ((suppliers[group] - 1, bottom + 2), feeds)),
        })
    }

    fn propagate(
        &self,
        a: &mut Assembly,
        turn: i32,
        wires: &mut Vec<[u32; 4]>,
    ) -> Result<(Vec<i32>, Option<(usize, u32)>)> {
        let Self {
            parts,
            m,
            residue,
            y,
            bottom,
            lower,
            dir,
            ..
        } = *self;
        let h = m.convert.footprint.1;
        let b = m.propagate;
        // The rounded population may absorb an entire belt even though
        // the solution leaves material for the final consumer. When that
        // happens, run whole machines first and count actual intake only
        // at the fractional one. Holding every producer together can
        // strand its private catalyst long enough to spoil.
        let peak = |b: &BranchSpec| {
            rate(&b.item_inputs, m.fuel) * b.machine_count as f64 / b.exact_machines
        };
        let n = b.machine_count as f64;
        let residual = b.exact_machines - (n - 1.);
        let pace = peak(b) + peak(m.finish) > parts.speed + EPS
            && n > 1.
            && residual > EPS
            && residual < 1. - EPS
            && parts.ports.pulse_counter
            && parts.options.pace_recovery;
        let shares = if pace {
            let mut spans = vec![1. / b.exact_machines; b.machine_count];
            *spans.last_mut().unwrap() = residual / b.exact_machines;
            spans
        } else {
            vec![1. / n; b.machine_count]
        };
        let first = a.plan.branches.len();
        let growth = row(
            a,
            b,
            parts,
            turn + 1 + i32::from(lower),
            y,
            dir,
            &shares,
            residue,
            lower.then_some(Pocket::Through),
        )?;
        let mut meter = None;
        for (i, (&site, &share)) in growth.iter().zip(&shares).enumerate() {
            let last = i + 1 == growth.len();
            let signal = feedback::cell(
                a,
                parts,
                (site, y - 3),
                m.catalyst,
                b.item_outputs[0].1 * share,
                rate(&b.item_inputs, m.catalyst) * share,
            )
            .ok_or("无法保留催化剂")?;
            wires.push(signal);
            let tap = b.fluid_inputs.first().and_then(|(key, _)| {
                let p = parts
                    .ports
                    .input_port_for_recipe(&b.machine, &b.recipe, key, 0)?;
                let ((x, v), _) =
                    crate::fluid_ports::external_pipe_tile(site, y, b.footprint.0, h, dir, p);
                (v == bottom).then_some(x)
            });
            let pickup = (site..site + b.footprint.0)
                .find(|&col| if lower { col == site } else { Some(col) != tap })
                .ok_or("供料面没有空位")?;
            let arm = hand(
                a,
                parts,
                (pickup, bottom),
                South,
                1,
                m.fuel,
                false,
                rate(&b.item_inputs, m.fuel) * share,
            )?;
            if pace && last {
                meter = Some((first + i, arm));
            }
        }

        Ok((growth, meter))
    }

    fn finish(
        &self,
        a: &mut Assembly,
        Supply {
            feed,
            turn,
            discharge,
        }: Supply,
        growth: &[i32],
    ) -> Result<i32> {
        let Self {
            parts,
            m,
            residue,
            y,
            bottom,
            lower,
            outlet,
            ..
        } = *self;
        let s = parts.options.effective_belt_spec();
        let x = after(growth, m.propagate, lower);
        let intake = if outlet { 2 } else { 1 };
        let b = m.finish;
        let tail_load = rate(&b.item_inputs, m.fuel);
        // One lane can otherwise stand full of aging material behind the
        // last busy pickup. Span both adjacent cleanup bins with one hand.
        // The short, slow remainder uses one side of a fresh belt.
        let relay = outlet
            && lower
            && b.machine_count > 1
            && m.propagate.footprint.0 == 3
            && tail_load < parts.speed * 0.5 - EPS
            && parts
                .hands(2, false, m.fuel, tail_load)
                .is_some_and(|(_, n)| n == 1);
        let sites = row(
            a,
            b,
            parts,
            x,
            y,
            North,
            &vec![1. / b.machine_count as f64; b.machine_count],
            residue,
            outlet.then_some(Pocket::Finish { relay }),
        )?;
        let n = sites.len() as f64;
        let (product, rate_out) = &b.item_outputs[0];
        let last = *sites.last().unwrap();
        let fuel_offset = |site| {
            if outlet {
                if site == last { 1 } else { 2 }
            } else {
                0
            }
        };
        for &site in &sites {
            hand(
                a,
                parts,
                (site, y - 1),
                South,
                1,
                product,
                true,
                *rate_out / n,
            )?;
            hand(
                a,
                parts,
                (site + intake, y - 1),
                North,
                2,
                m.catalyst,
                false,
                rate(&b.item_inputs, m.catalyst) / n,
            )?;
            hand(
                a,
                parts,
                (site + fuel_offset(site), bottom),
                South,
                1,
                m.fuel,
                false,
                rate(&b.item_inputs, m.fuel) / n,
            )?;
            hand(
                a,
                parts,
                (site + i32::from(!outlet || relay && site == x), bottom),
                South,
                2,
                m.intermediate,
                false,
                rate(&b.item_inputs, m.intermediate) / n,
            )?;
        }
        let width = after(&sites, b, outlet);
        let terminal = last + intake;
        for col in growth[0] + 1..terminal {
            if a.grid.is_free(col, y - 3) {
                belt(&mut a.grid, &s, col, y - 3, East)?;
            }
        }
        belt(&mut a.grid, &s, terminal, y - 3, East)?;
        // An arm can keep picking the newest passing item while the oldest
        // one stays at the dead end for its entire lifetime. Admit the next
        // catalyst only when this last tile is empty.
        terminal_feed(a, parts, m.catalyst, (terminal, y - 3), East, 1)?;
        run(&mut a.grid, &s, (x, y - 2), width - 1, East)?;
        a.connector(product, *rate_out, true, (width - 1, y - 2), East);
        let belt_y = bottom + 1;
        let begin = if relay {
            run(&mut a.grid, &s, (feed, belt_y), x - 3, East)?;
            terminal_feed(a, parts, m.fuel, (x - 3, belt_y), East, 2)?;
            hand(a, parts, (x - 1, belt_y), West, 2, m.fuel, false, tail_load)?;
            x + 1
        } else {
            feed
        };
        run(
            &mut a.grid,
            &s,
            (begin, belt_y),
            last + fuel_offset(last),
            East,
        )?;
        let mut start = turn;
        if lower && !m.propagate.fluid_inputs.is_empty() {
            // Leave a landing tile for each vertical fluid connection
            // between the machine face and the shared pipe at the bottom.
            for &site in growth {
                let port = site + 2;
                run(&mut a.grid, &s, (start, bottom + 2), port - 2, East)?;
                for (col, end) in [(port - 1, "input"), (port + 1, "output")] {
                    a.grid
                        .place_underground_spec(&s, col, bottom + 2, East, end)
                        .map_err(|e| e.to_string())?;
                }
                start = port + 2;
            }
        }
        run(
            &mut a.grid,
            &s,
            (start, bottom + 2),
            last + i32::from(!outlet),
            East,
        )?;
        let terminal = last + fuel_offset(last);
        let inventory = discharge.and_then(|(reader, ids)| {
            let end = if relay { x - 3 } else { terminal };
            let process = rate(&m.propagate.item_inputs, m.fuel) + tail_load;
            inventory(a, parts, reader, ids, end - reader.0 + 2, process)
        });
        terminal_buffer(a, parts, m.fuel, (terminal, bottom + 1), East, 1, inventory)?;

        Ok(width)
    }

    fn build(self, plan: &FactoryPlan, minimum: usize) -> Result<Candidate> {
        let mut a = empty_assembly(plan);
        let mut wires = Vec::new();
        let ports = self.convert(&mut a)?;
        let supply = self.replenish(&mut a, ports)?;
        let (growth, partial) = self.propagate(&mut a, supply.turn, &mut wires)?;
        let width = self.finish(&mut a, supply, &growth)?;
        let Self {
            m, parts, floor, ..
        } = self;
        let height = floor + 1;
        a.report.fluid_ports =
            pipes::route_network(&mut a.grid, &a.plan, &a.report, width, height, parts.ports)?;
        if let Some((branch, id)) = partial {
            crate::layout::quota::pace_intake(
                &mut a.grid,
                &mut a.report,
                &a.plan,
                (width, height),
                branch,
                m.fuel,
                id,
            )?;
        }
        if m.drain.is_some() {
            crate::layout::quota::place(
                &mut a.grid,
                &mut a.report,
                &a.plan,
                parts.options,
                parts.ports,
                (width, height),
                &BTreeMap::new(),
            )?;
        }
        let mut c = a.complete(minimum, parts.options, width, height)?;
        crate::layout::freshness::limit_inputs(
            &mut c.blueprint,
            &mut c.layout,
            &c.plan,
            parts.ports,
            parts.options,
        );
        if !c.layout.unmetered_inputs.is_empty() {
            return Err("催化剂末端无法限流".into());
        }
        if let Some(counter) = &c.layout.export_quota {
            counter.wire(&mut c.blueprint, parts.options)?;
        }
        for q in &c.layout.bank_quotas {
            q.counter.wire(&mut c.blueprint, parts.options)?;
        }
        c.blueprint.wires.extend(wires);
        c.layout.total_wires = c.blueprint.wires.len();
        Ok(c)
    }
}
pub(super) fn search(
    plan: &FactoryPlan,
    parts: &Parts<'_>,
    minimum: usize,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let Some(m) = Cycle::find(plan, parts) else {
        return consider(Err("回供环没有找到可分离的燃料和催化剂".into()));
    };
    for dir in [North, East, West, South] {
        if matches!(dir, East | West) && m.propagate.footprint.0 != m.propagate.footprint.1 {
            continue;
        }
        for mask in 0..1usize << m.sources.len() {
            if m.sources
                .iter()
                .enumerate()
                .any(|(i, s)| mask & (1 << i) != 0 && s.branch.machine_count < 2)
            {
                continue;
            }
            for inset in [7, 3, 5, 6, 1, 2, 4, 0] {
                for apron in [3, 4] {
                    let candidate = Arrangement::new(&m, parts, dir, mask, inset, apron)
                        .and_then(|fit| fit.build(plan, minimum));
                    let done = candidate.is_ok();
                    consider(candidate);
                    if done {
                        break;
                    }
                }
            }
        }
    }
}
