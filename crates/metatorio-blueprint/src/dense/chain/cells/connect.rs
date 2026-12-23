//! Expand graph junctions only after cells have positions. A split at
//! an actual pickup is preferred over an independent junction. A paired
//! outlet can be joined locally or at the outside edge.
use super::*;

pub(super) mod blend;
mod exports;
mod parallel;

/// Keep junctions away from the first bend of a pin. A short inline
/// fork can claim its own approach, or use an independent side branch.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Approach {
    #[default]
    Open,
    Inline,
    /// Reserve just the first turn on a tightly packed aisle.
    Adjacent,
    Separate,
}

/// Choosing the nearest edge for I/O is independent of co-product
/// collection, internal priority and feedback routing.
#[derive(Default, Clone, Copy)]
pub(super) struct Routing {
    pub collectors: bool,
    pub perimeter: bool,
    pub circulate: bool,
    pub feedback: feedback::Scope,
    pub clearance: i32,
    pub straight: bool,
    pub all_ports: bool,
    pub approach: Approach,
}

struct Space {
    routing: Routing,
    scars: Vec<Point>,
    shape: Point,
    taken: Vec<bool>,
    keep: Vec<Point>,
    // A shared or occupied tile may not be reclaimed by either end.
    inlet: BTreeMap<Point, Option<Point>>,
}
impl Space {
    // A pin on a machine stays fixed. Move the nearby junction or
    // border terminal instead, charging the closest end of a splitter.
    fn penalty(&self, a: Point, b: Point, weight: i32) -> i32 {
        let radius = if self.routing.approach == Approach::Adjacent {
            6
        } else {
            5
        };
        self.scars
            .iter()
            .map(|&t| weight * (radius - dist(a, t).min(dist(b, t))).max(0))
            .sum()
    }

    fn free(&self, (x, y): Point) -> bool {
        x >= 0
            && x < self.shape.0
            && y >= 0
            && y < self.shape.1
            && !self.taken[(y * self.shape.0 + x) as usize]
    }
    // Reserve landing tiles for a bend or tunnel mouth. Only a new
    // junction is excluded. The belt router can still use these tiles.
    fn approach(&mut self, end: End, sign: i32) -> Result<()> {
        // On an ordinary bank a single landing suffices. Collector
        // loops can need a second tile for their approach or exchange.
        for step in 1..=1 + i32::from(self.routing.approach != Approach::Adjacent) {
            let q = advance(end.p, end.dir, sign * step);
            if self.free(q) {
                self.mark(q)?;
                if sign < 0
                    && matches!(self.routing.approach, Approach::Inline | Approach::Adjacent)
                {
                    self.inlet.insert(q, Some(end.p));
                }
            } else if let Some(owner) = self.inlet.get_mut(&q) {
                *owner = None;
            }
        }
        Ok(())
    }
    fn release_inlet(&mut self, end: End) {
        for step in 1..=2 {
            let q = advance(end.p, end.dir, -step);
            if self.inlet.get(&q) == Some(&Some(end.p)) {
                self.taken[(q.1 * self.shape.0 + q.0) as usize] = false;
                self.inlet.remove(&q);
            }
        }
    }
    fn mark(&mut self, p: Point) -> Result<()> {
        if !self.free(p) {
            return Err(format!("带端 {p:?} 已被占用"));
        }
        self.taken[(p.1 * self.shape.0 + p.0) as usize] = true;
        Ok(())
    }
    fn rim(&mut self, p: Point) {
        if self.free(p) {
            self.taken[(p.1 * self.shape.0 + p.0) as usize] = true;
            self.keep.push(p);
        }
    }
}

fn center(ps: &[End]) -> Point {
    let n = ps.len().max(1) as i32;
    (
        ps.iter().map(|p| p.p.0).sum::<i32>() / n,
        ps.iter().map(|p| p.p.1).sum::<i32>() / n,
    )
}

// Emergency sinks for unplanned bursts. Neither a factory outlet nor
// a share of the nominal flow. Use the solved machine and a real
// two-furnace loop so the transient stock cannot accumulate forever.
fn dispose(
    a: &mut Assembly,
    links: &mut Links,
    s: &BeltSpec,
    space: &mut Space,
    parts: &Parts<'_>,
    b: &BranchSpec,
    k: &str,
    target: Point,
) -> Result<End> {
    let ports = parts.ports;
    let (w, h) = b.footprint;
    let arm = ports.cleanup_arm(1).ok_or("缺少回流机械臂")?;
    let bin = ports.buffer(16).ok_or("缺少中转箱")?;
    if h != 2
        || ports.direct_drop_tile(&b.machine, (w as f64 * 0.5, 1.), East) != Some((w, 0))
        || ports.direct_drop_tile(&b.machine, (1. + w as f64 * 0.5, 3.), West) != Some((0, 3))
    {
        return Err(format!("{} 不支持换向中转", b.machine));
    }
    let width = w + 1;
    let mut best = None;
    for y in 4..space.shape.1 - 5 {
        for x in 4..space.shape.0 - width - 2 {
            let cost = dist((x - 1, y - 2), target);
            if best.is_some_and(|(v, _, _)| v <= cost) {
                continue;
            }
            if (x - 3..x + width + 1).all(|tx| (y - 3..y + 5).all(|ty| space.free((tx, ty)))) {
                best = Some((cost, x, y));
            }
        }
    }
    let (_, x, y) = best.ok_or("回流端没有位置")?;
    for tx in x - 2..=x + width {
        for ty in y - 2..y + 4 {
            space.mark((tx, ty))?;
        }
    }
    space.keep.push((x + width, y - 2));
    run(&mut a.grid, s, (x, y - 2), x + width - 1, East)?;
    let start = a.machines.len();
    machine(a, b, parts, x, y, East)?;
    machine(a, b, parts, x + 1, y + 2, West)?;
    let mut bins = [0; 2];
    let mut hands = [0; 2];
    for (j, (tx, ty, dir)) in [(x + w, y, North), (x, y + 3, South)]
        .into_iter()
        .enumerate()
    {
        bins[j] = a
            .grid
            .place_rect(bin, tx, ty, 1, 1, None, |_| {})
            .map_err(|e| e.to_string())?;
        hands[j] = a
            .grid
            .place_rect(arm, tx, ty - dir.delta().1, 1, 1, Some(dir), |_| {})
            .map_err(|e| e.to_string())?;
    }
    let feed = a
        .grid
        .place_rect(arm, x + w, y - 1, 1, 1, Some(North), |e| {
            e.control_behavior = Some(crate::layout::sorting::stock_limit(32))
        })
        .map_err(|e| e.to_string())?;
    for chest in bins {
        links.wires.push([feed, 1, chest, 1]);
    }
    a.report.recovery_loops.push(crate::layout::RecoveryLoop {
        item: k.into(),
        feed,
        bins,
        hands,
        units: [a.machines[start].0, a.machines[start + 1].0],
    });
    Ok(End {
        p: (x - 1, y - 2),
        dir: East,
    })
}

