//! Cut a production plan where a material would saturate a belt side.
//!
//! Give every supplier and consumer an interval on the same rate axis.
//! A boundary inside a recipe cuts all its other flows at the same
//! fraction. A cut does not propagate to unrelated production steps.
//! Each resulting machine bank has one contact per material. Its inputs
//! and outputs may belong to different channels of their respective nets.
use super::*;
mod cuts;
mod order;
pub(super) use order::{front, order, refill};

#[derive(Default)]
struct Material {
    produced: f64,
    consumed: f64,
    import: f64,
    export: f64,
    capacity: f64,
    boundaries: Vec<f64>,
    spans: Vec<cuts::Span>,
    channels: usize,
}

pub(super) fn needed(base: &BusPlan, parts: &Parts<'_>) -> bool {
    if base.branches.iter().any(|b| b.is_direct_drop) {
        return false;
    }
    let mut produced = BTreeMap::new();
    for b in &base.branches {
        if b.beacon.is_some() || b.machine_count > 48 {
            return true;
        }
        for (key, rate) in &b.item_outputs {
            let v = produced.entry(key).or_insert(0.);
            *v += rate;
            if *v > 0.5 * parts.speed + EPS {
                return true;
            }
        }
    }
    base.external_items
        .iter()
        .any(|(_, rate)| *rate > parts.speed + EPS)
}

