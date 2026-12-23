//! Join independent production cells along a topological ordering. An edge
//! exists only from its first producer to its last consumer (or export).
//! Each vertical machine bank owns its hands, mixed collector and filters.
//! Crossing horizontal connections go underground only across occupied spans.
use super::{Assembly, Candidate, Parts, pipes};
use crate::{
    BeltSpec, FactoryPlan, LayoutOptions, LayoutReport,
    extract::BranchSpec,
    layout::{BranchLayoutSummary, GridBuilder, parse_item_signal},
    schema::{
        Direction::{self, *},
        INVENTORY_ASSEMBLING_MACHINE_MODULES, INVENTORY_FURNACE_MODULES, ItemFilter,
        build_module_insert_plans,
    },
};
use metatorio_data::store::PrototypeStore;
use std::collections::{BTreeMap, BTreeSet};

mod balance;
mod banks;
mod bilateral;
mod cells;
mod cluster;
mod columns;
mod floor;
mod local;
mod network;
mod online;
mod perimeter;
mod renewal;
mod retune;
mod rng;
mod share;
mod sorting;
pub(super) use sorting::through::search as through;
pub(super) mod stagger;
mod towers;

type Result<T> = std::result::Result<T, String>;
const EPS: f64 = 1e-7;

// Ports with no other consumers or producers need no transverse track.
// Reserve their endpoints before assigning heights, then extend each
// output to the actual factory boundary once the last bank is placed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Track {
    Across,
    NorthIn,
    SouthOut,
    Outlet(i32, i32),
    // The contact is local to a self-contained production cell. Its
    // neighbour and incoming route are unknown until placement.
    Pin(i32),
}

#[derive(Clone)]
struct Edge {
    track: Track,
    y: i32,
    from: Option<i32>,
    imports: f64,
    near: bool,
    buried: bool,
    inlet_x: Option<i32>,
    exports: Option<f64>,
    taps: usize,
    feeds: usize,
    alternate: bool,
    join: Option<network::Join>,
    mixed: bool,
    interleaved: bool,
    supplements: Vec<i32>,
}

impl Edge {
    /// A north inlet still awaiting its first customer uses zero as
    /// a sentinel. It does not reserve a tile on the western boundary.
    fn head_blocked(&self, grid: &GridBuilder) -> bool {
        self.from
            .is_some_and(|p| !(self.near && p == 0) && !grid.belt_tile_is_free(p, self.y))
    }
    /// A through connection has no pickups between its junctions.
    /// Find a least-entity sequence of straight tiles and buried spans.
    /// This leaves room for logic, power and pipes between adjacent
    /// tracks. The external tile remains a normal belt.
    fn carry(&self, g: &mut GridBuilder, s: &BeltSpec, from: i32, to: i32) -> Result<()> {
        let y = self.y;
        if from > to + 1 {
            return Err(format!("第 {y} 行的带道接点逆序 ({from}..{to})"));
        }
        // The incoming belt approaches from the north. Side-loading the
        // hood of a tunnel would silently lose one of its two lanes.
        let from =
            if self.inlet_x == Some(from) && from <= to && self.imports > s.items_per_sec * 0.5 {
                belt(g, s, from, y, East)?;
                if from == to {
                    return Ok(());
                }
                from + 1
            } else {
                from
            };
        if !self.buried || to - from < 2 {
            return run(g, s, (from, y), to, East);
        }
        let len = (to - from + 1) as usize;
        let free: Vec<_> = (from..=to).map(|x| g.belt_tile_is_free(x, y)).collect();
        let mut cost = vec![usize::MAX; len + 1];
        cost[len] = 0;
        let mut next = vec![0; len];
        for i in (0..len).rev() {
            if !free[i] {
                continue;
            }
            cost[i] = cost[i + 1].saturating_add(1);
            next[i] = i + 1;
            if i == 0 && from == 0 {
                continue;
            }
            let max = (i + 1 + s.max_underground_gap.max(0) as usize).min(len - 1);
            for j in i + 2..=max {
                if !free[j] {
                    continue;
                }
                let value = cost[j + 1].saturating_add(2);
                if value < cost[i] {
                    cost[i] = value;
                    next[i] = j + 1;
                }
            }
        }
        if cost[0] == usize::MAX {
            return Err(format!("无法跨过第 {y} 行 {from}..{to}"));
        }
        let mut i = 0;
        while i < len {
            let x = from + i as i32;
            if next[i] == i + 1 {
                belt(g, s, x, y, East)?;
            } else {
                g.place_underground_spec(s, x, y, East, "input")
                    .map_err(|e| e.to_string())?;
                g.place_underground_spec(s, from + next[i] as i32 - 1, y, East, "output")
                    .map_err(|e| e.to_string())?;
            }
            i = next[i];
        }
        Ok(())
    }
}

/// In a tall strip reserve occasional access for poles, pipe stubs and
/// service arms. Paired sources can use both sides to feed separate belts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    Separate,
    Paired,
}

impl Service {
    fn interval(self, parts: &Parts<'_>) -> i32 {
        // Reserve a third of the wire reach for a lateral offset.
        (parts.options.wire_reach() * 2. / 3.)
            .floor()
            .clamp(1., 64.) as i32
    }
    fn clearance(self, parts: &Parts<'_>, b: &BranchSpec) -> (i32, i32) {
        let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
        let mut dx = 0;
        let mut pad = 0;
        if wet {
            if b.beacon.is_none() {
                // Allow a hood, a turn and two surface taps.
                pad = 4;
                dx = pad;
            } else if self == Self::Separate {
                dx = 1;
            }
        }
        if b.beacon.is_some()
            && b.item_inputs.len() >= 3
            && b.machine_count as i32 * b.footprint.1 >= self.interval(parts)
        {
            dx += parts.options.pole_size().0 + i32::from(self == Self::Separate);
        }
        (dx, pad)
    }
}

#[derive(Default, Clone)]
struct Links {
    online: bool,
    fit_beacons: bool,
    /// Free cells can shorten a finite beacon column and expose pole
    /// sockets inside the row. Keep the through-track strip unchanged.
    compact_ends: bool,
    sorted: bool,
    /// A cell has a dedicated discharge. It may drop an unused hand if
    /// every owned signal still fits the remaining arm and belt lanes.
    discharge: sorting::Discharge,
    wires: Vec<[u32; 4]>,
    stream: network::Stream,
    tight: bool,
    contour: Option<banks::TrackOrder>,
    nest: bool,
    opposite: i32,
    reflected: bool,
    template: Option<crate::extract::BranchBeaconSpec>,
    duplex: BTreeMap<String, BTreeMap<usize, usize>>,
    service: Option<Service>,
    exposures: std::sync::Arc<[Option<crate::extract::capacity::Exposure>]>,
    paired: BTreeSet<(String, usize)>,
    contacts: crate::layout::quota::Contacts,
    edges: BTreeMap<(String, usize), Edge>,
    bottom: i32,
}

impl Links {
    /// Two half-width producers on opposite faces can occupy one physical
    /// track. Consumer blocks retain their original material cut numbers.
    fn channel(&self, key: &str, lane: usize) -> usize {
        self.duplex
            .get(key)
            .and_then(|map| map.get(&lane))
            .copied()
            .unwrap_or(lane)
    }

    fn track(&self, key: &str, lane: usize) -> (String, usize) {
        (key.to_owned(), self.channel(key, lane))
    }
    fn index(&self, key: &str, lane: usize) -> &Edge {
        &self.edges[&self.track(key, lane)]
    }
    fn get(&mut self, key: &str, lane: usize) -> &mut Edge {
        let key = self.stream.leader(key);
        let id = self.track(key, lane);
        self.edges.get_mut(&id).unwrap()
    }
    // Record the actual fork, before the next bank consumes the remainder.
    // This works for rotated service faces and non-adjacent consumers alike.
    fn supply(
        &mut self,
        a: &mut Assembly,
        s: &BeltSpec,
        block: &Block,
        key: &str,
        x: i32,
        end: i32,
    ) -> Result<()> {
        let edge = self.get(key, block.lane(key));
        take(&mut a.grid, s, edge, x, end, key)?;
        if !block.channels.is_empty()
            && edge.taps > 0
            && (edge.imports == 0.
                || (block.branch.beacon.is_some() && edge.imports > 0.5 * s.items_per_sec))
        {
            let y = edge.y + 1;
            if let Some(e) = a.grid.entity_at(x - 1, y)
                && e.name == s.splitter_name
            {
                self.contacts.taps.push(crate::layout::quota::Tap {
                    branch: a.plan.branches.len(),
                    item: key.to_owned(),
                    x,
                    y,
                    splitter: e.entity_number,
                    detached: false,
                });
            }
        }
        Ok(())
    }
    fn priority_merge(&self, b: &BranchSpec, lane: impl Fn(&str) -> usize) -> bool {
        self.sorted
            && b.is_direct_drop
            && b.item_inputs.iter().any(|(k, _)| {
                let j = lane(k);
                j > 0
                    && self.index(k, j).exports.is_some_and(|r| r > EPS)
                    && self.index(k, j - 1).exports.is_none()
            })
    }

    fn allocate(&mut self, key: &str, lane: usize, import: f64) {
        self.edges.entry((key.into(), lane)).or_insert_with(|| {
            let y = self.bottom;
            self.bottom += 2;
            Edge {
                track: Track::Across,
                y,
                from: (import > 0.).then_some(0),
                imports: import,
                near: false,
                buried: false,
                inlet_x: None,
                exports: None,
                taps: 0,
                feeds: 0,
                alternate: false,
                join: None,
                mixed: false,
                interleaved: false,
                supplements: Vec::new(),
            }
        });
    }
}

#[derive(Clone)]
struct Block {
    perimeter: bool,
    local: Option<local::Bank>,
    // One geometric envelope can carry two independent recipes on
    // different rows, sharing only their mixed output chute.
    rows: Vec<BranchSpec>,
    branch: BranchSpec,
    inlet: usize,
    channels: BTreeMap<String, usize>,
}
impl Block {
    fn lane(&self, key: &str) -> usize {
        self.channels.get(key).copied().unwrap_or(self.inlet)
    }
}

