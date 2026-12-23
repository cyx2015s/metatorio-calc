//! Compare complete placements before spending the belt router's budget.
//! Length is estimated from socket coordinates on the real machine banks.
//! No route, filter, priority, or beacon benefit is assumed here.
use super::*;
use arrange::Slot;
mod contours;
mod packing;
pub(super) use contours::{Packing, Trials, interleave};
mod staggered;
#[cfg(test)]
mod tests;

// Cache both reflections at the socket. This scorer runs for every
// tentative move. Keep full assemblies, inventories and recipes out
// of its inner loop.
#[derive(Clone, Copy)]
struct Socket {
    cell: usize,
    x: [i32; 2],
    y: [i32; 2],
    face: Direction,
}
impl Socket {
    fn new(cell: usize, c: &Cell, p: Pin) -> Self {
        let (x, y) = Pose::default().pin(c, p).p;
        let (u, v) = Pose {
            mirror: true,
            flip: true,
            ..Default::default()
        }
        .pin(c, p)
        .p;
        Self {
            cell,
            x: [x, u],
            y: [y, v],
            face: p.face,
        }
    }
}

struct Objective<'a> {
    g: &'a Graph,
    pins: Vec<Vec<Socket>>,
    fluids: Vec<Vec<usize>>,
    fluid_weight: i64,
    contour: Option<contours::Spacing>,
}

struct Proposal {
    poses: Vec<Pose>,
    size: Point,
    score: i64,
}

impl<'a> Objective<'a> {
    fn new(g: &'a Graph, fluid_weight: i64) -> Self {
        let mut pins = vec![vec![]; g.nets.len()];
        for (i, c) in g.cells.iter().enumerate() {
            for &p in &c.pins {
                pins[p.net].push(Socket::new(i, c, p));
            }
        }
        Self {
            g,
            pins,
            fluids: g.fluid_groups(),
            fluid_weight,
            contour: None,
        }
    }

    // Charge the half-perimeter once per material cut. A branch with ten
    // consumers needs a tree, not 45 independent connections. Charge a
    // further crossing when two sockets face away from one another.
    fn score(&self, poses: &[Pose], (w, h): Point) -> i64 {
        let edge = |l: i32, t: i32, r: i32, b: i32| l.min(t).min(w - 1 - r).min(h - 1 - b);
        // Irregular fields can trade long internal wires for enough
        // room to remove an entire row. Prefer the smaller envelope.
        let weight = match self.contour {
            Some(p) if p.tight => 6,
            Some(_) => 4,
            None => 3,
        };
        let mut cost = weight * i64::from(w) * i64::from(h);
        for (pins, line) in self.pins.iter().zip(&self.g.nets) {
            if pins.is_empty() {
                continue;
            }
            let (mut l, mut t, mut r, mut b) = (w, h, 0, 0);
            let (mut south, mut north) = (-1, h + 1);
            for pin in pins {
                let p = poses[pin.cell];
                let x = p.x + pin.x[p.mirror as usize];
                let y = p.y + pin.y[p.flip as usize];
                // A terminal at the back of a cell can run straight
                // to the rim. Penalise burying it in another aisle.
                if pin.face == South && self.contour.is_some_and(|s| s.tight) {
                    cost += 20 * i64::from(if p.flip { y } else { h - 1 - y });
                }
                l = l.min(x);
                t = t.min(y);
                r = r.max(x);
                b = b.max(y);
                if matches!(pin.face, North | South) {
                    if (pin.face == South) != p.flip {
                        south = south.max(y);
                    } else {
                        north = north.min(y);
                    }
                }
            }
            let mut length = r - l + b - t;
            if line.imports > 0. || line.has_tail() {
                length += edge(l, t, r, b);
            }
            if south >= north {
                length += 20;
            }
            cost += 10 * i64::from(length);
        }
        for group in &self.fluids {
            let (mut l, mut t, mut r, mut b) = (w, h, 0, 0);
            for &i in group {
                let p = poses[i];
                let c = &self.g.cells[i];
                let (x, y) = (p.x + c.size.0 / 2, p.y + c.size.1 / 2);
                l = l.min(x);
                t = t.min(y);
                r = r.max(x);
                b = b.max(y);
            }
            cost += i64::from(r - l + b - t + edge(l, t, r, b)) * self.fluid_weight;
        }
        cost
    }
}

