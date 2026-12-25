//! Free placement of individual machines, inserters and shared material paths.
//!
//! No feed rows are reserved. A material is an ordered set of obligations:
//! collect it, visit consumers, and export any net excess. Only the detailed
//! router chooses the sides, contacts, bends and tunnels.
use super::*;
use std::cell::Cell;

mod adaptive;
mod beacon;
mod cofeed;
mod cover;
mod ends;
mod items;
mod mixed;
mod paired;
mod placement;
mod route;
mod rows;
mod runs;
mod storage;
mod trim;

const DIRS: [Direction; 4] = [North, East, South, West];
use super::super::MAX_FLOOR_MACHINES;

// Each bit represents a physical channel, not an ingredient category.
// An external item may occupy multiple channels on a large machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct ContactMask([u128; 2]);
const MAX_CHANNELS: usize = 2 * u128::BITS as usize;

impl ContactMask {
    fn insert(&mut self, i: usize) {
        let word = u128::BITS as usize;
        self.0[i / word] |= 1u128 << (i % word);
    }

    fn is_empty(self) -> bool {
        self == Self::default()
    }

    fn count(self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }

    fn intersect(self, rhs: Self) -> Self {
        Self([self.0[0] & rhs.0[0], self.0[1] & rhs.0[1]])
    }

    fn union(self, rhs: Self) -> Self {
        Self([self.0[0] | rhs.0[0], self.0[1] | rhs.0[1]])
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Point(i32, i32);
impl Point {
    fn step(self, d: Direction, n: i32) -> Self {
        let (x, y) = d.delta();
        Self(self.0 + n * x, self.1 + n * y)
    }
    fn dist(self, other: Self) -> i32 {
        (self.0 - other.0).abs() + (self.1 - other.1).abs()
    }
}

#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash)]
struct Rect {
    p: Point,
    w: i32,
    h: i32,
}
impl Rect {
    fn center(&self) -> Point {
        Point(self.p.0 + self.w / 2, self.p.1 + self.h / 2)
    }
    fn contains(&self, p: Point) -> bool {
        (self.p.0..self.p.0 + self.w).contains(&p.0) && (self.p.1..self.p.1 + self.h).contains(&p.1)
    }
    fn edges(&self, mut f: impl FnMut(Point, Direction)) {
        for x in self.p.0..self.p.0 + self.w {
            f(Point(x, self.p.1), North);
            f(Point(x, self.p.1 + self.h - 1), South);
        }
        for y in self.p.1..self.p.1 + self.h {
            f(Point(self.p.0, y), West);
            f(Point(self.p.0 + self.w - 1, y), East);
        }
    }
}

/// One contact obligation per machine and material. Several arms may be
/// necessary to satisfy it. Rates are those actually assigned by the LP.
#[derive(Clone, Copy, Debug)]
struct Pin {
    machine: usize,
    rate: f64,
    /// This same machine has another contact for this item on another lane.
    shared: bool,
}

#[derive(Clone, Default)]
struct Net<'a> {
    key: &'a str,
    supply: f64,
    export: f64,
    paired_with: Option<usize>,
    spill: bool,
    divert: bool,
    isolated: bool,
    supplement: Vec<usize>,
    sources: Vec<Pin>,
    sinks: Vec<Pin>,
}
impl<'a> Net<'a> {
    /// Intersect the cumulative demand of each pickup with the smallest
    /// possible number of input belts. Only machines straddling a boundary
    /// need contacts on two conveyors. Bias cuts to whole machines when
    /// all the inlets can accommodate the resulting loads.
    fn imports(self, speed: f64, out: &mut Vec<Self>) -> Option<()> {
        let count = crate::boundary::minimum(self.supply, speed);
        if count < 2 {
            out.push(self);
            return Some(());
        }
        if count > MAX_CHANNELS || self.sinks.is_empty() || !self.sources.is_empty() {
            return None;
        }
        let uniform = self
            .sinks
            .iter()
            .all(|p| (p.rate - self.sinks[0].rate).abs() < EPS);
        let per = self.sinks.len().div_ceil(count);
        let whole = uniform && per as f64 * self.sinks[0].rate <= speed + EPS;
        let start = out.len();
        let width = self.supply / count as f64;
        let mut pos = 0.;
        for (i, pin) in self.sinks.iter().enumerate() {
            let end = pos + pin.rate;
            for j in 0..count {
                let rate = if whole {
                    if i * count / self.sinks.len() != j {
                        continue;
                    }
                    pin.rate
                } else {
                    end.min(width * (j + 1) as f64) - pos.max(width * j as f64)
                };
                if rate <= EPS {
                    continue;
                }
                if out.len() == start + j {
                    out.push(Self {
                        key: self.key,
                        ..Default::default()
                    });
                }
                let net = out.get_mut(start + j)?;
                net.sinks.push(Pin {
                    rate,
                    machine: pin.machine,
                    shared: rate + EPS < pin.rate,
                });
                net.supply += rate;
            }
            pos = end;
        }
        (out.len() == start + count
            && (self.supply - pos).abs() < EPS
            && out[start..].iter().all(|n| n.supply <= speed + EPS))
        .then_some(())
    }