// Size independent banks for direct drops. Two half-width chutes may
// share an inlet. Preserve solved material totals even with spare capacity.
fn validate_banks(plan: &FactoryPlan) -> Result<()> {
    // Every row is an unsplit solved production column. Do not merge
    // different recipes, module sets, or fuel allocations.
    if plan.branches.iter().any(|b| {
        b.machine_count == 0
            || !b.exact_machines.is_finite()
            || b.exact_machines <= 0.
            || b.machine_count > 1024
            || !(1..=64).contains(&b.footprint.0)
            || !(1..=64).contains(&b.footprint.1)
    }) {
        return Err("超过机器组搜索预算".into());
    }
    Ok(())
}
fn ordered_rows(plan: &FactoryPlan, parts: &Parts<'_>) -> Result<Vec<BranchSpec>> {
    validate_banks(plan)?;
    let mut grouped = plan.branches.clone();
    let mut producers = BTreeMap::<String, usize>::new();
    let mut refineries = BTreeMap::<String, usize>::new();
    for b in &grouped {
        for (k, _) in &b.item_outputs {
            *producers.entry(k.clone()).or_default() += 1;
        }
        for (k, _) in &b.fluid_outputs {
            *refineries.entry(k.clone()).or_default() += 1;
        }
    }
    let mut ordered = vec![];
    while !grouped.is_empty() {
        let ready = grouped.iter().enumerate().filter(|(_, b)| {
            !b.item_inputs
                .iter()
                .any(|(k, _)| producers.get(k).is_some_and(|n| *n > 0))
        });
        // Start shared fluid supplies early, then finish the cascade of
        // direct drops. Keep multi-input consumers near their suppliers.
        let Some((i, _)) = ready.min_by_key(|(_, b)| {
            // Belts advance through the ordered banks. Pipes can go in
            // either direction. Prefer upstream fluid producers without
            // turning a coolant return into a cyclic belt dependency.
            let waits_for_pipe = b.fluid_inputs.iter().any(|(k, _)| {
                refineries.get(k).is_some_and(|n| *n > 0)
                    && !b.fluid_outputs.iter().any(|o| &o.0 == k)
            });
            let priority = if !b.item_inputs.is_empty()
                && !b.fluid_outputs.is_empty()
                && b.fluid_inputs.len() <= 1
            {
                0
            } else if b.is_direct_drop {
                1
            } else if b.item_inputs.is_empty() {
                2
            } else if b.fluid_inputs.is_empty() {
                4
            } else {
                3
            };
            (
                waits_for_pipe,
                priority,
                b.machine_count,
                b.fluid_inputs.len(),
                std::cmp::Reverse(b.item_inputs.len()),
                &b.recipe,
            )
        }) else {
            let cycles = plan.item_cycles();
            let Some(group) = cycles.first() else {
                return Err("无法排序固体物流依赖".into());
            };
            let examples = group
                .iter()
                .take(3)
                .map(|&i| {
                    let b = &plan.branches[i];
                    if b.recipe_quality == "normal" {
                        b.recipe.clone()
                    } else {
                        format!("{}@{}", b.recipe, b.recipe_quality)
                    }
                })
                .collect::<Vec<_>>()
                .join("、");
            return Err(format!(
                "工序间有循环依赖，需接回 {} 组物料回路，最大一组涉及 {} 道工序（{}）。当前布局未能完成回流布线",
                cycles.len(),
                group.len(),
                examples
            ));
        };
        let b = grouped.remove(i);
        for (key, _) in &b.item_outputs {
            *producers.get_mut(key).unwrap() -= 1;
        }
        for (key, _) in &b.fluid_outputs {
            *refineries.get_mut(key).unwrap() -= 1;
        }
        // A perishable going straight to a customer does not need another
        // pickup or a stock limiter inside the factory.
        if b.is_spoil_buffer
            || b.item_inputs.iter().any(|(key, _)| {
                parts.ports.spoil_ticks(key).is_some()
                    && !plan.external_items.iter().any(|(k, _)| k == key)
            })
            || b.item_outputs.iter().any(|(key, _)| {
                parts.ports.spoil_ticks(key).is_some()
                    && plan
                        .branches
                        .iter()
                        .any(|c| c.item_inputs.iter().any(|(k, _)| k == key))
            })
        {
            return Err("暂不拼接易腐中间产物".into());
        }
        ordered.push(b);
    }
    Ok(ordered)
}

fn split(plan: &FactoryPlan, parts: &Parts<'_>, pair_spurs: bool) -> Result<(Vec<Block>, Links)> {
    let mut links = Links::default();
    let mut blocks = Vec::new();
    let ordered = ordered_rows(plan, parts)?;
    if banks::needed(plan, parts) {
        return banks::split(plan, &ordered, parts, pair_spurs);
    }
    let base = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
    for (key, rate) in &plan.external_items {
        let lanes = crate::boundary::minimum(*rate, parts.speed);
        if lanes > 16 {
            return Err("外部供料过多".into());
        }
        for i in 0..lanes {
            links.allocate(key, i, rate / lanes as f64);
        }
    }
    for b in ordered {
        let mut n = 1;
        let mut lanes = 1;
        if b.is_direct_drop {
            let [(item, r)] = b.item_inputs.as_slice() else {
                return Err("直落工序需要单一输入".into());
            };
            if plan.external_items.iter().any(|p| p.0 == *item) {
                lanes = crate::boundary::minimum(*r, parts.speed).max(1);
            }
            let mixed = b.item_outputs.iter().map(|p| p.1).sum::<f64>();
            let installed = mixed * b.machine_count as f64 / b.exact_machines;
            let need = (installed.min(mixed * 1.2) / (base * 0.49)).ceil() as usize;
            if need > 16 || lanes > 16 {
                return Err("过多并行回收组".into());
            }
            n = need.max(lanes).div_ceil(lanes) * lanes;
            if lanes == 1 && n > 2 && parts.options.belt_stack_size > 1 && n % 2 == 1 {
                n += 1;
            }
            if n > 16 {
                return Err("混合直落超过可接驳带速".into());
            }
        }
        let count = b.machine_count.div_ceil(n);
        if count > 48 || b.item_outputs.is_empty() && b.fluid_outputs.is_empty() {
            return Err("超出工序拼接预算".into());
        }
        let mut row = b;
        row.machine_count = count;
        row.exact_machines /= n as f64;
        for (_, r) in row
            .item_inputs
            .iter_mut()
            .chain(&mut row.item_outputs)
            .chain(&mut row.fluid_inputs)
            .chain(&mut row.fluid_outputs)
        {
            *r /= n as f64;
        }
        // The last product rides to the end of the collector, eliminating
        // a filter. Put the busiest product on that straight path.
        let mut outs = row.item_outputs.clone();
        outs.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (k, _) in &outs {
            links.allocate(k, 0, 0.)
        }
        for i in 0..n {
            let inlet = i * lanes / n;
            for (k, _) in &row.item_inputs {
                let edge = links
                    .edges
                    .get_mut(&(k.clone(), inlet))
                    .ok_or_else(|| format!("缺少 {k} 的第 {} 路供料", inlet + 1))?;
                edge.taps += 1;
            }
            blocks.push(Block {
                local: None,
                perimeter: false,
                rows: vec![],
                branch: row.clone(),
                inlet,
                channels: BTreeMap::new(),
            });
        }
    }
    for (item, rate) in plan
        .target_outputs
        .iter()
        .chain(&plan.overflow_items)
        .chain(&plan.terrain_demand_items)
    {
        if item.starts_with("fluid:") {
            continue;
        }
        let edge = links
            .edges
            .get_mut(&(item.clone(), 0))
            .ok_or_else(|| format!("缺少 {item} 输出"))?;
        *edge.exports.get_or_insert(0.) += rate;
    }
    Ok((blocks, links))
}

fn belt(g: &mut GridBuilder, s: &BeltSpec, x: i32, y: i32, dir: Direction) -> Result<()> {
    g.place_belt_spec(s, x, y, dir)
        .map_err(|e| format!("belt ({x},{y}): {e}"))?;
    Ok(())
}

fn splitter(
    g: &mut GridBuilder,
    s: &BeltSpec,
    x: i32,
    y: i32,
    dir: Direction,
    priority: Option<&str>,
    filter: Option<&str>,
) -> Result<()> {
    let (w, h) = if matches!(dir, East | West) {
        (1, 2)
    } else {
        (2, 1)
    };
    // A neighboring merger reserves the tile immediately in front of
    // its unused half. A second splitter sitting there would join two
    // unrelated ingredients even though no entity rectangles overlap.
    if !g.belt_tile_is_free(x, y) || !g.belt_tile_is_free(x + w - 1, y + h - 1) {
        return Err(format!("分流器接通了其他物流 ({x},{y})"));
    }
    g.place_rect(&s.splitter_name, x, y, w, h, Some(dir), |e| {
        e.output_priority = priority.map(str::to_owned);
        e.filter = filter.map(parse_item_signal);
    })
    .map_err(|e| format!("split ({x},{y}): {e}"))?;
    Ok(())
}

// Find the minimum tunnel cover of a straight interval. A tunnel always
// needs two free endpoints; two nearby obstacles may share one tunnel.
fn run(
    g: &mut GridBuilder,
    s: &BeltSpec,
    (x, y): (i32, i32),
    end: i32,
    dir: Direction,
) -> Result<()> {
    let horizontal = matches!(dir, East | West);
    let start = if horizontal { x } else { y };
    let pos = |v| if horizontal { (v, y) } else { (x, v) };
    let mut i = start;
    while i <= end {
        let (a, b) = pos(i);
        if !g.belt_tile_is_free(a, b) {
            return Err(format!("交叉口被占 ({a},{b}) {dir:?} {start}..{end}"));
        }
        let busy = |v| {
            let (u, w) = pos(v);
            !g.belt_tile_is_free(u, w)
        };
        if i < end && busy(i + 1) {
            let max = (i + s.max_underground_gap + 1).min(end);
            let mut j = i + 2;
            while j <= max && (busy(j) || j < end && busy(j + 1)) {
                j += 1
            }
            if j > max {
                return Err(format!("无法跨过 ({a},{b}) {dir:?} {start}..{end}"));
            }
            let (c, d) = pos(j);
            let (first, last) = if matches!(dir, North | West) {
                ("output", "input")
            } else {
                ("input", "output")
            };
            g.place_underground_spec(s, a, b, dir, first)
                .map_err(|e| e.to_string())?;
            g.place_underground_spec(s, c, d, dir, last)
                .map_err(|e| e.to_string())?;
            i = j + 1;
        } else {
            belt(g, s, a, b, dir)?;
            i += 1;
        }
    }
    Ok(())
}