/// Pipe-only banks use no item sockets. Putting them along an outside
/// edge lets tall multi-port groups share pipe turns without fixing the
/// depth of a shelf of much shorter belt consumers.
struct PipeColumn {
    body: Graph,
    indices: Vec<usize>,
    column: Vec<usize>,
    width: i32,
    height: i32,
    room: i32,
}

impl PipeColumn {
    fn split(g: &Graph) -> Option<Self> {
        let (mut column, indices): (Vec<_>, Vec<_>) =
            (0..g.cells.len()).partition(|&i| g.cells[i].wet && g.cells[i].pins.is_empty());
        if column.len() < 2 || indices.len() < 8 {
            return None;
        }
        column.sort_by_key(|&i| -g.cells[i].size.1);
        let height = column.iter().map(|&i| g.cells[i].size.1 + 1).sum::<i32>();
        let width = column.iter().map(|&i| g.cells[i].size.0).max()?;
        let room = column
            .iter()
            .flat_map(|&i| &g.cells[i].a.plan.branches)
            .map(|b| b.fluid_inputs.len() + b.fluid_outputs.len())
            .max()?
            .max(4) as i32;
        let mut body = Graph {
            cells: indices.iter().map(|&i| g.cells[i].clone()).collect(),
            nets: g.nets.clone(),
        };
        body.reindex(&BTreeSet::new());
        Some(Self {
            body,
            indices,
            column,
            width,
            height,
            room,
        })
    }

    fn join(&self, objective: &Objective<'_>, body: &Proposal, west: bool) -> Proposal {
        let g = objective.g;
        let (w, h) = body.size;
        // Leave three tiles above and below for turns. Share the
        // existing margin between the strip and the rest of the field.
        let height = h.max(self.height + 5);
        let extra = 2 * self.room + self.width - 3;
        let mut poses = vec![Pose::default(); g.cells.len()];
        for (&i, &p) in self.indices.iter().zip(&body.poses) {
            poses[i] = Pose {
                x: p.x + if west { extra } else { 0 },
                y: p.y + (height - h) / 2,
                ..p
            };
        }
        let mut y = (height - self.height + 1) / 2;
        for &i in &self.column {
            let (a, b) = g.cells[i].size;
            let x = self.room + (self.width - a) / 2 + if west { 0 } else { w - 3 };
            poses[i] = Pose {
                x,
                y,
                ..Pose::default()
            };
            y += b + 1;
        }
        let size = (w + extra, height);
        let score = objective.score(&poses, size);
        Proposal { poses, size, score }
    }
}

// The nominal shape is approximately square. Include one more and one
// fewer facing pair to account for uneven depths and constrained sites.
fn pairs(g: &Graph) -> impl Iterator<Item = usize> {
    let n = g.cells.len();
    let width = g.cells.iter().map(|c| c.size.0 as f64).sum::<f64>();
    let depth = g.cells.iter().map(|c| c.size.1 as f64).sum::<f64>() / n as f64;
    let rows = 2 * ((width / (depth + 6.)).sqrt() * 0.5).round().max(1.) as usize;
    [rows, rows + 2, rows - 2]
        .into_iter()
        .filter(move |&r| r >= 2 && r * 2 <= n)
}

struct Trial {
    field: Proposal,
    effort: route::Effort,
}

impl Trial {
    fn new(field: Proposal, narrow: bool, congested: bool) -> Self {
        Self {
            field,
            effort: route::Effort {
                rounds: if congested { 90 } else { 58 },
                rise: if narrow { 5 } else { 3 },
                distance_bias: u32::from(!congested),
                ..Default::default()
            },
        }
    }
}

/// Use the same socket and pipe objective for a collector field or
/// just its production side. Each shape gets one bounded refinement,
/// independent of the subsequent routing retries.
pub(super) fn polish(
    g: &Graph,
    shape: arrange::Shape,
    options: &LayoutOptions,
) -> Option<(Vec<Pose>, Point)> {
    if !(1..=g.cells.len()).contains(&shape.rows) || options.search.placement_trials == 0 {
        return None;
    }
    let pins = g.cells.iter().map(|c| c.pins.len()).sum::<usize>();
    let moves = (options.search.placement_trials.min(350) * 20).min(4_000_000 / pins.max(1));
    let objective = Objective::new(g, 18);
    let back = options.pole_size().0.clamp(1, 4) + 1;
    let p = packing::refine(&objective, shape, options.search.seed, back, moves)?;
    Some((p.poses, p.size))
}

