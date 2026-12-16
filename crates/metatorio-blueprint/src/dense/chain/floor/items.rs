//! Connect the material graph on one candidate floor. Try face-to-face
//! transfers before falling back to continuous collection and delivery.
use super::*;
use placement::Random;
use route::{Arm, Board, Kind, Site};

fn handoff<'a>(board: &mut Board<'a>, net: &Net<'a>, a: Pin, b: Pin) -> bool {
    let from = board.shape.rects[a.machine];
    let to = board.shape.rects[b.machine];
    let filter = board.problem.units[a.machine].item_outputs.len() > 1;
    let parts = board.problem.parts;
    let rate = a.rate.min(b.rate);
    for reach in [1, 2] {
        let Some((name, count)) = parts.hands(reach, false, net.key, rate) else {
            continue;
        };
        if filter && !parts.ports.can_filter(name) {
            continue;
        }
        let before = board.arms.len();
        from.edges(|p, d| {
            for step in 1..=reach {
                if board.arms.len() - before == count as usize {
                    return;
                }
                let at = p.step(d, step);
                if board.free(at)
                    && from.contains(at.step(d, -reach))
                    && to.contains(at.step(d, reach))
                {
                    board.arm(Arm {
                        at,
                        pickup: d.opposite(),
                        name,
                        filter: filter.then_some(net.key),
                        limit: None,
                    });
                }
            }
        });
        if board.arms.len() - before == count as usize {
            return true;
        }
        board.undo_arms(before);
    }
    false
}

