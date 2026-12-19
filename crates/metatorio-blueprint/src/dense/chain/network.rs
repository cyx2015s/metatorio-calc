//! A multi-product discharge can stay mixed between the collector and
//! distant consumers. Only the items that can drain independently may
//! share that path. A branch must keep passing every other product, even
//! when its pickup belt is full.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Adjacent,
    Separate,
    Deferred,
}

#[derive(Clone, Default)]
pub(super) struct Stream {
    pub keys: Vec<String>,
}

impl Stream {
    pub fn carries(&self, k: &str) -> bool {
        self.keys.iter().any(|s| s == k)
    }
    pub fn leader<'a>(&'a self, k: &'a str) -> &'a str {
        if self.carries(k) { &self.keys[0] } else { k }
    }
}

// Only combine outputs which always arrive together. Summing the larger
// side of each source bounds the load even when the sides are unequal.
// A dedicated exclusive material cannot overflow and could stop the mix.
pub(super) fn bundle(
    blocks: &[Block],
    base: &FactoryPlan,
    links: &mut Links,
    parts: &Parts<'_>,
) -> Result<()> {
    // A recipe split into several blocks can cross the step limit
    // even when the original operation count still fits the mask.
    if blocks.len() > super::super::MAX_STEPS {
        return Err("延迟分拣的消费组数超出搜索预算".into());
    }
    let mut groups = BTreeMap::<Vec<usize>, Vec<_>>::new();
    let speed = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
    for ((k, _), e) in &links.edges {
        if !e.exports.is_some_and(|r| r > EPS)
            || e.imports > 0.
            || base.target_outputs.iter().any(|t| &t.0 == k)
        {
            continue;
        }
        let producers: Vec<_> = base
            .branches
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.item_outputs.iter().any(|p| &p.0 == k).then_some(i))
            .collect();
        let mut load = 0.;
        let mut customers = 0u128;
        for (i, block) in blocks.iter().enumerate() {
            let Some(rate) = local::collector_load(block, k) else {
                load = speed;
                break;
            };
            load += rate;
            if block.branch.item_inputs.iter().any(|p| &p.0 == k) {
                customers |= 1u128 << i;
            }
        }
        if load > EPS && load < speed * 0.49 {
            groups
                .entry(producers)
                .or_default()
                .push((load, customers, k.clone()));
        }
    }
    let mut chosen = vec![];
    for mut items in groups.into_values() {
        // Prefer useful stops near the source, then fill spare capacity
        // with low-rate through traffic. One mixed tap per machine face.
        items.sort_by(|a, b| {
            (a.1 == 0)
                .cmp(&(b.1 == 0))
                .then(a.1.cmp(&b.1))
                .then(a.0.total_cmp(&b.0))
        });
        let mut stops = 0;
        let mut load = 0.;
        let mut keys = vec![];
        for (rate, consumers, k) in items {
            if stops & consumers == 0 && load + rate < speed * 0.49 {
                load += rate;
                stops |= consumers;
                keys.push(k);
            }
        }
        if keys.len() > chosen.len() {
            chosen = keys;
        }
    }
    if chosen.len() < 2 {
        return Err("没有可延后分类的同源物料".into());
    }
    let taps = chosen.iter().map(|k| links.index(k, 0).taps).sum();
    let carrier = links.get(&chosen[0], 0);
    carrier.mixed = true;
    carrier.taps = taps;
    links.stream.keys = chosen;
    Ok(())
}

// Eastbound filter -> priority branch -> remerge. The priority output
// turns south. If blocked, the unselected output rejoins the through belt.
// The blind output of the merger has to stay empty.
pub(super) fn tap(
    g: &mut GridBuilder,
    s: &BeltSpec,
    edge: &mut Edge,
    x: i32,
    end: i32,
    key: &str,
) -> Result<()> {
    let y = edge.y;
    let from = edge.from.ok_or("混带缺少供给")?;
    if x < from + 2 || end < y + 2 || !g.belt_tile_is_free(x + 1, y + 1) {
        return Err(format!("{key} 混带分料位不足"));
    }
    run(g, s, (from, y), x - 3, East)?;
    splitter(g, s, x - 2, y, East, Some("right"), Some(key))?;
    belt(g, s, x - 1, y, East)?;
    splitter(g, s, x - 1, y + 1, East, Some("right"), None)?;
    merge(g, s, x, y, edge, false)?;
    run(g, s, (x, y + 2), end, South)?;
    Ok(())
}