// The router pays for pins and their congestion. Limit the extra
// searches on heavily split networks, even with few distinct recipes.
pub(super) const MANY_PINS: usize = 200;
const FULL_OFFSETS: usize = 12;
const CENTERED_OFFSETS: usize = 5;

pub(super) fn search(
    variants: &[(Graph, Strategy)],
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let limits = &parts.options.search;
    if limits.placement_trials == 0 {
        return;
    }
    // Reserve fine-grained moves for the smallest set of bank boxes.
    // The regular shelf search will still compare every partition.
    let Some((g, _)) = variants.iter().min_by_key(|(g, _)| {
        g.cells
            .iter()
            .map(|c| i64::from(c.size.0) * i64::from(c.size.1))
            .sum::<i64>()
    }) else {
        return;
    };
    let pins = g.cells.iter().map(|c| c.pins.len()).sum::<usize>();
    let large = pins >= MANY_PINS;
    // Always route the regular field. On the largest graphs spend the
    // extra staggered attempts on just one partition, favouring fewer
    // sockets after internal contacts and common intakes are removed.
    let serial = direct::serial(g, data, parts);
    let paired = sharing::facing_inputs(serial.as_ref().unwrap_or(g), parts).or(serial);
    let budget = if !large {
        FULL_OFFSETS
    } else if paired.is_some() {
        0
    } else {
        6
    };
    field(g, data, parts, minimum, bound, budget, consider);

    let mut alternative = |r: Result<Candidate>| consider(r.map(Candidate::deferred));
    if let Some(shared) = paired {
        let attempts = if large { 4 } else { FULL_OFFSETS };
        field(
            &shared,
            data,
            parts,
            minimum,
            bound,
            attempts,
            &mut alternative,
        );
    }
    if !large && let Some(shared) = sharing::facing_outputs(g, parts) {
        field(
            &shared,
            data,
            parts,
            minimum,
            bound,
            CENTERED_OFFSETS,
            &mut alternative,
        );
    }
    if let Some(shared) = sharing::sandwich(g, parts.options) {
        field(
            &shared,
            data,
            parts,
            minimum,
            bound,
            if large { 0 } else { CENTERED_OFFSETS },
            consider,
        );
    }
}

// A handful of deep banks can fit beside each other. A search
// restricted to opposing faces misses this shape completely.
fn short_list(objective: &Objective<'_>, pole: i32, seed: u32, budget: usize) -> Vec<Trial> {
    let n = objective.g.cells.len();
    let mut trials = vec![];
    let steps = budget.min(n * n * 24 + 80);
    for rows in [1, 2, 4] {
        if rows > n || rows > 2 && rows * 2 > n {
            continue;
        }
        for (gap, aisle, border) in [(0, 6, 2), (pole, 7, 3), (0, 9, 3), (pole, 9, 4)] {
            let s = arrange::Shape {
                rows,
                gap,
                aisle,
                border,
                power: None,
            };
            if let Some(mut p) = packing::refine(objective, s, seed, 2, steps) {
                if rows == 1 {
                    // There is no facing row to reserve the service aisle.
                    p.size.1 += aisle;
                    p.score = objective.score(&p.poses, p.size);
                }
                trials.push(Trial::new(p, gap < pole, false));
            }
        }
    }
    trials
}

