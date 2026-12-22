//! Cut a production plan where a material would saturate a belt side.
//!
//! Give every supplier and consumer an interval on the same rate axis.
//! A boundary inside a recipe cuts all its other flows at the same
//! fraction. A cut does not propagate to unrelated production steps.
//! Each resulting machine bank has one contact per material. Its inputs
//! and outputs may belong to different channels of their respective nets.
use super::*;
mod cuts;
pub(super) mod nest;
mod order;
pub(super) use order::{front, localize_fluids, order, refill};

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

pub(super) fn needed(base: &FactoryPlan, parts: &Parts<'_>) -> bool {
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
    base: &FactoryPlan,
    steps: &[BranchSpec],
    parts: &Parts<'_>,
    pair_spurs: bool,
) -> Result<(Vec<Block>, Links)> {
    partition(base, steps, parts, pair_spurs, None, None)
}

/// A rate cut may need several rows to fit the original strip. Record
/// the physical depths at which a whole row (and its material sockets)
/// disappears. Only the free placement search may choose a longer row.
#[derive(Default)]
pub(super) struct Depths {
    limit: Option<usize>,
    savings: BTreeMap<usize, usize>,
}

impl Depths {
    pub(super) fn fixed(limit: usize) -> Self {
        Self {
            limit: Some(limit),
            ..Default::default()
        }
    }

    fn span(&mut self, b: &BranchSpec, count: usize, short: usize) -> usize {
        let Some(g) = b.beacon.as_ref().and_then(|bc| bc.geometry) else {
            return short;
        };
        if !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty() {
            return short;
        }
        // The interval between machine origins can exceed the footprint.
        let pitch = g.machine_pitch.max(1) as usize;
        if let Some(limit) = self.limit {
            return short.max(limit / pitch);
        }
        // Count a reduction by k groups k times, even if several
        // reductions happen at exactly the same pitch multiple.
        for rows in 1..count.div_ceil(short) {
            let at = pitch * count.div_ceil(rows);
            *self.savings.entry(at).or_default() += b.item_inputs.len() + b.item_outputs.len();
        }
        short
    }

    /// Try a depth where many sockets vanish at once, and another
    /// covering most of the attainable savings. A single very long
    /// chain should not stretch the rest of the field to its full depth.
    pub(super) fn alternatives(&self) -> Vec<usize> {
        let Some((&peak, _)) = self.savings.iter().rev().max_by_key(|&(_, &n)| n) else {
            return Vec::new();
        };
        let mut tail = self.savings.values().sum::<usize>();
        let residual = tail / 10;
        let mut tall = peak;
        for (&at, &n) in &self.savings {
            if at > 2 * peak || tail <= residual {
                break;
            }
            tail -= n;
            tall = tall.max(at);
        }
        let mut depths = vec![tall, peak];
        depths.dedup();
        depths
    }
}

pub(super) fn flexible(
    base: &FactoryPlan,
    steps: &[BranchSpec],
    parts: &Parts<'_>,
    depths: &mut Depths,
) -> Result<(Vec<Block>, Links)> {
    partition(base, steps, parts, true, Some(depths), None)
}

pub(super) fn circulations(
    base: &FactoryPlan,
    steps: &[BranchSpec],
    parts: &Parts<'_>,
) -> Result<(Vec<Block>, Links)> {
    let mut net = steps.to_vec();
    for b in &mut net {
        if let Some(back) = sorting::return_rate(b) {
            b.item_inputs[0].1 -= back;
            b.item_outputs.clear();
        }
    }
    partition(base, &net, parts, true, None, Some(steps))
}