pub(super) fn port(a: &mut Assembly, key: &str, rate: f64, x: i32, y: i32, dir: Direction) {
    a.connector(key, rate, true, (x, y), dir);
}

// Split off one item per two columns. The last one needs only a turn.
// Each exposed tile is an ordinary, outward-facing, pure-product belt.
pub(super) fn finish_stream(
    a: &mut Assembly,
    s: &BeltSpec,
    links: &Links,
    width: i32,
) -> Result<()> {
    let keys = &links.stream.keys;
    let Some(key) = keys.first() else {
        return Ok(());
    };
    let first = links.index(key, 0).from.ok_or("混带缺少出口")?;
    let mut x = first + 1;
    if x + 2 * (keys.len() as i32 - 1) >= width {
        return Err("混带末端分类可用宽度不足".into());
    }
    let y = links.index(key, 0).y;
    belt(&mut a.grid, s, first, y, East)?;
    for (i, k) in keys.iter().enumerate() {
        let last = i + 1 == keys.len();
        if !last {
            splitter(&mut a.grid, s, x, y - 1, East, Some("left"), Some(k))?;
            x += 1;
        }
        run(&mut a.grid, s, (x, 0), y - 1, North)?;
        belt(&mut a.grid, s, x, y, if last { North } else { East })?;
        port(a, k, links.index(k, 0).exports.unwrap(), x, 0, North);
        x += 1;
    }
    Ok(())
}

pub(super) fn drain(
    a: &mut Assembly,
    s: &BeltSpec,
    k: &str,
    e: &Edge,
    width: i32,
    local: bool,
) -> Result<()> {
    let Some(rate) = e.exports else { return Ok(()) };
    let start = e.from.ok_or_else(|| format!("缺少 {k} 出口"))?;
    let y = e.y;
    if local && y > 0 && !a.plan.target_outputs.iter().any(|p| p.0 == k) {
        // Try a short run to the nearest free column. Keep normal belt
        // tiles at the bend and the boundary, including after a tunnel.
        for x in start + 1..(start + 24).min(width - y) {
            if !a.grid.belt_tile_is_free(x, 0) || !a.grid.belt_tile_is_free(x, y) {
                continue;
            }
            let mark = a.grid.placement_mark();
            let mut route = || -> Result<()> {
                run(&mut a.grid, s, (start, y), x - 1, East)?;
                run(&mut a.grid, s, (x, 1), y - 1, North)?;
                belt(&mut a.grid, s, x, y, North)?;
                belt(&mut a.grid, s, x, 0, North)
            };
            if route().is_ok() {
                port(a, k, rate, x, 0, North);
                return Ok(());
            }
            a.grid.undo_placement(mark);
        }
    }
    if e.buried && start < width - 1 {
        e.carry(&mut a.grid, s, start, width - 2)?;
        belt(&mut a.grid, s, width - 1, y, East)?;
    } else {
        run(&mut a.grid, s, (start, y), width - 1, East)?;
    }
    port(a, k, rate, width - 1, y, East);
    Ok(())
}

// Allocate a track only across the actual production and consumption
// interval. A later, unrelated transfer may reuse it once the last pickup
// has turned away. The grid still has the final say if two blocks overlap.
pub(super) fn span(blocks: &[Block], k: &str, edge: &Edge) -> (usize, usize) {
    let mut first = if edge.imports > 0. { 0 } else { blocks.len() };
    let mut last = if edge.exports.is_some() {
        blocks.len()
    } else {
        0
    };
    for (i, block) in blocks.iter().enumerate() {
        let b = &block.branch;
        if b.item_outputs
            .iter()
            .chain(&b.item_inputs)
            .any(|p| p.0 == k)
            || block
                .local
                .as_ref()
                .is_some_and(|bank| bank.has_material(k))
        {
            first = first.min(i);
            last = last.max(i);
        }
    }
    (first, last)
}

