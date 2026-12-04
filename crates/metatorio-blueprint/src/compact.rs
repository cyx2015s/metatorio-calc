//! Compact a linear factory by contracting transit columns and, where profitable,
//! returning the second group of branches along the opposite face of the bus.
use crate::schema::{BlueprintEntity, Direction, Position};
use crate::topology::{Geometry, Tile, TopologyCounts, compare_topology, dir, step};
use crate::{Blueprint, BusPlan, FluidPortRegistry, LayoutOptions, LayoutReport};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionReport {
    pub baseline_bounds: (i32, i32, i32, i32),
    pub straight_width: i32,
    /// Width of each machine branch and its bus taps before folding, in plan order.
    #[serde(default)]
    pub straight_branch_widths: Vec<i32>,
    pub folded: bool,
    pub topology: TopologyCounts,
}

#[path = "branch_packing.rs"]
mod branch_packing;
use branch_packing::Packing;

struct Sheet<'a> {
    geom: Geometry<'a>,
    tiles: HashMap<Tile, &'a BlueprintEntity>,
    prefix: Vec<i32>,
    left_height: Vec<i32>,
    right_height: Vec<i32>,
    tunnel_span: i32,
}
fn plain(e: &BlueprintEntity, opt: &LayoutOptions) -> bool {
    e.name.ends_with("transport-belt")
        || opt
            .belt_spec
            .as_ref()
            .is_some_and(|s| s.belt_name == e.name)
}
impl<'a> Sheet<'a> {
    fn new(
        bp: &'a Blueprint,
        r: &LayoutReport,
        plan: &'a BusPlan,
        opt: &LayoutOptions,
        ports: &FluidPortRegistry,
    ) -> Self {
        let geom = Geometry::new(plan, opt);
        let mut tiles = HashMap::new();
        let mut keep = vec![false; (r.bounding_box.2 + 1) as usize];
        for e in &bp.entities {
            if e.name == opt.pole_name {
                continue;
            }
            let (x, y, w, h) = geom.rect(e);
            for tx in x..x + w {
                for ty in y..y + h {
                    tiles.insert((tx, ty), e);
                }
            }
        }
        for (&(x, y), &e) in &tiles {
            let d = dir(e);
            let same = |q: Tile| {
                tiles
                    .get(&q)
                    .is_some_and(|t| t.name == e.name && dir(t) == d)
            };
            let straight = (plain(e, opt) && matches!(d, Direction::East | Direction::West)
                || e.name == "pipe")
                && same((x - 1, y))
                && same((x + 1, y));
            // A row endpoint or side attachment must survive contraction.
            if !straight
                || [Direction::North, Direction::South].iter().any(|&v| {
                    tiles.get(&step((x, y), v, 1)).is_some_and(|t| {
                        if e.name == "pipe" {
                            !plain(t, opt)
                                && !t.name.ends_with("belt")
                                && !t.name.ends_with("splitter")
                        } else {
                            dir(t) == v.opposite()
                                && (plain(t, opt)
                                    || t.io_type.is_some()
                                    || t.name.ends_with("splitter"))
                                || ports.inserter_reach(&t.name).is_some()
                        }
                    })
                })
            {
                keep[x as usize] = true;
            }
            if let Some(reach) = ports.inserter_reach(&e.name)
                && matches!(d, Direction::East | Direction::West)
            {
                for col in (x - reach).max(0)..=(x + reach).min(keep.len() as i32 - 1) {
                    keep[col as usize] = true;
                }
            }
        }
        // Retain one empty tile between disjoint occupied intervals in the same row.
        // Multiple overlapping clearance requirements can use the same column.
        let mut rows = BTreeMap::<i32, Vec<i32>>::new();
        for &(x, y) in tiles.keys() {
            rows.entry(y).or_default().push(x);
        }
        let mut gaps = Vec::new();
        for row in rows.values_mut() {
            row.sort_unstable();
            for p in row.windows(2) {
                if p[1] > p[0] + 1 {
                    gaps.push((p[0] + 1, p[1] - 1));
                }
            }
        }
        gaps.sort_by_key(|&(_, end)| end);
        for (lo, hi) in gaps {
            if !keep[lo as usize..=hi as usize].contains(&true) {
                keep[hi as usize] = true;
            }
        }
        let mut prefix = vec![0];
        let mut left_height = vec![0; keep.len() + 1];
        let mut right_height = left_height.clone();
        for &(x, y) in tiles.keys() {
            let i = x as usize;
            left_height[i + 1] = left_height[i + 1].max(y);
            right_height[i] = right_height[i].max(y);
        }
        for (i, &required) in keep.iter().enumerate() {
            prefix.push(prefix[i] + i32::from(required));
            left_height[i + 1] = left_height[i].max(left_height[i + 1]);
        }
        for i in (0..keep.len()).rev() {
            right_height[i] = right_height[i].max(right_height[i + 1]);
        }
        Sheet {
            geom,
            tiles,
            prefix,
            left_height,
            right_height,
            tunnel_span: opt
                .effective_belt_spec()
                .max_underground_span()
                .max(ports.underground_pipe_span()),
        }
    }
    // A fold may cut only straight surface channels. Check the whole underground
    // span as well, since an apparently empty tile can hide a paired tunnel.
    fn crossing(
        &self,
        cut: i32,
        r: &LayoutReport,
        opt: &LayoutOptions,
    ) -> Option<Vec<(i32, &'a BlueprintEntity)>> {
        let mut rows = Vec::new();
        for y in r.bounding_box.1..=r.bounding_box.3 {
            let a = self.tiles.get(&(cut - 1, y));
            let b = self.tiles.get(&(cut, y));
            if let (Some(a), Some(b)) = (a, b) {
                if !(a.name == b.name
                    && (a.name == "pipe"
                        || plain(a, opt)
                            && matches!(dir(a), Direction::East | Direction::West)
                            && dir(a) == dir(b)))
                {
                    return None;
                }
                rows.push((y, *a));
            }
            let span = self.tunnel_span;
            for x in (cut - span)..cut {
                if let Some(e) = self.tiles.get(&(x, y)) {
                    let goes_east_underground = if e.name == "pipe-to-ground" {
                        dir(e) == Direction::West
                    } else if e.io_type.is_some() {
                        (dir(e) == Direction::East && e.io_type.as_deref() == Some("input"))
                            || (dir(e) == Direction::West && e.io_type.as_deref() == Some("output"))
                    } else {
                        false
                    };
                    if !goes_east_underground {
                        continue;
                    }
                    // Only blocks `cut` if NOT already paired before `cut` AND paired with a mouth at `>= cut`!
                    let closed_before_cut = ((x + 1)..cut).any(|mx| {
                        self.tiles.get(&(mx, y)).is_some_and(|t| {
                            t.name == e.name && matches!(dir(t), Direction::East | Direction::West)
                        })
                    });
                    if !closed_before_cut
                        && (cut..=x + span).any(|cx| {
                            self.tiles.get(&(cx, y)).is_some_and(|t| {
                                t.name == e.name
                                    && matches!(dir(t), Direction::East | Direction::West)
                            })
                        })
                    {
                        return None;
                    }
                }
            }
        }
        if r.bus_item_lanes
            .iter()
            .map(|l| (l.x_start, l.x_end, l.y))
            .chain(r.bus_fluid_lanes.iter().map(|l| (l.x_start, l.x_end, l.y)))
            .any(|(lo, hi, y)| lo < cut && hi >= cut && !rows.iter().any(|v| v.0 == y))
        {
            return None;
        }
        Some(rows)
    }
}

