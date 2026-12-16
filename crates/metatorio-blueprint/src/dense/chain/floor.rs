//! Free placement of individual machines, inserters and shared material paths.
//!
//! No feed rows are reserved. A material is an ordered set of obligations:
//! collect it, visit consumers, and export any net excess. Only the detailed
//! router chooses the sides, contacts, bends and tunnels.
use super::*;
use std::cell::Cell;

mod items;
mod mixed;
mod placement;
mod route;

const DIRS: [Direction; 4] = [North, East, South, West];
use super::super::MAX_FLOOR_MACHINES;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Point(i32, i32);
impl Point {
    fn step(self, d: Direction, n: i32) -> Self {
        let (x, y) = d.delta();
        Self(self.0 + n * x, self.1 + n * y)
    }
    fn dist(self, other: Self) -> i32 {
        (self.0 - other.0).abs() + (self.1 - other.1).abs()
    }
}

#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash)]
struct Rect {
    p: Point,
    w: i32,
    h: i32,
}
impl Rect {
    fn center(&self) -> Point {
        Point(self.p.0 + self.w / 2, self.p.1 + self.h / 2)
    }
    fn contains(&self, p: Point) -> bool {
        (self.p.0..self.p.0 + self.w).contains(&p.0) && (self.p.1..self.p.1 + self.h).contains(&p.1)
    }
    fn edges(&self, mut f: impl FnMut(Point, Direction)) {
        for x in self.p.0..self.p.0 + self.w {
            f(Point(x, self.p.1), North);
            f(Point(x, self.p.1 + self.h - 1), South);
        }
        for y in self.p.1..self.p.1 + self.h {
            f(Point(self.p.0, y), West);
            f(Point(self.p.0 + self.w - 1, y), East);
        }
    }
}

/// One contact obligation per machine and material. Several arms may be
/// necessary to satisfy it. Rates are those actually assigned by the LP.
#[derive(Clone, Copy, Debug)]
struct Pin {
    machine: usize,
    rate: f64,
}

#[derive(Default)]
struct Net<'a> {
    key: &'a str,
    supply: f64,
    export: f64,
    spill: bool,
    divert: bool,
    isolated: bool,
    supplement: Vec<usize>,
    sources: Vec<Pin>,
    sinks: Vec<Pin>,
}
impl Net<'_> {
    fn pins(&self) -> impl Iterator<Item = Pin> + '_ {
        self.sources.iter().chain(&self.sinks).copied()
    }
    fn handoffs(&self) -> bool {
        self.supply <= EPS
            && self.export <= EPS
            && !self.spill
            && self.supplement.is_empty()
            && (self.sources.len() == 1 || self.sinks.len() == 1)
    }
}

struct Problem<'a> {
    base: &'a BusPlan,
    units: Vec<BranchSpec>,
    nets: Vec<Net<'a>>,
    parts: &'a Parts<'a>,
    belt: BeltSpec,
    wet: bool,
    stream: Option<mixed::Stream>,
}