/// Keep the transverse tracks for internal transfers, merges and
/// shared supplies. A terminal reached by one independent arm bank
/// can use its own service column all the way to the boundary.
pub(super) fn at_boundary(
    skeleton: &(Vec<Block>, Links),
    parts: &Parts<'_>,
    inlets: bool,
) -> Option<(Vec<Block>, Links)> {
    let (blocks, links) = skeleton;
    if !links.paired.is_empty()
        || links.edges.values().any(|e| e.alternate)
        || blocks
            .iter()
            .any(|b| !b.channels.is_empty() || b.branch.beacon.is_some())
    {
        return None;
    }
    let mut produced = BTreeMap::new();
    for block in blocks {
        for (key, _) in &block.branch.item_outputs {
            // Another producer, even of the same recipe, needs a merge.
            produced
                .entry(key)
                .and_modify(|solo| *solo = false)
                .or_insert(!block.branch.is_direct_drop);
        }
    }
    let mut local = links.clone();
    let mut edges: Vec<_> = local.edges.iter_mut().collect();
    edges.sort_by_key(|(_, e)| e.y);
    local.bottom = if inlets { 2 } else { 0 };
    let speed = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
    for ((k, _), e) in edges {
        if inlets
            && e.imports > 0.
            && e.taps == 1
            && e.exports.is_none()
            && !produced.contains_key(k)
        {
            e.track = Track::NorthIn;
            e.y = 0;
        } else if e.taps == 0
            && e.imports == 0.
            && e.exports.is_some_and(|r| r <= speed * 0.5 + EPS)
            && produced.get(k) == Some(&true)
        {
            e.track = Track::SouthOut;
        } else {
            e.y = local.bottom;
            local.bottom += 2;
        }
    }
    (local.bottom < links.bottom).then(|| (blocks.clone(), local))
}

// Collapse a dedicated transfer between neighboring machines. A single
// input consumer receives the product directly. A second ingredient can
// use the inner belt while a long hand reaches a short shared column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Join {
    Hand,
    Column,
}

pub(super) fn join(blocks: &[Block], links: &mut Links, parts: &Parts<'_>) {
    let simple = |block: &Block| {
        let b = &block.branch;
        block.local.is_none()
            && !b.is_direct_drop
            && b.machine_count == 1
            && b.fluid_inputs.is_empty()
            && b.fluid_outputs.is_empty()
            && b.item_inputs.len() <= 3
            && b.item_outputs.len() == 1
    };
    for pair in blocks.windows(2) {
        let [a, b] = pair else { continue };
        if !simple(a) || !simple(b) {
            continue;
        }
        let (key, rate) = &a.branch.item_outputs[0];
        let edge = links.get(key, 0);
        if edge.taps != 1
            || edge.imports > 0.
            || edge.exports.is_some()
            || !b
                .branch
                .item_inputs
                .iter()
                .any(|(k, r)| k == key && (r - rate).abs() < EPS)
            || blocks
                .iter()
                .filter(|blk| blk.branch.item_outputs.iter().any(|p| &p.0 == key))
                .count()
                != 1
            || !parts
                .hands(1, true, key, *rate)
                .is_some_and(|(_, n)| n == 1)
        {
            continue;
        }
        edge.join = match b.branch.item_inputs.len() {
            1 => Some(Join::Hand),
            2 if b.branch.footprint.0 >= 2
                && parts
                    .hands(2, false, key, *rate)
                    .is_some_and(|(_, n)| n == 1) =>
            {
                Some(Join::Column)
            }
            _ => None,
        };
    }
}