// Original bus lanes start at y=0, with their copper backbone at -1. A half
// turn maps tile y to FOLD_Y-y, leaving separate backbones within wire reach.
const FOLD_Y: i32 = -4;

struct Placement<'a> {
    // prefix[x] is the column occupied by original tile x, or the next column if removed.
    prefix: &'a [i32],
    packing: Option<&'a Packing>,
    seam_columns: [Option<i32>; 2],
    cut: i32,
    folded: bool,
    turns: BTreeMap<i32, i32>,
    width: i32,
    height: i32,
}
impl Placement<'_> {
    fn x(&self, x: i32) -> i32 {
        self.prefix[x.clamp(0, self.prefix.len() as i32 - 1) as usize]
            + self
                .seam_columns
                .iter()
                .flatten()
                .filter(|&&col| col < x)
                .count() as i32
    }
    fn tile(&self, (x, y): Tile) -> Tile {
        if let Some(pack) = self.packing {
            return (pack.x(x, y), y);
        }
        if self.folded && x >= self.cut {
            (2 * self.x(self.cut) - 1 - self.x(x), FOLD_Y - y)
        } else {
            (self.x(x), y)
        }
    }
    fn path(&self, x0: i32, x1: i32, y: i32) -> Vec<Tile> {
        let mut p = vec![self.tile((x0, y))];
        if self.folded
            && x0 < self.cut
            && x1 >= self.cut
            && let Some(&tx) = self.turns.get(&y)
        {
            p.extend([(tx, y), (tx, FOLD_Y - y)]);
        }
        p.push(self.tile((x1, y)));
        p
    }
}