impl<'a> Problem<'a> {
    fn new(base: &'a BusPlan, parts: &'a Parts<'a>) -> Option<Self> {
        let mut nets = BTreeMap::<&str, Net>::new();
        let mut units = vec![];
        if !base.terrain_demand_fluids.is_empty()
            || !base.overflow_fluids.is_empty()
            || !base.cold_start_loops.is_empty()
        {
            return None;
        }
        for b in &base.branches {
            if b.beacon.is_some()
                || b.is_spoil_buffer
                || !b.catalyst_items.is_empty()
                || !(1..=16).contains(&b.footprint.0)
                || !(1..=16).contains(&b.footprint.1)
                || b.machine_count == 0
                || b.machine_count > MAX_FLOOR_MACHINES - units.len()
            {
                return None;
            }
            let n = b.machine_count as f64;
            let mut unit = b.clone();
            unit.machine_count = 1;
            unit.exact_machines /= n;
            for (_, rate) in unit
                .item_inputs
                .iter_mut()
                .chain(&mut unit.item_outputs)
                .chain(&mut unit.fluid_inputs)
                .chain(&mut unit.fluid_outputs)
            {
                *rate /= n;
            }
            for _ in 0..b.machine_count {
                for (out, list) in [(false, &b.item_inputs), (true, &b.item_outputs)] {
                    for (key, rate) in list {
                        if parts.ports.spoil_ticks(key).is_some()
                            || !rate.is_finite()
                            || *rate <= 0.
                        {
                            return None;
                        }
                        let net = nets.entry(key).or_default();
                        let pins = if out {
                            &mut net.sources
                        } else {
                            &mut net.sinks
                        };
                        pins.push(Pin {
                            machine: units.len(),
                            rate: rate / n,
                        });
                    }
                }
                units.push(unit.clone());
            }
        }
        for (key, v) in &base.external_items {
            nets.get_mut(key.as_str())?.supply += v;
        }
        for (key, v) in base
            .target_outputs
            .iter()
            .chain(&base.overflow_items)
            .chain(&base.terrain_demand_items)
        {
            let net = nets.get_mut(key.as_str())?;
            if *v < 0. || !v.is_finite() {
                return None;
            }
            net.export += v;
            net.spill = !net.sinks.is_empty()
                && base.overflow_items.iter().any(|(k, _)| k == key)
                && !base.target_outputs.iter().any(|(k, _)| k == key);
        }
        let unstacked = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
        // The producer of an additional *required* output has priority
        // over a dedicated make-up machine for the same ingredient.
        let rank: Vec<usize> = units
            .iter()
            .map(|u| {
                u.item_outputs
                    .iter()
                    .filter(|(k, _)| {
                        !nets[k.as_str()].sinks.is_empty()
                            || base.target_outputs.iter().any(|(key, _)| key == k)
                    })
                    .count()
            })
            .collect();
        for (&key, net) in &mut nets {
            net.key = key;
            // A target that lands on a mixed belt can never be throttled
            // on the way out. Give its local consumer a regulated spur.
            net.divert = net.export > EPS
                && !net.sinks.is_empty()
                && net.sources.iter().any(|p| units[p.machine].is_direct_drop)
                && base.target_outputs.iter().any(|(k, _)| k == key);
            net.spill |= net.divert;
            // A dedicated chute with no outlet must never back up a
            // common conveyor. In particular its own consumer may be
            // waiting for a second ingredient from that very conveyor.
            net.isolated = net.export <= EPS
                && !net.spill
                && !net.sources.is_empty()
                && net.sources.iter().all(|p| {
                    units[p.machine].is_direct_drop && units[p.machine].item_outputs.len() == 1
                });
            if !net.spill
                && !net.sinks.is_empty()
                && let Some(best) = net.sources.iter().map(|p| rank[p.machine]).max()
            {
                net.supplement = net
                    .sources
                    .iter()
                    .filter(|p| rank[p.machine] < best)
                    .map(|p| p.machine)
                    .collect();
            }
            let production = net.sources.iter().map(|p| p.rate).sum::<f64>();
            if net.supply > parts.speed + EPS
                || net.supply <= EPS && net.sources.is_empty()
                || !net.sources.is_empty() && net.supply + production > unstacked * 0.5 + EPS
                || net.sinks.is_empty() && net.export <= EPS
                || net.supply > EPS && net.export > EPS
            {
                return None;
            }
        }
        let wet = units
            .iter()
            .any(|b| !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty());
        let nets: Vec<_> = nets.into_values().collect();
        let stream = if nets
            .iter()
            .any(|n| !n.isolated && n.sources.iter().any(|p| units[p.machine].is_direct_drop))
        {
            Some(mixed::Stream::new(&units, &nets, unstacked)?)
        } else {
            None
        };
        Some(Self {
            base,
            units,
            nets,
            parts,
            belt: parts.options.effective_belt_spec(),
            wet,
            stream,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Floor {
    w: i32,
    h: i32,
    rects: Vec<Rect>,
}
impl Floor {
    fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }
    fn inside(&self, p: Point) -> bool {
        (0..self.w).contains(&p.0) && (0..self.h).contains(&p.1)
    }
    fn index(&self, p: Point) -> usize {
        (p.0 + p.1 * self.w) as usize
    }
    fn point(&self, i: usize) -> Point {
        Point(i as i32 % self.w, i as i32 / self.w)
    }
}

pub(super) fn search(
    base: &BusPlan,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &Cell<i64>,
    trials: usize,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let Some(problem) = Problem::new(base, parts) else {
        return;
    };
    let n = problem.units.len();
    let area: i64 = problem
        .units
        .iter()
        .map(|b| i64::from(b.footprint.0 * b.footprint.1))
        .sum();
    if n < 2 || area + (problem.nets.len() as i64) > bound.get() || problem.nets.len() > 40 {
        return;
    }
    let mut rng = placement::Random::new();
    let mut pressure = vec![0i32; problem.nets.len() + 1];
    let mut wins = 0;
    let mut attempts = 0;
    let mut incumbent = None;
    for trial in 0..trials {
        // On a congested board try roomier proposals and compress
        // after routing. Keep tight proposals in the mix for handoffs.
        let expand = problem.stream.is_some() && wins == 0 && trial > 80 && trial % 4 == 0;
        let shape = placement::sample(&problem, &mut rng, trial, expand);
        if shape.area() > bound.get() || shape.area() > 8000 {
            continue;
        }
        for pass in 0..2 {
            attempts += 1;
            let seed = rng;
            match items::connect(&problem, &shape, &pressure, &mut rng, pass) {
                Ok(board) => {
                    let old = bound.get();
                    consider(board.finish(minimum));
                    if bound.get() < old {
                        wins += 1;
                        incumbent = Some((shape.clone(), seed, pressure.clone(), pass));
                    }
                    break;
                }
                Err(i) => {
                    pressure[i] += 1;
                }
            }
        }
        if trials <= super::super::DEFAULT_PLACEMENT_TRIALS
            && (attempts > 720 || (wins > 0 && attempts > 155 && bound.get() <= area * 4))
        {
            break;
        }
    }
    let Some((mut shape, seed, pressure, pass)) = incumbent else {
        return;
    };
    // Replay the successful route order first. Tests are on complete
    // powered, verified proposals. A shorter outline alone is not a win.
    let mut probes = 0;
    'squeeze: loop {
        for g in placement::cuts(&shape) {
            if g.area() >= bound.get() {
                continue;
            }
            probes += 1;
            if probes > 100 {
                return;
            }
            let mut replay = seed;
            if let Ok(board) = items::connect(&problem, &g, &pressure, &mut replay, pass) {
                let old = bound.get();
                consider(board.finish(minimum));
                if bound.get() < old {
                    shape = g;
                    continue 'squeeze;
                }
            }
        }
        break;
    }
}