fn direct<'a>(board: &mut Board<'a>, net: &Net<'a>) -> bool {
    if !net.handoffs() {
        return false;
    }
    let before = board.arms.len();
    for &a in &net.sources {
        for &b in &net.sinks {
            if !handoff(board, net, a, b) {
                board.undo_arms(before);
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Copy)]
pub(super) struct Need {
    pub pin: Pin,
    pub out: bool,
    pub count: i32,
}

impl<'a> Board<'a> {
    pub(super) fn sites(&self, net: &Net<'a>, need: Need, index: usize, v: &mut Vec<Site<'a>>) {
        if need.out && net.isolated {
            return mixed::Stream::drops(self, need.pin.machine, index, v);
        }
        let parts = self.problem.parts;
        let r = self.shape.rects[need.pin.machine];
        let filter = need.out && self.problem.units[need.pin.machine].item_outputs.len() > 1;
        for reach in [1, 2] {
            let Some((name, n)) = parts.hands(reach, need.out, net.key, need.pin.rate) else {
                continue;
            };
            if n > need.count || filter && !parts.ports.can_filter(name) {
                continue;
            }
            if !need.out
                && reach == 2
                && parts
                    .hands(1, false, net.key, need.pin.rate)
                    .is_some_and(|v| v.1 <= need.count)
            {
                // Near the swing limit, chasing a moving item around a
                // bend costs the long arm an appreciable part of a cycle.
                let cap = parts.ports.arm_rate(name, parts.options.tech_bonuses);
                if need.pin.rate > 0.9 * cap * f64::from(need.count) {
                    continue;
                }
            }
            let limit = parts.hand_limit(name, need.out, need.count, need.pin.rate);
            r.edges(|p, d| {
                for step in 1..=reach {
                    let at = p.step(d, step);
                    let tap = at.step(d, reach);
                    if self.free(at) && self.free(tap) && r.contains(at.step(d, -reach)) {
                        let arm = Arm {
                            at,
                            pickup: if need.out { d.opposite() } else { d },
                            name,
                            filter: filter.then_some(net.key),
                            limit,
                        };
                        v.push(Site {
                            at: tap,
                            kind: Kind::Arm(arm),
                            pin: index,
                            cost: if reach == 1 { 0 } else { 9 + step as u32 },
                        });
                    }
                }
            });
        }
    }

    fn path(&mut self, i: usize) -> Option<()> {
        let net = &self.problem.nets[i];
        let f = self.shape;
        let mut todo = Vec::new();
        for (out, pins) in [(true, &net.sources), (false, &net.sinks)] {
            for &pin in pins {
                if out && self.problem.units[pin.machine].is_direct_drop {
                    if net.isolated {
                        todo.push(Need { pin, out, count: 1 });
                    }
                    continue;
                }
                let count = [1, 2]
                    .into_iter()
                    .filter_map(|reach| {
                        self.problem
                            .parts
                            .hands(reach, out, net.key, pin.rate)
                            .map(|h| h.1)
                    })
                    .min()?;
                if count > 16 {
                    return None;
                }
                for _ in 0..count {
                    todo.push(Need { pin, out, count });
                }
            }
        }
        let mut start = vec![];
        let mut spill = None;
        let mut merge = net.supply > EPS && !net.sources.is_empty();
        let mut primary = None;
        let first_arm = self.arms.len();
        let before = self.distance;
        if let Some(s) = self.stubs.remove(&i) {
            self.resume(s);
            start.push(s);
        } else if net.supply > EPS && !merge {
            for y in 0..f.h {
                let p = Point(0, y);
                if self.free(p) {
                    start.push(Site {
                        at: p,
                        kind: Kind::Import,
                        pin: 0,
                        cost: 0,
                    });
                }
            }
        } else {
            let sources = todo.iter().take_while(|v| v.out).count();
            let start_id = (0..sources).max_by_key(|&j| {
                let p = f.rects[todo[j].pin.machine].center();
                if net.sinks.is_empty() {
                    (f.w - 1 - p.0).min(p.1.min(f.h - 1 - p.1))
                } else {
                    net.sinks
                        .iter()
                        .map(|t| p.dist(f.rects[t.machine].center()))
                        .min()
                        .unwrap()
                }
            })?;
            let first = todo.remove(start_id);
            primary = Some(first.pin.machine);
            self.sites(net, first, 0, &mut start);
        }
        let mut goals = vec![];
        while let Some(first) = todo.first() {
            if !first.out && merge {
                let feed = self.merge(i, &start)?;
                start.clear();
                start.push(feed);
                merge = false;
            }
            if !first.out && net.spill && spill.is_none() {
                let (mut feed, excess) = self.fork(i, &start, false)?;
                if net.divert {
                    let Kind::Tail(Some(d)) = feed.kind else {
                        return None;
                    };
                    // No inserter may take from the stopped belt itself.
                    self.conveyor(feed.at, d, None)?;
                    self.release.insert(net.key, (feed.at.0, feed.at.1));
                    feed.at = feed.at.step(d, 1);
                    if !self.free(feed.at) {
                        return None;
                    }
                }
                start.clear();
                start.push(feed);
                spill = Some(excess);
                primary = None;
            }
            goals.clear();
            for (j, &need) in todo
                .iter()
                .enumerate()
                .take_while(|(_, v)| v.out == first.out)
            {
                self.sites(net, need, j, &mut goals);
            }
            let (_, next) = self.extend(i, &start, &goals)?;
            let need = todo.remove(next.pin);

            if let Some(m) = primary.take()
                && net.supplement.contains(&m)
            {
                let first = self.arms[self.arms.len() - 2];
                self.buffers.push((i, first.at, 1));
            }
            if need.out && net.supplement.contains(&need.pin.machine) {
                self.buffers.push((i, self.arms.last()?.at, 1));
            }
            start.clear();
            start.push(next);
        }
        if let Some(excess) = spill {
            self.cap(*start.first()?)?;
            self.resume(excess);
            start.clear();
            start.push(excess);
        }
        if net.export > EPS || net.spill {
            goals.clear();
            let mut outlet = |p: Point, d| {
                if self.free(p) && (net.sinks.is_empty() || net.spill || start[0].at != p) {
                    goals.push(Site {
                        at: p,
                        kind: Kind::Export(d),
                        pin: 0,
                        cost: 0,
                    });
                }
            };
            for y in 0..f.h {
                outlet(Point(f.w - 1, y), East);
            }
            for x in 1..f.w {
                outlet(Point(x, 0), North);
                outlet(Point(x, f.h - 1), South);
            }
            let (unload, _) = self.extend(i, &start, &goals)?;
            // Put backpressure at the last unloading hand. Otherwise the
            // whole outgoing belt fills before a fast machine slows down.
            if net.sinks.is_empty() {
                self.release.insert(net.key, (unload.0, unload.1));
            }
        } else {
            self.cap(*start.first()?)?;
        }
        // A slow, unbranched intermediate can otherwise hold several
        // minutes of work before its producer sees backpressure. In a
        // split-and-rejoin dependency this also starves its sibling.
        if net.sinks.len() == 1
            && net.export <= EPS
            && !net.spill
            && net.supply <= EPS
            && let [p] = net.sources.as_slice()
            && !self.problem.units[p.machine].is_direct_drop
            && self.problem.units[p.machine].item_outputs.len() == 1
            && self.problem.parts.options.pace_recovery
            && self
                .problem
                .parts
                .ports
                .clock_lane_rates
                .contains_key(&self.problem.belt.belt_name)
            && self.arms.len() - first_arm == net.sinks.len() + 1
        {
            let transit = f64::from(self.distance - before) * 8.0 / self.problem.parts.speed;
            let limit = (p.rate * (transit + 5.)).ceil() as u32 + net.sinks.len() as u32;
            if limit < 4 * (self.distance - before) as u32 {
                self.buffers.push((i, self.arms[first_arm].at, limit));
            }
        }
        Some(())
    }
}

pub(super) fn connect<'a>(
    problem: &'a Problem<'a>,
    shape: &'a Floor,
    pressure: &[i32],
    rng: &mut Random,
    pass: usize,
) -> std::result::Result<Board<'a>, usize> {
    let mut board = Board::new(problem, shape);
    if problem.wet {
        board.pipes(rng.index(4)).map_err(|_| problem.nets.len())?;
    }
    let mut pending = vec![];
    if let Some(stream) = &problem.stream {
        stream.connect(&mut board, rng).ok_or(problem.nets.len())?;
    }
    for (i, net) in problem.nets.iter().enumerate() {
        if net
            .sources
            .iter()
            .any(|p| problem.units[p.machine].is_direct_drop)
        {
            if net.isolated || board.stubs.contains_key(&i) {
                pending.push(i);
            }
        } else if !direct(&mut board, net) {
            pending.push(i);
        }
    }
    rng.shuffle(&mut pending);
    pending.sort_by_key(|&i| {
        let net = &problem.nets[i];
        let size = (net.sinks.len() + net.sources.len()) as i32;
        -(if pass == 0 {
            size * 2 + pressure[i].min(6)
        } else {
            0
        })
    });
    for i in pending {
        if board.path(i).is_none() {
            return Err(i);
        }
    }
    Ok(board)
}
