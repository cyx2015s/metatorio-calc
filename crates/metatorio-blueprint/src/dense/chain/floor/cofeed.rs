//! A raw material can share an intake belt and its arms with a second
//! material consumed by the same machines. When only some consumers
//! overlap, split the common feed before the side-load and route the
//! remaining stream separately. The two ports and all machinery stay
//! in the original problem for throughput and boundary verification.
use super::*;
use placement::Random;
use route::{Board, Kind, Site, Space};

#[derive(Clone, Copy)]
pub(super) struct Blend {
    shared: usize,
    paired: usize,
}

impl Blend {
    pub(super) fn find(p: &Problem<'_>) -> Option<Self> {
        if p.wet
            || p.stream.is_some()
            || p.base.branches.len() < 2
            || p.parts.options.belt_stack_size != 1
            || p.units
                .iter()
                .any(|b| b.is_direct_drop || b.beacon.is_some())
        {
            return None;
        }
        let imports = p
            .nets
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.supply > EPS
                    && n.export <= EPS
                    && n.sources.is_empty()
                    && !n.sinks.is_empty()
                    && !n.sinks.iter().any(|a| a.shared)
            })
            .collect::<Vec<_>>();
        let mut best = None;
        let side = 0.5 * p.parts.speed;
        for &(shared, a) in &imports {
            for &(paired, b) in &imports {
                if a.key == b.key
                    || b.sinks.len() < 2
                    || b.sinks.len() > a.sinks.len()
                    || b.supply > side + EPS
                {
                    continue;
                }
                let mut load = 0.;
                // Use a single short arm for the sum. The independent
                // verifier charges each item its own physical swing time.
                if !b.sinks.iter().all(|pin| {
                    let Some(other) = a.sinks.iter().find(|v| v.machine == pin.machine) else {
                        return false;
                    };
                    load += other.rate;
                    p.parts.can_share(
                        &p.parts.options.inserter_name,
                        [(a.key, other.rate), (b.key, pin.rate)],
                        1.,
                    )
                }) || load > side + EPS
                {
                    continue;
                }
                let score = (b.sinks.len(), a.sinks.len() == b.sinks.len());
                if best.is_none_or(|(v, _)| score > v) {
                    best = Some((score, Self { shared, paired }));
                }
            }
        }
        best.map(|v| v.1)
    }

    pub(super) fn apply(self, p: &mut Problem<'_>) {
        let [a, b] = p.nets.get_disjoint_mut([self.shared, self.paired]).unwrap();
        for pin in &mut b.sinks {
            let pos = a
                .sinks
                .iter()
                .position(|v| v.machine == pin.machine)
                .unwrap();
            pin.rate += a.sinks.remove(pos).rate;
        }
        p.blend = Some(self);
    }

    pub(super) fn header(self, board: &mut Board<'_>, rng: &mut Random) -> Option<()> {
        let p = board.problem;
        let f = board.shape;
        let a = &p.nets[self.shared];
        let b = &p.nets[self.paired];
        let fork = !a.sinks.is_empty();
        let depth = if fork { 2 } else { 1 };
        let distance = |n: &Net<'_>, pos: Point| {
            n.sinks
                .iter()
                .map(|v| f.rects[v.machine].center().dist(pos))
                .min()
                .unwrap_or(0)
        };
        // Select a clear edge, favouring a short walk to the first
        // machine in each group. Try both handednesses of the fork.
        let mut best = None;
        for (d, side, len) in [
            (East, South, f.h),
            (West, South, f.h),
            (South, East, f.w),
            (North, East, f.w),
        ] {
            if !board.perimeter && d != East {
                continue;
            }
            for t in 1..len - 1 {
                let edge = match d {
                    East => Point(0, t),
                    West => Point(f.w - 1, t),
                    South => Point(t, 0),
                    _ => Point(t, f.h - 1),
                };
                for s in [side, side.opposite()] {
                    let at = |x, y| edge.step(d, x).step(s, y);
                    if !board.free(at(depth, 0))
                        || !board.free(at(depth + 1, 0))
                        || !(0..=depth).all(|x| board.free(at(x, -1)) && board.free(at(x, 1)))
                        || fork && !(0..=depth).all(|x| board.free(at(x, 2)))
                    {
                        continue;
                    }
                    let score = 2 * distance(b, at(depth + 1, 0))
                        + distance(a, at(depth, 2))
                        + rng.index(6) as i32;
                    if best.is_none_or(|(v, _, _, _)| score < v) {
                        best = Some((score, edge, d, s));
                    }
                    if !fork {
                        break;
                    }
                }
            }
        }
        let (_, edge, d, s) = best?;
        let at = |x, y| edge.step(d, x).step(s, y);
        for (net, sign) in [(self.paired, -1), (self.shared, 1)] {
            board.ports.push((net, at(0, sign), d, false));
            let len = if fork && sign == 1 { 1 } else { depth };
            for x in 0..len {
                board.conveyor(at(x, sign), d, None)?;
            }
            board.conveyor(
                at(depth, sign),
                if sign == 1 { s.opposite() } else { s },
                None,
            )?;
        }
        board.conveyor(at(depth, 0), d, None)?;
        let stub = |pos| Site {
            at: pos,
            kind: Kind::Tail(Some(d)),
            pin: 0,
            cost: 0,
        };
        if fork {
            let (x, y) = (at(1, 1), at(1, 2));
            for v in [x, y] {
                board.surface[f.index(v)] = Space::Transport;
            }
            board.surface[f.index(at(0, 2))] = Space::End;
            board
                .dividers
                .push((Point(x.0.min(y.0), x.1.min(y.1)), d, None, None));
            let pos = at(depth, 2);
            board.surface[f.index(pos)] = Space::End;
            board.stubs.insert(self.shared, stub(pos));
        }
        let pos = at(depth + 1, 0);
        board.surface[f.index(pos)] = Space::End;
        board.stubs.insert(self.paired, stub(pos));
        Some(())
    }
}