fn field(
    g: &Graph,
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    offset_budget: usize,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let limits = &parts.options.search;
    let n = g.cells.len();
    let pins = g.cells.iter().map(|c| c.pins.len()).sum::<usize>();
    let lower = g
        .cells
        .iter()
        .map(|c| i64::from(c.size.0) * i64::from(c.size.1))
        .sum::<i64>();
    // Even after a shelf offset the rectangular cells cannot overlap.
    if minimum > super::super::super::MAX_FLOOR_MACHINES && lower > bound.get() {
        return;
    }
    let side = g.side_space();
    let small = side.is_none() && (n < 8 || pins < 24);
    if n < 2 || pins < 3 {
        return;
    }
    let pole = parts.options.pole_size().0.clamp(1, 4);
    let span = 2 * parts.options.supply_distance().floor() as i32 - pole - 1;
    let shape = |rows, gap, aisle, border| arrange::Shape {
        rows,
        gap,
        aisle,
        border,
        power: (gap < pole).then_some((pole, span)),
    };
    // A move reflows a tentative field but never runs a router.
    // Bound the number of socket evaluations on heavily split graphs.
    let steps = limits.placement_trials.min(1000) * 50;
    let budget = steps.min(12_000_000 / pins);
    let wet = g.cells.iter().filter(|c| c.wet).count();
    let fluid_weight = if 5 * wet >= 2 * n { 25 } else { 12 };
    let objective = Objective::new(g, fluid_weight);
    let mut trials = if small {
        short_list(&objective, pole, limits.seed, budget)
    } else {
        Vec::new()
    };
    let mut columns = Vec::new();
    let large = pins >= MANY_PINS;
    let border = pole + 2;
    let seed = limits.seed;
    if !small && let Some(strip) = PipeColumn::split(g) {
        let body = Objective::new(&strip.body, fluid_weight);
        for rows in pairs(&strip.body) {
            let s = shape(rows, pole, if large { 10 } else { 7 }, border);
            if let Some(p) = packing::refine(&body, s, seed, 3, budget) {
                for west in [true, false] {
                    columns.push(Trial::new(strip.join(&objective, &p, west), true, false));
                }
            }
        }
    }
    // Trade pockets for poles against space in front of the sockets.
    // Densely connected banks need more room for junctions.
    let shapes = if let Some(d) = side {
        [
            (d, d + 1, d - 1, d),
            (d + 3, d + 3, d, d + 3),
            (d + 5, d + 6, d + 3, d + 4),
        ]
    } else if large && wet > 0 && 3 * wet < n {
        // A sparse set of long columns leaves isolated pipe sockets
        // behind ordinary banks. Give each a turn and a second tile
        // for the underground mouth before searching belt paths.
        [(2, 10, 4, 3), (3, 11, 4, 3), (3, 13, 5, 4)]
    } else if large {
        [
            (pole, 9, border, 2),
            (pole - 1, 10, border, 2),
            (pole, 10, border, 3),
        ]
    } else {
        [
            (pole - 1, 7, border, 2),
            (pole, 7, border, 2),
            (0, 8, border - 1, 2),
        ]
    };
    for rows in pairs(g).filter(|_| !small) {
        for (gap, aisle, edge, back) in shapes {
            for offset in 0..=1 {
                let s = shape(rows, gap, aisle, edge);
                if let Some(p) =
                    packing::refine(&objective, s, seed.wrapping_add(offset), back, budget)
                {
                    let congested = large && gap >= pole && (offset == 1 || back > 2);
                    trials.push(Trial::new(p, gap < pole, congested));
                }
            }
        }
    }

    let junctions = connect::Routing {
        perimeter: true,
        straight: true,
        ..Default::default()
    };
    // An occupied bounding box is a safe floor for this placement.
    // The four edges of the routing board are not mandatory terminals.
    let rank = |trial: &Trial| {
        let (w, h) = trial.field.size;
        let outside = limits.max_width.is_some_and(|v| w > v as i32)
            || limits.max_height.is_some_and(|v| h > v as i32);
        (outside, trial.field.score)
    };
    // Short centre-to-centre pipe spans can hide an inaccessible tap.
    // Reserve a few attempts for exposed pipe-column layouts first.
    trials.sort_by_key(rank);
    columns.sort_by_key(rank);
    let offsets = if offset_budget > 0 && side.is_none() && n >= 7 {
        staggered::plans(
            &objective,
            &trials,
            &columns,
            wet,
            large,
            rank,
            offset_budget.min(limits.placement_trials),
        )
    } else {
        Vec::new()
    };
    let mut remaining = columns.len().min(4)
        + if side.is_some() {
            12
        } else if large || small {
            8
        } else {
            6
        };
    for Trial { field, effort } in columns.into_iter().take(4).chain(trials) {
        if remaining == 0 {
            break;
        }
        if g.occupied_area(&field.poses, None) > bound.get() {
            continue;
        }
        remaining -= 1;
        consider(proposal(
            g,
            data,
            parts,
            minimum,
            field.poses,
            field.size,
            effort,
            Routing {
                junctions,
                area_limit: Some(bound.get()),
                ..Default::default()
            },
            &mut vec![],
        ));
    }

    for offset in offsets {
        if g.occupied_area(&offset.trial.field.poses, None) > bound.get() {
            continue;
        }
        // Use the same certification, pipe, pole and route checks as
        // the aligned shelves, including the user's physical limits.
        let routing = Routing {
            junctions,
            area_limit: Some(bound.get()),
            ..Default::default()
        };
        let candidate = offset.route(g, data, parts, minimum, routing);
        consider(candidate.map(Candidate::deferred));
    }
}