fn take(
    g: &mut GridBuilder,
    s: &BeltSpec,
    edge: &mut Edge,
    x: i32,
    end: i32,
    key: &str,
) -> Result<()> {
    if matches!(edge.track, Track::Pin(_)) {
        edge.track = Track::Pin(x);
        if end < edge.y {
            return Err("进料口在机器内部".into());
        }
        return run(g, s, (x, edge.y), end, South);
    }
    if edge.track == Track::NorthIn {
        edge.from = Some(x);
        edge.inlet_x = Some(x);
        return take_segment(g, s, edge, x, end, key, true);
    }
    // Bring a remote import down from the north, stopping at the
    // first consumer. Leave two ordinary tiles for a freshness gate
    // and its downstream reader. Revert the entire probe on collision.
    if edge.near && edge.from == Some(0) && x > 24 {
        let solo = edge.taps == 1 && edge.exports.is_none();
        let y = if solo { 0 } else { edge.y };
        let last = if solo { x } else { x - 2 };
        for col in (last - if solo { 0 } else { 12 }..=last).rev() {
            if !solo && y < 2 {
                break;
            }
            if !(0..=2).all(|v| g.belt_tile_is_free(col, v)) {
                continue;
            }
            let mark = g.placement_mark();
            let mut probe = edge.clone();
            probe.y = y;
            probe.inlet_x = Some(col);
            probe.from = Some(col);
            if (solo || run(g, s, (col, 0), y - 1, South).is_ok())
                && take_segment(g, s, &mut probe, x, end, key, true).is_ok()
            {
                *edge = probe;
                return Ok(());
            }
            g.undo_placement(mark);
        }
    }
    take_segment(g, s, edge, x, end, key, true)
}
fn take_segment(
    g: &mut GridBuilder,
    s: &BeltSpec,
    edge: &mut Edge,
    x: i32,
    end: i32,
    key: &str,
    terminal: bool,
) -> Result<()> {
    let from = edge.from.ok_or_else(|| format!("未找到 {key} 的供料端"))?;
    if !g.belt_tile_is_free(x, end + 1) || from > x {
        return Err(format!("没有 {key} 的带尾间隙"));
    }
    if edge.interleaved && terminal {
        g.reserve_unused_outlet(x, end + 1);
    }
    edge.taps -= 1;
    if edge.mixed {
        return network::tap(g, s, edge, x, end, key);
    }
    let y = edge.y;
    let last = edge.taps == 0 && edge.exports.is_none();
    let turn = y + i32::from(!last);
    // A splitter feeds both lanes into an ordinary corner. Feeding the
    // side of a perpendicular underground entrance instead loses a lane.
    // Leave the second tile free so run() cannot start with a tunnel.
    if (edge.imports > 0. || edge.buried) && turn < end && !g.belt_tile_is_free(x, turn + 1) {
        return Err(format!("{key} 的转角不能从侧面进入地下带"));
    }
    if last {
        edge.carry(g, s, from, x - 1)?;
        edge.from = None;
        run(g, s, (x, y), end, South)?;
    } else {
        edge.carry(g, s, from, x - 2)?;
        // A low-priority overflow must not steal the first scarce
        // co-products before the last internal consumer has filled.
        let priority = (edge.taps == 0).then_some("right");
        splitter(g, s, x - 1, y, East, priority, None)?;
        edge.from = Some(x);
        run(g, s, (x, y + 1), end, South)?;
    }
    Ok(())
}

// Supplemental imports must yield to a local by-product. If an
// ingredient keeps arriving while the consumer waits for its sibling,
// a fair merger can back up the very machine producing that sibling.
fn merge(
    g: &mut GridBuilder,
    s: &BeltSpec,
    x: i32,
    y: i32,
    edge: &mut Edge,
    upstream_first: bool,
) -> Result<()> {
    if !g.belt_tile_is_free(x, y)
        || !g.belt_tile_is_free(x, y + 1)
        || !g.belt_tile_is_free(x + 1, y + 1)
    {
        return Err(format!("汇流器缺少隔离空间 ({x},{y})"));
    }
    g.place_rect(&s.splitter_name, x, y, 1, 2, Some(East), |e| {
        e.output_priority = Some("left".into());
        if edge.imports > 0. {
            // Only the first merger receives pure external supply. At
            // later mergers the left lane must drain local products too.
            // Sense stock after every merger to propagate backpressure.
            if edge.supplements.is_empty() {
                e.input_priority = Some("right".into());
            }
            edge.supplements.push(x);
        } else if upstream_first {
            e.input_priority = Some("left".into());
        }
    })
    .map_err(|e| e.to_string())?;
    g.reserve_unused_outlet(x + 1, y + 1);
    edge.from = Some(x + 1);
    Ok(())
}

fn emit(g: &mut GridBuilder, s: &BeltSpec, edge: &mut Edge, x: i32, bottom: i32) -> Result<()> {
    let y = edge.y;
    if matches!(edge.track, Track::Pin(_)) {
        edge.track = Track::Pin(x);
        // This output leaves the cell vertically. It has no continuing
        // horizontal track, so there is no next tile to reserve here.
        return run(g, s, (x, y), bottom, North);
    }
    if let Some(from) = edge.from {
        run(g, s, (x, y + 2), bottom, North)?;
        belt(g, s, x, y + 1, East)?;
        belt(g, s, x + 1, y + 1, East)?;
        edge.carry(g, s, from, x + 1)?;
        merge(g, s, x + 2, y, edge, false)?;
    } else {
        run(g, s, (x, y + 1), bottom, North)?;
        belt(g, s, x, y, East)?;
        edge.from = Some(x + 1);
    }
    Ok(())
}

fn collect(
    g: &mut GridBuilder,
    s: &BeltSpec,
    links: &mut Links,
    x: i32,
    bottom: i32,
    b: &BranchSpec,
    both_sides: bool,
) -> Result<()> {
    collect_by(g, s, links, (x, bottom), b, both_sides, |_| 0)
}

fn collect_by(
    g: &mut GridBuilder,
    s: &BeltSpec,
    links: &mut Links,
    (x, mut bottom): (i32, i32),
    b: &BranchSpec,
    both_sides: bool,
    lane: impl Fn(&str) -> usize,
) -> Result<()> {
    // On the first channel with an external drain, a rounded-up recovery
    // machine can process much more than its share. Let the machines
    // draining closed channels unload first. A stopped tail can safely
    // spill its unused feed instead of stalling the whole mixed collector.
    let spill_tail = links.priority_merge(b, &lane);
    let mut products = b.item_outputs.clone();
    products.sort_by_key(|(k, _)| std::cmp::Reverse(links.index(k, lane(k)).y));
    if !links.stream.keys.is_empty() {
        products.dedup_by(|a, b| links.stream.carries(&a.0) && links.stream.carries(&b.0));
    }
    let n = products.len();
    let mut tunnels = vec![];
    for (i, (k, _)) in products.into_iter().enumerate() {
        let edge = links.get(&k, lane(&k));
        let y = edge.y;
        let last = i + 1 == n;
        // A filter can extract only one product. The entire remaining
        // mix must take the straight path out of this collector.
        if edge.mixed && !last {
            return Err("混带必须位于收集带末端".into());
        }
        let turn = if last { x } else { x + 1 };
        let busy_outlet = last && y > 0 && edge.exports.is_some_and(|r| r > s.items_per_sec * 0.5);
        if !edge.mixed && !both_sides && (edge.alternate || busy_outlet) {
            // Alternate perpendicular side loads for a product too busy
            // for one side. A filtered product must first get clear of the
            // straight chute, so make that turn two columns farther out.
            let (col, end) = if last {
                (x, bottom)
            } else {
                run(g, s, (x, y + 3), bottom, North)?;
                splitter(g, s, x, y + 2, North, Some("right"), Some(&k))?;
                bottom = y + 1;
                belt(g, s, turn, bottom, East)?;
                (x + 2, bottom)
            };
            let above = edge.feeds % 2 == 0;
            let q = if above { y - 1 } else { y + 1 };
            run(g, s, (col, q + 1), end, North)?;
            for c in col..col + 2 {
                belt(g, s, c, q, East)?;
            }
            belt(g, s, col + 2, q, if above { South } else { North })?;
            // The empty approach at the first junction keeps it straight,
            // even without an upstream producer.
            tunnels.push((edge.from.unwrap_or(col + 1), y, col + 1));
            belt(g, s, col + 2, y, East)?;
            edge.from = Some(col + 3);
            edge.feeds += 1;
            continue;
        }
        if last {
            run(g, s, (x, y + 2), bottom, North)?;
        } else {
            run(g, s, (x, y + 3), bottom, North)?;
            splitter(g, s, x, y + 2, North, Some("right"), Some(&k))?;
        }
        bottom = y + 1;
        if let Some(from) = edge.from {
            for c in turn..=x + 2 {
                belt(g, s, c, y + 1, East)?;
            }
            tunnels.push((from, y, x + 2));
            merge(g, s, x + 3, y, edge, spill_tail)?;
        } else {
            for c in turn..=x + 1 {
                belt(g, s, c, y + 1, East)?
            }
            belt(g, s, x + 2, y + 1, North)?;
            belt(g, s, x + 2, y, East)?;
            edge.from = Some(x + 3);
        }
    }
    for (from, y, end) in tunnels {
        if let Some(edge) = links.edges.values().find(|e| e.y == y && e.buried) {
            edge.carry(g, s, from, end)?;
        } else {
            run(g, s, (from, y), end, East)?;
        }
    }
    Ok(())
}