    /// A producer serving just one side cannot help a neighbouring side.
    /// Run those producers first, then divide the residual between the
    /// ones at a cut. This leaves the latter free to discharge in smaller
    /// batches without inflating the item or machine budget.
    fn distribute(
        &mut self,
        side: f64,
        units: &mut [BranchSpec],
        imports: &BTreeSet<&str>,
        scales: &mut [f64],
    ) {
        let Some(first) = self.sources.first() else {
            return;
        };
        let unit = &units[first.machine];
        if self.export > EPS
            || self.supply > EPS
            || self.isolated
            || self.spill
            || !self.supplement.is_empty()
            || unit.is_direct_drop
            || unit.item_outputs.len() != 1
            || !unit.fluid_outputs.is_empty()
            || !unit.fluid_inputs.is_empty()
            || unit
                .item_inputs
                .iter()
                .any(|(k, _)| !imports.contains(k.as_str()))
            || !(EPS..1. - EPS).contains(&unit.exact_machines)
            || self
                .sources
                .iter()
                .any(|p| units[p.machine].index != unit.index || (p.rate - first.rate).abs() > EPS)
        {
            return;
        }
        let full = first.rate / unit.exact_machines;
        let Some(rates) = split_loads(self.sources.len(), first.rate, full, side) else {
            return;
        };
        for (pin, rate) in self.sources.iter_mut().zip(rates) {
            let b = &mut units[pin.machine];
            let factor = rate / pin.rate;
            scales[pin.machine] = factor;
            b.exact_machines = rate / full;
            for (_, v) in &mut b.item_inputs {
                *v *= factor;
            }
            b.item_outputs[0].1 = rate;
            pin.rate = rate;
        }
    }

    /// Hands making successive drops can leave gaps even on an exactly
    /// saturated lane. Split only internal transfers with enough producers
    /// and consumers to serve another lane. The external belt count stays
    /// unchanged.
    fn spread_saturated(
        &self,
        units: &[BranchSpec],
        imports: &BTreeSet<&str>,
        lanes: usize,
        total: f64,
        side: f64,
    ) -> bool {
        if lanes == 0
            || lanes >= self.sources.len().min(self.sinks.len())
            || (total - lanes as f64 * side).abs() > EPS
            || self.supply > EPS
            || self.export > EPS
            || self.spill
            || !self.supplement.is_empty()
        {
            return false;
        }
        // A bank fed directly from outside has little routing flexibility.
        // Keep its grouping unless both cuts fall between whole machines.
        let whole = lanes > 1
            && self.sources.len().is_multiple_of(lanes + 1)
            && self.sinks.len().is_multiple_of(lanes + 1);
        self.sources.iter().all(|pin| {
            let b = &units[pin.machine];
            b.beacon.is_none()
                && b.item_outputs.len() == 1
                && (whole
                    || b.item_inputs
                        .iter()
                        .any(|(k, _)| !imports.contains(k.as_str())))
        })
    }

    /// Use the same cumulative boundaries for discharges and pickups.
    /// Differently boosted machines can have unequal drops. When each
    /// fits its own lane, avoid racing two arms for the same inventory.
    fn exchanges(self, count: usize, width: f64, side: f64, out: &mut Vec<Self>) -> Option<()> {
        if count > MAX_CHANNELS
            || (self.export > EPS && (!self.sinks.is_empty() || count % 2 != 0))
            || self.spill
            || self.supply > EPS
            || self.isolated
            || !self.supplement.is_empty()
        {
            return None;
        }
        let mut cuts: Vec<f64> = (0..=count).map(|j| width * j as f64).collect();
        if self.export <= EPS
            && self.sources.len() == count
            && self.sources.iter().all(|p| p.rate <= side + EPS)
        {
            for (i, p) in self.sources.iter().enumerate() {
                cuts[i + 1] = cuts[i] + p.rate;
            }
        }
        let start = out.len();
        out.extend((0..count).map(|_| Self {
            key: self.key,
            ..Default::default()
        }));
        for (output, pins) in [(true, self.sources), (false, self.sinks)] {
            if !output && self.export > EPS {
                for (j, net) in out[start..].iter_mut().enumerate() {
                    net.paired_with = Some(start + (j ^ 1));
                    if j % 2 == 0 {
                        net.export = 2. * width;
                    }
                }
                continue;
            }
            let mut at = 0.;
            for p in pins {
                let end = at + p.rate;
                for (j, net) in out[start..].iter_mut().enumerate() {
                    let rate = end.min(cuts[j + 1]) - at.max(cuts[j]);
                    if rate > EPS {
                        let pins = if output {
                            &mut net.sources
                        } else {
                            &mut net.sinks
                        };
                        pins.push(Pin {
                            machine: p.machine,
                            rate,
                            shared: rate + EPS < p.rate,
                        });
                    }
                }
                at = end;
            }
            if (at - width * count as f64).abs() > EPS {
                return None;
            }
        }
        Some(())
    }
    fn pins(&self) -> impl Iterator<Item = Pin> + '_ {
        self.sources.iter().chain(&self.sinks).copied()
    }

