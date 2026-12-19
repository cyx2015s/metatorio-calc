//! Collapse a run of touching machines into one routing obligation.
//! Only reserve lanes with a complete, collision-free pickup pattern.
//! Both ends are still attached by the ordinary obstacle-aware router.
use super::route::{Arm, Board, Kind, Site, Space};
use super::*;
use placement::Random;

#[derive(Clone, Copy)]
pub(super) struct Run {
    head: Point,
    tail: Point,
    along: Direction,
}

impl<'a> Board<'a> {
    /// A run has a fixed through direction. Only the final tile is
    /// available for the next route to choose its heading.
    pub(super) fn start_run(&mut self, r: Run, first: bool) -> Option<Site<'a>> {
        if first {
            self.surface[self.shape.index(r.head)] = Space::Free;
            self.conveyor(r.head, r.along, None)?;
        }
        self.surface[self.shape.index(r.tail)] = Space::Free;
        Some(Site {
            at: r.tail,
            kind: Kind::Tail(Some(r.along)),
            cost: 0,
            pin: 0,
        })
    }
    pub(super) fn end_run(&mut self, r: Run, pin: usize) -> Site<'a> {
        self.surface[self.shape.index(r.head)] = Space::Free;
        Site {
            at: r.head,
            kind: Kind::Fixed(r.along),
            cost: 0,
            pin,
        }
    }

    fn bundle(
        &mut self,
        ids: std::ops::Range<usize>,
        net_id: usize,
        along: Direction,
        side: Direction,
        reach: i32,
        aligned: bool,
    ) -> bool {
        let problem = self.problem;
        let parts = problem.parts;
        let net = &problem.nets[net_id];
        let out = net.sources.iter().any(|p| ids.contains(&p.machine));
        let pins = if out { &net.sources } else { &net.sinks };
        let mut arms = vec![];
        let mut head: Option<Point> = None;
        let mut tail = None;

        for id in ids.clone() {
            let Some(pin) = pins.iter().find(|p| p.machine == id) else {
                return false;
            };
            // Shared contacts need an independent place in the visit order.
            if pin.shared {
                return false;
            }
            let Some((name, count)) = parts.hands(reach, out, net.key, pin.rate) else {
                return false;
            };
            if reach == 2
                && pin.rate
                    > 0.87
                        * f64::from(count)
                        * parts.ports.arm_rate(name, parts.options.tech_bonuses)
            {
                return false;
            }
            let filter = out && problem.units[id].item_outputs.len() > 1;
            if filter && !parts.ports.can_filter(name) {
                return false;
            }
            let r = self.shape.rects[id];
            let start = Point(
                r.p.0 + if side == East { r.w - 1 } else { 0 },
                r.p.1 + if side == South { r.h - 1 } else { 0 },
            );
            let len = if along == East { r.w } else { r.h };
            let before = arms.len();
            for offset in 0..len {
                let edge = start.step(along, offset);
                let at = edge.step(side, 1);
                let tap = at.step(side, reach);
                if !self.free(tap) || !self.free(at) || !r.contains(at.step(side, -reach)) {
                    continue;
                }
                head.get_or_insert(tap);
                tail = Some(tap);

                arms.push(Arm {
                    at,
                    pickup: if out { side.opposite() } else { side },
                    name,
                    filter: filter.then_some(net.key),
                    limit: parts.hand_limit(name, out, count, pin.rate),
                });
                if arms.len() - before == count as usize {
                    break;
                }
            }
            if arms.len() - before != count as usize {
                return false;
            }
        }
        let (Some(first), Some(last)) = (head, tail) else {
            return false;
        };
        let reversed = if out && net.export <= EPS {
            let center = net
                .sinks
                .iter()
                .map(|p| self.shape.rects[p.machine].center())
                .min_by_key(|to| to.dist(first).min(to.dist(last)));
            center.is_some_and(|to| to.dist(first) < to.dist(last))
        } else if !out && net.supply <= EPS {
            let center = net
                .sources
                .iter()
                .map(|p| self.shape.rects[p.machine].center())
                .min_by_key(|to| to.dist(first).min(to.dist(last)));
            center.is_some_and(|to| to.dist(first) > to.dist(last))
        } else if aligned && !out && net.sinks.len() == ids.len() {
            // Feed the outlying bank from its nearest end. Neighbours
            // using the same face can now take different raw materials
            // from opposite ends without an extra return path.
            if along == East {
                first.0 + last.0 >= self.shape.w
            } else {
                first.1 + last.1 >= self.shape.h
            }
        } else {
            false
        };
        let (first, last, along) = if reversed {
            (last, first, along.opposite())
        } else {
            (first, last, along)
        };
        let length = first.dist(last);
        if length == 0
            || first.step(along, length) != last
            || !(0..=length).all(|i| self.free(first.step(along, i)))
        {
            return false;
        }
        // Keep clearance at the entry. A dead end is allowed at the
        // last pickup but must not point directly into a foreign belt.
        if ![along.opposite(), side, side.opposite()]
            .iter()
            .any(|&dir| self.free(first.step(dir, 1)))
        {
            return false;
        }
        for arm in arms {
            self.arm(arm);
        }
        for k in 1..length {
            self.conveyor(first.step(along, k), along, None)
                .expect("reserved straight segment");
        }
        self.distance += length;
        self.surface[self.shape.index(first)] = Space::End;
        self.surface[self.shape.index(last)] = Space::End;
        self.runs.insert(
            (net_id, ids.start),
            Run {
                head: first,
                tail: last,
                along,
            },
        );
        self.served.extend(ids.skip(1).map(|m| (net_id, m)));
        true
    }

    pub(super) fn reserve_runs(&mut self, pending: &[usize], rng: &mut Random, aligned: bool) {
        let p = self.problem;
        let f = self.shape;
        let mut first = 0;
        while first + 1 < p.units.len() {
            let a = f.rects[first];
            let b = f.rects[first + 1];
            let (along, pitch, mut sides) = if a.p.step(East, a.w) == b.p {
                (East, a.w, [North, South])
            } else if a.p.step(South, a.h) == b.p {
                (South, a.h, [West, East])
            } else {
                first += 1;
                continue;
            };
            let mut end = first + 1;
            while end < p.units.len()
                && p.units[end].index == p.units[first].index
                && f.rects[end].p == a.p.step(along, pitch * (end - first) as i32)
            {
                end += 1;
            }
            if end - first >= 2 {
                let mut todo = pending
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let t = &p.nets[i];
                        t.supplement.is_empty()
                            && !t.isolated
                            && t.pins().any(|pin| pin.machine == first)
                    })
                    .collect::<Vec<_>>();
                rng.shuffle(&mut todo);
                todo.sort_by_key(|&i| {
                    let net = &p.nets[i];
                    let fast = net.pins().any(|pin| pin.machine == first && pin.rate > 1.5);
                    (!fast, net.sinks.is_empty())
                });
                if aligned {
                    todo.sort_by_key(|&i| {
                        p.nets[i].sources.is_empty() || p.nets[i].sinks.is_empty()
                    });
                }
                for i in todo {
                    rng.shuffle(&mut sides);
                    let [a_side, b_side] = sides;
                    let mut faces = [(a_side, 1), (b_side, 1), (a_side, 2), (b_side, 2)];
                    if aligned {
                        // Matching a reserved lane avoids two bends and often
                        // an entire return belt. With no reservation yet,
                        // choose a track the opposite bank can also reach.
                        let cross = |q: Point| if along == South { q.0 } else { q.1 };
                        let width = |r: Rect| if along == South { r.w } else { r.h };
                        let net = &p.nets[i];
                        let prior = self
                            .runs
                            .iter()
                            .filter(|((j, _), _)| *j == i)
                            .map(|(_, r)| cross(r.head))
                            .collect::<Vec<_>>();
                        let local = net.supply > EPS && net.sinks.len() == end - first;
                        faces.sort_by_key(|&(side, reach)| {
                            let line = cross(a.p)
                                + if matches!(side, West | North) {
                                    -reach - 1
                                } else {
                                    width(a) + reach
                                };
                            let cost = net
                                .pins()
                                .filter(|pin| !(first..end).contains(&pin.machine))
                                .map(|pin| {
                                    let z = f.rects[pin.machine];
                                    let pos = line - cross(z.p);
                                    let r = (-pos - 1).max(pos - width(z));
                                    if (1..=2).contains(&r) { r - 1 } else { 6 }
                                })
                                .sum::<i32>();
                            let turns = prior.iter().map(|a| (*a - line).abs()).sum::<i32>();
                            let length = if local { 3 - reach } else { reach };
                            (turns, cost, length)
                        });
                    }
                    for (side, reach) in faces {
                        if self.bundle(first..end, i, along, side, reach, aligned) {
                            break;
                        }
                    }
                }
            }
            first = end;
        }
    }
}
