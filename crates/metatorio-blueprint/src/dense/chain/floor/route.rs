//! Multi-source, multi-target maze routing. Keep arrival direction in
//! the state: a belt may bend but may neither reverse nor side-load the
//! hood of an underground belt. Each jump pays for both endpoints and
//! reserves the matching underground axis, not the surface in between.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

mod collector;
mod pickup;

#[derive(Clone, Copy, Debug)]
pub(super) struct Arm<'a> {
    pub at: Point,
    pub pickup: Direction,
    pub name: &'a str,
    pub filter: Option<&'a str>,
    pub limit: Option<u32>,
}
#[derive(Clone, Copy)]
pub(super) enum Kind<'a> {
    Arm(Arm<'a>),
    Import(Direction),
    Export(Direction),
    Fixed(Direction),
    Chute(Direction, usize),
    Tail(Option<Direction>),
    Closed,
}
#[derive(Clone, Copy)]
pub(super) struct Site<'a> {
    pub at: Point,
    pub kind: Kind<'a>,
    pub pin: usize,
    pub cost: u32,
}
impl Site<'_> {
    fn hand(&self) -> Option<Point> {
        if let Kind::Arm(a) = self.kind {
            Some(a.at)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    Free,
    Solid,
    Transport,
    /// Kept clear of belts in front of a dead end. A pole is fine.
    End,
}

#[derive(Clone, Copy)]
pub(super) enum Buffer {
    Fixed(u32),
    Supplement,
}

impl Buffer {
    /// Decide which stock the circuit sees before assigning its limit.
    /// A fixed intermediate cap is not an empty-tile request, even if
    /// both happen to have the same numerical value.
    fn meter(
        self,
        net: &Net<'_>,
        grid: &GridBuilder,
        parts: &Parts<'_>,
        tap: Point,
    ) -> (bool, u32) {
        if let Self::Fixed(n) = self {
            return (false, n);
        }
        let rate = match net.sinks.as_slice() {
            // The receiver drains a single continuous line, including
            // mandatory co-products already in transit. Waiting for
            // the entire belt to empty starves the last pickup.
            [sink]
                if net.supply <= EPS
                    && net.export <= EPS
                    && !net.spill
                    && parts.ports.spoil_ticks(net.key).is_none() =>
            {
                sink.rate
            }
            [_] | [] => return (false, 1),
            // A downstream pickup can block the end while an earlier
            // one is hungry. Read only the actual drop tile in this case.
            _ if net.supply <= EPS => return (true, 1),
            // An external make-up input has a separate priority fork.
            // Keep the whole local approach visible before the merge.
            _ => net
                .sources
                .iter()
                .filter(|p| net.supplement.contains(&p.machine))
                .map(|p| p.rate)
                .sum(),
        };
        let reserve = 4_u32.saturating_mul(parts.options.belt_stack_size.max(1));
        let limit = crate::layout::freshness::output_buffer(
            grid,
            parts.options,
            (tap.0, tap.1),
            rate,
            reserve,
        );
        (false, limit)
    }
}

#[derive(Clone)]
pub(super) struct Board<'a> {
    pub problem: &'a Problem<'a>,
    pub shape: &'a Floor,
    pub(super) surface: Vec<Space>,
    pub(super) chutes: Vec<Option<Direction>>,
    pub(super) stubs: BTreeMap<usize, Site<'a>>,
    pub(super) outlets: BTreeMap<usize, Site<'a>>,
    pub(super) runs: BTreeMap<(usize, usize), runs::Run>,
    pub(super) served: BTreeSet<(usize, usize)>,
    tunnel: Vec<u8>,
    pub arms: Vec<Arm<'a>>,
    pub(super) deliveries: Vec<(storage::Delivery<'a>, Point)>,
    pub(super) collectors: Vec<std::ops::Range<usize>>,
    belts: Vec<ends::Belt>,
    ends: Vec<ends::End>,
    pub(super) compact_contacts: bool,
    pub(super) ports: Vec<(usize, Point, Direction, bool)>,
    pub(super) perimeter: bool,
    assembly: Option<Assembly>,
    pub(super) dividers: Vec<(Point, Direction, Option<&'static str>, Option<&'a str>)>,
    joins: Vec<(usize, Junction)>,
    pub buffers: Vec<(usize, Point, Buffer)>,
    /// Repeated consumers should see their different ingredients in
    /// the same order. Opposite priorities can strand a partial set
    /// of inputs in two different machines at the ends of the runs.
    pub order: BTreeMap<Vec<usize>, Vec<usize>>,
    pub distance: i32,
    pub release: BTreeMap<&'a str, (i32, i32)>,
    // Movable counters sit on an export-only path, after the last drop.
    movable: BTreeMap<&'a str, (i32, i32)>,
}

#[derive(Clone, Copy)]
struct Junction {
    head: Point,
    spare: Point,
    d: Direction,
    left: bool,
}
impl Junction {
    fn origin(self) -> Point {
        Point(self.head.0.min(self.spare.0), self.head.1.min(self.spare.1))
    }
    fn priority(self, other: bool) -> &'static str {
        if self.left != other { "left" } else { "right" }
    }
}