fn partition(
    base: &FactoryPlan,
    steps: &[BranchSpec],
    parts: &Parts<'_>,
    pair_spurs: bool,
    mut local: Option<&mut Depths>,
    physical: Option<&[BranchSpec]>,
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
        if !key.starts_with("fluid:") {
            materials.entry(key).or_default().export += rate;
        }
    }
    let mut links = Links {
        sorted: steps.iter().any(|b| b.is_direct_drop),
        ..Links::default()
    };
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
    if local.is_some() {
        cuts::relax(steps, &mut materials);
    }
    for key in keys {
        let m = &materials[key];
        let mut start = 0.;
        let mut exporting = 0;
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
                exporting += 1;
            }
        }
        // A zero-rate relief is still a real outlet. Give it only the
        // tail, without consuming a lane in the positive export pairs.
        if m.export <= EPS
            && base
                .overflow_items
                .iter()
                .any(|(k, r)| k == key && *r <= EPS)
        {
            links.get(key, m.channels - 1).exports = Some(0.);
        }
        // Downstream taps leave a suffix of partial, single-sided channels.
        // Pair from the end, even when the first export shares its upstream
        // belt with a consumer. The suffix can start on an odd channel.
        let ports = crate::boundary::minimum(m.export, parts.speed);
        if m.import <= EPS && exporting > ports {
            if exporting > 2 * ports {
                return Err(format!("{key} 的剩余带道超过可汇流容量"));
            }
            for j in 1..=exporting - ports {
                links.paired.insert((key.to_owned(), m.channels - 2 * j));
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
        let corners = local.is_some() && cells::radial::applies(b);
        if !corners && b.beacon.is_some() && b.item_inputs.len() >= 2 {
            let paired = if pair_spurs && b.item_inputs.len() == 4 {
                4
            } else {
                2
            };
            let rate = b.item_inputs[..paired]
                .iter()
                .map(|(_, rate)| *rate)
                .fold(0., f64::max);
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
            let source = physical.map_or(b, |steps| &steps[step]);
            let sorted = if b.is_direct_drop {
                Some(sorting::partition(source, parts, fraction, count)?)
            } else {
                None
            };
            let count = if corners {
                cells::radial::count(b, parts, fraction, count)?
            } else if let Some((n, _)) = sorted {
                n
            } else {
                towers::installed(b, parts, fraction, count)?
            };
            let fresh = b
                .item_inputs
                .iter()
                .any(|(k, _)| parts.ports.spoil_ticks(k).is_some());
            let shared = pair_spurs
                && !fresh
                && towers::shared_arm(parts, b, fraction / count as f64).is_some();
            let pieces = count.div_ceil(
                if corners || b.beacon.is_some() && b.item_inputs.len() >= 4 && !shared {
                    1
                } else if fresh {
                    32
                } else {
                    let height = if b.beacon.is_some() { 21 } else { 36 };
                    let short = (height / b.footprint.1 as usize).max(1);
                    local
                        .as_deref_mut()
                        .map_or(short, |d| d.span(b, count, short))
                },
            );
            let pieces = sorted.map_or(pieces, |(_, cuts)| cuts);
            let mut channels = BTreeMap::new();
            for &(key, pos, ends) in &contacts {
                let lane = ends.partition_point(|end| *end < pos.start + pos.rate * mid);
                if channels.insert(key.clone(), lane).is_some() {
                    return Err("有自循环的机器不可按流量区间拆分".into());
                }
            }
            for j in 0..pieces {
                let (installed, share) = if sorted.is_some() {
                    (count.div_ceil(pieces), fraction / pieces as f64)
                } else {
                    let n = count / pieces + usize::from(j < count % pieces);
                    (n, fraction * n as f64 / count as f64)
                };
                let mut part = source.clone();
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
                    perimeter: false,
                    rows: vec![],
                    inlet: 0,
                    channels: channels.clone(),
                });
            }
        }
    }
    Ok((blocks, links))
}

/// Keep the port count and the sequence of cuts fixed. Only a column's
/// physical height and the vertical order of the transport paths change.
/// Tall columns get the first choice of tracks near the north edge.
#[derive(Clone, Copy)]
pub(super) enum TrackOrder {
    Original,
    Height,
    HeightThenLength,
}

fn pitch(b: &BranchSpec) -> usize {
    let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
    b.footprint.1 as usize + usize::from(wet)
}

fn load_height(b: &BranchSpec) -> usize {
    pitch(b) * b.machine_count
}