fn candidate<'a>(
    sheet: &'a Sheet,
    r: &LayoutReport,
    opt: &LayoutOptions,
    cut: Option<i32>,
) -> Option<Placement<'a>> {
    let width = sheet.prefix.len() as i32 - 1;
    let fold = cut.is_some();
    let cut = cut.unwrap_or(width);
    if fold && !(1..width).contains(&cut) {
        return None;
    }
    let mut seam_columns = [None; 2];
    let lanes = if fold {
        for (i, col) in [cut - 1, cut].into_iter().enumerate() {
            if sheet.prefix[col as usize] == sheet.prefix[col as usize + 1] {
                seam_columns[i] = Some(col);
            }
        }
        sheet.crossing(cut, r, opt)?
    } else {
        Vec::new()
    };
    let k = sheet.prefix[cut as usize] + i32::from(seam_columns[0].is_some());
    let mut turns = BTreeMap::new();
    let mut tx = k;
    let mut prev_pipe = false;
    for (y, e) in lanes {
        if prev_pipe && e.name == "pipe" {
            tx += 1;
        }
        turns.insert(y, tx);
        prev_pipe = e.name == "pipe";
        tx += 1;
    }
    let w = sheet.prefix[width as usize] + seam_columns.iter().flatten().count() as i32;
    let width = if fold { k.max(w - k) + tx - k } else { w };
    let height = if fold {
        sheet.left_height[cut as usize] + sheet.right_height[cut as usize] - FOLD_Y + 1
    } else {
        r.bounding_box.3 - r.bounding_box.1 + 1
    };
    Some(Placement {
        prefix: &sheet.prefix,
        packing: None,
        seam_columns,
        folded: fold,
        cut,
        turns,
        width,
        height,
    })
}