// A multi-face field may export far more co-products than the final
// demand. Terminate each net on the closest available edge. A paired
// export owns the two orthogonal side loads leading to its last tile.
fn perimeter(
    g: &Graph,
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    src: &mut [Vec<End>],
    dst: &mut [Vec<(End, usize)>],
    links: &mut Links,
    parts: &Parts<'_>,
) -> Result<BTreeSet<usize>> {
    let folded = exports::fold(g, a, s, space, src, parts.speed)?;
    let (width, height) = space.shape;
    let edge = |space: &Space, c: Point, r: i32, secondary: Option<Point>| {
        let mut best = None;
        for (side, len) in [
            (East, height),
            (North, width),
            (South, width),
            (West, height),
        ] {
            let normal = if matches!(side, East | West) {
                South
            } else {
                East
            };
            for u in 3..len - 3 {
                let p = match side {
                    East => (width - 1, u),
                    West => (0, u),
                    South => (u, height - 1),
                    North => (u, 0),
                };
                if !(-r..=r)
                    .all(|j| (0..4).all(|k| space.free(advance(advance(p, normal, j), side, -k))))
                {
                    continue;
                }
                // Measure at the interior landing, not outside the
                // board. A paired outlet needs two turns side by side.
                let landing = advance(p, side, -2);
                let cost = dist(c, p)
                    + dist(secondary.unwrap_or(c), p)
                    + space.penalty(landing, landing, 6);
                if best.is_none_or(|(v, _, _, _)| cost < v) {
                    best = Some((cost, p, side, normal));
                }
            }
        }
        best.ok_or_else(|| "分拣缺少物料边界".to_owned())
    };
    for (k, n) in g.nets.iter().enumerate() {
        if n.imports > 0. {
            let c = center(&dst[k].iter().map(|a| a.0).collect::<Vec<_>>());
            let (_, p, side, _) = edge(space, c, 0, None)?;
            let next = advance(p, side, -1);
            space.mark(p)?;
            space.mark(next)?;
            let d = side.opposite();
            belt(&mut a.grid, s, p.0, p.1, d)?;
            a.connector(&n.item, n.imports, false, p, d);
            src[k].push(End { p: next, dir: d });
        }
        if let Some(index) = n.standby {
            let model = g
                .cells
                .iter()
                .flat_map(|cell| cell.sources.iter().zip(&cell.a.plan.branches))
                .find_map(|(&source, b)| {
                    (source == index || b.furnace_modes.iter().any(|m| m.source == index))
                        .then_some(b)
                })
                .ok_or("回流缺少已校验的生产机器")?;
            let c = center(&dst[k].iter().map(|v| v.0).collect::<Vec<_>>());
            let end = dispose(a, links, s, space, parts, model, &n.item, c)?;
            dst[k].push((end, usize::MAX));
            continue;
        }
        let Some(mut amount) = n.exports else {
            continue;
        };
        if n.pair.is_some_and(|j| j < k) {
            continue;
        }
        if folded.contains(&k) {
            continue;
        }
        let pair = n.pair.filter(|j| !folded.contains(j));
        if let Some(j) = n.pair
            && pair.is_none()
        {
            amount += g.nets[j].exports.ok_or("缺少另一侧产物")?;
        }
        let c = center(&src[k]);
        let (_, p, d, normal) = edge(
            space,
            c,
            i32::from(pair.is_some()),
            pair.map(|j| center(&src[j])),
        )?;
        let joint = advance(p, d, -1);
        space.mark(p)?;
        space.mark(joint)?;
        belt(&mut a.grid, s, p.0, p.1, d)?;
        if let Some(j) = pair {
            let c2 = center(&src[j]);
            let mut ns = [k, j];
            let pa = advance(joint, normal, -1);
            let pb = advance(joint, normal, 1);
            if dist(pa, c) + dist(pb, c2) > dist(pb, c) + dist(pa, c2) {
                ns.reverse();
            }
            amount += g.nets[j].exports.ok_or("缺少另一侧产物")?;
            belt(&mut a.grid, s, joint.0, joint.1, d)?;
            for (index, q, side) in [(ns[0], pa, normal), (ns[1], pb, normal.opposite())] {
                let last = advance(q, d, -1);
                space.mark(q)?;
                space.mark(last)?;
                belt(&mut a.grid, s, q.0, q.1, side)?;
                dst[index].push((End { p: last, dir: d }, usize::MAX));
            }
        } else {
            dst[k].push((End { p: joint, dir: d }, usize::MAX));
        }
        a.connector(&n.item, amount, true, p, d);
    }
    Ok(folded)
}

fn terminals(
    g: &Graph,
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    src: &mut [Vec<End>],
    dst: &mut [Vec<(End, usize)>],
) -> Result<()> {
    let (width, height) = space.shape;
    for (k, n) in g.nets.iter().enumerate() {
        if n.imports > 0. {
            let goal = center(&dst[k].iter().map(|p| p.0).collect::<Vec<_>>());
            let x = (3..width - 3)
                .filter(|&x| (0..3).all(|y| space.free((x, y))))
                .min_by_key(|x| (x - goal.0).abs())
                .ok_or("原料缺少边界端口")?;
            space.mark((x, 0))?;
            space.mark((x, 1))?;
            belt(&mut a.grid, s, x, 0, South)?;
            a.connector(&n.item, n.imports, false, (x, 0), South);
            src[k].push(End {
                p: (x, 1),
                dir: South,
            });
        }
        let Some(mut amount) = n.exports else {
            continue;
        };
        if n.pair.is_some_and(|j| j < k) {
            continue;
        }
        let goal = center(&src[k]).1;
        let radius = i32::from(n.pair.is_some());
        let y = (2..height - 2)
            .filter(|&y| {
                (y - radius..=y + radius).all(|t| (width - 4..width).all(|x| space.free((x, t))))
            })
            .min_by_key(|y| (y - goal).abs())
            .ok_or("成品缺少边界端口")?;
        let end = width - 2;
        space.mark((end + 1, y))?;
        belt(&mut a.grid, s, end + 1, y, East)?;
        space.mark((end, y))?;
        if let Some(j) = n.pair {
            amount += g.nets[j].exports.ok_or("缺少另一侧产物")?;
            belt(&mut a.grid, s, end, y, East)?;
            let (top, bottom) = if center(&src[k]).1 <= center(&src[j]).1 {
                (k, j)
            } else {
                (j, k)
            };
            for (idx, row, dir) in [(top, y - 1, South), (bottom, y + 1, North)] {
                space.mark((end, row))?;
                belt(&mut a.grid, s, end, row, dir)?;
                space.mark((end - 1, row))?;
                dst[idx].push((
                    End {
                        p: (end - 1, row),
                        dir: East,
                    },
                    usize::MAX,
                ));
            }
        } else {
            dst[k].push((
                End {
                    p: (end, y),
                    dir: East,
                },
                usize::MAX,
            ));
        }
        a.connector(&n.item, amount, true, (end + 1, y), East);
    }
    Ok(())
}