/// Two independent deliveries may use the same row if their horizontal
/// spans are disjoint. A splitter or merger needs a second tile only at
/// its tap. Reserve headroom at shared contacts, not along the whole row.
pub(super) fn compact(blocks: &[Block], links: &mut Links, sparse: bool) -> Vec<i32> {
    let contour = links.contour;
    let packed = !sparse && (contour.is_some() || blocks.iter().any(|b| b.branch.beacon.is_some()));
    let mut levels = if contour.is_some() {
        vec![3; blocks.len()]
    } else {
        vec![]
    };
    let mut intervals = Vec::new();
    for (k, e) in &links.edges {
        let mut touches = vec![];
        let mut sources = 0;
        for (i, b) in blocks.iter().enumerate() {
            if links.channel(&k.0, b.lane(&k.0)) != k.1 {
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
        let pair =
            links.paired.contains(k) || (k.1 > 0 && links.paired.contains(&(k.0.clone(), k.1 - 1)));
        intervals.push((!pair, e.y, k.clone(), from, to, touches, fork));
    }
    let heights = blocks
        .iter()
        .map(|b| load_height(&b.branch))
        .collect::<Vec<_>>();
    intervals.sort_by_key(|i| {
        let (start, end) = (i.3.saturating_sub(1), i.4.min(heights.len()));
        let peak = heights[start..end]
            .iter()
            .copied()
            .max()
            .unwrap_or_default();
        let priority = match contour {
            Some(TrackOrder::Height) => (peak, 0),
            Some(TrackOrder::HeightThenLength) => (peak, i.4 - i.3),
            _ => (0, 0),
        };
        (
            i.0,
            std::cmp::Reverse(if i.0 { priority } else { (0, 0) }),
            i.1,
        )
    });
    let mut done: Vec<(usize, usize, i32, Vec<usize>, bool)> = vec![];
    // At the boundary a pair occupies exactly three rows. The two
    // outside turns face the centre. Parallel collectors on a folded
    // sorting floor can start the next pair immediately after them.
    let pair_pitch = if links.sorted && links.opposite > 0 {
        3
    } else {
        4
    };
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
            // Two adjacent half-belts join on their middle row. A third
            // external outlet cannot run straight through that merge.
            let outlet = links.edges[&k].exports.is_some();
            y = (if packed { 0 } else { row }..)
                .find(|&pos| !(used.contains(&pos) || outlet && pos < row && pos % pair_pitch == 1))
                .unwrap();
        } else {
            row += if row % pair_pitch == 0 {
                2
            } else {
                pair_pitch - 2
            };
        }
        let edge = links.edges.get_mut(&k).unwrap();
        edge.y = y;
        edge.buried = links.sorted || packed || contour.is_some();
        if contour.is_some() {
            for i in from.max(1)..=to.min(blocks.len()) {
                levels[i - 1] = levels[i - 1].max(y + 3);
            }
        }
        done.push((from, to, y, contact, fork));
    }
    links.bottom = done.iter().map(|i| i.2).max().unwrap_or_default() + 2;
    levels
}

/// Keep the same material cuts on each belt, but allow one cut to
/// serve several shorter rows. Reuse its exact lane even when another
/// ingredient on the same machine is assigned to a different channel.
fn shorten(skeleton: &(Vec<Block>, Links), limit: usize, parts: &Parts) -> (Vec<Block>, Links) {
    let mut links = skeleton.1.clone();
    let mut blocks = Vec::new();
    for block in &skeleton.0 {
        let b = &block.branch;
        let rows = pieces(b, limit, parts);
        for (key, _) in &b.item_inputs {
            links.get(key, block.lane(key)).taps += rows - 1;
        }
        for j in 0..rows {
            let count = b.machine_count / rows + usize::from(j < b.machine_count % rows);
            let fraction = count as f64 / b.machine_count as f64;
            blocks.push(Block {
                branch: crate::extract::scaled_branch(b, fraction, count),
                ..block.clone()
            });
        }
    }
    (blocks, links)
}

