//! Expand graph junctions only after cells have positions. A split at
//! an actual pickup is preferred over an independent junction. A paired
//! outlet needs two opposed side loads only at the outside edge.
use super::*;

struct Space {
    shape: Point,
    taken: Vec<bool>,
    keep: Vec<Point>,
}
impl Space {
    fn free(&self, (x, y): Point) -> bool {
        x >= 0
            && x < self.shape.0
            && y >= 0
            && y < self.shape.1
            && !self.taken[(y * self.shape.0 + x) as usize]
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
    links: &mut Links,
    space: &mut Space,
    k: &str,
    id: usize,
    [head, p, next]: [End; 3],
) -> Result<Option<(End, End)>> {
    if id == usize::MAX {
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
            links.contacts.taps.push(crate::layout::quota::Tap {
                branch: id,
                item: k.to_owned(),
                x,
                y: v,
                splitter: split,
            });
            return Ok(Some((
                End {
                    p: (x - 2 * dx, z),
                    dir: d,
                },
                End { p: (x, z), dir: d },
            )));
        }
    }
    Ok(None)
}

fn junction(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    points: [End; 3],
    merge: bool,
) -> Result<[End; 3]> {
    // The first two ends form the main path. The third is the extra
    // inlet for a merge or the second outlet for a fork.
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
                        if positions.iter().chain(&clear).any(|&p| !space.free(p)) {
                            continue;
                        }
                        let value = dist(positions[0], points[0].p)
                            + dist(positions[1], points[1].p)
                            + 2 * dist(positions[2], points[2].p);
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
    let unused = clear[1];
    space.mark(unused)?;
    for t in &clear[2..] {
        space.mark(*t)?;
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
        a.grid.reserve_unused_outlet(unused.0, unused.1);
    }
    Ok(positions.map(|p| End { p, dir }))
}

pub(super) fn make(
    g: &Graph,
    a: &mut Assembly,
    links: &mut Links,
    s: &BeltSpec,
    poses: &[Pose],
    size: Point,
) -> Result<(Vec<Wire>, Vec<Point>)> {
    let mut space = Space {
        shape: size,
        taken: vec![false; (size.0 * size.1) as usize],
        keep: vec![],
    };
    for (p, _) in a.grid.belt_obstacles() {
        space.mark(p)?;
    }
    let mut src = vec![Vec::new(); g.nets.len()];
    let mut dst = vec![Vec::new(); g.nets.len()];
    let mut allowed = BTreeSet::new();
    let mut first = 0;
    for (c, p) in g.cells.iter().zip(poses) {
        for &pin in &c.pins {
            let end = p.pin(c, pin);
            space.mark(end.p)?;
            if pin.out {
                allowed.insert(end.p);
                src[pin.net].push(end);
            } else {
                dst[pin.net].push((end, first + pin.branch));
            }
        }
        first += c.sources.len();
    }
    // Keep the last pickup belt from feeding a foreign route. A tile
    // behind the last hand can still carry an underground crossing.
    for e in &a.grid.entities {
        if e.name != s.belt_name {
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
    terminals(g, a, s, &mut space, &mut src, &mut dst)?;
    let mut wires = vec![];
    let mut pending = vec![];
    let mut order: Vec<_> = g.nets.iter().enumerate().collect();
    order.sort_by(|(_, a), (_, b)| {
        a.first_pick
            .unwrap_or(f64::INFINITY)
            .total_cmp(&b.first_pick.unwrap_or(f64::INFINITY))
    });
    for (i, n) in order {
        if src[i].is_empty() || dst[i].is_empty() {
            return Err(format!("{} 的供需端不完整", n.item));
        }
        let incoming = &mut src[i];
        let destinations = &mut dst[i];
        let goal = center(&destinations.iter().map(|p| p.0).collect::<Vec<_>>());
        incoming.sort_by_key(|e| -dist(e.p, goal));
        let mut head = incoming[0];
        for &input in &incoming[1..] {
            let [main, tail, side] = junction(
                a,
                s,
                &mut space,
                [head, End { p: goal, dir: East }, input],
                true,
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
        while destinations.len() > 1 {
            let j = destinations
                .iter()
                .enumerate()
                .min_by_key(|(_, (e, id))| (*id == usize::MAX, dist(e.p, head.p)))
                .unwrap()
                .0;
            let (p, id) = destinations.remove(j);
            let next = destinations
                .iter()
                .min_by_key(|(e, _)| dist(e.p, p.p))
                .unwrap()
                .0;
            let (main, tail) =
                if let Some(pair) = tap(a, s, links, &mut space, &n.item, id, [head, p, next])? {
                    pair
                } else {
                    let [main, tail, side] = junction(a, s, &mut space, [head, next, p], false)?;
                    wires.push(Wire { from: side, to: p });
                    (main, tail)
                };
            wires.push(Wire {
                from: head,
                to: main,
            });
            head = tail;
        }
        pending.push(Wire {
            from: head,
            to: destinations[0].0,
        });
    }
    wires.extend(pending);
    Ok((wires, space.keep))
}