fn advance((x, y): Point, dir: Direction, n: i32) -> Point {
    let (dx, dy) = dir.delta();
    (x + dx * n, y + dy * n)
}

// Use a corner at the actual pickup. Its belt sensor can pace the tap
// independently of the direction the next leg will eventually take.
fn tap(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    k: &str,
    id: usize,
    [head, p, next]: [End; 3],
) -> Result<Option<(End, End, crate::layout::quota::Tap)>> {
    if id == usize::MAX || !matches!(p.dir, North | South) {
        return Ok(None);
    }
    let (x, y) = p.p;
    let dy = -p.dir.delta().1;
    // The inline outlet leads towards the next customer. Mirror the
    // splitter and the metered corner together if that side is blocked.
    let sign = if head.p.0 > next.p.0 { -1 } else { 1 };
    for dx in [sign, -sign] {
        let d = if dx > 0 { East } else { West };
        for h in 0..=3 {
            let v = y + dy * h;
            if h > 0 && !space.free((x, v)) {
                break;
            }
            let z = v + dy;
            let used = [(x - dx, v), (x - dx, z), (x - 2 * dx, z), (x, z)];
            if !used.iter().all(|&p| space.free(p))
                || !space.free((x + dx, z))
                || !space.free((x - 3 * dx, z))
            {
                continue;
            }
            if !space.free((x - 2 * dx, v)) {
                continue;
            }
            space.mark((x + dx, z))?;
            space.mark((x - 3 * dx, z))?;
            for p in used {
                space.mark(p)?;
            }
            for t in 0..=h {
                if t != 0 {
                    space.mark((x, y + t * dy))?;
                }
                belt(&mut a.grid, s, x, y + t * dy, p.dir)?;
            }
            let split = a
                .grid
                .place_rect(&s.splitter_name, x - dx, z.min(v), 1, 2, Some(d), |_| {})
                .map_err(|e| e.to_string())?;
            let gate = crate::layout::quota::Tap {
                branch: id,
                item: k.to_owned(),
                x,
                y: v,
                splitter: split,
                detached: false,
            };
            return Ok(Some((
                End {
                    p: (x - 2 * dx, z),
                    dir: d,
                },
                End { p: (x, z), dir: d },
                gate,
            )));
        }
    }
    Ok(None)
}

fn junction_distance(start: End, end: End, directed: bool) -> i32 {
    if !directed {
        return dist(start.p, end.p);
    }
    dist(advance(start.p, start.dir, 1), advance(end.p, end.dir, -1)) + 2
}

/// In a closed material network, combining a split and a merge can
/// give *both* sources access to the final relief consumer. An overflow
/// link by itself cannot carry an excess in the opposite direction.
#[derive(Clone, Copy)]
enum Junction {
    Split,
    Merge,
    Exchange(End),
}

fn junction(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    points: [End; 3],
    kind: Junction,
) -> Result<[End; 4]> {
    let merge = matches!(kind, Junction::Merge);
    let other = match kind {
        Junction::Exchange(e) => Some(e),
        _ => None,
    };
    // The first two ends form the main path. The third is the extra
    // inlet for a merge or the second outlet for a fork.
    let directed = space.routing.collectors;
    let room = space.routing.clearance;
    let straight = space.routing.straight;
    let (cx, cy) = points[2].p;
    let mut best = None;
    let mut cost = i32::MAX;
    for r in 1..=24i32 {
        for dx in -r..=r {
            let dy = r - dx.abs();
            for sign in [-1, 1] {
                let p = (cx + dx, cy + dy * sign);
                if !space.free(p) {
                    continue;
                }
                for dir in [East, West, North, South] {
                    let normal = if matches!(dir, East | West) {
                        South
                    } else {
                        East
                    };
                    for side in [-1, 1] {
                        let q = advance(p, normal, side);
                        let sign = if merge { -1 } else { 1 };
                        let positions = [
                            advance(p, dir, -1),
                            advance(p, dir, 1),
                            advance(q, dir, sign),
                        ];
                        let clear = [
                            q,
                            advance(q, dir, -sign),
                            advance(p, dir, -2),
                            advance(p, dir, 2),
                            advance(q, dir, 2 * sign),
                        ];
                        if positions.iter().chain(&clear).any(|&p| !space.free(p))
                            || other.is_some()
                                && (!space.free(advance(q, dir, -2))
                                    || straight && !space.free(advance(q, dir, -3)))
                        {
                            continue;
                        }
                        if straight
                            && [
                                advance(p, dir, -3),
                                advance(p, dir, 3),
                                advance(q, dir, 3 * sign),
                            ]
                            .iter()
                            .any(|&p| !space.free(p))
                        {
                            continue;
                        }
                        let side = End {
                            p: positions[2],
                            dir,
                        };
                        let value = junction_distance(
                            points[0],
                            End {
                                p: positions[0],
                                dir,
                            },
                            directed,
                        ) + dist(positions[1], points[1].p)
                            + 2 * if merge {
                                junction_distance(points[2], side, directed)
                            } else {
                                junction_distance(side, points[2], directed)
                            };
                        let value = value
                            + other.map_or(0, |from| {
                                junction_distance(from, End { p: clear[1], dir }, directed)
                            });
                        let value = if room > 0 {
                            let mut extra = 0;
                            for (pos, n) in
                                [(positions[0], -1), (positions[1], 1), (positions[2], sign)]
                            {
                                let escape = advance(pos, dir, n);
                                if !space.free(advance(escape, dir, n)) {
                                    extra += 2;
                                }
                                for j in [-1, 1] {
                                    if !space.free(advance(escape, normal, j)) {
                                        extra += 1;
                                    }
                                }
                            }
                            value + room * extra
                        } else {
                            value
                        };
                        let value = value + space.penalty(p, q, 4);
                        if value < cost {
                            cost = value;
                            best = Some((p, q, dir, positions, clear));
                        }
                    }
                }
            }
        }
        if best.is_some() && r >= 6 {
            break;
        }
    }
    let (p, q, dir, positions, clear) = best.ok_or("分支附近没有空闲接点")?;
    for t in [p, q].into_iter().chain(positions) {
        space.mark(t)?;
    }
    let fourth = clear[1];
    space.mark(fourth)?;
    if other.is_some() {
        space.mark(advance(q, dir, -2))?;
        if straight {
            space.mark(advance(q, dir, -3))?;
        }
    }
    for t in &clear[2..] {
        space.mark(*t)?;
    }
    if straight {
        for z in [
            advance(p, dir, -3),
            advance(p, dir, 3),
            advance(q, dir, if merge { -3 } else { 3 }),
        ] {
            space.mark(z)?;
        }
    }
    let left = match dir {
        East => p.1 < q.1,
        West => p.1 > q.1,
        North => p.0 < q.0,
        South => p.0 > q.0,
    };
    let priority = merge.then_some(if left { "left" } else { "right" });
    splitter(
        &mut a.grid,
        s,
        p.0.min(q.0),
        p.1.min(q.1),
        dir,
        priority,
        None,
    )?;
    if merge {
        a.grid.reserve_unused_outlet(fourth.0, fourth.1);
    }
    let [x, y, z] = positions;
    Ok([x, y, z, fourth].map(|p| End { p, dir }))
}