/// Look for splits that relieve an unusually tall column. Compare the
/// resulting rectangles before drawing any belt. Enumerate the machine
/// counts at which the cut changes, not a fixed list of tile heights.
fn caps(blocks: &[Block], parts: &Parts) -> Vec<usize> {
    let max = blocks
        .iter()
        .map(|b| load_height(&b.branch))
        .max()
        .unwrap_or_default();
    let mut result = vec![max];
    if blocks.is_empty() {
        return result;
    }
    let choices = blocks
        .iter()
        .flat_map(|b| {
            let pitch = pitch(&b.branch);
            (1..b.branch.machine_count).map(move |i| i * pitch)
        })
        .collect::<BTreeSet<_>>();
    let mut ranked = BTreeMap::new();
    let mut baseline = usize::MAX;
    for limit in std::iter::once(max).chain(choices.into_iter().rev()) {
        let mut width = 0;
        let mut height = 0;
        let mut count = 0;
        for block in blocks {
            let b = &block.branch;
            let n = pieces(b, limit, parts);
            count += n;
            width += n * (b.footprint.0 as usize + 4 + b.item_inputs.len() + b.item_outputs.len());
            height = height.max(pitch(b) * b.machine_count.div_ceil(n));
        }
        // Include the two terminal tiles, turns and working clearances.
        // This is a ranking heuristic, never a feasibility check.
        let score = width * (height + 6);
        if limit == max {
            baseline = score;
        }
        if count <= 160 && score < baseline {
            ranked.entry((score, height, width)).or_insert(limit);
        }
    }
    result.extend(ranked.into_values().take(2));
    result
}

fn pieces(b: &BranchSpec, limit: usize, parts: &Parts) -> usize {
    if b.item_inputs
        .iter()
        .any(|(k, _)| parts.ports.spoil_ticks(k).is_some())
    {
        // Keep a single return and its stock sensor on a perishable line.
        return 1;
    }
    b.machine_count.div_ceil((limit / pitch(b)).max(1))
}

pub(super) fn contours(
    plan: &FactoryPlan,
    parts: &Parts<'_>,
    minimum: usize,
    skeleton: &(Vec<Block>, Links),
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let blocks = &skeleton.0;
    if minimum < 48
        || !(6..=140).contains(&blocks.len())
        || plan
            .branches
            .iter()
            .any(|b| b.is_direct_drop || b.beacon.is_some())
        || blocks
            .iter()
            .any(|b| !b.rows.is_empty() || b.local.is_some())
    {
        return;
    }
    let wet = plan
        .branches
        .iter()
        .any(|b| !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty());
    let pads: &[i32] = if wet { &[2, 4] } else { &[0] };
    let mut sizes = BTreeSet::new();
    for (rank, limit) in caps(blocks, parts).into_iter().enumerate() {
        let mut local = shorten(skeleton, limit, parts);
        if !sizes.insert(local.0.len()) {
            continue;
        }
        local.1.tight = true;
        let can_reorder = local.0.iter().any(|b| !b.channels.is_empty());
        let mut sorted = local.clone();
        if can_reorder {
            order(&mut sorted.0, &sorted.1, true);
        }
        use TrackOrder::*;
        for (mode, reorder) in [
            (Height, false),
            (Height, true),
            (HeightThenLength, false),
            (Original, true),
            (Original, false),
        ] {
            if reorder && !can_reorder {
                continue;
            }
            let view = if reorder { &mut sorted } else { &mut local };
            view.1.contour = Some(mode);
            for edge in view.1.edges.values_mut() {
                edge.near = edge.imports > 0.;
            }
            if rank == 0 {
                view.1.nest = true;
                for &pad in pads {
                    let candidate = layout(plan, parts, pad, minimum, true, None, view);
                    let done = candidate.is_ok();
                    consider(candidate);
                    if done {
                        break;
                    }
                }
            }
            view.1.nest = false;
            for &pad in pads {
                let r = layout(plan, parts, pad, minimum, true, None, view);
                let done = r.is_ok();
                consider(r);
                if done {
                    break;
                }
            }
        }
    }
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
    let meters = a.report.metered_inputs.len();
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
        // A provisional placement can reserve a freshness gate. Its
        // entity numbers will be reused after the grid rolls back.
        a.report.metered_inputs.truncate(meters);
        if ok {
            return x;
        }
    }
    frontier
}