    /// Split a balanced many-to-many exchange at whole-machine cuts.
    /// Joining and redistributing identical loads through a collector
    /// would force even two facing machines to use belts.
    fn paired_loads(&self, units: &[BranchSpec]) -> Option<Vec<Self>> {
        if self.export > EPS
            || self.supply > EPS
            || self.spill
            || self.isolated
            || self.paired_with.is_some()
            || !self.supplement.is_empty()
            || self.sources.len() < 2
            || self.sources.len() != self.sinks.len()
            || self
                .pins()
                .any(|p| p.shared || units[p.machine].is_direct_drop)
        {
            return None;
        }
        let mut sources = self.sources.clone();
        let mut sinks = self.sinks.clone();
        sources.sort_by(|a, b| a.rate.total_cmp(&b.rate));
        sinks.sort_by(|a, b| a.rate.total_cmp(&b.rate));
        sources
            .into_iter()
            .zip(sinks)
            .map(|(a, b)| {
                (a.machine != b.machine && (a.rate - b.rate).abs() < EPS).then(|| Net {
                    key: self.key,
                    sources: vec![a],
                    sinks: vec![b],
                    ..Default::default()
                })
            })
            .collect()
    }

    fn handoffs(&self) -> bool {
        self.supply <= EPS
            && self.export <= EPS
            && !self.spill
            && self.supplement.is_empty()
            && (self.sources.len() == 1 || self.sinks.len() == 1)
    }
}

fn split_loads(n: usize, average: f64, full: f64, side: f64) -> Option<Vec<f64>> {
    let total = n as f64 * average;
    let count = crate::boundary::minimum(total, side);
    if count < 2 || count >= n || n % count == 0 || full > side + EPS {
        return None;
    }
    // A boundary exactly between two machines does not split either one.
    let shared = |i: usize| (i * count) / n != ((i + 1) * count - 1) / n;
    let crossings = (0..n).filter(|&i| shared(i)).count();
    let residue = (total - (n - crossings) as f64 * full) / crossings as f64;
    if residue <= EPS {
        return None;
    }
    let rates: Vec<_> = (0..n)
        .map(|i| if shared(i) { residue } else { full })
        .collect();
    // Don't create more cuts when moving production to a neighbour.
    let width = total / count as f64;
    let mut start: f64 = 0.;
    for (i, &rate) in rates.iter().enumerate() {
        let end = start + rate;
        if !shared(i) && (start / width + EPS).floor() != (end / width - EPS).floor() {
            return None;
        }
        start = end;
    }
    Some(rates)
}

#[derive(Clone)]
struct Problem<'a> {
    base: &'a FactoryPlan,
    units: Vec<BranchSpec>,
    nets: Vec<Net<'a>>,
    deliveries: Vec<storage::Delivery<'a>>,
    parts: &'a Parts<'a>,
    belt: BeltSpec,
    wet: bool,
    stream: Option<mixed::Stream>,
    metered: BTreeSet<&'a str>,
    blend: Option<cofeed::Blend>,
}