fn prefer_other(a: &mut Assembly, tail: End) -> Result<()> {
    let (x, y) = advance(tail.p, tail.dir, -1);
    let split = a.grid.entity_at(x, y).ok_or("缺少泄压口的分流器")?;
    let id = split.entity_number;
    let left = match tail.dir {
        East => y < split.position.y.floor() as i32,
        West => y == split.position.y.floor() as i32,
        North => x < split.position.x.floor() as i32,
        South => x == split.position.x.floor() as i32,
    };
    a.grid.entities[id as usize - 1].output_priority =
        Some(if left { "right" } else { "left" }.into());
    Ok(())
}

/// A high-throughput recipe can be stopped by a small coproduct. Trace
/// the inlet through the merge tree, including its depth, before deciding
/// whether it can get its scheduled discharge under contention.
struct PriorityPath {
    head: Point,
    required: f64,
    fair: f64,
    forks: Vec<(u32, bool)>,
}

impl PriorityPath {
    fn join(&mut self, first: End, second: End, out: End, id: u32) {
        if self.head == first.p || self.head == second.p {
            self.forks.push((id, self.head == first.p));
            self.head = out.p;
            self.fair *= 0.5;
        }
    }

    fn protect(self, a: &mut Assembly) {
        // With both inputs continuously queued and one outlet, an
        // unprioritised h-level merge can grant only D / 2^h. This is a
        // contention test at scheduled draw, not a simulated throughput.
        if self.fair + EPS >= self.required {
            return;
        }
        for (id, main) in self.forks {
            let e = &mut a.grid.entities[id as usize - 1];
            // A merge has just one outlet, aligned with the main input.
            let left = (e.output_priority.as_deref() == Some("left")) == main;
            e.input_priority = Some(if left { "left" } else { "right" }.into());
        }
    }
}

// Protect an unshared co-product source only if the receiving process
// is entirely in the verified absorption set. In particular, do not let
// a side branch displace an essential input of a second product.
fn priority_paths(
    g: &Graph,
    poses: &[Pose],
    plan: &FactoryPlan,
    absorb: &crate::extract::Absorption,
) -> BTreeMap<usize, PriorityPath> {
    if absorb.branches.is_empty() {
        return BTreeMap::new();
    }
    let mut providers = BTreeMap::<&str, Vec<usize>>::new();
    let mut needed = BTreeSet::new();
    for (i, b) in plan.branches.iter().enumerate() {
        for (k, out) in &b.item_outputs {
            let own = b
                .item_inputs
                .iter()
                .filter(|(p, _)| p == k)
                .map(|(_, r)| r)
                .sum::<f64>();
            if *out > own + EPS {
                providers.entry(k).or_default().push(i);
            }
        }
        if !absorb.branches.contains(&i) && sorting::return_rate(b).is_none() {
            needed.extend(b.item_inputs.iter().map(|(k, _)| k.as_str()));
        }
    }
    needed.extend(plan.target_outputs.iter().map(|(k, _)| k.as_str()));
    for (k, _) in &plan.external_items {
        needed.remove(k.as_str());
    }
    let mut paths = BTreeMap::new();
    let mut skipped = BTreeSet::new();
    let mut demand = vec![0.; g.nets.len()];
    let mut first = 0;
    for (c, &pose) in g.cells.iter().zip(poses) {
        for &pin in &c.pins {
            let i = first + pin.branch;
            let n = &g.nets[pin.net];
            if !pin.out {
                demand[pin.net] += pin.rate;
                if !absorb.branches.contains(&i) {
                    skipped.insert(pin.net);
                }
                continue;
            }
            let b = &plan.branches[i];
            if !b.is_direct_drop
                || b.item_outputs.len() < 2
                || absorb.branches.contains(&i)
                || !absorb.withdrawals_per_sec.contains_key(&n.item)
                || !b
                    .item_outputs
                    .iter()
                    .any(|(k, r)| k == &n.item && (*r - pin.rate).abs() <= EPS)
                || !b.item_outputs.iter().any(|(k, _)| {
                    k != &n.item
                        && needed.contains(k.as_str())
                        && providers
                            .get(k.as_str())
                            .is_some_and(|ids| ids.as_slice() == [i])
                })
            {
                continue;
            }
            let path = PriorityPath {
                head: pose.pin(c, pin).p,
                required: pin.rate,
                fair: 0.,
                forks: vec![],
            };
            if paths.insert(pin.net, path).is_some() {
                skipped.insert(pin.net);
            }
        }
        first += c.sources.len();
    }
    paths.retain(|&i, p| {
        p.fair = demand[i];
        demand[i] > EPS && !skipped.contains(&i)
    });
    paths
}