pub(super) fn split(
    base: &BusPlan,
    steps: &[BranchSpec],
    parts: &Parts<'_>,
) -> Result<(Vec<Block>, Links)> {
    let mut materials = BTreeMap::<&str, Material>::new();
    let mut keys = Vec::new();
    for (key, rate) in &base.external_items {
        materials.entry(key).or_default().import += rate;
        keys.push(key.as_str());
    }
    for (step, b) in steps.iter().enumerate() {
        for (key, rate) in &b.item_outputs {
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
            let entry = materials.entry(key).or_default();
            entry.spans.push(cuts::Span {
                step,
                start: entry.produced,
                rate: *rate,
            });
            entry.produced += rate;
        }
        for (key, rate) in &b.item_inputs {
            let entry = materials.entry(key).or_default();
            entry.spans.push(cuts::Span {
                step,
                start: entry.consumed,
                rate: *rate,
            });
            entry.consumed += rate;
        }
    }
    for (key, rate) in base
        .target_outputs
        .iter()
        .chain(&base.overflow_items)
        .chain(&base.terrain_demand_items)
    {
        materials.entry(key).or_default().export += rate;
    }
    let mut links = Links::default();
    let mut channels = 0;
    for &key in &keys {
        let m = materials.get_mut(key).unwrap();
        let total = m.produced + m.import;
        if total <= EPS
            || (total - m.consumed - m.export).abs() > EPS * total.max(1.)
            || (m.import > EPS && m.produced > EPS)
        {
            return Err(format!("{key} 缺少独立的供需区间"));
        }
        // A machine unloads to the far side. Imports have two available
        // lanes. Two outbound half belts may join by side loading.
        let minimum = crate::boundary::minimum(total, parts.speed);
        let paired = m.export > EPS && m.consumed <= EPS && total > parts.speed * 0.5 + EPS;
        m.channels = if m.import > EPS {
            minimum
        } else if paired {
            2 * minimum
        } else {
            crate::boundary::minimum(total, parts.speed * 0.5)
        };
        channels += m.channels;
        if !(1..=128).contains(&m.channels) || channels > 256 {
            return Err(format!("{key} 超出并行带预算"));
        }
        m.capacity = if m.import > EPS {
            parts.speed
        } else {
            parts.speed * 0.5
        };
        m.boundaries = (1..m.channels)
            .map(|j| total * j as f64 / m.channels as f64)
            .collect();
    }
    cuts::align(steps, &mut materials);
    for key in keys {
        let m = &materials[key];
        let mut start = 0.;
        let paired = m.export > EPS && m.consumed <= EPS && m.channels >= 2;
        for (lane, end) in m
            .boundaries
            .iter()
            .copied()
            .chain([m.produced + m.import])
            .enumerate()
        {
            let width = end - start;
            if width <= EPS || width > m.capacity + EPS {
                return Err(format!("{key} 超出带道容量"));
            }
            links.allocate(key, lane, if m.import > EPS { width } else { 0. });
            let excess = (end - m.consumed).clamp(0., width);
            start = end;
            if excess > EPS {
                links.get(key, lane).exports = Some(excess);
            }
            if paired && lane % 2 == 0 {
                links.paired.insert((key.to_owned(), lane));
            }
        }
    }
    let mut blocks = vec![];
    for (step, b) in steps.iter().enumerate() {
        let mut contacts = Vec::new();
        let mut cuts = vec![0., 1.];
        for (key, rate) in b.item_inputs.iter().chain(&b.item_outputs) {
            let m = materials.get(key.as_str()).ok_or("缺少供料")?;
            if m.channels == 0 || *rate <= EPS || !rate.is_finite() {
                return Err(format!("{key} 无效供料"));
            }
            let pos = m
                .spans
                .iter()
                .find(|s| s.step == step)
                .ok_or("缺少流量区间")?;
            for end in &m.boundaries {
                let cut = (*end - pos.start) / pos.rate;
                if cut > EPS && cut < 1. - EPS {
                    cuts.push(cut);
                }
            }
            contacts.push((key, pos, &m.boundaries));
        }
        // Side-loading a common pickup belt can use only half of an
        // imported belt per ingredient. Split at the contact, keeping
        // the physical boundary at full belt capacity.
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() < EPS);
        if b.beacon.is_some() && b.item_inputs.len() >= 2 {
            let rate = b.item_inputs[0].1.max(b.item_inputs[1].1);
            let mut capped = vec![0.];
            for pair in cuts.windows(2) {
                if (pair[1] - pair[0]) * rate > parts.speed * 0.5 + EPS {
                    capped.push(0.5 * (pair[1] + pair[0]));
                }
                capped.push(pair[1]);
            }
            cuts = capped;
        }
        for pair in cuts.windows(2) {
            let mid = (pair[0] + pair[1]) * 0.5;
            let fraction = pair[1] - pair[0];
            let count = (b.exact_machines * fraction - 1e-8).ceil().max(1.) as usize;
            let count = towers::installed(b, parts, fraction, count)?;
            let fresh = b
                .item_inputs
                .iter()
                .any(|(k, _)| parts.ports.spoil_ticks(k).is_some());
            let pieces = count.div_ceil(if b.beacon.is_some() && b.item_inputs.len() >= 4 {
                1
            } else if fresh {
                32
            } else {
                let height = if b.beacon.is_some() { 21 } else { 36 };
                (height / b.footprint.1 as usize).max(1)
            });
            let mut channels = BTreeMap::new();
            for &(key, pos, ends) in &contacts {
                let lane = ends.partition_point(|end| *end < pos.start + pos.rate * mid);
                if channels.insert(key.clone(), lane).is_some() {
                    return Err("有自循环的机器不可按流量区间拆分".into());
                }
            }
            for j in 0..pieces {
                let installed = count / pieces + usize::from(j < count % pieces);
                let share = fraction * installed as f64 / count as f64;
                let mut part = b.clone();
                part.machine_count = installed;
                part.exact_machines *= share;
                for (_, rate) in part
                    .item_inputs
                    .iter_mut()
                    .chain(&mut part.item_outputs)
                    .chain(&mut part.fluid_inputs)
                    .chain(&mut part.fluid_outputs)
                {
                    *rate *= share;
                }
                for (key, _) in &b.item_inputs {
                    links.get(key, channels[key]).taps += 1;
                }
                blocks.push(Block {
                    branch: part,
                    local: None,
                    rows: vec![],
                    inlet: 0,
                    channels: channels.clone(),
                });
            }
        }
    }
    Ok((blocks, links))
}