fn place(
    before: &Blueprint,
    r: &LayoutReport,
    sheet: &Sheet,
    p: &Placement,
    opt: &LayoutOptions,
    mut next_id: u32,
) -> (Blueprint, LayoutReport) {
    let mut bp = Blueprint {
        item: before.item.clone(),
        label: before.label.clone(),
        description: before.description.clone(),
        icons: before.icons.clone(),
        entities: Vec::with_capacity(before.entities.len()),
        wires: Vec::new(),
        version: before.version,
    };
    let mut occ = HashSet::new();
    let mut poles = Vec::new();
    for e in &before.entities {
        let (x, y, w, h) = sheet.geom.rect(e);
        let folded = p.folded && x >= p.cut;
        let (mut tx, mut ty) = p.tile((x, y));
        if folded {
            tx -= w - 1;
            ty -= h - 1;
        }
        if e.name == opt.pole_name {
            poles.push((e, tx, ty));
            continue;
        }
        if p.tile((x, y)).0 == p.tile((x + 1, y)).0 && !(p.folded && x + 1 == p.cut) {
            continue;
        }
        let mut e = e.clone();
        e.position = Position {
            x: tx as f64 + w as f64 / 2.0,
            y: ty as f64 + h as f64 / 2.0,
        };
        if folded
            && (e.direction.is_some()
                || e.recipe.is_some()
                || !matches!(e.name.as_str(), "pipe" | "beacon" | "steel-chest"))
        {
            e.direction = Some(dir(&e).opposite().as_u8());
        }
        for cx in tx..tx + w {
            for cy in ty..ty + h {
                occ.insert((cx, cy));
            }
        }
        bp.entities.push(e);
    }
    let k = p.x(p.cut);
    for (&y, &tx) in &p.turns {
        let e = sheet.tiles[&(p.cut - 1, y)];
        let mut route = Vec::new();
        for x in k..tx {
            route.push(((x, y), Direction::East));
        }
        for cy in (FOLD_Y - y + 1..=y).rev() {
            route.push(((tx, cy), Direction::North));
        }
        for x in (k..=tx).rev() {
            route.push(((x, FOLD_Y - y), Direction::West));
        }
        if dir(e) == Direction::West && e.name != "pipe" {
            route.reverse();
            // From the rotated westbound row back into the first westbound row.
            for i in 0..route.len() {
                route[i].1 = if i + 1 == route.len() {
                    Direction::West
                } else {
                    let ((x, y), (nx, ny)) = (route[i].0, route[i + 1].0);
                    if ny > y {
                        Direction::South
                    } else if nx > x {
                        Direction::East
                    } else {
                        Direction::West
                    }
                };
            }
        }
        for ((x, y), d) in route {
            let mut t = e.clone();
            t.entity_number = next_id;
            next_id += 1;
            t.position = Position {
                x: x as f64 + 0.5,
                y: y as f64 + 0.5,
            };
            if t.name != "pipe" {
                t.direction = Some(d.as_u8());
            }
            occ.insert((x, y));
            bp.entities.push(t);
        }
    }
    let mut placed = Vec::new();
    let mut pole_positions = HashSet::new();
    let (pw, ph) = crate::layout::pole_footprint(&opt.pole_name);
    let rect_free = |occ: &HashSet<(i32, i32)>, px: i32, py: i32| {
        (0..pw).all(|dx| (0..ph).all(|dy| !occ.contains(&(px + dx, py + dy))))
    };
    let mark_rect = |occ: &mut HashSet<(i32, i32)>, px: i32, py: i32| {
        for dx in 0..pw {
            for dy in 0..ph {
                occ.insert((px + dx, py + dy));
            }
        }
    };
    for (e, x, y) in poles {
        if pole_positions.contains(&(x, y)) {
            continue;
        }
        let pos = [
            (0, 0),
            (-1, 0),
            (1, 0),
            (0, 1),
            (0, -1),
            (-1, 1),
            (1, 1),
            (-1, -1),
            (1, -1),
            (-2, 0),
            (2, 0),
            (0, 2),
            (0, -2),
        ]
        .into_iter()
        .map(|(dx, dy)| (x + dx, y + dy))
        .find(|&(tx, ty)| rect_free(&occ, tx, ty));
        if let Some((tx, ty)) = pos {
            mark_rect(&mut occ, tx, ty);
            pole_positions.insert((tx, ty));
            placed.push((e.entity_number, tx, ty));
            let mut t = e.clone();
            t.position = Position {
                x: tx as f64 + pw as f64 / 2.0,
                y: ty as f64 + ph as f64 / 2.0,
            };
            bp.entities.push(t);
        }
    }
    // Ensure every electric consumer remains covered after fold pole nudging (critical for 2x2 substations!).
    {
        let r = if pw == 1 {
            opt.pole_supply_radius as f64 + 0.5
        } else {
            opt.pole_supply_radius as f64
        };
        let is_electric = |name: &str| {
            name.starts_with("assembling-machine")
                || name == "electric-furnace"
                || name == "chemical-plant"
                || name == "oil-refinery"
                || name == "foundry"
                || name == "electromagnetic-plant"
                || name == "cryogenic-plant"
                || name == "centrifuge"
                || name == "recycler"
                || name == "beacon"
                || name == "pump"
                || name.ends_with("inserter")
        };
        let consumers: Vec<(i32, i32, i32, i32)> = bp
            .entities
            .iter()
            .filter(|e| is_electric(&e.name))
            .map(|e| {
                let sz = crate::verify::entity_size(e);
                crate::verify::top_left(e, sz)
            })
            .collect();
        let mut next_cov_id = bp.entities.iter().map(|e| e.entity_number).max().unwrap_or(0) + 1;
        for (tx, ty, w, h) in consumers {
            let (ex0, ey0, ex1, ey1) = (tx as f64, ty as f64, (tx + w) as f64, (ty + h) as f64);
            let covered = placed.iter().any(|&(_, px, py)| {
                let pcx = px as f64 + pw as f64 / 2.0;
                let pcy = py as f64 + ph as f64 / 2.0;
                (pcx - r) < ex1 && (pcx + r) > ex0 && (pcy - r) < ey1 && (pcy + r) > ey0
            });
            if covered {
                continue;
            }
            let cx = tx + w / 2;
            let cy = ty + h / 2;
            let max_rad = opt.pole_supply_radius + w.max(h) + 2;
            'find_cov: for rad in 1..=max_rad {
                for dy in -rad..=rad {
                    for dx in -rad..=rad {
                        if dx.abs().max(dy.abs()) != rad {
                            continue;
                        }
                        let px = cx + dx;
                        let py = cy + dy;
                        let pcx = px as f64 + pw as f64 / 2.0;
                        let pcy = py as f64 + ph as f64 / 2.0;
                        if (pcx - r) < ex1
                            && (pcx + r) > ex0
                            && (pcy - r) < ey1
                            && (pcy + r) > ey0
                            && rect_free(&occ, px, py)
                        {
                            mark_rect(&mut occ, px, py);
                            pole_positions.insert((px, py));
                            if let Some(mut pole_ent) = bp.entities.iter().find(|e| e.name == opt.pole_name).cloned() {
                                let id = next_cov_id;
                                next_cov_id += 1;
                                pole_ent.entity_number = id;
                                pole_ent.position = Position { x: pcx, y: pcy };
                                placed.push((id, px, py));
                                bp.entities.push(pole_ent);
                            }
                            break 'find_cov;
                        }
                    }
                }
            }
        }
    }
    {
        let reach = opt.pole_wire_reach;
        let reach_sq = reach * reach + 1e-6;
        let mut next_id = bp.entities.iter().map(|e| e.entity_number).max().unwrap_or(0) + 1;
        for _ in 0..64 {
            let n = placed.len();
            if n <= 1 { break; }
            let mut parent: Vec<usize> = (0..n).collect();
            let find = |p: &mut [usize], mut x: usize| {
                while p[x] != x { p[x] = p[p[x]]; x = p[x]; }
                x
            };
            for i in 0..n {
                for j in (i + 1)..n {
                    let dx = (placed[i].1 - placed[j].1) as f64;
                    let dy = (placed[i].2 - placed[j].2) as f64;
                    if dx * dx + dy * dy <= reach_sq {
                        let ri = find(&mut parent, i);
                        let rj = find(&mut parent, j);
                        if ri != rj { parent[ri] = rj; }
                    }
                }
            }
            let mut best: Option<(f64, (i32, i32), (i32, i32))> = None;
            for i in 0..n {
                let ri = find(&mut parent, i);
                for j in (i + 1)..n {
                    if ri != find(&mut parent, j) {
                        let dx = (placed[i].1 - placed[j].1) as f64;
                        let dy = (placed[i].2 - placed[j].2) as f64;
                        let d2 = dx * dx + dy * dy;
                        if best.is_none_or(|(bd, _, _)| d2 < bd) {
                            best = Some((d2, (placed[i].1, placed[i].2), (placed[j].1, placed[j].2)));
                        }
                    }
                }
            }
            let Some((d2, a, b)) = best else { break; };
            let dist = d2.sqrt();
            let step = (reach - 1.0).max(2.0).min(dist * 0.5);
            let tx = a.0 + (((b.0 - a.0) as f64) * (step / dist)).round() as i32;
            let ty = a.1 + (((b.1 - a.1) as f64) * (step / dist)).round() as i32;
            let mut did = false;
            's: for rad in 0..=4i32 {
                for dy in -rad..=rad {
                    for dx in -rad..=rad {
                        if dx.abs().max(dy.abs()) != rad { continue; }
                        let px = tx + dx;
                        let py = ty + dy;
                        let da2 = ((px - a.0) as f64).powi(2) + ((py - a.1) as f64).powi(2);
                        let db2 = ((px - b.0) as f64).powi(2) + ((py - b.1) as f64).powi(2);
                        if da2 <= reach_sq && db2 < d2 - 1.0 && rect_free(&occ, px, py) {
                            mark_rect(&mut occ, px, py);
                            placed.push((next_id, px, py));
                            if let Some(mut pole_ent) = bp.entities.iter().find(|e| e.name == opt.pole_name).cloned() {
                                pole_ent.entity_number = next_id;
                                pole_ent.position = Position {
                                    x: px as f64 + pw as f64 / 2.0,
                                    y: py as f64 + ph as f64 / 2.0,
                                };
                                bp.entities.push(pole_ent);
                            }
                            next_id += 1;
                            did = true;
                            break 's;
                        }
                    }
                }
            }
            if !did { break; }
        }
    }
    bp.wires = crate::layout::build_pole_mst_wires(&placed, opt.pole_wire_reach);
    let mut report = r.clone();
    report.total_entities = bp.entities.len();
    report.total_poles = placed.len();
    report.total_wires = bp.wires.len();
    report.bounding_box = occ.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(a, b, c, d), &(x, y)| (a.min(x), b.min(y), c.max(x), d.max(y)),
    );
    for b in &mut report.branch_layouts {
        b.rotated = p.folded && b.x_start >= p.cut;
        let a = p.tile((b.x_start, 0)).0;
        let z = p.tile((b.x_end, 0)).0;
        b.x_start = a.min(z);
        b.x_end = a.max(z);
    }
    for l in &mut report.bus_item_lanes {
        l.path = p.path(l.x_start, l.x_end, l.y);
        (l.x_start, l.y) = l.path[0];
        l.x_end = l.path.last().unwrap().0;
    }
    for l in &mut report.bus_fluid_lanes {
        l.path = p.path(l.x_start, l.x_end, l.y);
        (l.x_start, l.y) = l.path[0];
        l.x_end = l.path.last().unwrap().0;
    }
    (bp, report)
}