fn reduce(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    wires: &mut Vec<Wire>,
    inputs: &mut Vec<End>,
    goal: Point,
    mut reserve: Option<PriorityPath>,
) -> Result<End> {
    while inputs.len() > 1 {
        let last = inputs
            .iter()
            .enumerate()
            .max_by_key(|(_, p)| dist(p.p, goal))
            .unwrap()
            .0;
        let head = inputs.swap_remove(last);
        let parent = inputs
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| dist(p.p, head.p))
            .unwrap()
            .0;
        let input = inputs.swap_remove(parent);
        let [main, tail, side, _] = junction(
            a,
            s,
            space,
            [head, End { p: goal, dir: East }, input],
            Junction::Merge,
        )?;
        wires.push(Wire {
            from: head,
            to: main,
        });
        wires.push(Wire {
            from: input,
            to: side,
        });
        if let Some(path) = &mut reserve {
            let (x, y) = advance(main.p, main.dir, 1);
            path.join(
                head,
                input,
                tail,
                a.grid.entity_at(x, y).ok_or("缺少汇流口")?.entity_number,
            );
        }
        inputs.push(tail);
    }
    if let Some(path) = reserve {
        path.protect(a);
    }
    Ok(inputs[0])
}

/// A single-input converter can eat the next partition's share while
/// its own product is going to waste. Other copies of the same converter
/// are interchangeable here. A later multi-input process is not: if it
/// loses this feed, its other inputs can back up to a common producer.
fn competes_downstream(
    plan: &FactoryPlan,
    terminal: usize,
    next_channel: &[Option<usize>],
    dst: &[Vec<(End, usize)>],
    mut next: usize,
) -> bool {
    let Some(b) = plan.branches.get(terminal) else {
        return false;
    };
    if !matches!((b.item_inputs.as_slice(),b.item_outputs.as_slice()),
        ([(x,_)],[(y,_)]) if x!=y)
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.exact_machines >= b.machine_count as f64 - EPS
    {
        return false;
    }
    loop {
        if dst[next].iter().any(|&(_, j)| {
            plan.branches
                .get(j)
                .is_some_and(|other| other.item_inputs.len() > 1 || !other.fluid_inputs.is_empty())
        }) {
            return true;
        }
        let Some(after) = next_channel[next] else {
            return false;
        };
        next = after;
    }
}

// Slow, distributed pickups can spend several production windows
// filling a queue before the last machine receives anything. Use the
// per-machine rate, since a long row can look fast in aggregate.
fn uneven_slow_tap(flow: f64, remaining: f64, machines: usize, stack: f64) -> bool {
    (flow - remaining).abs() > EPS && flow + EPS < stack * machines as f64
}

fn tap_rank(flow: f64) -> i64 {
    (flow * 1e4).round() as i64
}

// The last receiver gets what is left after all earlier, metered
// pickups. A shortfall d then costs it d / demand of its planned
// throughput. Leave the largest demand at the tail on a busy lane.
fn residual_receiver(rates: impl Iterator<Item = f64>, lane: f64, stacked: bool) -> Option<f64> {
    let (total, peak) = rates.fold((0., 0_f64), |(sum, peak), rate| {
        (sum + rate, peak.max(rate))
    });
    // Reserving a distant tail can cost an extra detour. On loose
    // belts do it only in the last 2% of capacity. On stacked belts
    // missed pickups cost a whole pile, so use the same headroom as
    // the inserter search. Both are routing heuristics, not capacity
    // constraints or changes to a receiver's quota.
    let threshold = if stacked { towers::ARM_DUTY } else { 0.98 };
    (total > lane * threshold && total > peak + EPS).then_some(peak)
}

