//! Place small production groups with local, directed sockets. Material
//! cuts are a netlist only. No input to the placement step has a lane
//! coordinate, a preferred face of the factory or a through track.
use super::*;
use crate::extract::Extracted;

mod arrange;
mod bundle;
mod collectors;
mod connect;
mod coverage;
mod direct;
mod feedback;
pub(super) mod furnace;
mod handoff;
pub(super) mod radial;
mod refine;
mod route;
mod sharing;
mod sushi;
#[cfg(test)]
mod tests;

type Point = (i32, i32);

#[derive(Clone, Copy, Debug)]
struct End {
    // The first (or last) free tile, outside the fixed geometry.
    p: Point,
    dir: Direction,
}

#[derive(Clone, Copy, Debug)]
struct Wire {
    from: End,
    to: End,
}

fn dist((x, y): Point, (u, v): Point) -> i32 {
    (x - u).abs() + (y - v).abs()
}

#[derive(Clone, Copy)]
struct Pin {
    branch: usize,
    net: usize,
    /// Outward normal in cell coordinates. The offset runs east on
    /// horizontal edges and south on vertical edges, even for inlets.
    face: Direction,
    offset: i32,
    out: bool,
    rate: f64,
}

#[derive(Clone)]
struct Cell {
    a: Assembly,
    wires: Vec<[u32; 4]>,
    pins: Vec<Pin>,
    origin: Point,
    size: Point,
    wet: bool,
    sources: Vec<usize>,
    margin: i32,
}

#[derive(Clone, Copy, Default)]
struct Pose {
    x: i32,
    y: i32,
    flip: bool,
    mirror: bool,
}

impl Pose {
    fn pin(self, c: &Cell, p: Pin) -> End {
        let (w, h) = c.size;
        let (x, y) = match p.face {
            North => (p.offset, -1),
            South => (p.offset, h),
            West => (-1, p.offset),
            East => (w, p.offset),
        };
        let x = if self.mirror { w - 1 - x } else { x };
        let y = if self.flip { h - 1 - y } else { y };
        let reflected = match p.face {
            North | South => self.flip,
            West | East => self.mirror,
        };
        let dir = if reflected { p.face.opposite() } else { p.face };
        End {
            p: (self.x + x, self.y + y),
            dir: if p.out { dir } else { dir.opposite() },
        }
    }
}

#[derive(Clone)]
struct Net {
    item: String,
    imports: f64,
    exports: Option<f64>,
    /// Original production row of the certified internal receiver. It
    /// has no boundary rate and cannot be paired with an export lane.
    standby: Option<usize>,
    pair: Option<usize>,
    first_pick: Option<f64>,
    sources: Vec<usize>,
    sinks: Vec<usize>,
}

impl Net {
    fn has_tail(&self) -> bool {
        self.exports.is_some() || self.standby.is_some()
    }
    fn relief_only(&self) -> bool {
        self.exports == Some(0.) || self.standby.is_some()
    }
}

#[derive(Clone)]
struct Graph {
    cells: Vec<Cell>,
    nets: Vec<Net>,
}