impl<'a> Problem<'a> {
    fn new(base: &'a FactoryPlan, parts: &'a Parts<'a>) -> Option<Self> {
        let mut nets = BTreeMap::<&str, Net>::new();
        let mut units = vec![];
        if base
            .cold_start_loops
            .iter()
            .any(|c| c.seeds.is_empty() || !c.loop_items.is_empty())
        {
            return None;
        }
        for b in &base.branches {
            if b.beacon.as_ref().is_some_and(|v| v.geometry.is_none())
                || b.is_spoil_buffer
                || !b.catalyst_items.is_empty()
                || !(1..=16).contains(&b.footprint.0)
                || !(1..=16).contains(&b.footprint.1)
                || b.machine_count == 0
                || b.machine_count > MAX_FLOOR_MACHINES - units.len()
            {
                return None;
            }
            let n = b.machine_count as f64;
            let mut unit = b.clone();
            unit.machine_count = 1;
            unit.exact_machines /= n;
            for (_, rate) in unit
                .item_inputs
                .iter_mut()
                .chain(&mut unit.item_outputs)
                .chain(&mut unit.fluid_inputs)
                .chain(&mut unit.fluid_outputs)
            {
                *rate /= n;
            }
            for _ in 0..b.machine_count {
                for (out, list) in [(false, &b.item_inputs), (true, &b.item_outputs)] {
                    for (key, rate) in list {
                        if parts.ports.spoil_ticks(key).is_some()
                            || !rate.is_finite()
                            || *rate <= 0.
                        {
                            return None;
                        }
                        let net = nets.entry(key).or_default();
                        let pins = if out {
                            &mut net.sources
                        } else {
                            &mut net.sinks
                        };
                        pins.push(Pin {
                            machine: units.len(),
                            rate: rate / n,
                            shared: false,
                        });
                    }
                }
                units.push(unit.clone());
            }
        }
        for (key, v) in &base.external_items {
            nets.get_mut(key.as_str())?.supply += v;
        }
        for (key, v) in base
            .target_outputs
            .iter()
            .chain(&base.overflow_items)
            .chain(&base.terrain_demand_items)
        {
            if key.starts_with("fluid:") {
                continue;
            }
            let net = nets.get_mut(key.as_str())?;
            if *v < 0. || !v.is_finite() {
                return None;
            }
            net.export += v;
            net.spill = !net.sinks.is_empty()
                && base.overflow_items.iter().any(|(k, _)| k == key)
                && !base.target_outputs.iter().any(|(k, _)| k == key);
        }
        let unstacked = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
        let supplementary = crate::layout::quota::supplemental_recipes(base);
        let limited = crate::layout::quota::limited_recovery(base);
        for (&key, net) in &mut nets {
            net.key = key;
            // A target that lands on a mixed belt can never be throttled
            // on the way out. Give its local consumer a regulated spur.
            net.divert = net.export > EPS
                && !net.sinks.is_empty()
                && net.sources.iter().any(|p| units[p.machine].is_direct_drop)
                && (limited.contains(key) || base.target_outputs.iter().any(|(k, _)| k == key));
            net.spill |= net.divert;
            // A dedicated chute with no outlet must never back up a
            // common conveyor. In particular its own consumer may be
            // waiting for a second ingredient from that very conveyor.
            net.isolated = net.export <= EPS
                && !net.spill
                && !net.sources.is_empty()
                && net.sources.iter().all(|p| {
                    units[p.machine].is_direct_drop && units[p.machine].item_outputs.len() == 1
                });
            if !net.spill && !net.sinks.is_empty() && net.sources.len() > 1 {
                net.supplement = net
                    .sources
                    .iter()
                    .filter(|p| supplementary.contains(units[p.machine].recipe.as_str()))
                    .map(|p| p.machine)
                    .collect();
            }
            if net.supply <= EPS && net.sources.is_empty()
                || net.sinks.is_empty() && net.export <= EPS
                || net.supply > EPS && net.export > EPS
            {
                return None;
            }
        }
        let metered = if parts.options.pace_recovery && parts.ports.pulse_counter {
            crate::layout::quota::metered_exports(base)
        } else {
            BTreeSet::new()
        };
        let deliveries = storage::allocate(&mut nets, &units, base, parts, &metered);
        // Update the corresponding raw material pickups before slicing
        // the external belts. All other plants keep their original loads.
        let imports: BTreeSet<_> = nets
            .values()
            .filter(|n| n.supply > EPS && n.sources.is_empty())
            .map(|n| n.key)
            .collect();
        let mut scales = vec![1.; units.len()];
        for net in nets.values_mut() {
            net.distribute(parts.speed * 0.5, &mut units, &imports, &mut scales);
        }
        for net in nets.values_mut().filter(|n| imports.contains(n.key)) {
            for pin in &mut net.sinks {
                pin.rate *= scales[pin.machine];
            }
        }
        let wet = units
            .iter()
            .any(|b| !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty());
        let mut all = Vec::new();
        for net in nets.into_values() {
            let total = net.sources.iter().map(|p| p.rate).sum::<f64>();
            let chute = net.sources.iter().any(|p| units[p.machine].is_direct_drop);
            let speed = if chute { unstacked } else { parts.speed };
            let side = speed * 0.5;
            let lanes = crate::boundary::minimum(total, side);
            let spread =
                !chute && !wet && net.spread_saturated(&units, &imports, lanes, total, side);
            // Pair whole loads before splitting a busy channel. A cut
            // through a machine would turn both its pins into shared pins.
            if !deliveries.is_empty()
                && net.pins().all(|p| p.rate <= side + EPS)
                && let Some(links) = net.paired_loads(&units)
            {
                all.extend(links);
            } else if !net.sources.is_empty() && (total + net.supply > side + EPS || spread) {
                if chute {
                    return None;
                }
                let count = if net.export > EPS {
                    2 * crate::boundary::minimum(total, speed)
                } else {
                    lanes + usize::from(spread)
                };
                if count < 2 {
                    return None;
                }
                net.exchanges(count, total / count as f64, 0.5 * speed, &mut all)?;
            } else {
                net.imports(parts.speed, &mut all)?;
            }
            // Apply the limit after slicing, including adaptive proposals.
            if all.len() > MAX_CHANNELS {
                return None;
            }
        }
        let nets = all;
        let stream = if nets
            .iter()
            .any(|n| !n.isolated && n.sources.iter().any(|p| units[p.machine].is_direct_drop))
        {
            Some(mixed::Stream::new(&units, &nets, unstacked)?)
        } else {
            None
        };
        Some(Self {
            base,
            units,
            nets,
            parts,
            belt: parts.options.effective_belt_spec(),
            wet,
            stream,
            blend: None,
            metered,
            deliveries,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Floor {
    w: i32,
    h: i32,
    rects: Vec<Rect>,
    towers: Vec<(usize, Rect)>,
}

// Fit a physical beacon field after laying out the machines and logistics.
// Receivers can straddle different recipes, including ordinary inserter-fed
// assemblies and direct droppers. No coverage or loadout is optional.
pub(super) fn fit_routed(a: &mut Assembly, width: i32, height: i32) -> Result<()> {
    let n = a.machines.len();
    if n == 0 || n > MAX_FLOOR_MACHINES || i64::from(width) * i64::from(height) > 128_000 {
        return Err("超出布线后信标覆盖搜索预算".into());
    }
    let mut ids = Vec::with_capacity(n);
    let mut rects = Vec::with_capacity(n);
    let mut margin = 0;
    for (i, b) in a.plan.branches.iter().enumerate() {
        if let Some(bc) = &b.beacon {
            let g = bc.geometry.ok_or("缺少信标几何")?;
            margin = margin.max(g.beacon_size.1);
        }
        for _ in 0..b.machine_count {
            let &(id, w, h) = a.machines.get(ids.len()).ok_or("信标接收机器缺失")?;
            let e = &a.grid.entities[id as usize - 1];
            if e.name != b.machine {
                return Err("信标接收机器顺序不符".into());
            }
            let (x, y, _, _) = crate::verify::top_left(e, (w, h));
            rects.push(Rect {
                p: Point(x, y),
                w,
                h,
            });
            ids.push(i);
        }
    }
    if ids.len() != n {
        return Err("信标接收机器数不符".into());
    }
    let mut f = Floor {
        w: width,
        h: height + margin,
        rects,
        towers: vec![],
    };
    let mut rng = placement::Random::new(0);
    let receivers = || ids.iter().map(|&i| &a.plan.branches[i]);
    let mut sites = cover::candidates(receivers(), &f, &mut rng).ok_or("不支持的信标覆盖")?;
    let approaches = super::super::power::approaches(&a.report);
    sites.retain(|c| {
        let Rect {
            p: Point(x, y),
            w,
            h,
        } = c.rect;
        (x..x + w).all(|u| (y..y + h).all(|v| a.grid.is_free(u, v)))
            && !approaches
                .iter()
                .any(|&(u, v, a, b)| x < u + a && x + w > u && y < v + b && y + h > v)
    });
    sites.sort_by_key(|c| {
        let extra = (c.rect.p.1 + c.rect.h - height).max(0);
        (std::cmp::Reverse(c.hits.count_ones()), extra, c.penalty)
    });
    if !cover::select(receivers(), &mut f, sites) {
        return Err("物流周围没有满足逐台覆盖的信标位置".into());
    }
    for (i, _) in &mut f.towers {
        *i = ids[*i];
    }
    beacon::place(a, &f.towers)
}

impl Floor {
    fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }
    fn inside(&self, p: Point) -> bool {
        (0..self.w).contains(&p.0) && (0..self.h).contains(&p.1)
    }
    fn index(&self, p: Point) -> usize {
        (p.0 + p.1 * self.w) as usize
    }
    fn point(&self, i: usize) -> Point {
        Point(i as i32 % self.w, i as i32 / self.w)
    }
}

pub(super) fn search(
    base: &FactoryPlan,
    curves: &[Option<crate::extract::capacity::Curve>],
    parts: &Parts<'_>,
    minimum: usize,
    search: &Search<'_>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let bound = search.bound;
    let request = search.site;
    let boxed_outputs = &request.boxed_outputs;
    let mut trials = search.placement_trials;
    if let Some(candidate) = paired::proposal(base, parts, minimum) {
        consider(candidate);
    }
    // A beacon may let one nominal machine outproduce a full belt
    // side. Give each internal channel a dedicated machine before
    // considering positions, preserving every solved flow.
    let mut expanded;
    let base = if base.branches.iter().any(|b| b.beacon.is_some()) {
        expanded = base.clone();
        for b in &mut expanded.branches {
            for (_, rate) in b.item_inputs.iter().chain(&b.item_outputs) {
                b.machine_count = b
                    .machine_count
                    .max(crate::boundary::minimum(*rate, parts.speed * 0.5));
            }
        }
        &expanded
    } else {
        base
    };
    // Try placing the actual destination during routing. The ordinary
    // export is still a useful fallback if no machine has two free tiles.
    if !boxed_outputs.is_empty() && parts.ports.output_container().is_some() {
        let options = LayoutOptions {
            boxed_outputs: boxed_outputs.clone(),
            ..parts.options.clone()
        };
        let direct = Parts {
            options: &options,
            ..*parts
        };
        if let Some(local) = Problem::new(base, &direct)
            && !local.deliveries.is_empty()
        {
            // Keep a quarter of the requested trials for belt-fed boxes.
            let share = trials - trials / 4;
            trials -= share;
            // When no additional site work remains, a verified direct
            // placement can reinvest unused fallback trials in compaction.
            let reserve = (local.deliveries.len() == boxed_outputs.len()
                && !super::super::site::needs_routing_or_coverage(request))
            .then_some(&mut trials);
            explore(local, curves, minimum, bound, share, reserve, consider);
        }
    }
    if trials > 0
        && let Some(problem) = Problem::new(base, parts)
    {
        explore(problem, curves, minimum, bound, trials, None, consider);
    }
}

fn explore(
    problem: Problem<'_>,
    curves: &[Option<crate::extract::capacity::Curve>],
    minimum: usize,
    bound: &Cell<i64>,
    trials: usize,
    reserve: Option<&mut usize>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let initial = bound.get();
    let base = problem.base;
    let parts = problem.parts;
    let n = problem.units.len();
    let area: i64 = problem
        .units
        .iter()
        .map(|b| i64::from(b.footprint.0 * b.footprint.1))
        .sum();
    if n == 0 || area + (problem.nets.len() as i64) > bound.get() {
        return;
    }
    // Wide proposals incur more searches per placement. Bound their
    // cost without truncating the set of reachable channel identifiers.
    let trials = if problem.nets.len() > 40 {
        trials.min(40 * 80 / problem.nets.len())
    } else {
        trials
    };
    let mut late = Finalists::default();
    let trials = adaptive::explore(
        &problem, curves, minimum, bound, trials, consider, &mut late,
    );
    let grouped = n > 20;
    if grouped && (problem.stream.is_some() || bound.get() <= 3 * area || base.branches.len() < 2) {
        return late.submit(consider);
    }
    // Both raw-feed choices share the user's placement budget. Leave
    // the original random stream intact for the ordinary alternative.
    let feed = cofeed::Blend::find(&problem);
    let combined = if feed.is_some() {
        // On small boards, ordinary routing can still find shorter
        // handoffs without committing to a side-load at the edge.
        (trials / if grouped { 3 } else { 4 }).min(160)
    } else {
        0
    };
    let coupled = grouped
        && problem.nets.iter().any(|net| {
            net.export <= EPS && !net.sinks.is_empty() && net.sources.iter().any(|p| p.shared)
        });
    let crowded = problem
        .units
        .iter()
        .any(|u| u.item_inputs.len() + u.item_outputs.len() >= 5);
    let beaconed = problem.units.iter().any(|u| u.beacon.is_some());
    let sparse = beaconed
        && problem
            .units
            .iter()
            .all(|u| u.beacon.as_ref().is_none_or(|b| b.count_per_machine == 1));
    let multi = beaconed && !sparse;
    let mut rng = placement::Random::new(parts.options.search.seed);
    // Isolate the strip sampler's route feedback. A failed exact cover
    // should not perturb the fallback for a heavily loaded circuit.
    let mut strip_rng = rng;
    let mut strips = 0;
    let mut pressure = vec![0i32; problem.nets.len() + 1];
    let mut strip_pressure = pressure.clone();
    let mut wins = 0;
    let mut attempts = 0;
    let mut incumbent = None;
    let mut alternatives = Alternatives::new();
    let mut remaining = trials;
    let mut unused = 0;
    for trial in 0..trials - combined {
        remaining -= 1;
        // On a congested board try roomier proposals and compress
        // after routing. Keep tight proposals in the mix for handoffs.
        let expand =
            (problem.stream.is_some() || crowded) && wins == 0 && trial > 80 && trial % 4 == 0;
        let strips_only = multi
            && (wins == 0 || bound.get() > area * 9)
            && (if grouped || n >= 12 && curves.iter().any(Option::is_some) {
                trial % 3 != 0
            } else if n >= 7 {
                trial % 3 == 2
            } else {
                trial % 8 == 7
            });
        let (rng, pressure) = if strips_only {
            (&mut strip_rng, &mut strip_pressure)
        } else {
            (&mut rng, &mut pressure)
        };
        let shape = if beaconed {
            let fixed = strips_only || sparse && trial % 5 == 4;
            let repeat = multi && (grouped || trial % 7 == 5);
            if fixed || repeat {
                let step = if strips_only {
                    strips += 1;
                    strips - 1
                } else {
                    trial
                };
                let Some(shape) = beacon::sample(&problem, rng, step, !fixed) else {
                    continue;
                };
                shape
            } else {
                let mut shape = if multi {
                    let Some(shape) = beacon::cluster(&problem, rng, trial) else {
                        continue;
                    };
                    shape
                } else if grouped {
                    placement::grouped(&problem, rng, trial, trial % 7 == 0, false)
                } else {
                    placement::sample(&problem, rng, trial, trial % 7 == 0)
                };
                if shape.area() > bound.get()
                    || shape.area() > 8000
                    || !cover::fit(&problem, &mut shape, rng)
                {
                    continue;
                }
                shape
            }
        } else if grouped {
            placement::grouped(
                &problem,
                rng,
                trial,
                wins == 0 && trial % 4 == 0,
                coupled && attempts >= 80 && trial % 4 != 3,
            )
        } else {
            placement::sample(&problem, rng, trial, expand)
        };
        let cap = if problem.nets.len() > 128 {
            12_000
        } else {
            8000
        };
        if shape.area() > bound.get() || shape.area() > cap {
            unused += 1;
            continue;
        }
        if let Some(t) = route_trial(&problem, shape, pressure, rng, minimum, &mut attempts)
            && let Some((route, ())) = alternatives.offer(t, (), bound, consider)
        {
            wins += 1;
            incumbent = Some(route);
        }
        let limit = if coupled {
            // Try both sides of the cut before ending a large-board search.
            320
        } else if grouped {
            if n > 64 && problem.wet {
                36
            } else if wins > 0
                && !problem.wet
                && !beaconed
                && bound.get() > area * 6
                && problem.nets.iter().any(|net| net.paired_with.is_some())
            {
                // A full two-lane outlet couples distant banks. Keep
                // searching while most of the outline is clearance.
                320
            } else if wins > 0 {
                80
            } else {
                150
            }
        } else if wins > 0 && bound.get() <= area * 4 {
            155
        } else {
            720
        };
        if trials <= super::super::DEFAULT_PLACEMENT_TRIALS && attempts > limit {
            break;
        }
    }
    let budget = if grouped && !coupled { 24 } else { 100 };
    if let Some(mut route) = incumbent {
        route.squeeze(&problem, minimum, bound, budget, consider);
        late.retry(&route, bound, |mut r, local, submit| {
            r.squeeze(&problem, minimum, local, budget.min(32), submit);
        });
        adaptive::repack(
            &problem,
            curves,
            minimum,
            bound,
            route,
            consider,
            Some(&mut late),
        );
    }
    alternatives.refine(&mut late, |mut route, (), local, submit| {
        route.squeeze(&problem, minimum, local, budget, submit);
        adaptive::repack(&problem, curves, minimum, local, route, submit, None);
    });
    let together = feed.map(|feed| {
        let mut p = problem.clone();
        cofeed::partition(&mut p);
        feed.apply(&mut p);
        p
    });
    if let Some(p) = together.as_ref().filter(|_| remaining > 0) {
        let share = remaining.min(160);
        remaining -= share;
        unused += cofeed::explore(p, minimum, bound, share, consider, &mut late);
    }
    late.submit(consider);
    // Reuse only proposals that never reached the router, or were
    // left over when a sampler met its stopping criterion.
    let spare = remaining + unused;
    // Only an accepted candidate can lower the outer area bound.
    // Absent one, keep the fallback budget intact.
    let reserve = reserve.filter(|_| bound.get() < initial);
    let budget = spare + reserve.as_deref().copied().unwrap_or_default();
    let used = storage::restarts(&problem, minimum, bound, budget, consider);
    if let Some(left) = reserve {
        *left -= used.saturating_sub(spare);
    }
    rows::explore(
        &problem,
        together.as_ref(),
        minimum,
        bound,
        spare.saturating_sub(used),
        consider,
    );
}

// A contact route can fit a board that fails ordinary routing. If that
// changes the incumbent immediately, the sampler skips larger boards
// which might shrink further or lead to a better shared feed. Keep the
// same placement stream and compact the two best alternative outlines
// per sampler independently. Only the normal validator can accept them.
#[derive(Default)]
struct Finalists(Vec<Candidate>);

impl Finalists {
    fn keep(&mut self, c: Candidate) {
        self.0.push(c);
        self.0.sort_by_key(|c| c.layout.compact_score());
        self.0.truncate(8);
    }

    fn shrink(
        &mut self,
        area: i64,
        explore: impl FnOnce(&Cell<i64>, &mut dyn FnMut(Result<Candidate>)),
    ) {
        let local = Cell::new(area);
        explore(&local, &mut |r| {
            if let Ok(c) = r {
                local.set(local.get().min(c.layout.area()));
                self.keep(c);
            }
        });
    }

    // A cut may first become possible when the two ends of a corridor
    // can face each other. Leave the original replay intact for repacking.
    fn retry(
        &mut self,
        route: &Replay,
        bound: &Cell<i64>,
        explore: impl FnOnce(Replay, &Cell<i64>, &mut dyn FnMut(Result<Candidate>)),
    ) {
        let mut alternate = route.clone();
        alternate.pass = items::Pass::Contacts;
        self.shrink(bound.get(), |local, submit| {
            explore(alternate, local, submit)
        });
    }

    fn submit(self, consider: &mut dyn FnMut(Result<Candidate>)) {
        for c in self.0 {
            consider(Ok(c));
        }
    }
}

struct Trial {
    route: Replay,
    result: Result<Candidate>,
}
struct Alternatives<T>(Vec<(Candidate, Replay, T)>);

impl<T> Alternatives<T> {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn offer(
        &mut self,
        trial: Trial,
        data: T,
        bound: &Cell<i64>,
        consider: &mut impl FnMut(Result<Candidate>),
    ) -> Option<(Replay, T)> {
        let Trial { route, result } = trial;
        if matches!(route.pass, items::Pass::Contacts) {
            if let Ok(c) = result {
                self.0.push((c, route, data));
                self.0.sort_by_key(|(c, _, _)| c.layout.compact_score());
                self.0.truncate(2);
            }
            return None;
        }
        let old = bound.get();
        consider(result);
        (bound.get() < old).then_some((route, data))
    }

    fn refine(
        self,
        late: &mut Finalists,
        mut compact: impl FnMut(Replay, T, &Cell<i64>, &mut dyn FnMut(Result<Candidate>)),
    ) {
        for (c, route, data) in self.0 {
            let area = c.layout.area();
            late.keep(c);
            late.shrink(area, |local, submit| compact(route, data, local, submit));
        }
    }
}

#[derive(Clone)]
struct Replay {
    shape: Floor,
    seed: placement::Random,
    pressure: Vec<i32>,
    pass: items::Pass,
}

fn route_trial(
    problem: &Problem<'_>,
    shape: Floor,
    pressure: &mut [i32],
    rng: &mut placement::Random,
    minimum: usize,
    attempts: &mut usize,
) -> Option<Trial> {
    let mut cached = items::Utilities::default();
    for &pass in items::Pass::variants(
        problem.units.len() > 20 || problem.blend.is_some(),
        problem.parts.options.belt_stack_size <= 1,
    ) {
        *attempts += usize::from(pass.primary());
        let seed = *rng;
        let mut local = seed;
        let stream = if pass.primary() {
            &mut *rng
        } else {
            &mut local
        };
        match items::connect(problem, &shape, pressure, stream, pass, &mut cached) {
            Ok(board) => {
                let result = board.finish(minimum);
                return Some(Trial {
                    route: Replay {
                        shape,
                        seed,
                        pressure: pressure.to_vec(),
                        pass,
                    },
                    result,
                });
            }
            Err(i) if pass.primary() => pressure[i] += 1,
            Err(_) => {}
        }
    }
    None
}

impl Replay {
    // Replay the successful route order first. Tests are on complete,
    // powered, verified proposals. A shorter outline alone is not a win.
    fn squeeze(
        &mut self,
        problem: &Problem<'_>,
        minimum: usize,
        bound: &Cell<i64>,
        mut budget: usize,
        consider: &mut dyn FnMut(Result<Candidate>),
    ) {
        'squeeze: loop {
            for g in placement::cuts(&self.shape) {
                if g.area() >= bound.get() {
                    continue;
                }
                if budget == 0 {
                    return;
                }
                budget -= 1;
                let mut replay = self.seed;
                if let Ok(board) = items::connect(
                    problem,
                    &g,
                    &self.pressure,
                    &mut replay,
                    self.pass,
                    &mut items::Utilities::default(),
                ) {
                    let old = bound.get();
                    consider(board.finish(minimum));
                    if bound.get() < old {
                        self.shape = g;
                        continue 'squeeze;
                    }
                }
            }
            break;
        }
        if let Some(c) = trim::improve(self, problem, minimum, bound.get()) {
            consider(Ok(c.deferred()));
        }
    }
}

#[test]
fn physical_channels_keep_the_top_bit_and_reject_an_extra_belt() {
    use crate::dense::demand::{
        extract,
        tests::{DATA, scenario},
    };
    let (store, ports) = &*DATA;
    let (factory, solve) = scenario("assembling-machine-3", &[("copper-cable", 1.)]);
    let options = crate::LayoutOptions::default();
    let mut d = extract(&factory, &solve, store, ports, &Default::default()).unwrap();
    let parts = Parts {
        options: &options,
        ports,
        speed: options.effective_belt_spec().items_per_sec,
    };
    // A single output, then one belt per import. The final material
    // will require a second physical channel without changing its key.
    d.inputs = (1..MAX_CHANNELS)
        .map(|i| (format!("part-{i}"), 0.1))
        .collect();
    d.nodes[0].inputs.clone_from(&d.inputs);
    let mut plan = Assembly::new("wide", &d).plan;
    plan.branches.push(d.nodes[0].branch(0));
    let problem = Problem::new(&plan, &parts).unwrap();
    assert_eq!(problem.nets.len(), MAX_CHANNELS);
    assert_eq!(
        placement::contact_masks(&problem),
        vec![ContactMask([u128::MAX; 2])]
    );
    plan.external_items[0].1 = parts.speed + 0.1;
    plan.branches[0].item_inputs[0].1 = parts.speed + 0.1;
    assert!(Problem::new(&plan, &parts).is_none());
}

#[test]
fn pair_whole_machine_loads_before_a_belt_cut_can_split_them() {
    use crate::dense::demand::{
        extract,
        tests::{DATA, scenario},
    };
    let (store, ports) = &*DATA;
    let (factory, solve) = scenario(
        "assembling-machine-2",
        &[
            ("iron-gear-wheel", 6.),
            ("transport-belt", 6.),
            ("copper-cable", 0.1),
        ],
    );
    let d = extract(&factory, &solve, store, ports, &Default::default()).unwrap();
    let mut plan = Assembly::new("whole loads", &d).plan;
    plan.branches = d
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| node.branch(i))
        .collect();
    let options = LayoutOptions {
        boxed_outputs: BTreeSet::from(["copper-cable".into()]),
        belt_tier: crate::BeltTier::Yellow,
        ..Default::default()
    };
    let parts = Parts {
        options: &options,
        ports,
        speed: options.effective_belt_spec().items_per_sec,
    };
    // Six whole exchanges of 1.5/s. A yellow half-belt carries only 7.5/s.
    let p = Problem::new(&plan, &parts).unwrap();
    assert_eq!(p.deliveries.len(), 1);
    let links: Vec<_> = p
        .nets
        .iter()
        .filter(|n| n.key == "iron-gear-wheel")
        .collect();
    assert_eq!(links.len(), 6);
    assert!(links.iter().all(|n| n.handoffs()
        && n.sources.len() == 1
        && n.sinks.len() == 1
        && n.pins().all(|a| !a.shared && (a.rate - 1.5).abs() < EPS)));
    assert_eq!(
        links
            .iter()
            .map(|n| n.sources[0].machine)
            .collect::<BTreeSet<_>>()
            .len(),
        6
    );
    assert_eq!(
        links
            .iter()
            .map(|n| n.sinks[0].machine)
            .collect::<BTreeSet<_>>()
            .len(),
        6
    );
    // The same net total does not make seven producers interchangeable
    // with six consumers. Leave duty splitting to the belt scheduler.
    plan.branches
        .iter_mut()
        .find(|b| b.recipe == "iron-gear-wheel")
        .unwrap()
        .machine_count += 1;
    let p = Problem::new(&plan, &parts).unwrap();
    let pooled: Vec<_> = p
        .nets
        .iter()
        .filter(|n| n.key == "iron-gear-wheel")
        .collect();
    assert_eq!(pooled.len(), 2);
    assert!(pooled.iter().any(|n| n.sources.iter().any(|p| p.shared)));
}

#[test]
fn single_destination_producers_absorb_spare_duty_before_shared_drops() {
    let v = split_loads(7, 80. / 7., 12., 22.5).unwrap();
    for (i, &rate) in v.iter().enumerate() {
        let expected = if i % 2 == 0 { 12. } else { 32. / 3. };
        assert!((rate - expected).abs() < EPS);
    }
    assert!(split_loads(8, 10., 12., 22.5).is_none());
    assert!(split_loads(3, 4., 10., 8.).is_none());
    for n in 2..=48 {
        for width in 8..=48 {
            let Some(loads) = split_loads(n, 7.3, 8., width as f64) else {
                continue;
            };
            assert!(loads.iter().all(|&u| u > 0. && u <= 8. + EPS));
            assert!((loads.iter().sum::<f64>() - n as f64 * 7.3).abs() < EPS);
        }
    }
}