pub(crate) fn optimize(
    bp: Blueprint,
    r: LayoutReport,
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    opt: &LayoutOptions,
) -> (Blueprint, LayoutReport) {
    let old = r.bounding_box;
    if r.branch_layouts.is_empty() || old.0 != 0 {
        return (bp, r);
    }
    // Contractions remove entities. Allocate fold connectors above every original ID
    // so the topology comparison never mistakes a new connector for a removed belt.
    let next_id = bp
        .entities
        .iter()
        .map(|e| e.entity_number)
        .max()
        .unwrap_or(0)
        + 1;
    let sheet = Sheet::new(&bp, &r, plan, opt, ports);
    let packing = Packing::new(&sheet, &r, opt, ports);
    let mut bend = candidate(&sheet, &r, opt, None).unwrap();
    bend.packing = Some(&packing);
    let (local, local_report) = place(&bp, &r, &sheet, &bend, opt, next_id);
    let valid = compare_topology(&bp, &local, plan, ports, opt).is_ok();
    let mut sources = vec![(&bp, &r, sheet)];
    if valid {
        sources.push((
            &local,
            &local_report,
            Sheet::new(&local, &local_report, plan, opt, ports),
        ));
    }
    let width = old.2 - old.0 + 1;
    let mut layouts = Vec::new();
    for (index, (_, report, sheet)) in sources.iter().enumerate() {
        let straight = candidate(sheet, report, opt, None).unwrap();
        let straight_width = straight.width;
        layouts.push((straight, index, straight_width));
        if !opt.keep_bus_straight {
            for pair in report.branch_layouts.windows(2) {
                if let Some(p) = (pair[0].x_end + 1..=pair[1].x_start)
                    .filter_map(|x| candidate(sheet, report, opt, Some(x)))
                    .min_by_key(|p| (i64::from(p.width) * i64::from(p.height), p.width))
                {
                    layouts.push((p, index, straight_width));
                }
            }
        }
    }
    layouts.sort_by_key(|(p, _, _)| (i64::from(p.width) * i64::from(p.height), p.width));
    let mut best_result: Option<(i64, i32, (Blueprint, LayoutReport))> = None;
    for (p, index, straight_width) in layouts {
        let est_area = i64::from(p.width) * i64::from(p.height);
        if let Some((best_area, best_w, _)) = &best_result
            && (est_area, p.width) >= (*best_area, *best_w)
        {
            break;
        }
        let (input, source, sheet) = &sources[index];
        let (compact, mut report) = place(input, source, sheet, &p, opt, next_id);
        let b = report.bounding_box;
        let new_width = b.2 - b.0 + 1;
        let area = i64::from(new_width) * i64::from(b.3 - b.1 + 1);
        let old_area = i64::from(width) * i64::from(old.3 - old.1 + 1);
        if area > old_area || (area == old_area && new_width >= width) {
            continue;
        }
        if let Some((best_area, best_w, _)) = &best_result
            && (area, new_width) >= (*best_area, *best_w)
        {
            continue;
        }
        let Ok(topology) = compare_topology(&bp, &compact, plan, ports, opt) else {
            continue;
        };
        let straight_x = |x: i32| sheet.prefix[x.clamp(0, sheet.prefix.len() as i32 - 1) as usize];
        report.compaction = Some(CompactionReport {
            baseline_bounds: old,
            straight_width,
            straight_branch_widths: source
                .branch_layouts
                .iter()
                .map(|b| straight_x(b.x_end) - straight_x(b.x_start) + 1)
                .collect(),
            folded: p.folded,
            topology,
        });
        best_result = Some((area, new_width, (compact, report)));
    }
    best_result.map_or((bp, r), |(_, _, result)| result)
}