impl Graph {
    fn build(
        data: &Extracted,
        parts: &Parts<'_>,
        banks: (Vec<Block>, Links),
        discharge: sorting::Discharge,
    ) -> Result<Self> {
        Self::projected(data, parts, banks, discharge, &sushi::Pairs::new())
    }
    fn projected(
        data: &Extracted,
        parts: &Parts<'_>,
        (mut blocks, links): (Vec<Block>, Links),
        discharge: sorting::Discharge,
        pairs: &sushi::Pairs,
    ) -> Result<Self> {
        if blocks.is_empty() || blocks.len() > super::super::MAX_BANKS {
            return Err("需要独立输入输出的生产单元".into());
        }
        let id: BTreeMap<_, _> = links
            .edges
            .keys()
            .cloned()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        let mut nets: Vec<_> = links
            .edges
            .iter()
            .map(|((key, _), edge)| Net {
                item: key.clone(),
                imports: edge.imports,
                exports: edge.exports,
                standby: None,
                pair: None,
                first_pick: None,
                sources: vec![],
                sinks: vec![],
            })
            .collect();
        for (key, i) in &links.paired {
            let (a, b) = (id[&(key.clone(), *i)], id[&(key.clone(), i + 1)]);
            nets[a].pair = Some(b);
            nets[b].pair = Some(a);
        }
        let template = data.plan.branches.iter().find_map(|b| b.beacon.clone());
        towers::pair(&mut blocks);
        let mut cells = vec![];
        let mut skip = false;
        for (i, block) in blocks.iter().enumerate() {
            if skip {
                skip = false;
                continue;
            }
            if let Some(receiver) = pairs.get(&block.branch.index) {
                cells.push(sushi::cell(data, parts, block, receiver, &links, &id)?);
                continue;
            }
            if block.branch.machine_count == 1 && radial::applies(&block.branch) {
                cells.push(radial::build(data, parts, block, &links, &id)?);
                continue;
            }
            let peer = blocks.get(i + 1).filter(|b| {
                !block.branch.is_direct_drop && !b.branch.is_direct_drop && towers::twins(block, b)
                    // With several machines feeding both lanes, pairs of
                    // hands contend for the last gaps on the fuller belt.
                    // Keep the two streams independent near saturation.
                    && (block.branch.exact_machines + b.branch.exact_machines <= 2.
                        || block.branch.item_outputs[0].1.max(b.branch.item_outputs[0].1)
                            <= parts.speed * 0.45)
                    && (!data.plan.branches.iter().any(|other| {
                        other.index != block.branch.index
                            && other
                                .item_outputs
                                .iter()
                                .any(|(out, _)| out == &block.branch.item_outputs[0].0)
                    }))
            });
            skip = peer.is_some();
            let b = &block.branch;
            let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
            let mut patch = Links {
                compact_ends: links.compact_ends,
                sorted: b.is_direct_drop,
                discharge,
                opposite: 1,
                service: Some(Service::Paired),
                template: template.clone(),
                exposures: data.exposures.clone(),
                ..Default::default()
            };
            let mut sockets = vec![];
            for other in std::iter::once(block).chain(peer) {
                let branch = &other.branch;
                for (out, terms) in [(false, &branch.item_inputs), (true, &branch.item_outputs)] {
                    for (key, rate) in terms {
                        let returned = sorting::return_rate(branch);
                        if out && returned.is_some() {
                            continue;
                        }
                        let channel = links.track(key, other.lane(key));
                        let net = *id.get(&channel).ok_or("无效物料分区")?;
                        let mut edge = links.edges[&channel].clone();
                        edge.track = Track::Pin(-1);
                        edge.taps = 0;
                        edge.from = None;
                        edge.y = 0;
                        if patch.edges.insert(channel.clone(), edge).is_some() {
                            return Err("机组的端口重复".into());
                        }
                        sockets.push((channel, net, out, *rate - returned.unwrap_or(0.)));
                    }
                }
            }
            let mut a = empty_assembly(&data.plan);
            let clearance = if wet && b.beacon.is_none() { 4 } else { 0 };
            if peer.is_some() {
                towers::place(
                    &mut a,
                    &mut patch,
                    parts,
                    block,
                    towers::Site::new(2, 1, clearance),
                    peer,
                )
            } else {
                place(&mut a, &mut patch, parts, block, 2, 1, false, clearance)
            }
            .map_err(|e| format!("{} 单元: {e}", b.recipe))?;
            if a.report
                .metered_inputs
                .iter()
                .any(|m| !m.terminal || m.output_arm.is_some() || m.outlet.is_some())
                || a.plan.branches.len() != 1
                || (!b.is_direct_drop && !patch.wires.is_empty())
            {
                return Err("单元已有专用控制线路".into());
            }
            let (l, t, r, d) = a.grid.occupied_bounds().ok_or("空单元")?;
            let mut pins = vec![];
            for (channel, net, out, rate) in sockets {
                let Track::Pin(x) = patch.edges[&channel].track else {
                    return Err("单元端口失效".into());
                };
                if t != 0 || x < l || x > r || a.grid.entity_at(x, t).is_none() {
                    return Err(format!("{} 没有引出 {}", b.recipe, channel.0));
                }
                pins.push(Pin {
                    branch: 0,
                    net,
                    face: North,
                    offset: x - l,
                    out,
                    rate,
                });
            }
            cells.push(Cell {
                sources: vec![b.index],
                margin: 0,
                a,
                wires: patch.wires,
                pins,
                origin: (l, t),
                size: (r - l + 1, d - t + 1),
                wet,
            });
        }
        for (i, c) in cells.iter().enumerate() {
            for pin in &c.pins {
                let net = &mut nets[pin.net];
                if pin.out {
                    net.sources.push(i);
                } else {
                    net.sinks.push(i);
                }
            }
        }
        for (i, n) in nets.iter_mut().enumerate() {
            let total = |cells_in: &[usize], out| {
                cells_in
                    .iter()
                    .map(|&c| {
                        cells[c]
                            .pins
                            .iter()
                            .filter(|p| p.net == i && p.out == out)
                            .map(|p| p.rate)
                            .sum::<f64>()
                    })
                    .sum::<f64>()
            };
            let quantity = n.imports + total(&n.sources, true);
            let internal = total(&n.sinks, false);
            // Many slow consumers on one line can fill the first few
            // pickup buffers before any item reaches the last ones.
            // Reserve the easiest metered corners for the streams below
            // one stack per second per consumer.
            if n.imports <= EPS && n.sinks.len() > 1 {
                let share = internal / n.sinks.len() as f64;
                if share + EPS < f64::from(parts.options.belt_stack_size.max(1)) {
                    n.first_pick = Some(share);
                }
            }
            if (quantity - internal - n.exports.unwrap_or(0.)).abs() > EPS * quantity.max(1.)
                || quantity > parts.speed * if n.imports > 0. { 1. } else { 0.5 } + EPS
            {
                return Err(format!("{} 端口流量不守恒", n.item));
            }
        }
        Ok(Self { cells, nets })
    }