pub(super) fn make(
    g: &Graph,
    a: &mut Assembly,
    links: &mut Links,
    s: &BeltSpec,
    poses: &[Pose],
    size: Point,
    parts: &Parts<'_>,
    scars: &[Point],
    routing: Routing,
) -> Result<(Vec<Wire>, route::Requirements)> {
    let mut space = Space {
        routing,
        scars: scars.to_vec(),
        shape: size,
        taken: vec![false; (size.0 * size.1) as usize],
        keep: vec![],
        inlet: BTreeMap::new(),
    };
    for (p, _) in a.grid.belt_obstacles() {
        space.mark(p)?;
    }
    let mut src = vec![Vec::new(); g.nets.len()];
    let mut dst = vec![Vec::new(); g.nets.len()];
    let mut pooled = BTreeSet::new();
    let mut allowed = BTreeSet::new();
    let mut first = 0;
    let mut pairs = BTreeSet::new();
    for (c, p) in g.cells.iter().zip(poses) {
        for (idx, &pin) in c.pins.iter().enumerate() {
            let end = p.pin(c, pin);
            if !pin.out
                && let Some(mate) = c.pins[..idx].iter().find(|q| {
                    !q.out
                        && q.face == pin.face
                        && q.offset == pin.offset
                        && q.branch == pin.branch
                        && q.net != pin.net
                })
            {
                if routing.collectors || routing.circulate {
                    return Err("回流不与配料合带".into());
                }
                pairs.insert((mate.net.min(pin.net), mate.net.max(pin.net)));
            } else {
                space.mark(end.p)?;
            }
            if pin.out {
                allowed.insert(end.p);
                src[pin.net].push(end);
            } else {
                let id = first + pin.branch;
                if a.plan.branches[id]
                    .item_inputs
                    .iter()
                    .any(|(item, rate)| item == &g.nets[pin.net].item && pin.rate > (*rate + EPS))
                {
                    pooled.insert((pin.net, id));
                }
                dst[pin.net].push((end, id));
            }
        }
        first += c.sources.len();
    }
    // Keep the last pickup belt from feeding a foreign route. A tile
    // behind the last hand can still carry an underground crossing.
    for e in &a.grid.entities {
        if e.name != s.belt_name
            && !(e.name == s.underground_name && e.io_type.as_deref() == Some("output"))
        {
            continue;
        }
        let Some(d) = e.direction.and_then(Direction::from_u8) else {
            continue;
        };
        let point = advance(
            (e.position.x.floor() as i32, e.position.y.floor() as i32),
            d,
            1,
        );
        if !allowed.contains(&point) && a.grid.is_free(point.0, point.1) {
            space.rim(point);
        }
    }
    let protected = routing.collectors || routing.approach == Approach::Adjacent;
    if protected {
        pipes::reserve_ports(
            &a.grid,
            &a.plan,
            &a.report,
            parts.ports,
            routing.all_ports,
            |p| {
                if space.free(p) {
                    let _ = space.mark(p);
                }
            },
        );
        if routing.approach != Approach::Open {
            // An overflow branch or perimeter transfer placed first can
            // otherwise make an adjacent machine pin impossible to enter.
            for &source in src.iter().flatten() {
                space.approach(source, 1)?;
            }
            for &(sink, _) in dst.iter().flatten() {
                space.approach(sink, -1)?;
            }
        }
    }
    let folded = if routing.collectors || routing.perimeter {
        perimeter(g, a, s, &mut space, &mut src, &mut dst, links, parts)?
    } else {
        terminals(g, a, s, &mut space, &mut src, &mut dst)?;
        BTreeSet::new()
    };
    if protected {
        // Include perimeter sources introduced by this step.
        for &p in src.iter().flatten() {
            space.approach(p, 1)?;
        }
    }
    let mut wires = vec![];
    let mut surface = BTreeSet::new();
    let mut pending = vec![];
    let mut transitions = vec![];
    let absorb = a
        .plan
        .absorption(a.report.recovery_loops.iter().map(|q| q.item.as_str()))
        .unwrap_or_default();
    let mut reservations = priority_paths(g, poses, &a.plan, &absorb);
    let mut feedback = if routing.circulate {
        feedback::returns(g, poses, routing.feedback)
    } else {
        BTreeMap::new()
    };
    for (&(i, _), turn) in &feedback {
        let position = src[i]
            .iter()
            .position(|t| t.p == turn.p)
            .ok_or("回流缺少供给端")?;
        src[i].remove(position);
    }
    let mut order: Vec<_> = g
        .nets
        .iter()
        .enumerate()
        .filter(|(i, _)| !folded.contains(i))
        .collect();
    order.sort_by(|(_, a), (_, b)| {
        a.first_pick
            .unwrap_or(f64::INFINITY)
            .total_cmp(&b.first_pick.unwrap_or(f64::INFINITY))
    });
    // For parallel material cuts, surplus crosses to the next one
    // after local demand. Only the last channel can reach the drain.
    // Walk adjacent channels only. Two repeated fields can contain
    // the same keys but their solids are deliberately independent.
    let mut next_channel = vec![None; g.nets.len()];
    if routing.collectors {
        for (i, n) in g.nets.iter().enumerate() {
            if n.has_tail() || n.sources.is_empty() || n.sinks.is_empty() {
                continue;
            }
            let transit = routing.circulate
                && n.imports <= EPS
                && g.nets.get(i + 1).is_some_and(|q| q.item == n.item)
                && (n.sources.iter().any(|&j| {
                    g.cells[j]
                        .a
                        .plan
                        .branches
                        .iter()
                        .any(|b| b.is_direct_drop && b.item_outputs.len() > 1)
                }));
            if !transit
                && !g.nets[i + 1..]
                    .iter()
                    .take_while(|q| q.item == n.item)
                    .any(Net::has_tail)
            {
                continue;
            }
            next_channel[i] = Some(i + 1);
        }
        order.sort_by_key(|(i, _)| {
            std::cmp::Reverse(
                g.nets[*i..]
                    .iter()
                    .take_while(|q| q.item == g.nets[*i].item)
                    .count(),
            )
        });
    }
    for (i, j) in pairs {
        blend::merge(a, s, &mut space, &mut wires, &mut src, &dst, (i, j))?;
        pooled.extend(dst[i].iter().map(|&(_, id)| (i, id)));
        order.retain(|&(k, _)| k != j);
    }
    for (i, n) in order {
        if src[i].is_empty() || dst[i].is_empty() {
            return Err(format!("{} 的供需端不完整", n.item));
        }
        let incoming = &mut src[i];
        let destinations = &mut dst[i];
        let goal = center(&destinations.iter().map(|p| p.0).collect::<Vec<_>>());
        incoming.sort_by_key(|e| -dist(e.p, goal));
        let mut head = if routing.collectors {
            let reserve = reservations.remove(&i).or_else(|| {
                if routing.circulate {
                    return None;
                }
                parallel::upstream(g, poses, i, &next_channel, parts.ports)
            });
            reduce(a, s, &mut space, &mut wires, incoming, goal, reserve)?
        } else {
            incoming[0]
        };
        for j in 1..incoming.len() {
            let input = incoming[j];
            let [main, tail, side, _] = junction(
                a,
                s,
                &mut space,
                [head, End { p: goal, dir: East }, input],
                Junction::Merge,
            )?;
            wires.push(Wire {
                from: head,
                to: main,
            });
            wires.push(Wire {
                from: input,
                to: side,
            });
            head = tail;
        }
        let flow = |id: usize| {
            a.plan.branches[id]
                .item_inputs
                .iter()
                .find(|t| t.0 == n.item)
                .map_or(0., |t| t.1)
        };
        // A pooled pin represents several rows. Imports can use both
        // lanes. Neither should be ranked by one branch's half-belt rate.
        let independent = !routing.collectors
            && !n.has_tail()
            && n.imports <= EPS
            && destinations
                .iter()
                .all(|&(_, id)| id != usize::MAX && !pooled.contains(&(i, id)));
        let residual = if independent {
            residual_receiver(
                destinations.iter().map(|&(_, id)| flow(id)),
                parts.speed * 0.5,
                parts.options.belt_stack_size > 1,
            )
        } else {
            None
        };
        // While intermediate production is ramping up, a priority
        // tap at the largest consumer can leave every *other* bank
        // waiting with a full buffer of perishable co-ingredients.
        // On a binary fork, meter the smaller demand first and leave
        // the larger one at the tail. A series of forks would need to
        // compare each demand with its entire downstream subtree.
        let sensitive = independent
            && destinations.len() == 2
            && destinations.iter().all(|&(_, id)| {
                a.plan.branches[id]
                    .item_inputs
                    .iter()
                    .any(|(k, _)| parts.ports.spoils_without_item(k))
            });
        let rank = |id: usize| -> i64 {
            if id == usize::MAX {
                return i64::MAX;
            }
            let b = &a.plan.branches[id];
            let flow = flow(id);
            let rate = tap_rank(flow);
            if routing.circulate && sorting::return_rate(b).is_some() {
                return i64::MAX / 2 + rate;
            }
            if routing.collectors || sensitive {
                rate
            } else {
                i64::from(residual.is_some_and(|peak| flow + EPS >= peak))
            }
        };
        // A free-standing splitter divides an unsaturated supply in
        // half. Compare its branch with the sum of *all* later taps on
        // this channel, before an oversized queue at a small bank can
        // starve the last hands. Do not meter pooled or exported flow.
        let ranks: BTreeMap<_, _> = destinations
            .iter()
            .map(|&(_, id)| (id, (rank(id), if independent { flow(id) } else { 0. })))
            .collect();
        let mut remaining = destinations.iter().map(|(_, id)| ranks[id].1).sum::<f64>();
        while destinations.len() > 1 {
            let j = destinations
                .iter()
                .enumerate()
                .min_by_key(|(_, (e, id))| (ranks[id].0, dist(e.p, head.p)))
                .unwrap()
                .0;
            let (p, id) = destinations.remove(j);
            remaining -= ranks[&id].1;
            let next = destinations
                .iter()
                .min_by_key(|(e, _)| dist(e.p, p.p))
                .unwrap()
                .0;
            if id != usize::MAX && matches!(routing.approach, Approach::Inline | Approach::Adjacent)
            {
                space.release_inlet(p);
            }
            let back = feedback.remove(&(i, p.p));
            // A fork separates two whole-belt reader domains. Leave
            // the first tile accessible to each independent stock gate.
            let perishable = n.imports > EPS && parts.ports.spoils_without_item(&n.item);
            let (main, tail, gate) = if back.is_none()
                && let Some((m, t, gate)) = tap(a, s, &mut space, &n.item, id, [head, p, next])?
            {
                (m, t, Some(gate))
            } else {
                let kind = back.map_or(Junction::Split, Junction::Exchange);
                let [main, tail, side, extra] = junction(a, s, &mut space, [head, next, p], kind)?;
                if let Some(from) = back {
                    wires.push(Wire { from, to: extra });
                }
                if perishable {
                    surface.insert(side.p);
                }
                wires.push(Wire { from: side, to: p });
                // A routed fork competes for the same finite material as
                // one beside a bank. Record the actual outgoing port.
                let mismatch = independent
                    && uneven_slow_tap(
                        ranks[&id].1,
                        remaining,
                        a.plan.branches[id].machine_count,
                        f64::from(parts.options.belt_stack_size.max(1)),
                    );
                let gate =
                    if (routing.circulate || mismatch) && id != usize::MAX && n.imports <= EPS {
                        let (x, y) = advance(side.p, side.dir, -1);
                        let split = a.grid.entity_at(x, y).ok_or("缺少支路分流器")?;
                        Some(crate::layout::quota::Tap {
                            branch: id,
                            item: n.item.clone(),
                            x: side.p.0,
                            y: side.p.1,
                            splitter: split.entity_number,
                            detached: true,
                        })
                    } else {
                        None
                    };
                (main, tail, gate)
            };
            if perishable {
                surface.insert(tail.p);
            }
            let is_loss = |j: usize| {
                routing.circulate
                    && j != usize::MAX
                    && sorting::return_rate(&a.plan.branches[j]).is_some()
            };
            let last = destinations.len() == 1;
            let boundary = last && destinations[0].1 == usize::MAX;
            let disposal = last && is_loss(destinations[0].1) && !is_loss(id);
            let excess = boundary
                && routing.collectors
                && (n.relief_only() || a.plan.overflow_items.iter().any(|(k, _)| k == &n.item))
                && !a.plan.target_outputs.iter().any(|(k, _)| k == &n.item);
            // If the only remaining receiver irreversibly loses the
            // material, throttling the producer has no beneficiary.
            // A later parallel cut may still supply a real consumer.
            if let Some(tap) = gate
                && !perishable
                && !pooled.contains(&(i, id))
                && !is_loss(id)
                && !excess
                && !(disposal && next_channel[i].is_none())
            {
                links.contacts.taps.push(tap);
            }
            if boundary && (n.relief_only() || routing.collectors) || disposal {
                prefer_other(a, tail)?;
            }
            wires.push(Wire {
                from: head,
                to: main,
            });
            head = tail;
        }
        let (dest, terminal) = destinations[0];
        if let Some(local) = feedback.remove(&(i, dest.p)) {
            let [main, out, side, _] =
                junction(a, s, &mut space, [head, dest, local], Junction::Merge)?;
            wires.push(Wire {
                from: head,
                to: main,
            });
            wires.push(Wire {
                from: local,
                to: side,
            });
            head = out;
        }
        if let Some(next) = next_channel[i] {
            // Let the nominal rates through independently, including
            // after a burst. If a self-return comes *before* a productive
            // consumer, either source must be able to supply that consumer
            // or drain to the return. A one-way spill cannot do both.
            let exchange = routing.circulate
                && terminal != usize::MAX
                && sorting::return_rate(&a.plan.branches[terminal]).is_some()
                && g.nets[next].imports <= EPS
                && !src[next].is_empty()
                && dst[next].iter().any(|&(_, id)| {
                    id != usize::MAX && sorting::return_rate(&a.plan.branches[id]).is_none()
                });
            let (target, kind) = if exchange {
                let goal = center(&dst[next].iter().map(|p| p.0).collect::<Vec<_>>());
                let other = reduce(
                    a,
                    s,
                    &mut space,
                    &mut wires,
                    &mut src[next],
                    goal,
                    reservations.remove(&next),
                )?;
                src[next].clear();
                (goal, Junction::Exchange(other))
            } else {
                (center(&src[next]), Junction::Split)
            };
            let [main, spill, side, fourth] = junction(
                a,
                s,
                &mut space,
                [
                    head,
                    End {
                        p: target,
                        dir: East,
                    },
                    dest,
                ],
                kind,
            )?;
            if let Junction::Exchange(other) = kind {
                wires.push(Wire {
                    from: other,
                    to: fourth,
                });
                prefer_other(a, side)?;
            } else {
                prefer_other(a, spill)?;
                if routing.circulate
                    && n.imports <= EPS
                    && !pooled.contains(&(i, terminal))
                    && competes_downstream(&a.plan, terminal, &next_channel, &dst, next)
                {
                    let (x, y) = advance(side.p, side.dir, -1);
                    let split = a.grid.entity_at(x, y).ok_or("缺少跨分区接点")?;
                    transitions.push(crate::layout::quota::Tap {
                        branch: terminal,
                        item: n.item.clone(),
                        x: side.p.0,
                        y: side.p.1,
                        splitter: split.entity_number,
                        detached: true,
                    });
                }
            }
            src[next].push(spill);
            wires.push(Wire {
                from: head,
                to: main,
            });
            head = side;
        }
        pending.push(Wire {
            from: head,
            to: dest,
        });
    }
    if !feedback.is_empty() {
        return Err("回流缺少本地取料端".into());
    }
    links.contacts.taps.extend(transitions);
    wires.extend(pending);
    Ok((
        wires,
        route::Requirements {
            excluded: space.keep,
            tight: routing.approach == Approach::Adjacent,
            surface,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_meter_slow_unequal_forks() {
        assert!(uneven_slow_tap(2.5, 4., 4, 1.));
        assert!(!uneven_slow_tap(2.5, 2.5 + EPS / 2., 4, 1.));
        assert!(!uneven_slow_tap(2.5, 4., 2, 1.));
        assert!(uneven_slow_tap(2.5, 4., 2, 2.));
    }

    #[test]
    fn residual_receiver_scales_with_the_transport_side() {
        let choose = |rates: &[f64], lane| residual_receiver(rates.iter().copied(), lane, false);
        assert_eq!(choose(&[3., 4., 4.5], 12.), None);
        assert_eq!(
            residual_receiver([3., 4., 4.5].into_iter(), 12., true),
            Some(4.5)
        );
        assert_eq!(choose(&[8., 1., 2., 1.], 12.), Some(8.));
        assert_eq!(choose(&[4., 2., 2., 16.], 24.), Some(16.));
        assert_eq!(choose(&[8., 1., 2., 1.], 24.), None);
        assert_eq!(choose(&[12.], 12.), None);
    }

    #[test]
    fn an_exchange_keeps_two_independent_entrances_and_two_destinations() {
        let mut a = Assembly {
            grid: GridBuilder::new(),
            machines: vec![],
            report: LayoutReport::default(),
            plan: FactoryPlan::default(),
        };
        let spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        let mut space = Space {
            routing: Routing {
                collectors: true,
                circulate: true,
                straight: true,
                ..Default::default()
            },
            scars: vec![],
            shape: (29, 29),
            taken: vec![false; 29 * 29],
            keep: vec![],
            inlet: BTreeMap::new(),
        };
        let end = |x, y| End {
            p: (x, y),
            dir: East,
        };
        let [one, service, disposal, two] = junction(
            &mut a,
            &spec,
            &mut space,
            [end(3, 12), end(25, 12), end(15, 17)],
            Junction::Exchange(end(4, 18)),
        )
        .unwrap();
        assert_ne!(one.p, two.p);
        assert_eq!(advance(one.p, one.dir, 2), service.p);
        assert_eq!(advance(two.p, two.dir, 2), disposal.p);
        for (mouth, sign) in [(one, -1), (two, -1), (service, 1), (disposal, 1)] {
            assert!(a.grid.belt_tile_is_free(mouth.p.0, mouth.p.1));
            for t in 0..=2 {
                assert!(!space.free(advance(mouth.p, mouth.dir, t * sign)));
            }
        }
        prefer_other(&mut a, disposal).unwrap();
        assert_eq!(a.grid.entities.len(), 1);
        let priority = a.grid.entities[0].output_priority.clone().unwrap();
        prefer_other(&mut a, service).unwrap();
        assert_ne!(a.grid.entities[0].output_priority, Some(priority));
    }

    #[test]
    fn a_local_converter_can_take_the_feed_of_a_later_assembly() {
        let (_, d) = super::super::tests::sample(3);
        let mut plan = d.plan;
        let e = End {
            p: (0, 0),
            dir: East,
        };
        // Two copies of a feed-to-part converter precede a consumer
        // that also needs a second ingredient.
        let mut dst = vec![vec![(e, 0)], vec![(e, 0)], vec![(e, 1), (e, usize::MAX)]];
        let next = [Some(1), Some(2), None];
        assert!(competes_downstream(&plan, 0, &next, &dst, 1));
        assert!(!competes_downstream(&plan, usize::MAX, &next, &dst, 1));
        assert!(!competes_downstream(
            &plan,
            0,
            &[Some(1), None, None],
            &dst,
            1
        ));
        dst[2].remove(0);
        assert!(!competes_downstream(&plan, 0, &next, &dst, 1));
        dst[2].push((e, 1));
        plan.branches[0].item_outputs = vec![("feed".into(), 0.3)];
        assert!(!competes_downstream(&plan, 0, &next, &dst, 1));
    }

    #[test]
    fn only_a_shortfall_on_the_traced_path_can_request_merge_priority() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        let end = |x| End {
            p: (x, 0),
            dir: East,
        };
        for (needed, expected) in [(3., false), (3.1, true)] {
            let mut a = Assembly {
                grid: GridBuilder::new(),
                machines: vec![],
                report: LayoutReport::default(),
                plan: FactoryPlan::default(),
            };
            for x in [1, 5, 9] {
                splitter(&mut a.grid, &spec, x, 0, East, Some("left"), None).unwrap();
            }
            let mut path = PriorityPath {
                head: end(1).p,
                required: needed,
                fair: 12.,
                forks: vec![],
            };
            path.join(end(0), end(1), end(2), 1);
            path.join(end(3), end(4), end(5), 2);
            path.join(end(2), end(5), end(6), 3);
            assert_eq!(path.fair, 3.);
            path.protect(&mut a);
            assert_eq!(
                a.grid.entities[0].input_priority.as_deref(),
                expected.then_some("right")
            );
            assert!(a.grid.entities[1].input_priority.is_none());
            assert_eq!(
                a.grid.entities[2].input_priority.as_deref(),
                expected.then_some("left")
            );
            assert!(
                a.grid
                    .entities
                    .iter()
                    .all(|e| e.output_priority.as_deref() == Some("left"))
            );
        }
    }

    #[test]
    fn releasing_a_tap_cannot_steal_a_neighbour_or_a_tunnel_landing() {
        let mut space = Space {
            routing: Routing {
                approach: Approach::Inline,
                ..Default::default()
            },
            scars: vec![],
            shape: (7, 6),
            taken: vec![false; 42],
            keep: vec![],
            inlet: BTreeMap::new(),
        };
        let upper = End {
            p: (2, 0),
            dir: North,
        };
        let lower = End {
            p: (2, 4),
            dir: South,
        };
        space.approach(upper, -1).unwrap();
        space.approach(lower, -1).unwrap();
        space.release_inlet(upper);
        assert!(space.free((2, 1)));
        assert!(!space.free((2, 2)));
        assert!(!space.free((2, 3)));
        space.release_inlet(lower);
        assert!(!space.free((2, 2)));
        assert!(space.free((2, 3)));

        let inlet = End {
            p: (4, 0),
            dir: North,
        };
        space.rim((4, 1));
        space.approach(inlet, -1).unwrap();
        space
            .approach(
                End {
                    p: (4, 4),
                    dir: North,
                },
                1,
            )
            .unwrap();
        space.release_inlet(inlet);
        assert!(!space.free((4, 1)));
        assert!(!space.free((4, 2)));
        assert_eq!(space.keep, [(4, 1)]);
    }
}
