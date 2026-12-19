//! One collector may visit many unrelated direct-drop machines. A
//! consumer can pick straight off the collector. Only constrained
//! internal supplies are peeled off before the final bank of outlets.
use super::*;
use items::Need;
use placement::Random;
use route::{Board, Kind, Site, Space};

#[derive(Clone)]
pub(super) struct Stream {
    stages: Vec<Stage>,
    exits: Vec<usize>,
}

#[derive(Clone)]
struct Stage {
    machines: Vec<usize>,
    // After the last possible landing, this product can be taken off.
    peel: Vec<usize>,
    taps: Vec<usize>,
}
impl Stream {
    pub(super) fn new(units: &[BranchSpec], nets: &[Net<'_>], speed: f64) -> Option<Self> {
        let mut remaining: Vec<_> = units
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (b.is_direct_drop
                    && !nets
                        .iter()
                        .any(|n| n.isolated && n.sources.iter().any(|p| p.machine == i)))
                .then_some(i)
            })
            .collect();
        let mut next = vec![];
        let mut exits = vec![];
        let mut stages = vec![];
        let mut load = 0.;
        for (i, net) in nets.iter().enumerate() {
            if net.isolated || !net.sources.iter().any(|p| units[p.machine].is_direct_drop) {
                continue;
            }

            next.push(i);
        }
        let mut available = BTreeMap::<&str, f64>::new();
        while !remaining.is_empty() {
            let mut machines = vec![];
            remaining.retain(|&m| {
                if next
                    .iter()
                    .any(|&i| nets[i].sinks.iter().any(|p| p.machine == m))
                {
                    return true;
                }
                machines.push(m);
                false
            });
            if machines.is_empty() {
                return None;
            }
            // A downstream machine is limited by all earlier producers
            // of each ingredient. A small stochastic side stream cannot
            // keep an entire second stage at its installed capacity.
            for &m in &machines {
                let b = &units[m];
                let mut scale = 1. / b.exact_machines;
                for (key, v) in &b.item_inputs {
                    if let Some(&cap) = available.get(key.as_str()) {
                        scale = scale.min(cap / v);
                    }
                }
                for (key, v) in &b.item_outputs {
                    load += v * scale;
                    *available.entry(key).or_default() += v * scale;
                }
            }
            if load > speed * 0.5 + EPS {
                return None;
            }
            let mut stage = Stage {
                machines,
                peel: vec![],
                taps: vec![],
            };
            next.retain(|&i| {
                let net = &nets[i];
                if net.sources.iter().any(|p| remaining.contains(&p.machine)) {
                    return true;
                }
                let demand = net.sinks.iter().map(|p| p.rate).sum::<f64>();
                if net.divert
                    || net.supply > EPS
                    || net.export <= EPS
                    || net.sources.iter().any(|p| !units[p.machine].is_direct_drop)
                    // A moving mixed pickup has no guarantee of catching
                    // each item. Divert high-utilization supplies onto
                    // a dedicated priority branch before the outlet.
                    || (net.spill && demand > 4.*net.export)
                    || demand > 1.5
                    || net.sinks.len() > 2
                    // Several consumers cannot share the few pickups
                    // available during a burst on a moving collector.
                    || net.sinks.len() > 1 && net.sources.iter().any(|p| {
                        units[p.machine].item_inputs.iter().any(|(_,v)| p.rate > *v + EPS)
                    })
                {
                    stage.peel.push(i);
                } else {
                    if demand > EPS {
                        stage.taps.push(i);
                    }
                    exits.push(i);
                }
                false
            });
            stages.push(stage);
        }
        if exits.is_empty() {
            return None;
        }
        exits.sort_by(|&a, &b| nets[a].export.total_cmp(&nets[b].export));
        Some(Self { stages, exits })
    }

    pub(super) fn width(&self) -> i32 {
        self.exits.len() as i32 * 2
    }

    // Walk the boundary with one shared stream. At a corner the last
    // through belt of the first side turns directly into the next bank.
    fn outlets(&self, b: &mut Board<'_>, rng: &mut Random) -> Option<Site<'static>> {
        let f = b.shape;
        let n = self.exits.len() as i32;
        if f.w < 4 || f.h < 3 {
            return None;
        }
        let side = if rng.index(2) == 0 { North } else { South };
        let y = if side == North { 1 } else { f.h - 2 };
        let start;
        let mut along;
        let mut outer = side;
        let mut kink = n;
        if f.w >= 2 * n {
            let dx = rng.index((f.w - 2 * n + 1) as usize) as i32;
            along = if rng.index(2) == 0 { East } else { West };
            start = Point(if along == East { dx } else { dx + 2 * n - 1 }, y);
        } else {
            let min = (n - (f.h - 1) / 2).max(1);
            let max = ((f.w - 2) / 2).min(n - 1);
            if max < min {
                return None;
            }
            kink = min + rng.index((max - min + 1) as usize) as i32;
            along = East;
            start = Point(f.w - 2 - 2 * kink, y);
        }
        if !b.free(start) {
            return None;
        }
        b.surface[f.index(start)] = Space::Transport;
        let entry = Site {
            at: start,
            kind: Kind::Fixed(along),
            pin: 0,
            cost: 0,
        };
        let mut at = start;
        for (j, &i) in self.exits.iter().enumerate() {
            at = at.step(along, 1);
            let last = j + 1 == self.exits.len();
            let port = at.step(along, i32::from(!last)).step(outer, 1);
            b.conveyor(port, outer, None)?;
            b.ports.push((i, port, outer, true));
            if last {
                b.conveyor(at, outer, None)?;
                break;
            }
            let other = at.step(outer, 1);
            if !b.free(at) || !b.free(other) {
                return None;
            }
            b.surface[f.index(at)] = Space::Transport;
            b.surface[f.index(other)] = Space::Transport;
            let priority = if (along.as_u8() + 4) % 16 == outer.as_u8() {
                "right"
            } else {
                "left"
            };
            b.dividers.push((
                Point(at.0.min(other.0), at.1.min(other.1)),
                along,
                Some(priority),
                Some(b.problem.nets[i].key),
            ));
            at = at.step(along, 1);
            if j as i32 + 1 == kink {
                outer = East;
                along = side.opposite();
            }
            b.conveyor(at, along, None)?;
        }
        Some(entry)
    }
    pub(super) fn drops<'a>(board: &Board<'a>, m: usize, index: usize, sites: &mut Vec<Site<'a>>) {
        let branch = &board.problem.units[m];
        let rect = board.shape.rects[m];
        let center = (
            rect.p.0 as f64 + rect.w as f64 / 2.,
            rect.p.1 as f64 + rect.h as f64 / 2.,
        );
        for dir in [East, West] {
            if let Some((x, y)) =
                board
                    .problem
                    .parts
                    .ports
                    .direct_drop_tile(&branch.machine, center, dir)
            {
                let at = Point(x, y);
                if board.free(at) {
                    sites.push(Site {
                        at,
                        kind: Kind::Chute(dir, m),
                        pin: index,
                        cost: 0,
                    });
                }
            }
        }
    }

    pub(super) fn connect<'a>(&self, b: &mut Board<'a>, rng: &mut Random) -> Option<()> {
        let end = self.outlets(b, rng)?;
        let mut start = vec![];
        let mut targets = vec![];
        let mixed = self.exits[0];
        for stage in &self.stages {
            let mut machines = stage.machines.clone();
            rng.shuffle(&mut machines);
            if start.is_empty() {
                let k = (0..machines.len())
                    .max_by_key(|&i| b.shape.rects[machines[i]].center().dist(end.at))?;
                let first = machines.swap_remove(k);
                Self::drops(b, first, first, &mut start);
                if start.is_empty() {
                    return None;
                }
            }
            while !machines.is_empty() {
                targets.clear();
                for &m in &machines {
                    Self::drops(b, m, m, &mut targets);
                }
                let (_, next) = b.extend(mixed, &start, &targets)?;
                machines.retain(|&m| m != next.pin);
                start.clear();
                start.push(next);
            }
            let mut taps = vec![];
            for &i in &stage.taps {
                let net = &b.problem.nets[i];
                for &pin in &net.sinks {
                    let count = if pin.rate > 0.75 { 2 } else { 1 };
                    for _ in 0..count {
                        taps.push((
                            i,
                            Need {
                                pin,
                                out: false,
                                count,
                            },
                        ));
                    }
                }
            }
            while !taps.is_empty() {
                targets.clear();
                for (j, &(i, need)) in taps.iter().enumerate() {
                    // A fast secondary processor can consume the entire
                    // side stream. Give finishing machines first pick.
                    if b.problem.units[need.pin.machine].is_direct_drop
                        && taps
                            .iter()
                            .any(|(n, p)| *n == i && !b.problem.units[p.pin.machine].is_direct_drop)
                    {
                        continue;
                    }
                    let net = &b.problem.nets[i];
                    let mut sites = vec![];
                    b.sites(net, need, j, &mut sites);
                    for mut s in sites {
                        if let Kind::Arm(ref mut a) = s.kind
                            && b.problem.parts.ports.can_filter(a.name)
                            && b.problem.parts.ports.inserter_reach(a.name) == Some(1)
                        {
                            a.filter = Some(net.key);
                            targets.push(s);
                        }
                    }
                }
                let (_, next) = b.extend(mixed, &start, &targets)?;
                taps.swap_remove(next.pin);
                start.clear();
                start.push(next);
            }
            for &i in &stage.peel {
                let (rest, sorted) = b.fork(i, &start, true)?;
                b.stubs.insert(i, sorted);
                start.clear();
                start.push(rest);
            }
        }
        b.resume(end);
        b.extend(mixed, &start, &[end])?;
        Some(())
    }
}