    /// A joined cell can expose several pins on the same supply and
    /// hides any internal hand-off. Rebuild incidence lists from the
    /// actual remaining pins. External half-belt pairs are indivisible.
    fn reindex(&mut self, removed: &BTreeSet<usize>) {
        let mut ids = vec![usize::MAX; self.nets.len()];
        for (i, mut net) in std::mem::take(&mut self.nets).into_iter().enumerate() {
            if removed.contains(&i) {
                continue;
            }
            net.sources.clear();
            net.sinks.clear();
            ids[i] = self.nets.len();
            self.nets.push(net);
        }
        for n in &mut self.nets {
            n.pair = n.pair.map(|i| ids[i]);
        }
        for (i, c) in self.cells.iter_mut().enumerate() {
            for p in &mut c.pins {
                p.net = ids[p.net];
                let net = &mut self.nets[p.net];
                if p.out {
                    net.sources.push(i);
                } else {
                    net.sinks.push(i);
                }
            }
        }
    }

    // The routing board includes free margins that can disappear from
    // the final blueprint. Only occupied cell bounds and mandatory edge
    // connectors supply a lower bound for pruning competing solutions.
    fn area_floor(&self, poses: &[Pose], width: i32) -> i64 {
        self.occupied_area(poses, Some(width))
    }

    fn occupied_area(&self, poses: &[Pose], fixed_edges: Option<i32>) -> i64 {
        let mut left = i32::MAX;
        let mut right = 0;
        let mut top = i32::MAX;
        let mut bottom = 0;
        for (c, p) in self.cells.iter().zip(poses) {
            left = left.min(p.x);
            top = top.min(p.y);
            right = right.max(p.x + c.size.0);
            bottom = bottom.max(p.y + c.size.1);
        }
        if let Some(width) = fixed_edges {
            if self.nets.iter().any(|n| n.imports > 0.) {
                top = 0;
            }
            if self.nets.iter().any(|n| n.exports.is_some()) {
                right = width;
            }
        }
        i64::from(right - left) * i64::from(bottom - top)
    }

    // Face-to-face pairs need both socket tiles and somewhere to
    // turn the incoming belts out of the way of adjacent lanes.
    fn side_space(&self) -> Option<i32> {
        self.cells
            .iter()
            .flat_map(|c| {
                [West, East].map(|face| c.pins.iter().filter(|pin| pin.face == face).count() as i32)
            })
            .max()
            .filter(|n| *n > 0)
            .map(|peak| 2 * peak.clamp(2, 6))
    }

    fn fluid_groups(&self) -> Vec<Vec<usize>> {
        let mut pipes = BTreeMap::new();
        for (i, c) in self.cells.iter().enumerate() {
            for b in &c.a.plan.branches {
                for (f, _) in b.fluid_inputs.iter().chain(&b.fluid_outputs) {
                    pipes.entry(f).or_insert_with(BTreeSet::new).insert(i);
                }
            }
        }
        pipes
            .into_values()
            .map(|set| set.into_iter().collect())
            .collect()
    }

    fn local_variants(
        mut self,
        data: &Extracted,
        parts: &Parts<'_>,
        span: i32,
        changed: bool,
        variants: &mut Vec<(Self, Strategy)>,
    ) {
        if changed {
            self.coupled(data, parts, span, variants);
        }
        // A long column can also get power from a pocket on the side.
        // Compare that placement with the short pairs powered from the
        // aisle. Physical connectivity is still verified before acceptance.
        let tall = self
            .cells
            .iter()
            .any(|c| c.size.1 > span && c.a.report.total_beacons > 0)
            .then(|| self.clone());
        let shared = sharing::share(&mut self, span);
        if let Some(mut g) = tall
            && sharing::supported(&mut g, parts.options)
            && g.cells.len() < self.cells.len()
        {
            variants.push((g, Strategy::Tall));
        }
        if changed || shared {
            variants.push((self, Strategy::Local));
        }
    }

    fn coupled(
        &self,
        data: &Extracted,
        parts: &Parts<'_>,
        span: i32,
        variants: &mut Vec<(Self, Strategy)>,
    ) {
        let mut paired = self.clone();
        if !direct::fold(&mut paired, data, parts) {
            return;
        }
        // A narrow face can either release its unused feed columns or
        // leave them free for poles and underground turns. A small
        // relief pocket here can avoid widening every other cell.
        if paired
            .cells
            .iter()
            .any(|c| c.sources.len() > 1 && c.origin.0 > 0)
        {
            let mut relieved = paired.clone();
            for c in &mut relieved.cells {
                if c.sources.len() > 1 {
                    c.margin = c.origin.0;
                }
            }
            sharing::share(&mut relieved, span);
            variants.push((relieved, Strategy::Local));
        }
        sharing::supported(&mut paired, parts.options);
        variants.push((paired, Strategy::Coupled));
    }