struct Face<'a> {
    legs: Vec<(&'a str, f64, bool)>,
}
impl Face<'_> {
    fn depth(&self) -> i32 {
        if self.legs.is_empty() {
            0
        } else {
            self.legs.len() as i32 + 1
        }
    }
    // Project pipe connections onto this face once in machine-local
    // coordinates. Sizing a bank and installing its arms must agree.
    fn slots(parts: &Parts<'_>, b: &BranchSpec, dir: Direction, right: bool) -> BTreeSet<i32> {
        let (w, h) = b.footprint;
        let column = if right { w } else { -1 };
        let mut slots: BTreeSet<i32> = (0..h).collect();
        for (input, fluids) in [(true, &b.fluid_inputs), (false, &b.fluid_outputs)] {
            for (i, (k, _)) in fluids.iter().enumerate() {
                let p = if input {
                    parts
                        .ports
                        .input_port_for_recipe(&b.machine, &b.recipe, k, i)
                } else {
                    parts
                        .ports
                        .output_port_for_recipe(&b.machine, &b.recipe, k, i)
                };
                if let Some(p) = p {
                    let ((u, v), _) = crate::fluid_ports::external_pipe_tile(0, 0, w, h, dir, p);
                    if u == column {
                        slots.remove(&v);
                    }
                }
            }
        }
        slots
    }
    /// The work of one LP column can require more arms than fit along
    /// the face of its rounded-up machine count. Check the actual belt
    /// order here, once short/long reaches are known.
    fn fits(&self, parts: &Parts<'_>, machines: usize, (mut free, interior): (i32, i32)) -> bool {
        for (i, &(key, rate, out)) in self.legs.iter().enumerate() {
            let reach = if i == 0 { 1 } else { 2 };
            let Some((_, count)) = parts.hands(reach, out, key, rate / machines as f64) else {
                return false;
            };
            free -= count;
            if free < 0 || (i == 2 && count > interior) {
                return false;
            }
        }
        true
    }
    fn arms(
        &self,
        a: &mut Assembly,
        parts: &Parts<'_>,
        b: &BranchSpec,
        at: (i32, i32),
        right: bool,
        dir: Direction,
    ) -> Result<()> {
        let (x, y) = at;
        let (w, h) = b.footprint;
        let dx = if right { 1 } else { -1 };
        let front = if right { x + w - 1 } else { x };
        let mut slots = Self::slots(parts, b, dir, right);
        for (i, &(key, rate, out)) in self.legs.iter().enumerate().rev() {
            if b.is_direct_drop && !b.item_inputs.iter().any(|(k, _)| k == key) {
                continue;
            }
            let reach = if i == 0 { 1 } else { 2 };
            let dist = if i == 2 { 2 } else { 1 };
            let load = rate / b.machine_count as f64;
            let (arm, count) = parts
                .hands(reach, out, key, load)
                .ok_or_else(|| format!("{key} 缺少合适的机械臂"))?;
            let hand = if !out
                && parts.ports.spoil_ticks(key).is_some()
                && parts
                    .ports
                    .arm_rate_with_limit(arm, parts.options.tech_bonuses, Some(1))
                    * f64::from(count)
                    + EPS
                    >= load
            {
                Some(1)
            } else {
                parts.hand_limit(arm, out, count, load)
            };
            let side = if right ^ out { East } else { West };
            let filter = out && b.item_outputs.len() > 1;
            if filter && !parts.ports.can_filter(arm) {
                return Err(format!("{arm} 无法筛选 {key}"));
            }
            for _ in 0..count {
                // A perishable must not be stranded one tile beyond
                // the last pickup, even if every machine is running.
                let last = !out && parts.ports.spoil_ticks(key).is_some();
                let v = slots
                    .iter()
                    .copied()
                    .filter(|&v| dist == 1 || (v > 0 && v < h - 1))
                    .min_by_key(|v| if last { -*v } else { *v })
                    .ok_or_else(|| format!("{} 臂位不足 {key} {right}", b.recipe))?;
                slots.remove(&v);
                a.grid
                    .place_rect(arm, front + dx * dist, y + v, 1, 1, Some(side), |e| {
                        e.override_stack_size = hand;
                        if filter {
                            let item = parse_item_signal(key);
                            e.use_filters = Some(true);
                            e.filters = vec![ItemFilter {
                                index: 1,
                                name: item.name,
                                quality: item.quality,
                            }];
                        }
                    })
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

// A third or fourth input can use a short arm next to the output.
// Try assigning this spot to the most expensive long-arm load before
// accepting extra machines. Only permute real inlets, keeping all
// intermediate connections, channel IDs and output rows unchanged.
fn reorder_inlets((blocks, links): &mut (Vec<Block>, Links), parts: &Parts<'_>) -> bool {
    let mut busy = BTreeSet::new();
    for block in blocks {
        let b = &block.branch;
        if !(3..=4).contains(&b.item_inputs.len())
            || b.item_outputs.len() != 1
            || b.beacon.is_some()
            || b.is_direct_drop
        {
            continue;
        }
        let load = |key: &str, rate: f64| {
            parts
                .hands(2, false, key, rate / b.machine_count as f64)
                .map_or(i32::MAX, |p| p.1)
        };
        if let Some((key, rate)) = b.item_inputs.iter().max_by_key(|(k, r)| load(k, *r))
            && load(key, *rate) > 1
        {
            busy.insert(key.as_str());
        }
    }
    if busy.is_empty() {
        return false;
    }
    let mut inlets: Vec<_> = links
        .edges
        .iter_mut()
        .filter(|(_, e)| e.imports > 0.)
        .collect();
    let mut rows = inlets.iter().map(|(_, e)| e.y).collect::<Vec<_>>();
    rows.sort_unstable();
    inlets.sort_by_key(|((k, _), e)| (busy.contains(k.as_str()), e.y));
    let mut changed = false;
    for ((_, edge), row) in inlets.into_iter().zip(rows) {
        changed |= edge.y != row;
        edge.y = row;
    }
    changed
}

// Arrange the vertical feeds so an inner turn always happens before
// the adjacent outer turn. A third hand reaches across a buried belt.
fn place(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    block: &Block,
    start: i32,
    level: i32,
    fold: bool,
    clearance: i32,
) -> Result<(i32, i32)> {
    let s = &parts.options.effective_belt_spec();
    let b = &block.branch;
    let (w, h) = b.footprint;
    let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
    if links.sorted && b.is_direct_drop {
        return sorting::place(a, links, parts, block, start, level);
    }
    if b.beacon.is_none()
        && let Some(bounds) = towers::adjusted(
            a,
            links,
            parts,
            block,
            towers::Site::new(start, level, clearance),
            None,
        )
    {
        return Ok(bounds);
    }
    if b.beacon.is_some() {
        return towers::place(
            a,
            links,
            parts,
            block,
            towers::Site::new(start, level, clearance),
            None,
        );
    }
    if block.perimeter {
        return perimeter::place(a, links, parts, block, start, level, clearance);
    }
    if let Some(bank) = &block.local {
        return bank.place(a, links, parts, block, start, level);
    }
    let (dir, pitch) = if b.is_direct_drop {
        (East, h)
    } else if wet {
        let proto = parts.ports.ports_for(&b.machine);
        let horizontal = proto
            .first()
            .is_some_and(|p| matches!(p.direction, East | West));
        let dir = if horizontal { North } else { East };
        let gap = if horizontal && !b.fluid_outputs.is_empty() {
            1
        } else {
            0
        };
        if dir == East && w != h {
            return Err("暂不旋转非方形流体设备".into());
        }
        (dir, h + gap.max(clearance.saturating_sub(3).max(0)))
    } else {
        (North, h)
    };
    let pitch = if links.fit_beacons && !b.is_direct_drop && clearance >= 2 {
        pitch.max(h + clearance)
    } else {
        pitch
    };
    let mut inputs: Vec<_> = b
        .item_inputs
        .iter()
        .map(|(k, r)| (k.as_str(), *r, false))
        .collect();
    inputs.sort_by_key(|p| {
        let e = links.index(p.0, block.lane(p.0));
        (e.join.is_some(), e.y)
    });
    if let [(key, _, _)] = inputs.as_slice()
        && links.index(key, block.lane(key)).join == Some(network::Join::Hand)
    {
        let e = links.get(key, block.lane(key));
        if e.from.take() != Some(start) {
            return Err("直插供需位置不符".into());
        }
        e.taps -= 1;
        inputs.clear();
    }
    let mut outputs: Vec<_> = if b.is_direct_drop {
        vec![]
    } else {
        b.item_outputs
            .iter()
            .map(|(k, r)| (k.as_str(), *r, true))
            .collect()
    };
    outputs.sort_by_key(|p| links.index(p.0, block.lane(p.0)).y);
    // Keep the primary output on a short hand. The fourth input can
    // share its face with the upward output belt.
    // Moving a third input to the output side leaves only a long
    // inserter for unloading. It cannot stack items on a belt. Keep the
    // short output and tap the third input through a buried belt instead.
    let len = if inputs.len() + outputs.len() > 4
        || (inputs.len() == 3
            && outputs.len() == 1
            && parts.hands(2, true, outputs[0].0, 0.).is_none())
    {
        3
    } else {
        2
    };
    let mut left = Face { legs: inputs };
    let mut right = Face { legs: outputs };
    if left.legs.len() > len {
        if right.legs.len() != 1 || left.legs.len() > 4 {
            return Err("外侧进料面过载".into());
        }
        let leg = left.legs.pop().unwrap();
        // Both belts are parallel and travel in opposite directions.
        if parts.options.belt_stack_size > 1
            && matches!(links.index(leg.0, block.lane(leg.0)).track, Track::Pin(_))
        {
            // Independent sockets have no fixed order. A long hand
            // can take the outside ingredient but cannot build a stack
            // at the discharge, so reserve the short reach for output.
            right.legs.push(leg);
        } else {
            right.legs.insert(0, leg);
        }
    }
    if left.legs.len() > 3 || right.legs.len() > 3 {
        return Err("物料端口超过工序面容量".into());
    }
    // The third belt crosses the innermost one underground. Free the
    // last two tiles for a perishable's stock sensor only in that case.
    // Swapping a two-belt face would cross two adjacent inlet turns.
    if let [(key, rate, _), _, _] = left.legs.as_slice()
        && parts.ports.spoil_ticks(key).is_some()
        && parts
            .hands(2, false, key, *rate / b.machine_count as f64)
            // A slower arm can force a second machine just to feed a
            // single ingredient. The first then takes all other inputs
            // and the perishable spoils inside the second machine.
            .is_some_and(|(_, count)| count == 1)
    {
        left.legs.swap(0, 1);
    }
    // Only isolated banks can grow without changing the endpoint of a
    // direct handoff. Keep exact_machines and all solved rates unchanged.
    let capacity = |right| {
        if !wet {
            return (h, h - 2);
        }
        let slots = Face::slots(parts, b, dir, right);
        let interior = slots.iter().filter(|&&v| v > 0 && v < h - 1).count();
        (slots.len() as i32, interior as i32)
    };
    let (near, far) = (capacity(false), capacity(true));
    let fits = |n| left.fits(parts, n, near) && right.fits(parts, n, far);
    let expanded;
    let b = if (links.fit_beacons || !block.channels.is_empty())
        && block.rows.is_empty()
        && !b.is_direct_drop
        && !fits(b.machine_count)
    {
        let count = (b.machine_count + 1..=48)
            .find(|&n| fits(n))
            .ok_or_else(|| format!("{} 的机械臂无法在可用边长内完成供料和卸货", b.recipe))?;
        expanded = BranchSpec {
            machine_count: count,
            ..b.clone()
        };
        &expanded
    } else {
        b
    };
    // Later unboosted receivers must stay outside the preceding
    // tower's range even when they only need a shallow pickup face.
    let shield = a
        .plan
        .branches
        .last()
        .and_then(|b| b.beacon.as_ref()?.geometry)
        .map_or(0, |g| g.radius);
    let x = start + left.depth().max(shield);
    let folded = fold
        && b.is_direct_drop
        && a.plan.branches.is_empty()
        && b.machine_count as i32 * h + 4 < level
        && b.item_outputs.len() >= 4;
    let top = if folded {
        links
            .edges
            .values()
            .filter(|e| e.imports > 0.)
            .map(|e| e.y)
            .max()
            .unwrap_or(0)
            + 2
    } else {
        level
    };
    let period = links.service.map_or(0, |service| {
        service.interval(parts) + i32::from(service == Service::Paired)
    });
    let row = |j: i32| {
        let gap = if period > 0 && !wet && !b.is_direct_drop && !block.channels.is_empty() {
            j / (period / h).max(1) * parts.options.pole_size().1
        } else {
            0
        };
        top + j * pitch + gap
    };
    let mut bottom = row(b.machine_count as i32 - 1) + h - 1;
    for j in 0..b.machine_count as i32 {
        let y = row(j);
        let b = block.rows.get(j as usize).unwrap_or(b);
        machine(a, b, parts, x, y, dir)?;
        // Alternate the handedness of multi-fluid stacks. Equal ports
        // on facing corners can share a pipe instead of sealing a tap
        // between two unrelated networks.
        if wet
            && b.item_inputs.is_empty()
            && b.item_outputs.is_empty()
            && dir == East
            && clearance % 2 == 1
            && j % 2 == 1
        {
            a.grid.entities.last_mut().unwrap().mirror = Some(true);
        }
        left.arms(a, parts, b, (x, y), false, dir)?;
        right.arms(a, parts, b, (x, y), true, dir)?;
    }
    let mut feeds: Vec<_> = left.legs.iter().enumerate().rev().collect();
    feeds.sort_by_key(|(_, (key, _, _))| {
        let edge = links.index(key, block.lane(key));
        edge.near && edge.taps == 1 && parts.ports.spoil_ticks(key).is_some()
    });
    for (i, &(key, _, _)) in feeds {
        let e = links.get(key, block.lane(key));
        if e.join == Some(network::Join::Column) {
            let col = x - 2 - i as i32;
            if e.from.take() != Some(col) {
                return Err("共用取料带位置不符".into());
            }
            e.taps -= 1;
            run(&mut a.grid, s, (col, top), top + 1, South)?;
            a.grid.reserve_unused_outlet(col, top + 2);
            continue;
        }
        let col = x - 2 - i as i32;
        links.supply(a, s, block, key, col, bottom)?;
        // A valid tunnel may still pass under the short arm of a
        // neighbouring machine. Require surface contact at each pickup
        // before accepting this particular horizontal position.
        if links.tight
            && (top..=bottom).any(|row| {
                a.grid.entity_at(x - 1, row).is_some_and(|arm| {
                    arm.direction == Some(West.as_u8())
                        && parts.ports.inserter_reach(&arm.name) == Some(x - 1 - col)
                }) && a.grid.entity_at(col, row).is_none_or(|tile| {
                    tile.direction != Some(South.as_u8())
                        || (tile.name != s.belt_name && tile.name != s.underground_name)
                })
            })
        {
            return Err(format!("{key} 的取料点被跨过"));
        }
        // Whole-belt stock alone does not prevent the end inserter from
        // repeatedly taking newer arrivals while the front stack ages.
        if parts.ports.spoil_ticks(key).is_some()
            && b.machine_count > 1
            && let Some(gate) = a.grid.entity_at(col, bottom - 1)
            && let Some(reader) = a.grid.entity_at(col, bottom)
            && gate.name == s.belt_name
            && reader.name == s.belt_name
            && a.grid.entity_at(x - 1, bottom).is_some_and(|arm| {
                arm.override_stack_size == Some(1)
                    && parts.ports.inserter_reach(&arm.name) == Some(x - 1 - col)
            })
        {
            a.report
                .metered_inputs
                .push(crate::layout::freshness::MeteredFeed {
                    terminal: true,
                    item: key.to_owned(),
                    gate: gate.entity_number,
                    readers: vec![reader.entity_number],
                    limit: 1,
                    output_arm: None,
                    outlet: None,
                });
        }
    }
    let mut end = x + w;
    if b.is_direct_drop {
        let (col, row) = parts
            .ports
            .direct_drop_tile(&b.machine, (w as f64 / 2., h as f64 / 2.), East)
            .ok_or("直落缺少落点")?;
        if !(w..=w + 64).contains(&col) || !(0..h).contains(&row) {
            return Err("直落点越界".into());
        }
        let merge = b
            .item_outputs
            .iter()
            .any(|p| links.index(&p.0, 0).from.is_some());
        let chute = x + col;
        let outlet = chute + i32::from(folded);
        let mut feed = bottom - h + 1 + row;
        if folded {
            bottom = level;
            run(&mut a.grid, s, (chute, top + row), bottom - 1, South)?;
            belt(&mut a.grid, s, chute, bottom, East)?;
            feed = bottom;
        }
        collect(&mut a.grid, s, links, outlet, feed, b, false)?;
        let alternate = b
            .item_outputs
            .iter()
            .any(|p| links.index(&p.0, 0).alternate);
        end = outlet
            + if alternate {
                6
            } else if merge {
                5
            } else {
                3
            };
    } else {
        for (i, &(key, _, out)) in right.legs.iter().enumerate() {
            let col = x + w + 1 + i as i32;
            let edge = links.get(key, block.lane(key));
            if out && edge.track == Track::SouthOut {
                run(&mut a.grid, s, (col, top), bottom, South)?;
                edge.track = Track::Outlet(col, bottom);
                // An adjacent transverse fork may still need a tunnel mouth.
                end = end.max(col + 1 + i32::from(clearance >= 2));
            } else if out {
                if edge.join.is_some() {
                    edge.from = Some(col);
                } else {
                    emit(&mut a.grid, s, edge, col, bottom)?;
                }
                end = end.max(edge.from.unwrap_or(col) + 1);
            } else {
                links.supply(a, s, block, key, col, bottom)?;
                end = col + 1;
            }
        }
    }
    let rows = if block.rows.is_empty() {
        std::slice::from_ref(b)
    } else {
        block.rows.as_slice()
    };
    for (i, b) in rows.iter().enumerate() {
        let y = top + i as i32 * pitch;
        record(a, b, x, y, if rows.len() == 1 { bottom } else { y + h - 1 });
    }
    Ok((end, bottom))
}

fn machine(
    a: &mut Assembly,
    b: &BranchSpec,
    parts: &Parts<'_>,
    x: i32,
    y: i32,
    dir: Direction,
) -> Result<()> {
    let (w, h) = b.footprint;
    let furnace = parts.ports.is_furnace(&b.machine).ok_or("未知生产机器")?;
    let inv = if furnace {
        INVENTORY_FURNACE_MODULES
    } else {
        INVENTORY_ASSEMBLING_MACHINE_MODULES
    };
    let id = a
        .grid
        .place_rect(&b.machine, x, y, w, h, Some(dir), |e| {
            e.quality = super::quality(&b.machine_quality);
            if !furnace || !b.is_direct_drop {
                e.recipe = Some(b.recipe.clone());
                e.recipe_quality = super::quality(&b.recipe_quality);
            }
            e.items = build_module_insert_plans(&b.machine_modules, inv);
        })
        .map_err(|e| e.to_string())?;
    a.machines.push((id, w, h));
    Ok(())
}

fn record(a: &mut Assembly, b: &BranchSpec, x: i32, top: i32, bottom: i32) {
    let (w, _) = b.footprint;
    let mut branch = b.clone();
    branch.index = a.plan.branches.len();
    a.plan.branches.push(branch);
    a.report.branch_layouts.push(BranchLayoutSummary {
        recipe: b.recipe.clone(),
        machine: b.machine.clone(),
        machine_count: b.machine_count,
        exact_machines: b.exact_machines,
        beacon_count: 0,
        x_start: x,
        x_end: x + w - 1,
        rotated: false,
        machine_rows: Some((top, bottom)),
        is_double_row: false,
        used_free_routing: false,
    });
}
fn empty_assembly(base: &FactoryPlan) -> Assembly {
    let mut plan = base.clone();
    plan.branches.clear();
    Assembly {
        grid: GridBuilder::new(),
        report: LayoutReport {
            label: plan.name.clone(),
            ..Default::default()
        },
        plan,
        machines: vec![],
    }
}

fn layout(
    base: &FactoryPlan,
    parts: &Parts<'_>,
    pad: i32,
    minimum: usize,
    compact: bool,
    strategy: Option<cluster::Strategy>,
    skeleton: &(Vec<Block>, Links),
) -> Result<Candidate> {
    let (blocks, mut links) = skeleton.clone();
    let multiple = links.sorted || banks::needed(base, parts) || links.contour.is_some();
    if multiple && strategy.is_some() {
        return Err("独立带道需要按工序布置".into());
    }
    if blocks.len() > super::MAX_BANKS || links.edges.len() > 256 {
        return Err(format!(
            "超过拼接搜索预算 ({} 组，{} 条带)",
            blocks.len(),
            links.edges.len()
        ));
    }
    let network = matches!(strategy, Some(cluster::Strategy::Network(_)));
    let blocks = if let Some(style) = strategy {
        for e in links.edges.values_mut() {
            e.interleaved = true;
        }
        if style == cluster::Strategy::Network(network::Mode::Adjacent) {
            let blocks = if blocks.len() <= 16 {
                cluster::arrange(blocks, &links, parts.speed, true)?
            } else {
                blocks
            };
            network::join(&blocks, &mut links, parts);
            blocks
        } else if network {
            local::group(blocks, &links, parts, base, local::Mode::Network)?
        } else if let cluster::Strategy::Distributed(mode) = style {
            local::group(blocks, &links, parts, base, mode)?
        } else {
            cluster::group(blocks, &links, parts, style)?
        }
    } else {
        blocks
    };
    if let Some(cluster::Strategy::Network(network::Mode::Deferred)) = strategy {
        network::bundle(&blocks, base, &mut links, parts)?;
    }
    let mut levels = Vec::new();
    if compact && multiple {
        let spaced = pad % 2 == 1;
        if links.service == Some(Service::Paired) && links.opposite > 0 {
            towers::share_tracks(&blocks, &mut links);
        }
        if links.online {
            online::prepare(&blocks, &mut links);
        } else {
            levels = banks::compact(&blocks, &mut links, spaced);
        }
        if !links.online
            && (links.edges.values().any(|e| e.near) || parts.options.belt_stack_size <= 1)
        {
            for e in links.edges.values_mut() {
                e.near = e.imports > 0.;
                e.y += 2;
            }
            links.bottom += 2;
            for y in &mut levels {
                *y += 2;
            }
        }
    } else if compact && links.paired.is_empty() {
        // Only adjacent ports of a common cell need a spare row.
        // Interleave unrelated links in the holes between sorting stages.
        let mut order = links.edges.keys().cloned().collect::<Vec<_>>();
        order.sort_by_key(|k| links.edges[k].y);
        let mut placed = Vec::<(String, i32, (usize, usize))>::new();
        let deferred = !links.stream.keys.is_empty();
        for (key, idx) in order {
            if links.index(&key, idx).join.is_some() {
                links.get(&key, idx).y = 0;
                continue;
            }
            if links.stream.carries(&key) {
                links.edges.get_mut(&(key, idx)).unwrap().y = 2;
                continue;
            }
            let mut used = BTreeSet::new();
            let edge = links.index(&key, idx);
            let span = if network {
                network::span(&blocks, &key, edge)
            } else {
                (0, blocks.len())
            };
            let first = if !deferred {
                0
            } else if placed.is_empty()
                && edge.imports > 0.
                && !base
                    .branches
                    .iter()
                    .any(|b| b.item_outputs.iter().any(|p| p.0 == key))
                && links.edges.values().filter(|e| e.imports > 0.).count() > 1
            {
                0
            } else {
                4
            };
            for (item, y, prev) in &placed {
                if prev.1 < span.0 || span.1 < prev.0 {
                    continue;
                }
                used.insert(*y);
                for block in &blocks {
                    let has = |k: &String| {
                        block
                            .branch
                            .item_inputs
                            .iter()
                            .chain(&block.branch.item_outputs)
                            .any(|p| p.0 == *k)
                    };
                    if has(&key) && has(item)
                        || block
                            .local
                            .as_ref()
                            .is_some_and(|b| b.shared_output(&key, item))
                    {
                        used.insert(y + 1);
                        used.insert(y - 1);
                        break;
                    }
                }
            }
            let y = (first..).find(|n| !used.contains(n)).unwrap();
            links.get(&key, idx).y = y;
            placed.push((key, y, span));
        }
        links.bottom = links.edges.values().map(|e| e.y).max().unwrap_or_default() + 2;
    }
    // Put the last product next to the machines. A straight outlet
    // away from the crowded sorting lanes leaves room for a pacing
    // circuit and makes the dedicated take-away belt shorter.
    if let Some(cluster::Strategy::Distributed(_) | cluster::Strategy::Network(_)) = strategy
        && let [(key, _)] = base.target_outputs.as_slice()
        && let Some(last) = blocks.last()
        && !last.branch.is_direct_drop
        && last.branch.item_outputs.len() == 1
        && last.branch.item_outputs[0].0 == *key
        && links.index(key, 0).taps == 0
        && blocks
            .iter()
            .any(|block| block.local.as_ref().is_some_and(|bank| bank.is_paired()))
    {
        links.get(key, 0).y = links.bottom;
        // Long approaches on the two sides of a fork can absorb many
        // minutes of a scarce intermediate before the larger tap sees it.
        // Give the last free shortcut to the busiest internal fork.
        if let Some((item, _)) = base
            .branches
            .iter()
            .filter(|b| !b.is_direct_drop)
            .flat_map(|b| b.item_outputs.iter())
            .filter(|(k, _)| {
                let e = links.index(k, 0);
                e.taps > 1 && e.imports == 0. && e.exports.is_none()
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
        {
            links.get(item, 0).y = links.bottom - 1;
        }
    }
    let mut a = empty_assembly(base);
    let s = parts.options.effective_belt_spec();
    let local = LayoutOptions {
        belt_stack_size: 1,
        output_inserter_name: None,
        ..parts.options.clone()
    };
    let cell = Parts {
        options: if links.sorted || base.branches.iter().any(|b| b.beacon.is_some()) {
            parts.options
        } else {
            &local
        },
        ports: parts.ports,
        speed: parts.speed,
    };
    let mut x = if links.edges.values().filter(|e| e.imports > 0.).count() == 1
        && links.edges.values().all(|e| e.imports == 0. || e.taps == 1)
    {
        1
    } else {
        2
    };
    let mut height = 0;
    let wet = blocks.iter().any(|block| {
        !block.branch.fluid_inputs.is_empty() || !block.branch.fluid_outputs.is_empty()
    });
    let top = links.bottom + 1 + if links.fit_beacons { pad } else { 0 };
    if top > 512 {
        return Err("超过拼接搜索预算".into());
    }
    if let Some(style) = strategy {
        (x, height) = cluster::pack(&mut a, &mut links, &cell, &blocks, x, top, pad, style)?;
    } else if links.opposite > 0 {
        (x, height) = bilateral::pack(&mut a, &mut links, &cell, &blocks, x, &levels, pad)?;
    } else if links.nest {
        (x, height) = banks::nest::pack(&mut a, &mut links, &cell, &blocks, x, &levels, pad)?;
    } else {
        let mut skip = false;
        for (i, block) in blocks.iter().enumerate() {
            if skip {
                skip = false;
                continue;
            }
            let peer = blocks.get(i + 1).filter(|other| {
                links.service == Some(Service::Paired) && towers::twins(block, other)
            });
            skip = peer.is_some();
            let mut top = levels.get(i).copied().unwrap_or(top);
            if skip && !levels.is_empty() {
                top = top.max(levels[i + 1]);
            }
            let pipes =
                !block.branch.fluid_inputs.is_empty() || !block.branch.fluid_outputs.is_empty();
            if pipes && pad >= 3 {
                x += pad - 1;
            }
            let x0 = banks::slot(&mut a, &links, &cell, block, x, top, pad);
            let (dx, clear) = links
                .service
                .map_or((0, pad), |mode| mode.clearance(parts, &block.branch));
            let x0 = x0
                + dx
                + if links.sorted && links.service == Some(Service::Separate) {
                    parts.options.pole_size().0
                } else {
                    0
                };
            let (end, bottom) = if peer.is_none()
                && let Some(result) = towers::borrow(&mut a, &mut links, &cell, block, x0, top)
            {
                result
            } else if peer.is_some() {
                towers::place(
                    &mut a,
                    &mut links,
                    &cell,
                    block,
                    towers::Site::new(x0, top, clear),
                    peer,
                )
                .map_err(|e| format!("{} 双侧出料: {e}", block.branch.recipe))?
            } else if links.service.is_some() && block.branch.beacon.is_none() {
                let mut dx = 0;
                loop {
                    let mark = a.grid.placement_mark();
                    let count = a.machines.len();
                    let meters = a.report.metered_inputs.len();
                    let mut draft = links.clone();
                    let r = place(
                        &mut a,
                        &mut draft,
                        &cell,
                        block,
                        x0 + dx,
                        top,
                        compact && !wet,
                        clear,
                    );
                    if let Ok(size) = r {
                        links = draft;
                        break size;
                    }
                    a.grid.undo_placement(mark);
                    a.machines.truncate(count);
                    a.report.metered_inputs.truncate(meters);
                    if dx >= 4 {
                        return Err(format!("{}: {}", block.branch.recipe, r.unwrap_err()));
                    }
                    dx += 1;
                }
            } else {
                place(
                    &mut a,
                    &mut links,
                    &cell,
                    block,
                    x0,
                    top,
                    compact && !wet,
                    clear,
                )
                .map_err(|e| format!("{}: {e}", block.branch.recipe))?
            };
            x = end
                + if pipes && clear > pad { clear - 1 } else { 0 }
                + if links.fit_beacons {
                    pad
                } else if block.branch.fluid_inputs.is_empty()
                    && block.branch.fluid_outputs.is_empty()
                {
                    pad.min(1)
                } else if block.branch.fluid_outputs.is_empty() && pad < 3 {
                    (pad / 2).max(1)
                } else {
                    pad
                };
            height = height.max(bottom + 1);
        }
    }
    // A tunnel may span the last occupied column, but the boundary
    // itself must be a normal straight belt, never an underground exit.
    let mut width = x.max(3);
    if links.service.is_some() {
        width += parts.options.pole_size().0;
    }
    if !links.paired.is_empty() {
        width += 3;
        banks::collect_pairs(&mut a, &mut links, &s, width)?;
    }
    if strategy.is_some() || links.service.is_some() {
        for e in links.edges.values().filter(|e| e.exports.is_some()) {
            for col in x - 2..x {
                if !a.grid.belt_tile_is_free(col, e.y) {
                    width = width.max(col + 3);
                }
            }
        }
    }
    height += if wet {
        3 + if strategy.is_some() {
            0
        } else {
            (pad - 2).max(0)
        }
    } else {
        0
    };
    if i64::from(height) * i64::from(width) > super::MAX_AREA {
        return Err("占地超限".into());
    }
    network::finish_stream(&mut a, &s, &links, width)?;
    let mut ends: Vec<_> = std::mem::take(&mut links.edges).into_iter().collect();
    ends.sort_by_key(|(_, e)| e.y);
    for ((k, _), e) in ends {
        if links.stream.carries(&k) {
            continue;
        }
        // Input priority alone works per belt side. A saturated import
        // can still fill the other half, preventing the co-product from
        // draining. Read beyond the splitter, on a separate belt segment.
        // Whole-belt readers include the dead end beyond the final
        // pickup arm. Reserve both lanes of that tail before setting
        // a low-stock threshold, especially on tall machines.
        if !e.supplements.is_empty() {
            // Once co-products of *different* recipes have joined the
            // line, throttling the whole upstream belt may stop the only
            // supplier of another ingredient. Subsequent gates are safe
            // only when all these sources are interchangeable.
            let mut producers = a
                .plan
                .branches
                .iter()
                .filter(|b| b.item_outputs.iter().any(|(item, _)| item == &k))
                .map(|b| (&b.recipe, &b.recipe_quality));
            let first = producers.next();
            let interchangeable = producers.all(|recipe| Some(recipe) == first);
            let local = a
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.item_outputs)
                .filter(|(item, _)| item == &k)
                .map(|(_, rate)| rate)
                .sum::<f64>();
            let tail = a
                .plan
                .branches
                .iter()
                .filter(|b| b.item_inputs.iter().any(|p| p.0 == k))
                .map(|b| b.footprint.1.saturating_sub(1) as u32)
                .max()
                .unwrap_or(0);
            let reserve = 8 * tail * parts.options.belt_stack_size.max(1) + 4;
            for (i, &x) in e.supplements.iter().enumerate() {
                if i > 0 && !interchangeable {
                    break;
                }
                // Beyond the first merge local production travels on
                // this belt as well. Reserve its in-flight inventory.
                let rate = if i == 0 {
                    e.imports
                } else {
                    (e.imports + local).min(s.items_per_sec)
                };
                if let Some((gate, reader, limit)) = crate::layout::freshness::supplement_reader(
                    &a.grid,
                    parts.options,
                    (x, e.y),
                    rate,
                    reserve,
                ) {
                    a.report
                        .metered_inputs
                        .push(crate::layout::freshness::MeteredFeed {
                            terminal: false,
                            item: k.clone(),
                            gate,
                            readers: vec![reader],
                            output_arm: None,
                            outlet: None,
                            limit,
                        });
                }
            }
        }
        if e.imports > 0. {
            if let Some(x) = e.inlet_x {
                a.connector(&k, e.imports, false, (x, 0), South);
            } else {
                a.terminal(&k, e.imports, false, width, e.y);
            }
        }
        if let Track::Outlet(x, last) = e.track {
            run(&mut a.grid, &s, (x, last + 1), height - 1, South)?;
            a.connector(&k, e.exports.unwrap(), true, (x, height - 1), South);
        } else if e.exports.is_some() {
            network::drain(&mut a, &s, &k, &e, width, network)?;
        } else if e.from.is_some() {
            return Err(format!("未用完 {k}"));
        }
    }
    if wet {
        a.report.fluid_ports =
            pipes::route_network(&mut a.grid, &a.plan, &a.report, width, height, parts.ports)?;
    }
    // A shared, stochastically replenished fluid can disappear into a
    // long belt of plates before its other consumers ever see it. Use
    // the local output belt as a sensor and stop the unloading hand.
    let recovery = a
        .plan
        .branches
        .iter()
        .any(|b| b.is_direct_drop && b.item_outputs.len() > 1);
    if recovery || strategy.is_some() {
        use crate::layout::freshness::{MeteredFeed, shared_input_buffer};
        for (b, row) in a.plan.branches.iter().zip(&a.report.branch_layouts) {
            let Some((item, limit)) =
                shared_input_buffer(&a.plan, b).or_else(|| share::shared_buffer(&a.plan, b))
            else {
                continue;
            };
            let Some((first, last)) = row.machine_rows else {
                continue;
            };
            // The output meters on this face monitor the same segment.
            // Size their common cutoff from the furthest unloading hand.
            let begin = a.report.metered_inputs.len();
            let mut cutoff = 0;
            for y in first..=last {
                if let Some(arm) = a.grid.entity_at(row.x_end + 1, y)
                    && arm.direction == Some(West.as_u8())
                    && let Some(reach) = parts.ports.inserter_reach(&arm.name)
                    && let Some(tile) = a.grid.entity_at(row.x_end + 1 + reach, y)
                    && tile.name == s.belt_name
                {
                    let stock = crate::layout::freshness::output_buffer(
                        &a.grid,
                        parts.options,
                        (row.x_end + 1 + reach, y),
                        b.item_outputs[0].1,
                        limit,
                    );
                    cutoff = cutoff.max(stock);
                    a.report.metered_inputs.push(MeteredFeed {
                        terminal: false,
                        item: item.into(),
                        gate: arm.entity_number,
                        readers: vec![tile.entity_number],
                        output_arm: Some(arm.name.clone()),
                        outlet: None,
                        limit: stock,
                    });
                }
            }
            for meter in &mut a.report.metered_inputs[begin..] {
                meter.limit = cutoff;
            }
        }
    }
    if links.fit_beacons {
        if strategy.is_some() || blocks.len() != a.plan.branches.len() {
            return Err("布线后信标需要一一对应的工序".into());
        }
        for (block, b) in blocks.iter().zip(&mut a.plan.branches) {
            b.beacon
                .clone_from(&base.branches[block.branch.index].beacon);
        }
    }
    finish(a, links, parts, base, minimum, (width, height), multiple)
}

fn finish(
    mut a: Assembly,
    links: Links,
    parts: &Parts<'_>,
    base: &FactoryPlan,
    minimum: usize,
    (width, height): (i32, i32),
    multiple: bool,
) -> Result<Candidate> {
    if !a.report.mixed_loops.is_empty()
        || multiple
            && (base.target_outputs.len() > 1
                || base.branches.iter().any(|b| b.beacon.is_some())
                || a.report.branch_layouts.iter().any(|b| b.used_free_routing)
                    && cells::stock_risk(&a, parts))
    {
        crate::layout::quota::place_banks(
            &links.contacts,
            &mut a.grid,
            &mut a.report,
            &a.plan,
            parts.options,
            parts.ports,
            (width, height),
        );
    }
    crate::layout::duty::place(
        &mut a.grid,
        &a.plan,
        &mut a.report,
        parts.ports,
        parts.options,
        (width, height),
        links.contacts.power.as_deref(),
    )?;
    if links.fit_beacons {
        floor::fit_routed(&mut a, width, height)?;
    }
    let mut c = a.complete(minimum, parts.options, width, height)?;
    c.blueprint.wires.extend(links.wires);
    crate::layout::quota::BankQuota::wire_all(&c.layout.bank_quotas, &mut c.blueprint);
    c.layout.total_wires = c.blueprint.wires.len();
    crate::layout::fluid_control::attach(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        parts.ports,
        parts.options,
    );
    crate::layout::fluid_control::attach_terminals(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        parts.ports,
    )?;
    if !c.layout.metered_inputs.is_empty()
        || c.plan
            .external_items
            .iter()
            .any(|(k, _)| parts.ports.spoil_ticks(k).is_some())
    {
        crate::layout::freshness::limit_inputs(
            &mut c.blueprint,
            &mut c.layout,
            &c.plan,
            parts.ports,
            parts.options,
        );
    }
    if !c.layout.unmetered_inputs.is_empty() {
        return Err(format!(
            "无法接入库存传感器 {:?}",
            c.layout.unmetered_inputs
        ));
    }
    share::protect(&mut c, parts);
    crate::layout::pace::attach(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        parts.ports,
        parts.options,
    );
    share::distribute(&mut c, parts);
    Ok(c)
}

pub(super) fn accepts(
    factory: &metatorio_runtime::document::FactoryDocument,
    status: &metatorio_runtime::solve::SolveStatus,
    store: &PrototypeStore,
) -> bool {
    use metatorio_data::{RecipeComponent, store::PrototypeGroup, types::Product};
    let metatorio_runtime::solve::SolveStatus::Solved { mechanics, .. } = status else {
        return false;
    };
    let active: BTreeSet<_> = mechanics
        .iter()
        .filter(|s| !s.is_virtual && s.amount > 1e-9)
        .map(|s| s.mechanic)
        .collect();
    let mut multi = false;
    let mut count = 0;
    for entry in &factory.mechanics {
        if !active.contains(&entry.id) {
            continue;
        }
        if let metatorio_core::Mechanic::Recipe(r) = &entry.mechanic {
            // Beacon banks have their own structured packer. They remain
            // available when the free placement budget is zero.
            if r.module_config.beacons.iter().any(|b| b.count > 0) {
                return true;
            }
            count += 1;
            if let Some(recipe) = store
                .get(PrototypeGroup::Recipe, &r.recipe.id)
                .and_then(|p| p.component::<RecipeComponent>())
            {
                multi |= recipe
                    .results
                    .iter()
                    .filter(|p| matches!(p, Product::Item(_)))
                    .count()
                    > 1;
            }
        }
    }
    multi && count > 1
}

/// Extra work for very long tower strips. A west inlet crosses the
/// prefix of the whole layout. A north inlet can start at its first
/// consumer and share the unused part of that row with another net.
/// Compare the two geometries after routing, including pipes and poles.
fn tower_routes(
    data: &crate::extract::Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    skeleton: &(Vec<Block>, Links),
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) -> bool {
    let plan = &data.plan;
    let stacked = parts.options.belt_stack_size > 1;
    let capacity = parts.ports.pump_capacity();
    let mut routed = false;
    for remote in [true, false] {
        if !remote && !stacked {
            continue;
        }
        let mut local = skeleton.clone();
        banks::order(&mut local.0, &local.1, remote);
        for e in local.1.edges.values_mut() {
            e.near = remote && e.imports > 0.;
        }
        // Large plants need both distributed fluid production and short
        // high-flow runs. Try the common two-sided supply before widening
        // all other machinery. Score only fully routed, validated layouts.
        if remote {
            for service in [Service::Paired, Service::Separate] {
                let mut draft = local.clone();
                draft.1.service = Some(service);
                banks::front(&mut draft.0, &draft.1, capacity, 1);
                if service == Service::Paired {
                    // The full width allows two turns and a beacon column.
                    // When the two fronts interleave, a single tunnel span
                    // is a useful second estimate for the pressure budget.
                    if draft.0.len() >= 24 {
                        let span = parts.options.effective_belt_spec().max_underground_span();
                        let mut short = draft.clone();
                        banks::localize_fluids(&mut short.0, &short.1, remote, parts, span);
                        towers::pair(&mut short.0);
                        banks::refill(&mut short.0, &short.1, capacity);
                        let before = bound.get();
                        bilateral::search(data, parts, minimum, short, consider);
                        routed |= bound.get() < before;
                    }
                    banks::localize_fluids(&mut draft.0, &draft.1, remote, parts, 16);
                    towers::pair(&mut draft.0);
                }
                banks::refill(&mut draft.0, &draft.1, capacity);
                let adaptive = data.exposures.iter().any(Option::is_some)
                    && draft.0.iter().any(|b| {
                        b.branch.item_inputs.len() == 1
                            && b.branch.item_outputs.len() == 1
                            && b.branch.beacon.is_none()
                    });
                if service == Service::Paired && draft.0.len() >= 24 {
                    let before = bound.get();
                    bilateral::search(data, parts, minimum, draft.clone(), consider);
                    routed |= bound.get() < before;
                }
                let mut reduced = towers::redistribute(&draft, 24);
                for contour in [Some(banks::TrackOrder::Height), None] {
                    let previous = bound.get();
                    if let Some(short) = &mut reduced {
                        short.1.contour = contour;
                        short.1.exposures = data.exposures.clone();
                        consider(layout(plan, parts, 0, minimum, true, None, short));
                    }
                    draft.1.contour = contour;
                    let mut ordinary = true;
                    if adaptive {
                        draft.1.exposures = data.exposures.clone();
                        let attempt = layout(plan, parts, 0, minimum, true, None, &draft);
                        let unchanged = attempt
                            .as_ref()
                            .is_ok_and(|c| c.layout.beacon_adjustments.is_empty());
                        let before = bound.get();
                        consider(attempt);
                        draft.1.exposures = Default::default();
                        ordinary = !unchanged && bound.get() == before;
                    }
                    if ordinary {
                        consider(layout(plan, parts, 0, minimum, true, None, &draft));
                    }
                    routed |= bound.get() < previous;
                }
                if routed && skeleton.0.len() >= 80 {
                    break;
                }
            }
        }
        if routed && skeleton.0.len() >= 80 {
            break;
        }
        // Keep the original approaches for shorter strips and fallback.
        for depth in [3, 1, 2, 0] {
            let mut wet = local.clone();
            if depth > 0 {
                banks::front(&mut wet.0, &wet.1, capacity, depth);
            }
            if !banks::refill(&mut wet.0, &wet.1, capacity) {
                if !stacked || depth != 3 {
                    break;
                }
                wet = local.clone();
            }
            let r = layout(plan, parts, 0, minimum, true, None, &wet);
            let old = bound.get();
            let done = r.as_ref().is_ok_and(|c| c.layout.area() >= old);
            consider(r);
            if done || bound.get() < old {
                retune::search(data, parts, minimum, &wet, bound, consider);
                routed = true;
                break;
            }
            if remote && stacked {
                break;
            }
        }
    }
    routed
}

pub(super) struct Search<'a> {
    pub bound: &'a std::cell::Cell<i64>,
    pub routed_area: &'a std::cell::Cell<i64>,
    pub placement_trials: usize,
    pub structured: bool,
}

pub(super) fn search(
    factory: &metatorio_runtime::document::FactoryDocument,
    status: &metatorio_runtime::solve::SolveStatus,
    store: &PrototypeStore,
    parts: &Parts<'_>,
    game: &metatorio_core::GameState,
    search: Search<'_>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    // Reuse material accounting (including terrain conversion, stochastic
    // reserves and relief ports) before choosing the physical routes.
    let data = match crate::extract::unsplit_plan(
        factory,
        status,
        store,
        parts.ports,
        game,
        parts.options,
    ) {
        Ok(d) => d,
        Err(e) => return consider(Err(e.to_string())),
    };
    // An imported target could otherwise travel straight from the source
    // to the receiver, passing a reachability test without being produced.
    for (key, _) in &data.plan.target_outputs {
        if data.plan.external_items.iter().any(|(item, _)| item == key) {
            return consider(Err(format!("生产净流量不足以满足目标 {key}")));
        }
    }
    if data
        .plan
        .cold_start_loops
        .iter()
        .any(|c| c.seeds.is_empty() || !c.loop_items.is_empty())
        && data.plan.branches.len() <= super::MAX_STEPS
    {
        let minimum = data.raw.iter().map(|b| b.machine_count).sum();
        return renewal::search(&data.plan, parts, minimum, &mut |r| {
            let result = r.map(|mut c: Candidate| {
                crate::extract::renewal::refresh_seeds(&mut c.plan, store);
                c
            });
            consider(result);
        });
    }
    // Bit sets limit local cluster searches, not the topological
    // scheduler. Each active column needs at least one physical bank.
    if data.plan.branches.len() > super::MAX_BANKS {
        return consider(Err(format!(
            "{} 道工序超出 {} 个机组的布局预算",
            data.plan.branches.len(),
            super::MAX_BANKS
        )));
    }
    let outlets = data.plan.fluid_outlets();
    if let Some((name, _)) = data
        .plan
        .external_fluids
        .iter()
        .find(|(k, _)| outlets.contains_key(k.as_str()))
    {
        return consider(Err(format!("生产净流量不足以满足流体目标 {name}")));
    }
    if data.raw.iter().any(|b| b.machine_count > 1024) {
        return consider(Err("超过机器组搜索预算".into()));
    }
    let minimum = data.raw.iter().map(|b| b.machine_count).sum();
    // Preserve the fine-grained search on smaller factories. Its pruning
    // decisions use the incumbent, so injecting a loose upper bound early
    // could suppress an existing, tighter solution.
    // A zero placement budget asks for the structured sorter on any
    // belt tier. Allow the field router only as a feasibility fallback.
    let has_drop = data.plan.branches.iter().any(|b| b.is_direct_drop);
    if search.structured && search.placement_trials == 0 && has_drop {
        let before = search.bound.get();
        strips(&data, parts, minimum, search.bound, consider);
        if search.bound.get() == before && before == super::MAX_AREA {
            cells::search(&data, parts, minimum, &search, consider);
        }
        return;
    }
    let large = minimum > super::MAX_FLOOR_MACHINES;
    let stock = data
        .plan
        .external_items
        .iter()
        .any(|(k, _)| parts.ports.spoil_ticks(k).is_some());
    // Keep the existing strip solution in the competition for newly
    // admitted single-layer lines. Their free candidate runs afterwards.
    let plain_drop = parts.options.belt_stack_size <= 1 && has_drop;
    if large
        && !stock
        && !plain_drop
        && search.structured
        && cells::search(&data, parts, minimum, &search, consider)
    {
        return;
    }
    let Search {
        bound,
        placement_trials,
        structured,
        ..
    } = search;
    if placement_trials > 0 && minimum <= super::MAX_FLOOR_MACHINES {
        floor::search(
            &data.plan,
            &data.curves,
            parts,
            minimum,
            bound,
            placement_trials,
            consider,
        );
    }
    if !structured {
        return;
    }
    // An inlet counter cannot see through a splitter. When distinct
    // processes draw from a shared perishable import, look for a local
    // feed before an unmetered strip sets the area bound. The strip
    // search remains available if the free layout cannot be routed.
    let shared_stock = stock
        && placement_trials > 0
        && parts.options.belt_stack_size <= 1
        && data.plan.external_items.iter().any(|(key, _)| {
            parts.ports.spoils_without_item(key)
                && data
                    .plan
                    .branches
                    .iter()
                    .filter(|b| b.item_inputs.iter().any(|(k, _)| k == key))
                    .nth(1)
                    .is_some()
        });
    if shared_stock && cells::search(&data, parts, minimum, &search, consider) {
        return;
    }
    strips(&data, parts, minimum, bound, consider);
    // Long pipe networks can dominate the width of a set of parallel
    // rows even when every item connection fits on its own belt.
    let wet = !has_drop
        && placement_trials > 0
        && data
            .plan
            .branches
            .iter()
            .filter(|b| !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty())
            .take(2)
            .count()
            >= 2;
    if !shared_stock
        && (!large || plain_drop || stock)
        && (wet
            || stock && placement_trials > 0
            || data.plan.branches.iter().any(|b| {
                b.beacon.is_some()
                    || b.is_direct_drop && b.item_outputs.len() > 1
                    || cells::radial::applies(b)
            }))
    {
        cells::search(&data, parts, minimum, &search, consider);
    }
    if let [b] = data.plan.branches.as_slice()
        && b.beacon.is_some()
    {
        stagger::search(
            &data.plan,
            b,
            data.curves[0].as_ref(),
            parts,
            bound,
            consider,
        );
    }
}

fn strips(
    data: &crate::extract::Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    if data
        .plan
        .branches
        .iter()
        .any(|b| b.beacon.is_some() && b.item_inputs.len() == 4 && b.machine_count > 1)
        && let Ok(grouped) = split(&data.plan, parts, true)
        && grouped.0.iter().any(|b| {
            b.branch.item_inputs.len() == 4
                && b.branch.machine_count > 1
                && b.branch.beacon.is_some()
        })
    {
        structured_routes(data, parts, minimum, &grouped, bound, consider);
    }
    let sorted = sorting::search(&data.plan, parts, minimum, bound, consider);
    let mut skeleton = match split(&data.plan, parts, false) {
        Ok(v) => Some(v),
        Err(e) => {
            if !sorted {
                consider(Err(e));
            }
            None
        }
    };
    if let Some(s) = &skeleton {
        structured_routes(data, parts, minimum, s, bound, consider);
    }
    // A feasible but oversized retuned row must not preempt the route
    // that packs receivers first and fits the exact towers afterwards.
    let compact_field = data
        .raw
        .iter()
        .map(|b| i64::from(b.footprint.0 * b.footprint.1) * b.machine_count as i64)
        .sum::<i64>();
    if (bound.get() == super::MAX_AREA
        || minimum <= super::MAX_FLOOR_MACHINES && bound.get() > compact_field * 7)
        && data.plan.branches.iter().any(|b| b.beacon.is_some())
    {
        // Keep every solved rate, but let the ordinary belt router place
        // all receivers first. Restore each loadout before checking the
        // actual multicover. No candidate can bypass the coverage check.
        let mut stripped = data.plan.clone();
        for b in &mut stripped.branches {
            b.beacon = None;
        }
        if let Ok(mut raw) = split(&stripped, parts, false) {
            raw.1.fit_beacons = true;
            skeleton = Some(raw);
        }
    }
    let Some(mut skeleton) = skeleton else {
        return;
    };
    let mut try_alternate = |alt: &(Vec<Block>, Links), first: i32| {
        for compact in [true, false] {
            if compact && alt.1.edges.values().any(|e| e.alternate) {
                continue;
            }
            for spacing in first..=4 {
                let candidate = layout(&data.plan, parts, spacing, minimum, compact, None, alt);
                let old = bound.get();
                let skip = candidate.as_ref().is_ok_and(|c| c.layout.area() >= old);
                consider(candidate);
                if skip || bound.get() < old {
                    break;
                }
            }
        }
    };
    if skeleton.1.fit_beacons {
        try_alternate(&skeleton, 0);
    }
    let crowded =
        bound.get() == super::MAX_AREA && (skeleton.1.fit_beacons || data.plan.branches.len() > 1);
    let expanded = crowded
        .then(|| perimeter::expand(&skeleton, parts))
        .flatten();
    if let Some(alt) = &expanded {
        try_alternate(alt, 1);
    }
    if reorder_inlets(&mut skeleton, parts) {
        try_alternate(&skeleton, 0);
        if crowded && let Some(alt) = perimeter::expand(&skeleton, parts) {
            try_alternate(&alt, 1);
        }
    }
    // Reroute independent exports after the ordinary attempts. This
    // preserves the earlier search path even if a port hits a site limit.
    if skeleton.1.fit_beacons
        || skeleton
            .1
            .edges
            .values()
            .filter(|e| e.exports.is_some())
            .count()
            < 2
    {
        return;
    }
    for source in expanded.iter().chain([&skeleton]) {
        for inlets in [true, false] {
            let Some(local) = network::at_boundary(source, parts, inlets) else {
                continue;
            };
            let spacing = if local.0.iter().any(|b| b.perimeter) {
                1..=4
            } else {
                0..=1
            };
            for pad in spacing {
                let before = bound.get();
                consider(layout(&data.plan, parts, pad, minimum, false, None, &local));
                if bound.get() < before {
                    break;
                }
            }
        }
    }
}

fn structured_routes(
    data: &crate::extract::Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    skeleton: &(Vec<Block>, Links),
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    banks::contours(&data.plan, parts, minimum, skeleton, consider);
    if banks::needed(&data.plan, parts) {
        if skeleton.0.len() >= 12
            && data.plan.branches.iter().any(|b| b.beacon.is_some())
            && tower_routes(data, parts, minimum, skeleton, bound, consider)
        {
            return;
        }
        let mut local = skeleton.clone();
        let remote = parts.options.belt_stack_size <= 1;
        banks::order(&mut local.0, &local.1, remote);
        if remote {
            for e in local.1.edges.values_mut() {
                e.near = e.imports > 0.;
            }
        }
        local.1.tight = true;
        retune::search(data, parts, minimum, &local, bound, consider);
        'ordered: for tight in [true, false] {
            local.1.tight = tight;
            for pad in 0..=5 {
                let r = layout(&data.plan, parts, pad, minimum, true, None, &local);
                let bound_before = bound.get();
                let done = r.as_ref().is_ok_and(|c| c.layout.area() >= bound_before);
                consider(r);
                if done || bound.get() < bound_before {
                    break 'ordered;
                }
            }
        }
    } else if cluster::eligible(&data.plan) {
        let wet = data
            .plan
            .branches
            .iter()
            .any(|b| !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty());
        for (style, pad) in cluster::strategies(wet) {
            let r = layout(&data.plan, parts, pad, minimum, true, Some(style), skeleton);
            consider(r);
        }
    }
    retune::search(data, parts, minimum, skeleton, bound, consider);
    for compact in [true, false] {
        for pad in [0, 1, 2, 3, 4, 5] {
            let r = layout(&data.plan, parts, pad, minimum, compact, None, skeleton);
            let old = bound.get();
            let skip = r.as_ref().is_ok_and(|c| c.layout.area() >= old);
            consider(r);
            if skip || bound.get() < old {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::tests::DATA;

    #[test]
    fn a_serial_dependency_graph_can_cross_the_mask_width() {
        let mut plan = crate::tests::many_plan(1, 1);
        let count = super::super::MAX_STEPS + 1;
        let template = plan.branches.remove(0);
        let item = |i| (format!("part-{i}"), 0.5);
        plan.external_items = vec![item(0)];
        plan.target_outputs = vec![item(count)];
        for i in (0..count).rev() {
            plan.branches.push(BranchSpec {
                index: plan.branches.len(),
                item_inputs: vec![item(i)],
                item_outputs: vec![item(i + 1)],
                ..template.clone()
            });
        }
        let options = LayoutOptions::default();
        let parts = Parts {
            ports: &DATA.1,
            options: &options,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let skeleton = split(&plan, &parts, false).unwrap();
        assert_eq!(skeleton.0.len(), count);
        assert_eq!(skeleton.0[0].branch.item_inputs[0], item(0));
        assert_eq!(skeleton.0[count - 1].branch.item_outputs[0], item(count));
        let c = layout(&plan, &parts, 0, count, true, None, &skeleton).unwrap();
        assert_eq!(c.plan.branches.len(), count);
        assert!(crate::boundary::measure(&c.plan, &c.layout, &options).is_minimal());
    }
}