/// Two independent deliveries may use the same row if their horizontal
/// spans are disjoint. A splitter or merger needs a second tile only at
/// its tap. Reserve headroom at shared contacts, not along the whole row.
pub(super) fn compact(blocks: &[Block], links: &mut Links, sparse: bool) {
    let packed = !sparse && blocks.iter().any(|b| b.branch.beacon.is_some());
    let mut intervals = Vec::new();
    for (k, e) in &links.edges {
        let mut touches = vec![];
        let mut sources = 0;
        for (i, b) in blocks.iter().enumerate() {
            if b.lane(&k.0) != k.1 {
                continue;
            }
            let makes = b.branch.item_outputs.iter().any(|p| p.0 == k.0);
            sources += usize::from(makes);
            if makes || b.branch.item_inputs.iter().any(|p| p.0 == k.0) {
                touches.push(i + 1);
            }
        }
        let from = if e.near {
            // North-side ports enter at the first consumer. Leave the
            // preceding two groups for a possible short lateral turn.
            touches.first().copied().unwrap_or(0).saturating_sub(2)
        } else if e.imports > 0. {
            0
        } else {
            touches.first().copied().unwrap_or(0)
        };
        let to = if e.exports.is_some() {
            blocks.len() + 1
        } else {
            touches.last().copied().unwrap_or(blocks.len() + 1)
        };
        let fork = sources > 1 || e.taps > 1 || (e.taps > 0 && e.exports.is_some());
        let pair = links.paired.contains(&(k.0.clone(), k.1 & !1));
        intervals.push((!pair, e.y, k.clone(), from, to, touches, fork));
    }
    intervals.sort_by_key(|i| (i.0, i.1));
    let mut done: Vec<(usize, usize, i32, Vec<usize>, bool)> = vec![];
    let mut row = 0;
    for (single, _, k, from, to, contact, fork) in intervals {
        let mut y = row;
        if single {
            let mut used = BTreeSet::new();
            for (l, r, base, touch, split) in &done {
                if to < *l || from > *r {
                    continue;
                }
                used.insert(*base);
                if sparse || contact.iter().any(|j| touch.contains(j)) {
                    used.insert(base + 1);
                    used.insert(base - 1);
                } else if !packed {
                    if *split {
                        used.insert(base + 1);
                    }
                    if fork {
                        used.insert(base - 1);
                    }
                }
            }
            y = (if packed { 0 } else { row }..)
                .find(|pos| !used.contains(pos))
                .unwrap();
        } else {
            row += 2;
        }
        let edge = links.edges.get_mut(&k).unwrap();
        edge.y = y;
        edge.buried = packed;
        done.push((from, to, y, contact, fork));
    }
    links.bottom = done.iter().map(|i| i.2).max().unwrap_or_default() + 2;
}

pub(super) fn collect_pairs(
    a: &mut Assembly,
    links: &mut Links,
    s: &BeltSpec,
    width: i32,
) -> Result<()> {
    for (key, i) in &links.paired {
        let left = (key.clone(), *i);
        let right = (key.clone(), i + 1);
        let upper = links.edges.remove(&left).ok_or("缺少上侧输出")?;
        let lower = links.edges.remove(&right).ok_or("缺少下侧输出")?;
        if lower.y != upper.y + 2 || upper.taps != 0 || lower.taps != 0 {
            return Err("汇流位置不一致".into());
        }
        let x = width - 2;
        let mut rate = 0.;
        let y = upper.y + 1;
        for (e, d) in [(upper, South), (lower, North)] {
            let start = e.from.ok_or("缺少成品")?;
            rate += e.exports.ok_or("缺少成品流量")?;
            e.carry(&mut a.grid, s, start, x - 1)?;
            belt(&mut a.grid, s, x, e.y, d)?;
        }
        run(&mut a.grid, s, (x, y), width - 1, East)?;
        network::port(a, key, rate, width - 1, y, East);
    }
    Ok(())
}

/// The branch from a bank turns and joins its peers above the machine
/// rectangle. The next bank can often begin under that junction. Keep
/// the prefix only if every open transfer still has a way out.
pub(super) fn slot(
    a: &mut Assembly,
    links: &Links,
    parts: &Parts<'_>,
    block: &Block,
    frontier: i32,
    top: i32,
    pad: i32,
) -> i32 {
    let b = &block.branch;
    let prev = a.plan.branches.last();
    if !links.tight
        || b.beacon.is_some()
        || prev.is_some_and(|p| p.beacon.is_some())
        || !b.fluid_outputs.is_empty()
        || !b.fluid_inputs.is_empty()
        || prev.is_none_or(|p| !p.fluid_outputs.is_empty() || !p.fluid_inputs.is_empty())
    {
        return frontier;
    }
    let spec = parts.options.effective_belt_spec();
    let earliest = (frontier - if pad % 2 == 0 { 6 } else { 3 }).max(2);
    let count = a.machines.len();
    let branches = a.plan.branches.len();
    for x in earliest..frontier {
        if !a.grid.belt_tile_is_free(x, top) {
            continue;
        }
        let mark = a.grid.placement_mark();
        let mut draft = links.clone();
        let ok = place(a, &mut draft, parts, block, x, top, false, pad).is_ok_and(|(end, _)| {
            draft.edges.values().all(|e| {
                e.from.is_none_or(|from| {
                    // Imports not yet connected enter near their first tap.
                    (e.near && from == 0)
                        || run(&mut a.grid, &spec, (from, e.y), end + 1, East).is_ok()
                })
            })
        });
        a.grid.undo_placement(mark);
        a.machines.truncate(count);
        a.plan.branches.truncate(branches);
        a.report.branch_layouts.truncate(branches);
        if ok {
            return x;
        }
    }
    frontier
}