    fn place(&self, base: &FactoryPlan, placement: &[Pose]) -> Result<(Assembly, Links)> {
        let mut a = empty_assembly(base);
        let mut links = Links::default();
        for (c, p) in self.cells.iter().zip(placement) {
            let first = a.plan.branches.len();
            for local in 0..c.sources.len() {
                let mut pins = c.pins.iter().filter(|u| u.out && u.branch == local);
                let (first_pin, next) = (pins.next(), pins.next());
                // A back-to-back group can have both outlet directions.
                // Meter at the actual discharge end of each local row.
                if p.flip ^ first_pin.is_some_and(|pin| pin.face == South) {
                    links.contacts.north.insert(first + local);
                }
                let column = match (first_pin, next) {
                    // A common collector carries more than this branch
                    // produces. Its first tile cannot meter just one row.
                    (Some(&pin), None)
                        if matches!(pin.face, North | South)
                            && !c.a.plan.branches[local].item_outputs.iter().any(
                                |(key, rate)| {
                                    *key == self.nets[pin.net].item && pin.rate > rate + EPS
                                },
                            ) =>
                    {
                        Some(p.pin(c, pin).p.0)
                    }
                    _ => None,
                };
                links.contacts.outlets.insert(first + local, column);
            }
            let axis = 2 * c.origin.1 + c.size.1 - 1;
            let dx = p.x - c.origin.0;
            let dy = p.y - c.origin.1;
            let mut mirror;
            let across = 2 * c.origin.0 + c.size.0 - 1;
            let grid = if p.flip || p.mirror {
                mirror = c.a.grid.clone();
                if p.flip {
                    mirror.reflect_rows(axis);
                }
                if p.mirror {
                    mirror.reflect_columns(across);
                }
                &mirror
            } else {
                &c.a.grid
            };
            let offset = a.grid.stamp(grid, dx, dy).map_err(|e| e.to_string())?;
            for meter in &c.a.report.metered_inputs {
                let mut t = meter.clone();
                t.gate += offset;
                for id in &mut t.readers {
                    *id += offset;
                }
                a.report.metered_inputs.push(t);
            }
            a.report.mixed_loops.extend(
                c.a.report
                    .mixed_loops
                    .iter()
                    .map(|m| m.stamped(first, offset)),
            );
            links.wires.extend(
                c.wires
                    .iter()
                    .map(|&[a, ap, b, bp]| [a + offset, ap, b + offset, bp]),
            );
            a.machines
                .extend(c.a.machines.iter().map(|&(id, w, h)| (id + offset, w, h)));
            for (branch, row) in c.a.plan.branches.iter().zip(&c.a.report.branch_layouts) {
                let (t, d) = row.machine_rows.ok_or("单元缺少机器")?;
                let (t, d) = if p.flip { (axis - d, axis - t) } else { (t, d) };
                let x = if p.mirror {
                    across - row.x_end
                } else {
                    row.x_start
                };
                record(&mut a, branch, x + dx, t + dy, d + dy);
                let layout = a.report.branch_layouts.last_mut().unwrap();
                layout.beacon_count = row.beacon_count;
                layout.used_free_routing = true;
                a.report.total_beacons += row.beacon_count;
            }
            for audit in &c.a.report.beacon_adjustments {
                let mut audit = audit.clone();
                for receiver in &mut audit.receivers {
                    receiver.branch += first;
                }
                a.report.beacon_adjustments.push(audit);
            }
        }
        Ok((a, links))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strategy {
    Separate,
    Local,
    Coupled,
    Tall,
}

impl Strategy {
    fn shapes(self, g: &Graph, pole: i32) -> Vec<(usize, i32, i32, i32)> {
        // Hydraulics and junctions scale with machine faces even when
        // the corresponding groups share a single footprint.
        let n = if self == Self::Coupled {
            g.cells.iter().map(|c| c.sources.len()).sum()
        } else {
            g.cells.len()
        };
        if self == Self::Tall {
            // Tall banks with a shared tower column can be much wider
            // than an ordinary row. Estimate a square from their actual
            // widths and the mean depth including the two service faces.
            let width = g.cells.iter().map(|c| c.size.0 + pole).sum::<i32>() as f64;
            let depth = g.cells.iter().map(|c| c.size.1 + 6).sum::<i32>() as f64 / n as f64;
            let rows = ((width / depth).sqrt() / 2.).round().max(1.) as usize * 2;
            return vec![(rows, pole, 9, 3)];
        }
        let rows = ((n as f64 / 10.).sqrt().round().max(1.) as usize) * 2;
        if let Some(d) = g.side_space() {
            return vec![
                (rows, d - 1, d + 3, d),
                (rows, d + 1, d + 4, d + 1),
                (rows + 2, d, d + 3, d + 2),
                (rows + 2, d + 2, d + 4, d + 3),
                (rows, d + 4, d + 6, d + 4),
                (rows, d + 6, d + 8, d + 6),
            ];
        }
        if self == Self::Coupled {
            return vec![
                (rows, 1, 9, 4),
                (rows, pole, 8, 4),
                (rows, 1, 11, 5),
                (rows, pole, 10, 4),
                (rows, 3, 10, 4),
                (rows, pole, 12, 5),
            ];
        }
        let mut shapes = vec![
            (rows, 0, 7, 3),
            (rows, 0, 9, 4),
            (rows, 1, 8, 4),
            (rows, pole, 8, 4),
            (rows + 2, 1, 10, 5),
            (rows, pole, 9, 4),
            (rows, pole, 10, 4),
            (rows, 3, 10, 4),
        ];
        if self == Self::Separate {
            shapes.extend([
                (rows, 2, 12, 5),
                (rows, pole, 10, 6),
                (rows, 1, 12, 6),
                (rows, 3, 12, 6),
                (rows + 2, pole, 12, 6),
                (rows, 3, 14, 8),
            ]);
        }
        if rows > 2 {
            shapes.push((rows - 2, 1, 10, 4));
        }
        shapes
    }
}

/// Give each pair of facing shelves a few junction depths. The number of
/// shelves is a shape estimate only; a trial which misses a site limit
/// must not displace a feasible alternative.
pub(super) fn search(
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    search: &Search<'_>,
    consider: &mut impl FnMut(Result<Candidate>),
) -> bool {
    let bound = search.bound;
    let plan = &data.plan;
    let multi = |b: &BranchSpec| b.is_direct_drop && b.item_outputs.len() > 1;
    // A single discharge already has a direct collector search. On
    // plain belts, add the multistage alternative for a bank of machines
    // or a discharge split across several belts. Keep returns metered.
    let drops = plan.branches.iter().any(|b| b.is_direct_drop);
    let plain = parts.options.belt_stack_size <= 1 && drops;
    let perishable = plan
        .external_items
        .iter()
        .any(|(k, _)| parts.ports.spoil_ticks(k).is_some());
    if plan.branches.len() < 2 && !plan.branches.first().is_some_and(multi)
        || plain && (plan.branches.len() < 2
            || !plan.item_cycles().is_empty()
            || !plan.branches.iter().any(|b| {
                multi(b) && (b.machine_count > 1 ||
                    sorting::partition(b, parts, 1., b.machine_count).is_ok_and(|(_, n)| n > 1))
            }))
        || plan.branches.iter().any(|b| b.is_spoil_buffer)
        // Admit pure imports without a solid spoil result on ordinary
        // pickup rows. ordered_rows also rejects ageing intermediates.
        || plan.branches.iter().any(|b| {
            b.item_inputs.iter().any(|(key, _)| parts.ports.spoil_ticks(key).is_some()
             && (drops || !parts.ports.spoils_without_item(key) || b.beacon.is_some() || radial::applies(b)))
        })
        || !data.plan.cold_start_loops.is_empty()
    {
        return false;
    }
    let before = bound.get();
    if drops {
        collectors::search(data, parts, minimum, bound, consider);
        return bound.get() < before;
    }
    let Ok(steps) = ordered_rows(&data.plan, parts) else {
        return false;
    };
    let raw = banks::split(&data.plan, &steps, parts, true)
        .and_then(|s| Graph::build(data, parts, s, sorting::Discharge::Full))
        .ok();
    let pole = parts.options.pole_size().0.clamp(1, 4);
    let span = 2 * parts.options.supply_distance().floor() as i32 - pole - 1;
    let mut variants = vec![];
    // A cut that fits the belts can still leave nowhere for the hands
    // serving a particular receiver. Try the local partition even if
    // materializing the minimum-channel one failed.
    let mut depths = banks::Depths::default();
    let cuts = banks::flexible(&data.plan, &steps, parts, &mut depths);
    let try_contacts =
        !perishable && parts.options.search.placement_trials > 0 && search.placement_trials > 0;
    // On large orders try the local contacts first. The alternate
    // partitions can skip boards larger than a complete, verified layout.
    // Oversized guides and unverified proposals must not tighten this bound.
    let first = minimum > super::super::MAX_FLOOR_MACHINES;
    if try_contacts && first {
        handoff::search(data, parts, &steps, &depths, minimum, bound, consider);
        bound.set(bound.get().min(search.routed_area.get()));
    }
    if let Ok(cuts) = cuts {
        if parts.options.search.placement_trials > 0
            && let Some(joined) = radial::linked(&cuts, parts)
            && let Ok(bank) = Graph::build(data, parts, joined, sorting::Discharge::Full)
        {
            let mut grouped = vec![];
            bank.local_variants(data, parts, span, true, &mut grouped);
            refine::search(&grouped, data, parts, minimum, bound, consider);
        }
        if let Ok(local) = Graph::build(data, parts, cuts, sorting::Discharge::Full) {
            let changed = raw.as_ref().is_none_or(|old| {
                local.cells.len() != old.cells.len() || local.nets.len() != old.nets.len()
            });
            local.local_variants(data, parts, span, changed, &mut variants);
        }
    }
    // Eliminating an intermediate restricts space for adjacent forks.
    // Keep separate rows in the race until a powered, verified plan wins.
    if let Some(raw) = raw {
        raw.coupled(data, parts, span, &mut variants);
        if raw.cells.len() >= 4 {
            variants.push((raw, Strategy::Separate));
        }
    }
    // A longer bank can lose sharing opportunities or make a route
    // impossible. Let only fully verified variants set the pruning bound.
    if parts.options.search.placement_trials > 0 {
        for limit in depths.alternatives() {
            let Ok(long) =
                banks::flexible(&data.plan, &steps, parts, &mut banks::Depths::fixed(limit))
                    .and_then(|s| Graph::build(data, parts, s, sorting::Discharge::Full))
            else {
                continue;
            };
            let mut other = Vec::new();
            long.local_variants(data, parts, span, true, &mut other);
            refine::search(&other, data, parts, minimum, bound, consider);
        }
        if try_contacts && !first {
            handoff::search(data, parts, &steps, &depths, minimum, bound, consider);
        }
    }
    // A verified four-edge layout can rule out entire fixed-edge
    // boards by their occupied bounds, before expensive pipe routing.
    refine::search(&variants, data, parts, minimum, bound, consider);
    // The fixed-edge layouts have a long common approach to the
    // first pickup. Prefer an exposed perimeter gate when it fits.
    if perishable && bound.get() < before {
        return true;
    }
    let limit = parts.ports.pipeline_extent();
    let mut trials = vec![];
    for (i, (g, strategy)) in variants.iter().enumerate() {
        let n = g.cells.len();
        let shapes = strategy.shapes(g, pole);
        let mut seen = BTreeSet::new();
        for (rows, gap, aisle, border) in shapes {
            if rows > n || !seen.insert((rows, gap, aisle, border)) {
                continue;
            }
            let shape = arrange::Shape {
                rows,
                gap,
                aisle,
                border,
                power: (gap > 0 && gap < pole && rows >= 6).then_some((pole, span)),
            };
            let (poses, size) = arrange::plan(g, shape);
            let (w, h) = size;
            let area = i64::from(w) * i64::from(h);
            let lower = g.area_floor(&poses, w);
            if area > super::super::MAX_AREA || lower > bound.get() {
                continue;
            }
            // Prefer a plan that needs no high-flow relay. The pipe router
            // still owns the actual feasibility decision.
            let outside = parts.options.search.max_width.is_some_and(|n| w > n as i32)
                || parts
                    .options
                    .search
                    .max_height
                    .is_some_and(|n| h > n as i32);
            // A narrow slot has fewer alternatives around each pin. Raise
            // the price of a second use faster on these congested boards.
            let rise = if shape.power.is_some() { 7 } else { 3 };
            let key = (outside, limit > 0 && w.max(h) > limit, area);
            let effort = route::Effort {
                rise,
                distance_bias: u32::from(*strategy == Strategy::Tall),
                ..Default::default()
            };
            let oriented = matches!(
                (*strategy, aisle),
                (Strategy::Coupled, 10) | (Strategy::Local, 9)
            ) && gap == pole
                && border == 4;
            if oriented {
                let mut other = poses.clone();
                arrange::orient(g, &mut other, size);
                if other.iter().any(|p| p.mirror) {
                    trials.push((
                        key,
                        lower,
                        i,
                        other,
                        size,
                        route::Effort {
                            distance_bias: 1,
                            ..effort
                        },
                    ));
                }
            }
            trials.push((key, lower, i, poses, size, effort));
        }
    }
    trials.sort_by_key(|t| t.0);
    for (_, lower, i, poses, size, effort) in trials {
        if lower > bound.get() {
            continue;
        }
        consider(proposal(
            &variants[i].0,
            data,
            parts,
            minimum,
            poses,
            size,
            effort,
            Routing {
                area_limit: Some(bound.get()),
                ..Default::default()
            },
            &mut vec![],
        ));
    }
    bound.get() < before
}

#[derive(Clone, Copy, Default)]
struct Routing {
    junctions: connect::Routing,
    share_counters: bool,
    pipes_first: bool,
    turn_at_source: bool,
    area_limit: Option<i64>,
}

fn proposal(
    g: &Graph,
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    poses: Vec<Pose>,
    size: Point,
    effort: route::Effort,
    routing: Routing,
    scars: &mut Vec<Point>,
) -> Result<Candidate> {
    let base = &data.plan;
    let (width, height) = size;
    if (width as i64) * (height as i64) > super::super::MAX_AREA {
        return Err("超出单元布线面积".into());
    }
    let (mut a, mut links) = g.place(base, &poses)?;
    links.contacts.share_counters = routing.share_counters;
    coverage::certify(g, &mut a, data)?;
    let spec = parts.options.effective_belt_spec();
    // A repeated field can require a common fluid trunk before its
    // two banks are joined. Protect the actual belt contacts on both.
    if routing.pipes_first {
        let mut marks = vec![];
        for (c, pose) in g.cells.iter().zip(&poses) {
            for &pin in &c.pins {
                let hook = pose.pin(c, pin);
                let (x, y) = hook.p;
                if x >= 0 && x < width && y >= 0 && y < height && a.grid.belt_tile_is_free(x, y) {
                    a.grid.reserve_unused_outlet(x, y);
                    marks.push((x, y));
                }
            }
        }
        a.report.fluid_ports =
            pipes::route_network(&mut a.grid, &a.plan, &a.report, width, height, parts.ports)?;
        for (x, y) in marks {
            a.grid.release_outlet(x, y);
        }
    }
    let (wires, mut requirements) = connect::make(
        g,
        &mut a,
        &mut links,
        &spec,
        &poses,
        size,
        parts,
        scars,
        routing.junctions,
    )?;
    // Border terminals and junctions have concrete positions now.
    // Routing can only grow their envelope. Skip the expensive search
    // when even that floor loses to the best feasible field.
    if let Some(limit) = routing.area_limit
        && i64::from(width) * i64::from(height) > limit
        && let Some((l, t, r, b)) = a.grid.occupied_bounds()
        && i64::from(r - l + 1) * i64::from(b - t + 1) > limit
    {
        return Err("接线后占地已超过当前方案".into());
    }
    // Keep approaches to pins and junctions clear while routing the
    // fluids. Then reserve one feasible network of pole sites for the
    // belt solver. The final pole selection still runs with all loads.
    let mut masks = vec![];
    for w in &wires {
        for (e, sign) in [(w.from, 1), (w.to, -1)] {
            let d = e.dir.delta();
            for p in [e.p, (e.p.0 + sign * d.0, e.p.1 + sign * d.1)] {
                if p.0 >= 0
                    && p.0 < width
                    && p.1 >= 0
                    && p.1 < height
                    && a.grid.belt_tile_is_free(p.0, p.1)
                {
                    a.grid.reserve_unused_outlet(p.0, p.1);
                    masks.push(p);
                }
            }
        }
    }
    if !routing.pipes_first {
        a.report.fluid_ports =
            pipes::route_network(&mut a.grid, &a.plan, &a.report, width, height, parts.ports)?;
    }
    let mut bp = crate::Blueprint::new("", None, vec![]);
    bp.entities = a.grid.entities.clone();
    let mut blocked = super::super::power::approaches(&a.report);
    if routing.turn_at_source {
        // The route is allowed to turn immediately on a source. In a
        // dense bank that leaves a potential pole site one tile ahead.
        // A receiver still needs its incoming side clear.
        for wire in &wires {
            let (dx, dy) = wire.to.dir.delta();
            let (x, y) = wire.to.p;
            for (u, v) in [wire.from.p, wire.to.p, (x - dx, y - dy)] {
                blocked.push((u, v, 1, 1));
            }
        }
    } else {
        blocked.extend(masks.iter().map(|&(x, y)| (x, y, 1, 1)));
    }
    let count = super::super::power::power(
        &mut bp,
        parts.options,
        &super::super::power::loads(&a.machines, &a.report),
        &blocked,
        parts.ports,
    )?;
    let mut poles = Vec::with_capacity(count);
    for e in bp.entities.iter().rev().take(count) {
        let (x, y, w, h) = crate::verify::top_left(e, parts.options.pole_size());
        poles.push((e.entity_number as usize, x, y));
        for u in x..x + w {
            for v in y..y + h {
                if u >= 0 && v >= 0 && u < width && v < height && a.grid.belt_tile_is_free(u, v) {
                    requirements.excluded.push((u, v));
                }
            }
        }
    }
    for (x, y) in masks {
        a.grid.release_outlet(x, y);
    }
    let mut hot = vec![];
    let routed = route::run(
        &mut a.grid,
        &spec,
        size,
        &wires,
        requirements,
        effort,
        &mut hot,
    );
    if !hot.is_empty() {
        scars.extend(hot);
    } else {
        scars.clear();
    }
    routed?;
    // Optional meters on ordinary material paths must not veto an
    // otherwise powered candidate. Retry with only the pre-existing
    // inline controls if no powered placement is available.
    let complete = |a, links| finish_routed(a, links, parts, base, minimum, size, &poles);
    let candidate = if !routing.junctions.collectors
        && !routing.junctions.circulate
        && links.contacts.taps.iter().any(|t| t.detached)
    {
        complete(a.clone(), links.clone()).or_else(|err| {
            links.contacts.taps.retain(|t| !t.detached);
            complete(a, links).map_err(|_| err)
        })?
    } else {
        complete(a, links)?
    };
    let fresh: Vec<_> = candidate
        .plan
        .external_items
        .iter()
        .filter_map(|(key, rate)| {
            let life = parts.ports.spoil_ticks(key)?;
            (!simple_feed(g, &candidate, key, *rate, life)).then(|| key.clone())
        })
        .collect();
    if fresh.is_empty() {
        return Ok(candidate);
    }
    let placements = crate::dense::slide::placements(&candidate, parts.options, parts.ports);
    let mut error = String::new();
    for mut board in placements.into_iter().chain(std::iter::once(candidate)) {
        match crate::layout::freshness::segmented::apply(
            &mut board.blueprint,
            &mut board.layout,
            &board.plan,
            parts.ports,
            parts.options,
            &fresh,
        ) {
            Ok(()) => return Ok(board),
            Err(msg) => {
                error = msg;
            }
        }
    }
    Err(error)
}

// Screen free layouts with a dedicated import by the time the
// slowest hand would take to clear the inlet allowance. Reserve half
// the nominal life for startup and transit. This is a risk screen,
// not an expiry guarantee under arbitrary upstream or output stalls.
fn within_pickup_budget(limit: u32, rate: f64, machines: usize, life_ticks: u64) -> bool {
    limit > 0
        && machines > 0
        && rate.is_finite()
        && f64::from(limit) * machines as f64 * 120. <= rate * life_ticks as f64
}

fn consumers(plan: &FactoryPlan, key: &str) -> usize {
    plan.branches
        .iter()
        .filter(|b| b.item_inputs.iter().any(|(k, _)| k == key))
        .map(|b| b.machine_count)
        .sum()
}

// Only pace ordinary co-ingredients when the import is split or the
// inlet budget can outlive a pickup. Keep ordinary short links intact.
pub(super) fn stock_risk(a: &Assembly, parts: &Parts<'_>) -> bool {
    a.plan.external_items.iter().any(|(key, rate)| {
        let Some(life) = parts.ports.spoil_ticks(key) else {
            return false;
        };
        if !parts.ports.spoils_without_item(key) {
            return false;
        }
        let mut users = a
            .plan
            .branches
            .iter()
            .filter(|b| b.item_inputs.iter().any(|(k, _)| k == key));
        let Some(first) = users.next() else {
            return false;
        };
        users.next().is_some()
            || a.report
                .item_ports
                .iter()
                .filter(|p| !p.output && p.resource == *key)
                .any(|p| {
                    let limit = crate::layout::freshness::inlet_limit(
                        p,
                        &a.report,
                        &a.plan,
                        parts.ports,
                        parts.options,
                    );
                    !within_pickup_budget(limit.ceil() as u32, *rate, first.machine_count, life)
                })
    })
}

// A reversed pickup may only acquire its terminal after routing.
// One whole-line reader and a tip suffice for a short, unbranched feed.
fn simple_feed(g: &Graph, c: &Candidate, key: &str, rate: f64, life: u64) -> bool {
    let sinks = g
        .nets
        .iter()
        .filter(|n| n.item == key)
        .map(|n| n.sinks.len())
        .sum::<usize>();
    let mut feeds = c.layout.metered_inputs.iter().filter(|m| m.item == key);
    let (Some(a), Some(b), None) = (feeds.next(), feeds.next(), feeds.next()) else {
        return false;
    };
    let (tip, inlet) = if a.terminal { (a, b) } else { (b, a) };
    sinks == 1
        && tip.terminal
        && !inlet.terminal
        && tip.limit == 1
        && [tip, inlet]
            .iter()
            .all(|m| m.output_arm.is_none() && m.outlet.is_none() && m.readers.len() == 1)
        && within_pickup_budget(inlet.limit, rate, consumers(&c.plan, key), life)
}

fn finish_routed(
    mut a: Assembly,
    mut links: Links,
    parts: &Parts<'_>,
    base: &FactoryPlan,
    minimum: usize,
    size: Point,
    poles: &[(usize, i32, i32)],
) -> Result<Candidate> {
    let complete = |a, links| finish(a, links, parts, base, minimum, size, true);
    if !parts.options.pace_recovery || !parts.ports.pulse_counter || poles.is_empty() {
        return complete(a, links);
    }

    // Counters are placed after belt routing, next to the bank they
    // control. A counter can occupy the only 2x2 hole for a substation.
    // Prefer the closest counters when they work. On failure, replay
    // just the finishing pass with the original pole footprints clear.
    // The final network must still power the counters themselves.
    match complete(a.clone(), links.clone()) {
        Ok(c) => Ok(c),
        Err(original) => {
            let (w, h) = parts.options.pole_size();
            for &(_, x, y) in poles {
                for u in x..x + w {
                    for v in y..y + h {
                        a.grid.reserve_unused_outlet(u, v);
                    }
                }
            }
            if let Ok(c) = complete(a.clone(), links.clone()) {
                return Ok(c);
            }
            // A free slot beside a tap can be out of reach of *all*
            // the substations that still fit. Reuse the preliminary
            // coverage to prefer a powered slot, then solve power afresh.
            links.contacts.power = Some(std::sync::Arc::new(crate::layout::power::Coverage::new(
                poles,
                parts.options,
            )));
            complete(a, links).map_err(|_| original)
        }
    }
}