#[derive(Clone, Copy)]
struct Label {
    from: usize,
    first: usize,
    cost: u32,
}
const NONE: usize = usize::MAX;
const EMPTY: Label = Label {
    from: NONE,
    first: NONE,
    cost: u32::MAX,
};
const SLOT: usize = 5;
fn axis(d: Direction) -> u8 {
    if matches!(d, North | South) { 1 } else { 2 }
}

impl<'a> Board<'a> {
    pub fn new(problem: &'a Problem<'a>, shape: &'a Floor) -> Self {
        let mut surface = vec![Space::Free; shape.area() as usize];
        for r in shape
            .rects
            .iter()
            .chain(shape.towers.iter().map(|(_, r)| r))
        {
            for y in r.p.1..r.p.1 + r.h {
                for x in r.p.0..r.p.0 + r.w {
                    surface[shape.index(Point(x, y))] = Space::Solid;
                }
            }
        }
        Self {
            problem,
            shape,
            surface,
            chutes: vec![None; problem.units.len()],
            stubs: BTreeMap::new(),
            outlets: BTreeMap::new(),
            runs: BTreeMap::new(),
            served: BTreeSet::new(),
            tunnel: vec![0; shape.area() as usize],
            arms: vec![],
            deliveries: vec![],
            collectors: vec![],
            belts: vec![],
            ends: vec![],
            compact_contacts: false,
            ports: vec![],
            perimeter: false,
            assembly: None,
            dividers: vec![],
            joins: vec![],
            buffers: vec![],
            order: BTreeMap::new(),
            distance: 0,
            release: BTreeMap::new(),
            movable: BTreeMap::new(),
        }
    }
    pub fn free(&self, p: Point) -> bool {
        self.shape.inside(p) && self.surface[self.shape.index(p)] == Space::Free
    }
    pub fn arm(&mut self, a: Arm<'a>) {
        self.surface[self.shape.index(a.at)] = Space::Solid;
        self.arms.push(a);
    }
    pub fn undo_arms(&mut self, count: usize) {
        for a in self.arms.drain(count..) {
            self.surface[self.shape.index(a.at)] = Space::Free;
        }
    }
    pub(super) fn conveyor(
        &mut self,
        p: Point,
        dir: Direction,
        kind: Option<&'static str>,
    ) -> Option<()> {
        if !self.free(p) {
            return None;
        }
        self.surface[self.shape.index(p)] = Space::Transport;
        self.belts.push((p, dir, kind));
        Some(())
    }
    fn add_site(&mut self, net: usize, s: Site<'a>) {
        match s.kind {
            Kind::Arm(a) => self.arm(a),
            Kind::Chute(d, m) => self.chutes[m] = Some(d),
            Kind::Import(d) => {
                if self.ports.last() != Some(&(net, s.at, d, false)) {
                    self.ports.push((net, s.at, d, false))
                }
            }
            Kind::Export(d) => self.ports.push((net, s.at, d, true)),
            Kind::Tail(_) | Kind::Fixed(_) | Kind::Closed => {}
        }
    }
    pub(super) fn inlets(&self) -> Vec<Site<'a>> {
        let mut choices = vec![];
        let mut add = |at, dir| {
            if self.free(at) {
                choices.push(Site {
                    at,
                    kind: Kind::Import(dir),
                    pin: 0,
                    cost: 0,
                });
            }
        };
        let f = self.shape;
        for y in 0..f.h {
            add(Point(0, y), East);
        }
        if self.perimeter {
            for y in 0..f.h {
                add(Point(f.w - 1, y), West);
            }
            for x in 1..f.w - 1 {
                add(Point(x, 0), South);
                add(Point(x, f.h - 1), North);
            }
        }
        choices
    }
    /// Pick both contacts at once. Only the final tile is left unbuilt:
    /// its direction depends on the next contact selected by the router.
    pub fn extend(
        &mut self,
        net: usize,
        start: &[Site<'a>],
        target: &[Site<'a>],
    ) -> Option<(Point, Site<'a>)> {
        self.reach_contact(net, start, target, false)
    }

    /// A hand can use either mouth of a tunnel. When the exit is the
    /// final pickup there need not be another surface tile beyond it.
    pub(super) fn reach_contact(
        &mut self,
        net: usize,
        start: &[Site<'a>],
        target: &[Site<'a>],
        last_pickup: bool,
    ) -> Option<(Point, Site<'a>)> {
        if target.is_empty() || start.is_empty() {
            return None;
        }
        let f = self.shape;
        let mut head = vec![NONE; self.surface.len()];
        let mut links = Vec::with_capacity(target.len());
        for (j, t) in target.iter().enumerate() {
            links.push(std::mem::replace(&mut head[f.index(t.at)], j));
        }
        let mut labels = vec![EMPTY; self.surface.len() * SLOT];
        let mut heap = BinaryHeap::new();
        for (first, s) in start.iter().enumerate() {
            let via = match s.kind {
                Kind::Tail(Some(d)) => d.as_u8() as usize / 4,
                _ => 4,
            };
            let id = f.index(s.at) * SLOT + via;
            if s.cost < labels[id].cost {
                labels[id] = Label {
                    from: NONE,
                    first,
                    cost: s.cost,
                };
                heap.push(Reverse((s.cost, id)));
            }
        }
        let mut win = (u32::MAX, NONE, NONE, None);
        while let Some(Reverse((cost, id))) = heap.pop() {
            if cost >= win.0 {
                break;
            }
            let Label {
                from,
                first,
                cost: best,
            } = labels[id];
            if cost != best {
                continue;
            }
            let src = start[first];
            let via = DIRS.get(id % SLOT).copied();
            let here = f.point(id / SLOT);
            let mut j = head[id / SLOT];
            while j != NONE {
                let goal = target[j];
                let total = cost + goal.cost;
                if total < win.0
                    && !matches!(goal.kind,Kind::Export(d)|Kind::Fixed(d) if via==Some(d.opposite()))
                    && !(matches!(src.kind, Kind::Import(_))
                        && from == NONE
                        && matches!(goal.kind, Kind::Export(_)))
                    && goal
                        .hand()
                        .is_none_or(|h| Some(h) != src.hand() && !path_uses(f, &labels, id, h))
                {
                    win = (total, id, j, None);
                }
                j = links[j];
            }
            // A reserved run entry is a destination, never a
            // through tile on the approach to another run.
            if head[id / SLOT] != NONE && matches!(target[head[id / SLOT]].kind, Kind::Fixed(_)) {
                continue;
            }
            for (k, d) in DIRS.iter().copied().enumerate() {
                if via == Some(d.opposite())
                    || from == NONE && matches!(src.kind, Kind::Import(face) if d!=face)
                {
                    continue;
                }
                let turn = via.is_some() && via != Some(d);
                let next = here.step(d, 1);
                if !f.inside(next) {
                    continue;
                }
                let mut visit = |q: Point, v: u32, labels: &mut [Label], limit: u32| {
                    let to = f.index(q) * SLOT + k;
                    if v < labels[to].cost && v < limit {
                        labels[to] = Label {
                            from: id,
                            first,
                            cost: v,
                        };
                        heap.push(Reverse((v, to)));
                    }
                };
                let open =
                    |p: Point| self.surface[f.index(p)] == Space::Free && src.hand() != Some(p);
                if open(next) {
                    visit(
                        next,
                        cost + 10 + if turn { 4 } else { 0 },
                        &mut labels,
                        win.0,
                    );
                }
                let entrance =
                    self.compact_contacts && matches!(src.kind, Kind::Arm(_) | Kind::Tail(_));
                if turn || (from == NONE && !entrance) || self.tunnel[id / SLOT] & axis(d) != 0 {
                    continue;
                }
                for gap in 1..=self.problem.belt.max_underground_gap {
                    let cover = here.step(d, gap);
                    let out = here.step(d, gap + 1);
                    let end = here.step(d, gap + 2);
                    if !f.inside(end)
                        || self.tunnel[f.index(cover)] & axis(d) != 0
                        || self.tunnel[f.index(out)] & axis(d) != 0
                    {
                        break;
                    }
                    if !open(out) {
                        continue;
                    }
                    let jump = cost + 30 + gap as u32 * 3;
                    if open(end) {
                        visit(end, jump, &mut labels, win.0);
                    }
                    // The label for a normal jump belongs to the tile
                    // *after* the exit. Keep a separate winning edge for
                    // a hand on the exit itself. Reconstruct both mouths.
                    if !self.compact_contacts || !last_pickup && !open(end) || jump >= win.0 {
                        continue;
                    }
                    let mut j = head[f.index(out)];
                    while j != NONE {
                        let goal = target[j];
                        let total = jump + goal.cost;
                        if total < win.0
                            && let Kind::Arm(arm) = goal.kind
                            && Some(arm.at) != src.hand()
                            && (last_pickup || arm.at != end)
                            && !path_uses(f, &labels, id, arm.at)
                        {
                            win = (total, id, j, Some(d));
                        }
                        j = links[j];
                    }
                }
            }
        }
        let (_, mut id, j, exit) = win;
        if id == NONE {
            return None;
        }
        let src = start[labels[id].first];
        let end = target[j];
        let via = DIRS.get(id % SLOT).copied();
        self.add_site(net, src);
        self.add_site(net, end);
        if let Some(d) = exit {
            let input = f.point(id / SLOT);
            self.distance += input.dist(end.at);
            self.place_tunnel(input, end.at, d)?;
            if last_pickup {
                self.ends.push(ends::End {
                    belt: self.belts.len() - 1,
                    arrival: Some(d),
                    fixed: Some(d),
                    prefer: None,
                    pickup: true,
                });
            }
        }
        while labels[id].from != NONE {
            let prev = labels[id].from;
            let a = f.point(prev / SLOT);
            let b = f.point(id / SLOT);
            let d = DIRS[id % SLOT];
            let n = a.dist(b);
            self.distance += n;
            if n == 1 {
                self.conveyor(a, d, None)?;
            } else {
                self.place_tunnel(a, b.step(d, -1), d)?;
            }
            id = prev;
        }
        if let Some(d) = exit {
            let next = if last_pickup {
                Site {
                    kind: Kind::Closed,
                    cost: 0,
                    ..end
                }
            } else {
                Site {
                    at: end.at.step(d, 1),
                    kind: Kind::Tail(Some(d)),
                    cost: 0,
                    ..end
                }
            };
            return Some((src.at, next));
        }
        let kind = match end.kind {
            Kind::Export(d) | Kind::Fixed(d) => {
                self.conveyor(end.at, d, None)?;
                end.kind
            }
            _ if matches!(src.kind, Kind::Import(_)) && src.at == end.at => src.kind,
            _ => Kind::Tail(via),
        };
        Some((
            src.at,
            Site {
                kind,
                cost: 0,
                ..end
            },
        ))
    }

    fn place_tunnel(&mut self, input: Point, output: Point, d: Direction) -> Option<()> {
        self.conveyor(input, d, Some("input"))?;
        self.conveyor(output, d, Some("output"))?;
        for i in 0..=input.dist(output) {
            let mask = &mut self.tunnel[self.shape.index(input.step(d, i))];
            if *mask & axis(d) != 0 {
                return None;
            }
            *mask |= axis(d);
        }
        Some(())
    }

    // Enumerate a full, directional splitter footprint before routing
    // to its main input. Merges need one additional approach tile.
    fn junction(&mut self, i: usize, start: &[Site<'a>], merge: bool) -> Option<Junction> {
        let f = self.shape;
        let net = &self.problem.nets[i];
        let mut choices = vec![];
        let mut goals = vec![];
        for index in 0..self.surface.len() {
            if self.surface[index] != Space::Free {
                continue;
            }
            let at = f.point(index);
            for (k, d) in DIRS.into_iter().enumerate() {
                let head = at.step(d, 1);
                let feed = head.step(d, 1);
                if !self.free(head) || !self.free(feed) {
                    continue;
                }
                // A filtered spur may collect complementary production
                // for an exported item that has no internal consumer.
                let dist = net
                    .sinks
                    .iter()
                    .map(|t| feed.dist(f.rects[t.machine].center()))
                    .min()
                    .unwrap_or(0);
                for turn in [1, 3] {
                    let spare = head.step(DIRS[(k + turn) % 4], 1);
                    let spill = spare.step(d, 1);
                    if !self.free(spare) || !self.free(spill) {
                        continue;
                    }
                    let cost = if merge {
                        let inlet = spare.step(d, -1);
                        if !self.free(inlet) {
                            continue;
                        }
                        dist * 5 + inlet.0 * 4
                    } else {
                        let border = spill.1.min(f.h - 1 - spill.1).min(f.w - 1 - spill.0);
                        dist * 4 + border * 3
                    };
                    goals.push(Site {
                        at,
                        kind: Kind::Fixed(d),
                        pin: choices.len(),
                        cost: cost as u32,
                    });
                    choices.push(Junction {
                        head,
                        spare,
                        d,
                        left: turn == 1,
                    });
                }
            }
        }
        let (_, choice) = self.extend(i, start, &goals)?;
        let selected = choices[choice.pin];
        let Junction { head, spare, d, .. } = selected;
        // The winning path may traverse a tile the junction needs.
        if ![head, spare, head.step(d, 1), spare.step(d, 1)]
            .into_iter()
            .all(|p| self.free(p))
        {
            return None;
        }
        self.surface[f.index(head)] = Space::Transport;
        self.surface[f.index(spare)] = Space::Transport;
        Some(selected)
    }

    /// A raw import may only make up a local shortfall. Hold the spare
    /// output clear to avoid a path around the input priority.
    pub fn merge(&mut self, i: usize, start: &[Site<'a>]) -> Option<Site<'a>> {
        let f = self.shape;
        let j = self.junction(i, start, true)?;
        let feed = j.head.step(j.d, 1);
        let inlet = j.spare.step(j.d, -1);
        if !self.free(inlet) {
            return None;
        }
        self.surface[f.index(feed)] = Space::Transport;
        self.surface[f.index(j.spare.step(j.d, 1))] = Space::End;
        self.joins.push((i, j));
        let mut supply = self.inlets();
        supply.retain(|s| s.at != inlet || matches!(s.kind,Kind::Import(face) if face==j.d));
        self.extend(
            i,
            &supply,
            &[Site {
                at: inlet,
                kind: Kind::Fixed(j.d),
                pin: 0,
                cost: 0,
            }],
        )?;
        self.surface[f.index(feed)] = Space::Free;
        Some(Site {
            at: feed,
            kind: Kind::Tail(Some(j.d)),
            pin: 0,
            cost: 0,
        })
    }

    // Sorting sends the selected material to the spur. Overflow sends
    // only excess to the spur, giving all local consumers priority.
    pub fn fork(
        &mut self,
        i: usize,
        start: &[Site<'a>],
        sort: bool,
    ) -> Option<(Site<'a>, Site<'a>)> {
        let j = self.junction(i, start, false)?;
        let from = |p: Point| Site {
            at: p.step(j.d, 1),
            kind: Kind::Tail(Some(j.d)),
            pin: 0,
            cost: 0,
        };
        let relief = from(j.spare);
        self.surface[self.shape.index(relief.at)] = Space::Transport;
        self.dividers.push((
            j.origin(),
            j.d,
            Some(j.priority(sort)),
            sort.then_some(self.problem.nets[i].key),
        ));
        Some((from(j.head), relief))
    }
    /// Two one-sided collection paths approach an outward-facing belt
    /// from opposite sides. The junction and approaches are *inside*
    /// the production rectangle and own just one boundary terminal.
    pub fn pair(&mut self, i: usize, j: usize) -> Option<()> {
        let f = self.shape;
        let mut best = None;
        for (d, n) in [(East, f.h), (North, f.w), (South, f.w)] {
            let side = if d == East { North } else { West };
            for t in 1..n - 1 {
                let p = match d {
                    East => Point(f.w - 1, t),
                    North => Point(t, 0),
                    _ => Point(t, f.h - 1),
                };
                let center = p.step(d, -1);
                if !self.free(p)
                    || !self.free(center)
                    || !self.free(center.step(side, 1))
                    || !self.free(center.step(side, -1))
                {
                    continue;
                }
                for s in [side, side.opposite()] {
                    let score = |m: usize, v: Direction| {
                        self.problem.nets[m]
                            .sources
                            .iter()
                            .map(|pin| f.rects[pin.machine].center().dist(center.step(v, 1)))
                            .sum::<i32>()
                    };
                    let cost = score(i, s) + score(j, s.opposite());
                    if best.is_none_or(|(c, ..): (i32, _, _, _)| cost < c) {
                        best = Some((cost, p, d, s));
                    }
                }
            }
        }
        let (_, p, d, side) = best?;
        let center = p.step(d, -1);
        self.conveyor(center, d, None)?;
        self.conveyor(p, d, None)?;
        self.ports.push((i, p, d, true));
        for (m, s) in [(i, side), (j, side.opposite())] {
            let at = center.step(s, 1);
            self.surface[f.index(at)] = Space::End;
            self.outlets.insert(
                m,
                Site {
                    at,
                    kind: Kind::Fixed(s.opposite()),
                    pin: 0,
                    cost: 0,
                },
            );
        }
        Some(())
    }
    pub fn resume(&mut self, site: Site<'a>) {
        self.surface[self.shape.index(site.at)] = Space::Free;
    }
    /// A nearly saturated hand can lose a whole swing to tracking
    /// items on an inside bend. When possible, turn the dead end away
    /// from the pickup, or leave the final belt straight.
    fn busy_pickup(&self, net: usize, arm: Arm<'a>) -> Option<Direction> {
        let p = self.problem;
        let [pin] = p.nets[net].sinks.as_slice() else {
            return None;
        };
        if p.parts.options.belt_stack_size != 1 {
            return None;
        }
        let limit = p
            .parts
            .ports
            .hand_limit_for_item(p.nets[net].key, arm.limit);
        let rate = p.parts.ports.moving_lane_rate(
            arm.name,
            p.parts.options.tech_bonuses,
            limit,
            p.parts.speed,
        )?;
        (pin.rate > rate + EPS).then_some(arm.pickup)
    }

    /// Apply pressure close to the last drop. A distant gate can
    /// store many extra batches and extend the control circuit beyond
    /// wire reach. Only consider belts on this final path, even when
    /// the whole gap to the outlet is underground.
    pub(super) fn export(
        &mut self,
        net: usize,
        start: &[Site<'a>],
        goals: &[Site<'a>],
        metered: bool,
    ) -> Option<()> {
        let begin = self.belts.len();
        let (unload, outlet) = self.extend(net, start, goals)?;
        let n = &self.problem.nets[net];
        if !n.sinks.is_empty() {
            return Some(());
        }
        if !metered {
            self.release.insert(n.key, (unload.0, unload.1));
            return Some(());
        }
        // extend appends the reversed path first, then the terminal.
        // Without an override, the quota controller uses the outlet.
        let (_, reverse) = self.belts[begin..].split_last()?;
        if let Some(&(Point(x, y), _, _)) = reverse
            .iter()
            .rev()
            .find(|b| b.0 != unload && b.2.is_none())
        {
            self.movable.insert(n.key, (x, y));
        }
        debug_assert_ne!(outlet.at, unload);
        Some(())
    }

    pub fn cap(&mut self, net: usize, tail: Site<'_>) -> Option<()> {
        let (arrival, fixed) = match tail.kind {
            Kind::Export(_) | Kind::Closed => return Some(()),
            Kind::Tail(via) => (via, None),
            Kind::Import(face) => (None, Some(face)),
            _ => (None, None),
        };
        let arm = self.arms.last().copied().filter(|arm| {
            self.problem
                .parts
                .ports
                .inserter_reach(arm.name)
                .is_some_and(|r| arm.at.step(arm.pickup, r) == tail.at)
        });
        let prefer = arm.and_then(|a| self.busy_pickup(net, a));
        let belt = self.belts.len();
        let (d, reserve) = if self.compact_contacts {
            // Only the terminal tile is occupied for now. Its direction
            // will be chosen jointly with any neighbouring dead ends.
            (fixed.or(arrival).unwrap_or(North), None)
        } else {
            let mut choice = None;
            for d in DIRS {
                if fixed.is_some_and(|face| d != face) || arrival == Some(d.opposite()) {
                    continue;
                }
                let q = tail.at.step(d, 1);
                if !self.shape.inside(q) {
                    continue;
                }
                match self.surface[self.shape.index(q)] {
                    Space::Solid => {
                        choice = Some((d, None));
                        break;
                    }
                    Space::Free | Space::End => choice = Some((d, Some(q))),
                    Space::Transport => {}
                }
            }
            choice?
        };
        self.conveyor(tail.at, d, None)?;
        if let Some(q) = reserve {
            self.surface[self.shape.index(q)] = Space::End;
        }
        if self.compact_contacts || prefer.is_some() {
            self.ends.push(ends::End {
                belt,
                arrival,
                fixed,
                prefer,
                pickup: self.compact_contacts
                    && arm.is_some()
                    && arrival.is_some_and(|d| self.shape.inside(tail.at.step(d, 1))),
            });
        }
        Some(())
    }

    fn machines(&self, rotation: usize) -> Result<Assembly> {
        let problem = self.problem;
        let mut a = empty_assembly(problem.base);
        for (id, (b, r)) in problem.units.iter().zip(&self.shape.rects).enumerate() {
            let Point(x, y) = r.p;
            let dir = if b.is_direct_drop {
                East
            } else if b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty() {
                North
            } else if r.w == r.h {
                let mut turn = rotation;
                if problem.units.len() > 20 {
                    for j in [id.checked_sub(1), Some(id + 1)].into_iter().flatten() {
                        if let Some(neighbor) = self.shape.rects.get(j)
                            && problem.units[j].index == b.index
                        {
                            if neighbor.p.0 == x && (neighbor.p.1 - y).abs() == r.h {
                                turn = rotation | 1;
                            } else if neighbor.p.1 == y && (neighbor.p.0 - x).abs() == r.w {
                                turn = rotation & 2;
                            }
                        }
                    }
                }
                DIRS[turn % 4]
            } else {
                DIRS[rotation % 2 * 2]
            };
            machine(&mut a, b, problem.parts, x, y, dir)?;
            record(&mut a, b, x, y, y + r.h - 1);
            a.report
                .branch_layouts
                .last_mut()
                .unwrap()
                .used_free_routing = true;
        }
        beacon::place(&mut a, &self.shape.towers)?;
        Ok(a)
    }
    pub fn pipes(&mut self, rotation: usize) -> Result<()> {
        let mut a = self.machines(rotation)?;
        a.report.fluid_ports = pipes::connect_network(
            &mut a.grid,
            &a.plan,
            &a.report,
            self.shape.w,
            self.shape.h,
            self.problem.parts.ports,
            false,
        )?;
        for ((x, y), _) in a.grid.belt_obstacles() {
            self.surface[self.shape.index(Point(x, y))] = Space::Solid;
        }
        self.assembly = Some(a);
        Ok(())
    }
    pub fn finish(mut self, minimum: usize) -> Result<Candidate> {
        self.spread_drops();
        if let Some(board) = self.straight_pickups()
            && let Ok(c) = board.materialize(minimum)
        {
            return Ok(c);
        }
        self.materialize(minimum)
    }
    fn materialize(mut self, minimum: usize) -> Result<Candidate> {
        let problem = self.problem;
        let mut a = match self.assembly.take() {
            Some(a) => a,
            None => self.machines(0)?,
        };
        for ((b, (id, _, _)), dir) in problem.units.iter().zip(&a.machines).zip(&self.chutes) {
            if b.is_direct_drop {
                a.grid.entities[*id as usize - 1].direction =
                    Some(dir.ok_or("缺少直落口")?.as_u8());
            }
        }
        for (d, Point(x, y)) in self.deliveries {
            let name = problem
                .parts
                .ports
                .output_container()
                .ok_or("没有可用的成品箱")?;
            let entity = a
                .grid
                .place_rect(name, x, y, 1, 1, None, |_| {})
                .map_err(|e| e.to_string())?;
            a.report.output_chests.push(crate::OutputChest {
                resource: d.key.to_owned(),
                rate: d.rate,
                entity,
            });
        }
        for arm in self.arms {
            a.grid
                .place_rect(arm.name, arm.at.0, arm.at.1, 1, 1, Some(arm.pickup), |e| {
                    e.override_stack_size = arm.limit;
                    if let Some(key) = arm.filter {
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
        let stops = ends::resolve(
            &self.ends,
            &mut self.belts,
            |q| self.shape.inside(q) && self.surface[self.shape.index(q)] != Space::Transport,
            problem.belt.max_underground_span(),
        )
        .ok_or("带尾无法隔离")?;
        for (index, (Point(x, y), d, kind)) in self.belts.into_iter().enumerate() {
            if let Some(side) = kind {
                let id = a
                    .grid
                    .place_underground_spec(&problem.belt, x, y, d, side)
                    .map_err(|e| e.to_string())?;
                if stops.contains(&index) {
                    a.report.underground_terminals.push(id);
                }
            } else {
                belt(&mut a.grid, &problem.belt, x, y, d)?;
            }
        }
        for (Point(x, y), d, priority, key) in self.dividers {
            splitter(&mut a.grid, &problem.belt, x, y, d, priority, key)?;
        }
        for (i, j) in self.joins {
            let Point(x, y) = j.origin();
            let (w, h) = if matches!(j.d, East | West) {
                (1, 2)
            } else {
                (2, 1)
            };
            a.grid
                .place_rect(&problem.belt.splitter_name, x, y, w, h, Some(j.d), |e| {
                    e.input_priority = Some(j.priority(false).into());
                })
                .map_err(|e| e.to_string())?;

            // Splitters prioritize each lane separately. An inserter can
            // keep picking the near lane from outside while a local
            // coproduct queues forever on the far lane. Pause the import
            // while either lane of the local approach contains stock.
            if problem.parts.options.pace_recovery
                && problem
                    .parts
                    .ports
                    .clock_lane_rates
                    .contains_key(&problem.belt.belt_name)
            {
                let id = |p: Point| {
                    a.grid
                        .entity_at(p.0, p.1)
                        .map(|e| e.entity_number)
                        .ok_or("缺少优先汇流入口")
                };
                a.report
                    .metered_inputs
                    .push(crate::layout::freshness::MeteredFeed {
                        terminal: false,
                        item: problem.nets[i].key.to_owned(),
                        gate: id(j.spare.step(j.d, -1))?,
                        readers: vec![id(j.head.step(j.d, -1))?],
                        limit: 1,
                        output_arm: None,
                        outlet: None,
                    });
            }
        }
        for (i, Point(x, y), d, out) in self.ports {
            let net = &problem.nets[i];
            if out {
                network::port(&mut a, net.key, net.export, x, y, d);
            } else {
                a.connector(net.key, net.supply, false, (x, y), d);
            }
        }
        for (i, arm, buffer) in self.buffers {
            let net = &problem.nets[i];
            let e = a.grid.entity_at(arm.0, arm.1).ok_or("缺少补料臂")?;
            let reach = problem
                .parts
                .ports
                .inserter_reach(&e.name)
                .ok_or("未知臂长")?;
            let d = e
                .direction
                .and_then(Direction::from_u8)
                .ok_or("缺少补料方向")?;
            let tap = arm.step(d, -reach);
            let reader = a.grid.entity_at(tap.0, tap.1).ok_or("缺少补料传送带")?;
            let (terminal, limit) = buffer.meter(net, &a.grid, problem.parts, tap);
            a.report
                .metered_inputs
                .push(crate::layout::freshness::MeteredFeed {
                    terminal,
                    item: net.key.to_owned(),
                    gate: e.entity_number,
                    readers: vec![reader.entity_number],
                    limit,
                    output_arm: Some(e.name.clone()),
                    outlet: None,
                });
        }
        // Moving the counters also moves the combinators and can change
        // the pole network. Compare complete, wired layouts. Prefer a short
        // queue at the last unloading hand when both footprints tie.
        if self.movable.is_empty() {
            return complete_controls(a, minimum, problem, self.shape, &self.release);
        }
        let mut near = self.release.clone();
        near.extend(self.movable);
        let local = complete_controls(a.clone(), minimum, problem, self.shape, &near);
        let edge = complete_controls(a, minimum, problem, self.shape, &self.release);
        match (local, edge) {
            (Ok(l), Ok(r)) if r.layout.compact_score() < l.layout.compact_score() => Ok(r),
            (l, r) => l.or(r),
        }
    }
}

fn complete_controls(
    mut a: Assembly,
    minimum: usize,
    problem: &Problem<'_>,
    shape: &Floor,
    release: &BTreeMap<&str, (i32, i32)>,
) -> Result<Candidate> {
    let options = problem.parts.options;
    crate::layout::quota::place(
        &mut a.grid,
        &mut a.report,
        &a.plan,
        options,
        problem.parts.ports,
        (shape.w, shape.h),
        release,
    )?;
    crate::layout::duty::place(
        &mut a.grid,
        &a.plan,
        &mut a.report,
        problem.parts.ports,
        options,
        (shape.w, shape.h),
        None,
    )?;
    let mut c = a.complete(minimum, problem.parts, shape.w, shape.h)?;
    crate::layout::fluid_control::attach(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        problem.parts.ports,
        options,
    );
    crate::layout::fluid_control::attach_terminals(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        problem.parts.ports,
    )?;
    crate::layout::freshness::limit_inputs(
        &mut c.blueprint,
        &mut c.layout,
        &c.plan,
        problem.parts.ports,
        options,
    );
    if !c.layout.unmetered_inputs.is_empty() {
        return Err("补料臂无法连接".into());
    }
    if let Some(counter) = &c.layout.export_quota {
        counter.wire(&mut c.blueprint, options)?;
    }
    c.layout.total_wires = c.blueprint.wires.len();
    Ok(c)
}

fn path_uses(f: &Floor, labels: &[Label], mut id: usize, p: Point) -> bool {
    loop {
        if id / SLOT == f.index(p) {
            return true;
        }
        let prev = labels[id].from;
        if prev == NONE {
            return false;
        }
        let q = f.point(id / SLOT);
        if f.point(prev / SLOT).dist(q) > 1 && p == q.step(DIRS[id % SLOT], -1) {
            return true;
        }
        id = prev;
    }
}

#[cfg(test)]
mod buffer_tests {
    use super::*;

    #[test]
    fn a_refill_counts_the_demand_in_flight_and_only_one_tile_at_a_shared_drop() {
        let options = crate::LayoutOptions {
            belt_tier: crate::layout::BeltTier::Turbo,
            belt_stack_size: 4,
            ..Default::default()
        };
        let ports = crate::FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
        let spec = options.effective_belt_spec();
        let parts = Parts {
            ports: &ports,
            options: &options,
            speed: spec.items_per_sec,
        };
        let mut grid = GridBuilder::new();
        // On a four-layer 60/s belt these 75 tiles take ten seconds.
        for x in 0..75 {
            grid.place_belt_spec(&spec, x, 0, East).unwrap();
        }
        let pin = |machine, rate| Pin {
            machine,
            rate,
            shared: false,
        };
        let mut net = Net {
            key: "shard@fine",
            sources: vec![pin(0, 3.), pin(1, 1.)],
            sinks: vec![pin(2, 4.)],
            supplement: vec![1],
            ..Default::default()
        };
        let read = |kind: Buffer, net: &Net<'_>, x| kind.meter(net, &grid, &parts, Point(x, 0));
        // The co-product and the make-up arm share a whole-line reader.
        assert_eq!(read(Buffer::Supplement, &net, 0), (false, 48));
        assert_eq!(read(Buffer::Supplement, &net, 74), (false, 16));
        assert_eq!(read(Buffer::Fixed(1), &net, 0), (false, 1));
        net.sinks.push(pin(3, 1.));
        assert_eq!(read(Buffer::Supplement, &net, 0), (true, 1));
        net.supply = 1.;
        assert_eq!(read(Buffer::Supplement, &net, 0), (false, 18));
    }
}
