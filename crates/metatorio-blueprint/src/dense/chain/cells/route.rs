//! Route one point-to-point transfer per branch of the material graph.
//! Three resources occupy a tile independently: surface, underground
//! east/west and underground north/south. A crossing is cheap, stealing
//! another tunnel's mouth or running along its axis is forbidden at commit.
use super::*;
use open::Open;

mod open;
mod repair;

const D: [Direction; 4] = [North, East, South, West];
const STEP: u32 = 10;
const BLOCK: u32 = u32::MAX / 8;
const VOID: usize = usize::MAX;
#[derive(Default, Clone, Copy)]
struct Resource {
    count: u16,
    history: u32,
}
#[derive(Default, Clone)]
struct Path {
    tiles: Vec<(usize, Direction, Option<&'static str>)>,
    uses: Vec<usize>,
}
#[derive(Clone, Copy)]
pub(super) struct Effort {
    pub rounds: usize,
    pub rise: u32,
    pub distance_bias: u32,
    pub history: u32,
    pub locate_dead_ends: bool,
}

impl Default for Effort {
    fn default() -> Self {
        Self {
            rounds: 58,
            rise: 3,
            distance_bias: 0,
            history: 9,
            locate_dead_ends: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Requirements {
    pub excluded: Vec<Point>,
    pub tight: bool,
    pub surface: BTreeSet<Point>,
}

struct Board {
    surface: BTreeSet<Point>,
    guidance: u32,
    tunnel_penalty: u32,
    w: usize,
    area: usize,
    span: i32,
    delta: [isize; 4],
    points: Vec<Point>,
    fixed: Vec<usize>,
    cost: Vec<Resource>,
    best: Vec<u32>,
    parent: Vec<usize>,
    last: usize,
    banned: Vec<(usize, usize)>,
    touched: Vec<usize>,
    heap: Open,
}

fn ordinal(d: Direction) -> usize {
    d.as_u8() as usize / 4
}

impl Board {
    fn new(
        grid: &GridBuilder,
        (width, height): Point,
        spec: &BeltSpec,
        links: &[Wire],
        excluded: &[Point],
    ) -> Result<Self> {
        if width < 2
            || height < 2
            || i64::from(width) * i64::from(height) > super::super::super::MAX_AREA
        {
            return Err("布线域超限".into());
        }
        // One blocked rim. Stop a buried move at the rim as well.
        let span = spec.max_underground_span();
        let w = width as usize + 2;
        let area = w * (height as usize + 2);
        let delta = [-(w as isize), 1, w as isize, -1];
        let mut b = Self {
            surface: BTreeSet::new(),
            guidance: STEP,
            tunnel_penalty: 22,
            w,
            area,
            span,
            delta,
            // A* needs this distance for every improvement. Cache
            // the board coordinates once for all the nets and retries.
            points: (-1..=height)
                .flat_map(|y| (-1..=width).map(move |x| (x, y)))
                .collect(),
            fixed: vec![0; area],
            cost: vec![Resource::default(); 3 * area],
            best: vec![BLOCK; 4 * area],
            parent: vec![VOID; 4 * area],
            last: VOID,
            banned: vec![],
            touched: vec![],
            heap: Open::default(),
        };
        for i in 0..area {
            if i < w || i >= area - w || i % w == 0 || i % w + 1 == w {
                b.fixed[i] = VOID;
                b.cost[i + area].history = BLOCK;
                b.cost[i + 2 * area].history = BLOCK;
            }
        }
        for (p, _) in grid
            .belt_obstacles()
            .chain(excluded.iter().map(|&p| (p, None)))
        {
            let i = b.slot(p)?;
            b.fixed[i] = VOID;
        }
        // A cell can already use short tunnels to get a third
        // ingredient past the main pickup belt. Another underground
        // belt of the same tier and axis cannot cross that interval.
        for ((x, y), entity) in grid.belt_obstacles() {
            let Some(e) = entity else {
                continue;
            };
            if e.io_type.as_deref() != Some("input") || e.name != spec.underground_name {
                continue;
            }
            let d = ordinal(
                e.direction
                    .and_then(Direction::from_u8)
                    .ok_or("地下带缺少朝向")?,
            );
            let plane = area * (1 + (d & 1));
            let mut k = b.slot((x, y))?;
            let mut paired = false;
            for n in 0..=span {
                // A malformed cell may point its unpaired input straight out of the board.
                if b.cost[plane + k].history == BLOCK {
                    break;
                }
                b.cost[plane + k].history = BLOCK;
                let (u, v) = b.point(k);
                if n > 0
                    && let Some(other) = grid.entity_at(u, v)
                    && other.name == spec.underground_name
                    && other.direction == e.direction
                    && other.io_type.as_deref() == Some("output")
                {
                    paired = true;
                    break;
                }
                k = b.step(k, d);
            }
            if !paired {
                return Err("单元内的地下带未配对".into());
            }
        }
        for (j, l) in links.iter().enumerate() {
            for e in [l.from, l.to] {
                let id = b.slot(e.p)?;
                if b.fixed[id] != 0 && b.fixed[id] != j + 1 {
                    return Err(format!("带端重叠 {:?} {:?}", e.p, e.dir));
                }
                b.fixed[id] = j + 1;
            }
        }
        Ok(b)
    }
    fn slot(&self, (x, y): Point) -> Result<usize> {
        if x < 0 || y < 0 || x + 2 >= self.w as i32 || y + 2 >= (self.area / self.w) as i32 {
            return Err(format!("带端越界 {x},{y}"));
        }
        Ok((y as usize + 1) * self.w + x as usize + 1)
    }
    fn point(&self, i: usize) -> Point {
        self.points[i]
    }
    fn step(&self, id: usize, d: usize) -> usize {
        id.wrapping_add_signed(self.delta[d])
    }
    #[inline]
    fn available(&self, id: usize, goal: usize) -> bool {
        // Once the start tile is left it can never host another mouth.
        self.fixed[id] == 0 || id == goal
    }
    #[inline]
    fn offer(&mut self, s: usize, prev: usize, g: u32, goal: Point) {
        if self.best[s] <= g || self.banned.contains(&(prev, s)) {
            return;
        }
        if self.best[s] == BLOCK {
            self.touched.push(s);
        }
        self.best[s] = g;
        self.parent[s] = prev;
        let h = dist(self.point(s >> 2), goal) as u32 * self.guidance;
        self.heap.push(g + h, h, s);
    }

    // A state denotes the *next* free tile with the incoming direction.
    // A surface piece may turn. A buried span must both enter and exit
    // straight, including the tile immediately after the exit.
    fn find(&mut self, wire: Wire, price: u32) -> Result<Path> {
        let start = self.slot(wire.from.p)?;
        let goal = self.slot(wire.to.p)?;
        let surface = self.surface.contains(&wire.from.p);
        let face = ordinal(wire.to.dir);
        if start == goal && ordinal(wire.from.dir) == (face ^ 2) {
            return Err("传送带不能原地折返".into());
        }
        self.heap.clear();
        for s in self.touched.drain(..) {
            self.best[s] = BLOCK;
        }
        self.offer(4 * start + ordinal(wire.from.dir), VOID, 0, wire.to.p);
        let pay = |r: Resource| r.history + price * r.count as u32;
        let mut visits = 0;
        let budget = (dist(wire.from.p, wire.to.p) as usize + 32) * 420;
        while let Some((score, h, s)) = self.heap.pop() {
            let here = s >> 2;
            let d = s & 3;
            let cost = score - h;
            if cost != self.best[s] {
                continue;
            }
            if here == goal {
                self.last = s;
                if face == d ^ 2 {
                    // A tunnel may exit on the last routing tile itself.
                    // Reserve the otherwise impossible U-turn state for
                    // that case. No surface turn follows this tunnel.
                    let base = self.parent[s];
                    let mut path = self.path(base, wire.to.dir);
                    path.tiles[0].2 = Some("input");
                    path.tiles.push((here, wire.to.dir, Some("output")));
                    path.uses.push(here);
                    let plane = self.area * (1 + (face & 1));
                    let mut pos = base >> 2;
                    loop {
                        path.uses.push(plane + pos);
                        if pos == here {
                            break;
                        }
                        pos = self.step(pos, face);
                    }
                    return Ok(path);
                }
                return Ok(self.path(s, wire.to.dir));
            }
            visits += 1;
            if visits > budget {
                break;
            }
            let next = cost + STEP + pay(self.cost[here]);
            for dir in [d, (d + 1) & 3, (d + 3) & 3] {
                let dst = self.step(here, dir);
                if self.available(dst, goal) && (dst != goal || face != dir ^ 2) {
                    self.offer(
                        4 * dst + dir,
                        s,
                        next + if dir == d { 0 } else { 5 },
                        wire.to.p,
                    );
                }
            }
            let plane = self.area * (1 + (d & 1));
            if self.cost[plane + here].history >= BLOCK || (surface && here == start) {
                continue;
            }
            let mut end = here;
            let mut tunnel = next + self.tunnel_penalty + pay(self.cost[plane + here]);
            for span in 1..=self.span {
                end = self.step(end, d);
                let under = pay(self.cost[plane + end]);
                if under >= BLOCK {
                    break;
                }
                tunnel += STEP + under;
                if span < 2 || !self.available(end, goal) || end == goal && d != face {
                    continue;
                }
                if end == goal && d == face {
                    self.offer(
                        4 * goal + (face ^ 2),
                        s,
                        tunnel + pay(self.cost[end]),
                        wire.to.p,
                    );
                    continue;
                }
                let dst = self.step(end, d);
                if self.available(dst, goal) && (dst != goal || face != d ^ 2) {
                    self.offer(4 * dst + d, s, tunnel + pay(self.cost[end]), wire.to.p);
                }
            }
        }
        Err(format!(
            "找不到传送带路径 {:?} → {:?} ({visits})",
            wire.from, wire.to
        ))
    }

    fn path(&self, mut state: usize, face: Direction) -> Path {
        let mut path = Path::default();
        path.tiles.push((state >> 2, face, None));
        path.uses.push(state >> 2);
        while self.parent[state] != VOID {
            let pred = self.parent[state];
            let d = state & 3;
            let origin = pred >> 2;
            let dst = state >> 2;
            path.uses.push(origin);
            if self.step(origin, d) == dst {
                path.tiles.push((origin, D[d], None));
            } else {
                let exit = self.step(dst, d ^ 2);
                path.uses.push(exit);
                path.tiles.push((origin, D[d], Some("input")));
                path.tiles.push((exit, D[d], Some("output")));
                let plane = self.area * (1 + (d & 1));
                let mut p = origin;
                while p != dst {
                    path.uses.push(plane + p);
                    p = self.step(p, d);
                }
            }
            state = pred;
        }
        path
    }
    fn apply(&mut self, p: &Path, add: bool) {
        for &i in &p.uses {
            if add {
                self.cost[i].count += 1;
            } else {
                self.cost[i].count -= 1;
            }
        }
    }

    // A directional A* walk can approach a tile again from another
    // side. Raising this tile's price forever cannot help when one of
    // the approaches is compulsory. Branch on the two incompatible
    // transitions, leaving the resource available to the other one.
    fn conflict(&self, face: Direction) -> Option<[(usize, usize); 2]> {
        let mut occupied = BTreeMap::new();
        let mut s = self.last;
        while self.parent[s] != VOID {
            let prev = self.parent[s];
            let from = prev >> 2;
            let to = s >> 2;
            let edge = (prev, s);
            let final_exit = s == self.last && s & 3 == ordinal(face) ^ 2;
            let d = if final_exit { ordinal(face) } else { s & 3 };
            let exit = if final_exit { to } else { self.step(to, d ^ 2) };
            if let Some(old) = occupied.insert(from, edge) {
                return Some([old, edge]);
            }
            if exit != from {
                if let Some(old) = occupied.insert(exit, edge) {
                    return Some([old, edge]);
                }
                let plane = self.area * (1 + (d & 1));
                let mut i = from;
                loop {
                    if let Some(old) = occupied.insert(plane + i, edge) {
                        return Some([old, edge]);
                    }
                    if i == exit {
                        break;
                    }
                    i = self.step(i, d);
                }
            }
            s = prev;
        }
        None
    }
    fn resolve(&mut self, wire: Wire, price: u32, first: Path) -> Path {
        let Some(conflict) = self.conflict(wire.to.dir) else {
            return first;
        };
        let mut queue = std::collections::VecDeque::from(conflict.map(|a| vec![a]));
        for _ in 0..10 {
            let Some(ban) = queue.pop_front() else {
                break;
            };
            self.banned = ban;
            let result = self.find(wire, price);
            let previous = std::mem::take(&mut self.banned);
            if let Ok(p) = result {
                let Some(next) = self.conflict(wire.to.dir) else {
                    return p;
                };
                for q in next {
                    let mut b = previous.clone();
                    b.push(q);
                    queue.push_back(b);
                }
            }
        }
        first
    }
    // Keep paths which own all of their resources. A competing path
    // sees both the current occupants and a persistent price for each
    // repeatedly contested tile. Never publish a partially routed board.
    fn solve(
        &mut self,
        links: &[Wire],
        Effort {
            rounds,
            rise,
            history,
            locate_dead_ends,
            ..
        }: Effort,
        scars: &mut Vec<Point>,
        grid: &GridBuilder,
        spec: &BeltSpec,
    ) -> Result<Vec<Path>> {
        let mut paths: Vec<_> = links.iter().map(|_| Path::default()).collect();
        let mut queue = (0..links.len()).collect::<Vec<_>>();
        queue.sort_by_key(|&i| dist(links[i].from.p, links[i].to.p));
        let mut best = usize::MAX;
        let mut near = None;
        let mut near_count = usize::MAX;
        for pass in 0..rounds {
            // A gradual price increase lets two short paths move as a
            // pair before a long route permanently occupies their exit.
            let price = 12 + pass as u32 * rise;
            for j in queue.drain(..) {
                self.apply(&paths[j], false);
                let p = match self.find(links[j], price) {
                    Ok(p) => p,
                    Err(err) => {
                        let old = self.guidance;
                        self.guidance = old + 32;
                        let result = self.find(links[j], price);
                        self.guidance = old;
                        match result {
                            Ok(p) => p,
                            Err(_) if pass > 0 => {
                                self.apply(&paths[j], true);
                                continue;
                            }
                            Err(_) => {
                                // Before a complete first pass we have no
                                // contested tile. Either approach can be
                                // trapped by a nearby movable junction.
                                if locate_dead_ends {
                                    scars.clear();
                                    scars.extend([links[j].from.p, links[j].to.p]);
                                }
                                return Err(format!("{err} pass {pass} id {j}"));
                            }
                        }
                    }
                };
                let p = if pass >= 6 {
                    self.resolve(links[j], price, p)
                } else {
                    p
                };
                self.apply(&p, true);
                paths[j] = p;
            }
            let mut congested = 0;
            for (i, p) in paths.iter().enumerate() {
                let mut conflict = false;
                for &v in &p.uses {
                    let r = &mut self.cost[v];
                    if r.count > 1 {
                        conflict = true;
                        congested += 1;
                        r.history += (r.count as u32 - 1) * history;
                    }
                }
                if conflict {
                    queue.push(i);
                }
            }
            if queue.is_empty() {
                return Ok(paths);
            }
            if pass % 2 == 0 {
                queue.reverse();
            }
            if congested <= 24 && pass > 3 && congested < near_count {
                near_count = congested;
                near = Some(paths.clone());
                scars.clear();
                for &i in &queue {
                    for &k in &paths[i].uses {
                        let p = self.point(k % self.area);
                        if self.cost[k].count > 1 && !scars.contains(&p) {
                            scars.push(p);
                        }
                    }
                }
            }
            best = best.min(congested);
        }
        if let Some(mut candidate) = near {
            for path in &paths {
                self.apply(path, false);
            }
            for path in &candidate {
                self.apply(path, true);
            }
            if self.repair(links, &mut candidate, rounds)
                || self.uncross(links, &mut candidate, rounds, grid, spec)
            {
                return Ok(candidate);
            }
        }
        Err(format!("{} 条路径仍有争用 (最少 {best} 处)", queue.len()))
    }
}

#[cfg(test)]
fn route(
    grid: &mut GridBuilder,
    s: &BeltSpec,
    size: Point,
    links: &[Wire],
    skip: &[Point],
    effort: Effort,
) -> Result<()> {
    run(
        grid,
        s,
        size,
        links,
        Requirements {
            excluded: skip.to_vec(),
            ..Default::default()
        },
        effort,
        &mut vec![],
    )
}

pub(super) fn run(
    grid: &mut GridBuilder,
    belt_spec: &BeltSpec,
    size: Point,
    links: &[Wire],
    requirements: Requirements,
    effort: Effort,
    scars: &mut Vec<Point>,
) -> Result<()> {
    let mut b = Board::new(grid, size, belt_spec, links, &requirements.excluded)?;
    b.surface = requirements.surface;
    // On a crowded board keep surface tiles for turns and junctions.
    // Underground spans still pay full travel and congestion costs.
    if requirements.tight {
        b.tunnel_penalty = 1;
    }
    // A slight distance bias breaks ties between long detours
    // differently on alternative poses. The primary search remains A*.
    b.guidance += effort.distance_bias;
    let paths = b.solve(links, effort, scars, grid, belt_spec)?;
    for p in paths {
        for (i, d, kind) in p.tiles {
            let (x, y) = b.point(i);
            if let Some(side) = kind {
                grid.place_underground_spec(belt_spec, x, y, d, side)
                    .map_err(|e| e.to_string())?;
            } else {
                belt(grid, belt_spec, x, y, d)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effort(rounds: usize) -> Effort {
        Effort {
            rounds,
            ..Default::default()
        }
    }

    fn line(a: Point, b: Point, d: Direction) -> Wire {
        Wire {
            from: End { p: a, dir: d },
            to: End { p: b, dir: d },
        }
    }

    #[test]
    fn report_a_blocked_first_approach_without_committing_a_route() {
        let mut spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        spec.max_underground_gap = 2;
        for locate_dead_ends in [false, true] {
            let mut grid = GridBuilder::new();
            let endpoints = [(0, 0), (7, 0)];
            let mut scars = vec![];
            let attempt = run(
                &mut grid,
                &spec,
                (8, 2),
                &[line(endpoints[0], endpoints[1], East)],
                Requirements {
                    excluded: (1..7).flat_map(|x| [(x, 0), (x, 1)]).collect(),
                    ..Default::default()
                },
                Effort {
                    locate_dead_ends,
                    ..effort(2)
                },
                &mut scars,
            );
            assert!(attempt.is_err());
            assert!(grid.entities.is_empty());
            assert_eq!(
                scars,
                if locate_dead_ends {
                    endpoints.to_vec()
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn reserve_only_the_fork_exit_for_a_surface_gate() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let mut g = GridBuilder::new();
        let wires = [line((0, 0), (6, 0), East)];
        let requirements = Requirements {
            surface: BTreeSet::from([(0, 0)]),
            excluded: vec![(2, 0), (2, 1)],
            ..Default::default()
        };
        run(
            &mut g,
            &spec,
            (7, 2),
            &wires,
            requirements,
            effort(3),
            &mut vec![],
        )
        .unwrap();
        assert_eq!(g.entity_at(0, 0).unwrap().name, spec.belt_name);
        assert_eq!(g.entity_at(1, 0).unwrap().io_type.as_deref(), Some("input"));
    }

    #[test]
    fn a_shared_tile_can_move_to_a_tunnel_and_failed_repairs_are_atomic() {
        let grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let links = [line((0, 2), (4, 2), East), line((2, 0), (2, 4), South)];
        let mut b = Board::new(&grid, (5, 5), &spec, &links, &[]).unwrap();
        let mut paths: Vec<_> = links.iter().map(|&w| b.find(w, 0).unwrap()).collect();
        for p in &paths {
            b.apply(p, true);
        }
        let disputed = b.slot((2, 2)).unwrap();
        assert_eq!(b.cost[disputed].count, 2);
        let span = b.span;
        b.span = 0;
        let all = |b: &Board| {
            b.cost
                .iter()
                .map(|r| (r.count, r.history))
                .collect::<Vec<_>>()
        };
        let before = all(&b);
        let saved = paths.iter().map(|p| p.uses.clone()).collect::<Vec<_>>();
        // Both pairs end on opposite boundaries. On a single plane
        // there is no route that avoids an intersection.
        assert!(!b.repair(&links, &mut paths, 16));
        assert_eq!(before, all(&b));
        assert!(paths.iter().zip(saved).all(|(p, q)| p.uses == q));
        b.span = span;
        assert!(b.repair(&links, &mut paths, 16));
        assert!(b.cost.iter().all(|r| r.count <= 1));
        assert!(
            paths
                .iter()
                .any(|p| p.tiles.iter().any(|t| t.2 == Some("input")))
        );
        for p in &paths {
            b.apply(p, false);
        }
        assert!(b.cost.iter().all(|r| r.count == 0));
    }

    #[test]
    fn a_crossing_can_swap_neutral_inlets_but_cannot_reverse_priority_or_a_filter() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let links = [line((0, 0), (4, 1), East), line((0, 1), (4, 0), East)];
        for mode in ["neutral", "priority", "filtered"] {
            let mut grid = GridBuilder::new();
            splitter(
                &mut grid,
                &spec,
                5,
                0,
                East,
                Some("right"),
                (mode == "filtered").then_some("iron-plate"),
            )
            .unwrap();
            if mode == "priority" {
                grid.entities[0].input_priority = Some("left".into());
            }
            let mut b = Board::new(&grid, (6, 2), &spec, &links, &[]).unwrap();
            b.span = 0;
            let result = b.solve(&links, effort(9), &mut vec![], &grid, &spec);
            if mode == "neutral" {
                let paths = result.unwrap();
                assert!(b.cost.iter().all(|r| r.count <= 1));
                for (y, p) in paths.iter().enumerate() {
                    assert_eq!(p.tiles.len(), 5);
                    assert!(p.tiles.iter().all(|&(i, _, _)| b.point(i).1 == y as i32));
                }
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn a_failed_second_crossing_undoes_the_first_island_too() {
        let mut grid = GridBuilder::new();
        grid.place_rect("wall", 5, 0, 2, 5, None, |_| {}).unwrap();
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let links = [
            line((0, 2), (4, 2), East),
            line((2, 0), (2, 4), South),
            line((7, 2), (11, 2), East),
            line((9, 0), (9, 4), South),
        ];
        let mut b = Board::new(&grid, (12, 5), &spec, &links, &[]).unwrap();
        let mut paths: Vec<_> = links.iter().map(|&w| b.find(w, 0).unwrap()).collect();
        let saved = paths.iter().map(|p| p.uses.clone()).collect::<Vec<_>>();
        for p in &paths {
            b.apply(p, true);
        }
        let first = b.slot((2, 2)).unwrap();
        b.cost[first].history = 100;
        // First intersection can tunnel. Both planes are blocked at
        // the second crossing, where the paths span all four edges.
        let planes: Vec<_> = (b.area..3 * b.area)
            .filter(|&i| b.point(i % b.area).0 >= 7 && b.cost[i].history < BLOCK)
            .collect();
        for &i in &planes {
            b.cost[i].history = BLOCK;
        }

        assert!(!b.repair(&links, &mut paths, 24));
        assert!(paths.iter().zip(saved).all(|(p, uses)| p.uses == uses));
        assert_eq!(b.cost[first].count, 2);
        for i in planes {
            b.cost[i].history = 0;
        }
        assert!(b.repair(&links, &mut paths, 24));
        assert!(b.cost.iter().all(|r| r.count <= 1));
    }

    #[test]
    fn the_last_routing_tile_can_be_a_tunnel_exit() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        grid.place_rect("fixture", 1, 0, 4, 2, None, |_| {})
            .unwrap();
        let wires = [line((0, 0), (5, 0), East)];
        route(&mut grid, &spec, (6, 2), &wires, &[], effort(8)).unwrap();
        for (x, side) in [(0, "input"), (5, "output")] {
            let e = grid.entity_at(x, 0).unwrap();
            assert_eq!(e.name, spec.underground_name);
            assert_eq!(e.io_type.as_deref(), Some(side));
        }
    }

    #[test]
    fn an_unpaired_input_out_of_the_board_is_rejected() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        grid.place_underground_spec(&spec, 0, 0, North, "input")
            .unwrap();
        assert!(Board::new(&grid, (4, 4), &spec, &[], &[]).is_err());
    }

    #[test]
    fn a_short_existing_tunnel_blocks_both_directions_only_on_its_axis() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        grid.place_underground_spec(&spec, 2, 1, West, "input")
            .unwrap();
        grid.place_underground_spec(&spec, 0, 1, West, "output")
            .unwrap();
        let b = Board::new(&grid, (4, 4), &spec, &[], &[]).unwrap();
        for x in 0..3 {
            let p = b.slot((x, 1)).unwrap();
            assert_eq!(b.cost[b.area * 2 + p].history, BLOCK);
            assert_eq!(b.cost[b.area + p].history, 0);
        }
    }

    #[test]
    fn interchanges_can_cross_without_sharing_a_mouth_or_surface() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let wires = [line((0, 2), (4, 2), East), line((2, 0), (2, 4), South)];
        route(&mut grid, &spec, (5, 5), &wires, &[], effort(16)).unwrap();
        assert!(
            grid.entities
                .iter()
                .any(|e| e.name == spec.underground_name)
        );
        assert!(grid.entities.len() <= 10);
    }

    #[test]
    fn a_returning_path_must_not_spend_the_same_surface_twice() {
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        let w = Wire {
            from: End {
                p: (1, 3),
                dir: East,
            },
            to: End {
                p: (2, 2),
                dir: North,
            },
        };
        let mut b = Board::new(&GridBuilder::new(), (5, 5), &spec, &[w], &[]).unwrap();
        // The eastbound and northbound pieces at (2,3) are distinct
        // A* states but they need the very same physical belt tile.
        let mut previous = VOID;
        for (point, dir) in [
            ((1, 3), East),
            ((2, 3), East),
            ((3, 3), East),
            ((3, 4), South),
            ((2, 4), West),
            ((2, 3), North),
            ((2, 2), North),
        ] {
            let state = 4 * b.slot(point).unwrap() + ordinal(dir);
            b.parent[state] = previous;
            previous = state;
        }
        b.last = previous;
        let path = b.path(previous, North);
        let conflict = b.conflict(North).unwrap();
        assert_eq!(conflict[0].0 >> 2, conflict[1].0 >> 2);
        let resolved = b.resolve(w, 42, path);
        assert_eq!(
            resolved.uses.len(),
            resolved.uses.iter().collect::<BTreeSet<_>>().len()
        );
        assert!(b.banned.is_empty());
    }

    #[test]
    fn an_unroutable_crossing_never_commits_a_partial_transfer() {
        let mut grid = GridBuilder::new();
        let spec = BeltSpec::from_tier(crate::BeltTier::Yellow);
        grid.place_rect("fixture", 1, 0, 5, 3, None, |_| {})
            .unwrap();
        let wires = [line((0, 0), (0, 2), South), line((0, 1), (6, 1), East)];
        let old = grid.entities.clone();
        assert!(route(&mut grid, &spec, (7, 3), &wires, &[], effort(8)).is_err());
        assert_eq!(grid.entities, old);
    }
}