/// Separate the requested intermediate from further processing at
/// producer boundaries. This avoids a shared tap on a nearly full belt.
/// A cut may change the loading of each feeder, but never its recipe,
/// total input or installed capacity. Only raw-fed producers qualify.
pub(super) fn partition(p: &mut Problem<'_>) {
    let import: BTreeSet<_> = p
        .nets
        .iter()
        // Never redistribute loads between separately sliced inlets.
        .filter(|n| {
            n.supply > EPS
                && n.sources.is_empty()
                && !n.sinks.iter().any(|s| s.shared)
                && p.nets.iter().filter(|other| other.key == n.key).count() == 1
        })
        .map(|n| n.key)
        .collect();
    for id in 0..p.nets.len() {
        // A separate export consumes another bit in the contact mask.
        // The original, unsplit net remains valid if the mask is full.
        if p.nets.len() >= MAX_CHANNELS {
            break;
        }
        let net = &p.nets[id];
        if net.export <= EPS
            || net.sources.len() < 2
            || net.sinks.is_empty()
            || net.spill
            || net.supply > EPS
            || net.isolated
            || !net.supplement.is_empty()
            || net.paired_with.is_some()
            || net.sources.iter().any(|s| s.shared)
        {
            continue;
        }
        let first = net.sources[0].machine;
        let b = &p.units[first];
        if b.item_outputs.len() != 1
            || b.item_inputs
                .iter()
                .any(|(key, _)| !import.contains(key.as_str()))
            || net
                .sources
                .iter()
                .any(|s| p.units[s.machine].index != b.index)
        {
            continue;
        }
        let full = net.sources[0].rate / b.exact_machines;
        let internal = net.sinks.iter().map(|s| s.rate).sum::<f64>();
        let n = net.sources.len();
        let m = crate::boundary::minimum(net.export, full);
        if m == 0
            || m >= n
            || internal > (n - m) as f64 * full + EPS
            || (internal + net.export - net.sources.iter().map(|s| s.rate).sum::<f64>()).abs() > EPS
        {
            continue;
        }
        let net = &mut p.nets[id];
        let mut outgoing = Net {
            key: net.key,
            export: std::mem::take(&mut net.export),
            sources: net.sources.split_off(n - m),
            ..Default::default()
        };
        let mut scale = vec![1.; p.units.len()];
        for (contacts, load) in [
            (&mut net.sources, internal),
            (&mut outgoing.sources, outgoing.export),
        ] {
            let target = load / contacts.len() as f64;
            for pin in contacts {
                let unit = &mut p.units[pin.machine];
                let factor = target / pin.rate;
                scale[pin.machine] = factor;
                unit.exact_machines *= factor;
                for (_, r) in &mut unit.item_inputs {
                    *r *= factor;
                }
                unit.item_outputs[0].1 = target;
                pin.rate = target;
            }
        }
        for input in &mut p.nets {
            for sink in &mut input.sinks {
                sink.rate *= scale[sink.machine];
            }
        }
        p.nets.push(outgoing);
    }
}

pub(super) fn explore(
    problem: &Problem<'_>,
    minimum: usize,
    bound: &Cell<i64>,
    trials: usize,
    consider: &mut impl FnMut(Result<Candidate>),
    late: &mut Finalists,
) -> usize {
    let mut rng = Random::new(problem.parts.options.search.seed);
    let mut pressure = vec![0; problem.nets.len() + 1];
    let mut attempts = 0;
    let mut incumbent = None;
    let mut alternatives = Alternatives::new();
    let mut unused = trials;
    for trial in 0..trials {
        let shape = if problem.units.len() > 20 || trial % 3 != 1 {
            placement::grouped(problem, &mut rng, trial, false, false)
        } else {
            placement::sample(problem, &mut rng, trial, false)
        };
        if shape.area() > bound.get() || shape.area() > 8000 {
            continue;
        }
        unused -= 1;
        if let Some(t) = route_trial(
            problem,
            shape,
            &mut pressure,
            &mut rng,
            minimum,
            &mut attempts,
        ) && let Some((route, ())) = alternatives.offer(t, (), bound, consider)
        {
            incumbent = Some(route);
        }
        if attempts >= if incumbent.is_some() { 72 } else { 180 } {
            break;
        }
    }
    if let Some(mut route) = incumbent {
        route.squeeze(problem, minimum, bound, 48, consider);
        late.retry(&route, bound, |mut r, local, submit| {
            r.squeeze(problem, minimum, local, 32, submit);
        });
    }
    alternatives.refine(late, |mut route, (), local, submit| {
        route.squeeze(problem, minimum, local, 48, submit);
    });
    unused
}
