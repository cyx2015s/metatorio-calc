//! Collapse a many-to-one dry transfer around a receiver. The graph
//! still contains all external sockets and the part of the supplier
//! serving other customers. Only closed, fully owned cuts can disappear.
use super::*;

mod station;
use station::Station;

struct Group {
    sink: usize,
    // Input channels to hide and their original production steps.
    cuts: Vec<(usize, usize)>,
    cell: Cell,
}

struct Demand<'a> {
    feed: &'a BranchSpec,
    sink: &'a BranchSpec,
    fraction: f64,
}

fn plain(n: &Net) -> bool {
    !n.has_tail() && n.pair.is_none() && n.first_pick.is_none()
}

impl<'a> Demand<'a> {
    fn parse(sink: &'a BranchSpec, steps: &'a [BranchSpec], speed: f64) -> Option<Self> {
        if !project::dry(sink) {
            return None;
        }
        let [(key, demand)] = sink.item_inputs.as_slice() else {
            return None;
        };
        if *demand <= EPS {
            return None;
        }
        let mut sources = steps
            .iter()
            .filter(|b| b.item_outputs.iter().any(|(k, _)| k == key));
        let feed = sources.next()?;
        if sources.next().is_some() || !project::dry(feed) || feed.index == sink.index {
            return None;
        }
        let [(raw, rate)] = feed.item_inputs.as_slice() else {
            return None;
        };
        let fraction = demand / feed.item_outputs[0].1;
        // A single light transfer is already covered by the row and
        // staggered-pair searches. This version fans out the raw input.
        if raw == key
            || *raw == sink.item_outputs[0].0
            || fraction > 1. + EPS
            || !fraction.is_finite()
            || rate * fraction < speed * 0.5 - EPS
            || feed.exact_machines * fraction <= 1. + EPS
        {
            return None;
        }
        Some(Self {
            feed,
            sink,
            fraction,
        })
    }

    fn repeat(&self, p: &Planner<'_, '_>, intake: Pin, product: Pin) -> Option<(Cell, usize)> {
        let input = self.feed.item_inputs[0].1 * self.fraction;
        let start = ((input - EPS) / p.parts.speed).ceil().max(1.) as usize;
        // Try more receivers if the machine edges run out of direct
        // hand positions. Do not change the number of boundary belts.
        for copies in start..=start.saturating_add(2).min(32) {
            let scale = 1. / copies as f64;
            let sink = scaled_branch(self.sink, scale, 1);
            let cell = (1..=2)
                .filter_map(|rows| {
                    let left = scaled_branch(self.feed, self.fraction * scale / 2., rows);
                    Station {
                        right: left.clone(),
                        left,
                        rear: None,
                        sink: sink.clone(),
                        intake,
                        extra: None,
                        product: Pin {
                            rate: product.rate * scale,
                            ..product
                        },
                    }
                    .best(p)
                })
                .min_by_key(|c| (area(c), c.a.report.total_beacons));
            if let Some(c) = cell {
                return Some((c, copies));
            }
        }
        None
    }

    // A second consumer can take three equal shares of the same
    // intermediate plus a liquid-fed supplier. Its other ingredient
    // and product keep their original physical ports and rates.
    fn mixed(
        &self,
        i: usize,
        g: &Graph,
        p: &Planner<'_, '_>,
        steps: &[BranchSpec],
        intake: Pin,
    ) -> Option<Group> {
        let c = &g.cells[i];
        if c.pins.len() != 4 {
            return None;
        }
        let sink = restore(c, p.data, p.parts)?;
        if !project::dry(&sink) || sink.item_inputs.len() != 3 {
            return None;
        }
        let direct = c
            .pins
            .iter()
            .find(|q| !q.out && g.nets[q.net].item == self.feed.item_outputs[0].0)?;
        let (other, wet) = c
            .pins
            .iter()
            .filter(|q| !q.out && q.net != direct.net)
            .find_map(|q| {
                p.supply(steps, &g.nets[q.net].item, q.rate)
                    .map(|source| (q, source))
            })?;
        let extra = *c
            .pins
            .iter()
            .find(|q| !q.out && q.net != direct.net && q.net != other.net)?;
        let product = *c.pins.iter().find(|q| q.out)?;
        if [direct, other].iter().any(|q| {
            let n = &g.nets[q.net];
            !plain(n) || n.imports > EPS || n.sinks != [i]
        }) {
            return None;
        }
        let share = direct.rate / self.feed.item_outputs[0].1;
        let cell = Station {
            left: scaled_branch(self.feed, share * 2. / 3., 2),
            right: scaled_branch(self.feed, share / 3., 1),
            rear: Some(scaled_branch(wet, other.rate / wet.item_outputs[0].1, 1)),
            sink: scaled_branch(&sink, 1., 1),
            intake,
            extra: Some(extra),
            product,
        }
        .best(p)?;
        Some(Group {
            sink: i,
            cuts: vec![(direct.net, self.feed.index), (other.net, wet.index)],
            cell,
        })
    }

    fn build(&self, g: &Graph, p: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
        let raw = &self.feed.item_inputs[0].0;
        let mut cuts = BTreeSet::new();
        let mut skip = BTreeSet::new();
        let mut outlet: Option<Pin> = None;
        for (i, c) in g
            .cells
            .iter()
            .enumerate()
            .filter(|(_, c)| c.sources == [self.sink.index])
        {
            if c.pins.len() != 2 || !c.wires.is_empty() || !c.a.report.metered_inputs.is_empty() {
                return None;
            }
            let v = *c.pins.iter().find(|p| p.out)?;
            let u = c.pins.iter().find(|p| !p.out)?;
            if g.nets[u.net].item != self.feed.item_outputs[0].0 {
                return None;
            }
            match &mut outlet {
                None => outlet = Some(v),
                Some(pin) if pin.net == v.net => pin.rate += v.rate,
                _ => return None,
            }
            cuts.insert(u.net);
            skip.insert(i);
        }
        let outlet = outlet?;
        if (outlet.rate - self.sink.item_outputs[0].1).abs() > EPS {
            return None;
        }
        for &cut in &cuts {
            let n = &g.nets[cut];
            if n.imports > EPS || !plain(n) || n.sinks.iter().any(|i| !skip.contains(i)) {
                return None;
            }
            for &i in &n.sources {
                let c = &g.cells[i];
                if c.sources != [self.feed.index]
                    || c.pins.len() != 2
                    || c.pins.iter().all(|p| p.out || g.nets[p.net].item != *raw)
                {
                    return None;
                }
                skip.insert(i);
            }
        }
        let mut channels = vec![];
        for (i, n) in g.nets.iter().enumerate().filter(|(_, n)| n.item == *raw) {
            if !plain(n) || n.imports <= EPS || !n.sources.is_empty() {
                return None;
            }
            channels.push(i);
        }
        let intake = Pin {
            net: *channels.first()?,
            branch: 0,
            offset: 0,
            face: North,
            out: false,
            rate: 0.,
        };
        let (cluster, copies) = self.repeat(p, intake, outlet)?;
        let mut sides = (0..g.cells.len())
            .filter_map(|i| self.mixed(i, g, p, steps, intake))
            .collect::<Vec<_>>();
        // A source may supply two of these groups. If either has
        // to keep its original supply, preserve their common bank.
        loop {
            let owned = sides
                .iter()
                .flat_map(|m| m.cuts.iter().map(|&(n, _)| n))
                .collect::<BTreeSet<_>>();
            let length = sides.len();
            sides.retain(|m| {
                m.cuts.iter().all(|&(cut, source)| {
                    g.nets[cut].sources.iter().all(|&j| {
                        let c = &g.cells[j];
                        c.sources == [source]
                            && c.pins.iter().all(|pin| {
                                if pin.out {
                                    owned.contains(&pin.net)
                                } else {
                                    g.nets[pin.net].item == *raw
                                }
                            })
                    })
                })
            });
            if sides.len() == length {
                break;
            }
        }
        for m in &sides {
            skip.insert(m.sink);
            for &(cut, _) in &m.cuts {
                cuts.insert(cut);
                skip.extend(g.nets[cut].sources.iter().copied());
            }
        }
        let idx = *skip.first()?;
        let mut next = g.clone();
        let mut number = 0;
        next.cells.retain(|_| {
            let keep = !skip.contains(&number);
            number += 1;
            keep
        });
        next.cells
            .splice(idx..idx, std::iter::repeat_n(cluster, copies));
        next.cells.extend(sides.into_iter().map(|v| v.cell));
        recut(&mut next, &channels, p.parts.speed)?;
        next.reindex(&cuts);
        balance::conserved(&next, steps, p.parts.speed).then_some(next)
    }
}

/// Partition independent pickups without splitting any hand contact.
/// Try the largest rate first and skip equivalent residual capacities.
/// Failure leaves the original layout candidate available.
fn assign(
    loads: &[(usize, usize, f64)],
    speed: f64,
    rates: &mut [f64],
    path: &mut Vec<usize>,
    budget: &mut usize,
) -> bool {
    let Some(&(_, _, r)) = loads.first() else {
        return true;
    };
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    for i in 0..rates.len() {
        let old = rates[i];
        if old + r > speed + EPS || rates[..i].iter().any(|&v| (v - old).abs() <= EPS) {
            continue;
        }
        rates[i] = old + r;
        path.push(i);
        if assign(&loads[1..], speed, rates, path, budget) {
            return true;
        }
        path.pop();
        rates[i] = old;
    }
    false
}

fn recut(g: &mut Graph, channels: &[usize], speed: f64) -> Option<()> {
    let total = channels.iter().map(|&i| g.nets[i].imports).sum::<f64>();
    let mut loads = vec![];
    for (i, c) in g.cells.iter().enumerate() {
        for (j, pin) in c.pins.iter().enumerate() {
            if channels.binary_search(&pin.net).is_ok() {
                if pin.out || pin.rate <= 0. || !pin.rate.is_finite() {
                    return None;
                }
                loads.push((i, j, pin.rate));
            }
        }
    }
    if loads.len() > 128 {
        return None;
    }
    loads.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut rates = vec![0.; channels.len()];
    let mut path = Vec::with_capacity(loads.len());
    if !assign(&loads, speed, &mut rates, &mut path, &mut 8192)
        || rates.iter().any(|&r| r <= EPS)
        || (total - rates.iter().sum::<f64>()).abs() > EPS
    {
        return None;
    }
    for ((i, j, _), slot) in loads.into_iter().zip(path) {
        g.cells[i].pins[j].net = channels[slot];
    }
    for (&i, rate) in channels.iter().zip(rates) {
        g.nets[i].imports = rate;
    }
    Some(())
}

pub(super) fn apply(g: &Graph, p: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
    let mut candidates = steps
        .iter()
        .filter_map(|b| Demand::parse(b, steps, p.parts.speed))
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| b.sink.item_inputs[0].1.total_cmp(&a.sink.item_inputs[0].1));
    candidates
        .into_iter()
        .take(3)
        .find_map(|c| c.build(g, p, steps))
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::sample;
    use super::super::tests::{options, ports};
    use super::*;

    #[test]
    fn opposed_dry_rows_cover_the_full_duty_and_keep_the_original_ports() {
        let (mut g, mut data) = sample(3);
        let ports = ports();
        let options = options();
        let parts = Parts {
            ports: &ports,
            options: &options,
            speed: 2.,
        };
        for (i, c) in g.cells.iter_mut().enumerate() {
            let b = &mut c.a.plan.branches[0];
            b.beacon = None;
            b.footprint = if i == 0 { (4, 3) } else { (2, 3) };
            b.machine_count = if i == 0 { 4 } else { 1 };
            b.exact_machines = b.machine_count as f64 - 0.3;
            b.item_inputs.truncate(1);
            b.item_inputs[0].1 = if i == 0 { 2. } else { 0.75 };
            b.item_outputs[0].1 = if i == 0 { 0.75 } else { 0.5 };
            c.pins.retain(|q| q.net != 0 || i == 0);
            for q in &mut c.pins {
                q.rate = if q.out {
                    b.item_outputs[0].1
                } else {
                    b.item_inputs[0].1
                };
            }
            data.plan.branches[i] = b.clone();
            data.plan.branches[i].index = i;
        }
        g.nets[2].exports = Some(0.5);
        g.reindex(&BTreeSet::new());
        let p = Planner {
            data: &data,
            parts: &parts,
            depth: None,
        };
        let steps = &data.plan.branches;
        assert!(balance::conserved(&g, steps, parts.speed));
        let q = apply(&g, &p, steps).expect("a pair on each side");
        assert!(balance::conserved(&q, steps, parts.speed));
        assert_eq!(q.cells.len(), 1);
        let c = &q.cells[0];
        assert_eq!(c.sources, [0, 0, 1]);
        assert_eq!(
            c.a.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .collect::<Vec<_>>(),
            [2, 2, 1]
        );
        assert_eq!(q.nets.len(), 2);
        assert_eq!(q.nets[0].imports, 2.);
        assert_eq!(q.nets[1].exports, Some(0.5));
        assert_eq!(c.pins.iter().filter(|p| !p.out && p.rate == 1.).count(), 2);
        assert!(c.pins.iter().all(|p| {
            c.a.grid
                .entity_at(c.origin.0 + p.offset, c.origin.1)
                .is_some()
        }));
        // Relieving another output or serving a second customer needs a belt.
        g.nets[1].exports = Some(0.);
        assert!(apply(&g, &p, steps).is_none());
        g.nets[1].exports = None;
        g.nets[1].sinks.push(0);
        assert!(apply(&g, &p, steps).is_none());
        g.nets[1].sinks.pop();
        g.nets[0].pair = Some(2);
        assert!(apply(&g, &p, steps).is_none());
    }

    #[test]
    fn assigning_whole_contacts_backtracks_and_restores_failed_attempts() {
        // A first-fit split 6+3 / 5+2+2 strands the final 2.
        let loads = [6., 5., 3., 2., 2., 2.].map(|r| (0, 0, r));
        let mut rates = [0.; 2];
        let mut order = Vec::new();
        for (speed, mut budget) in [(9., 100), (10., 3)] {
            assert!(!assign(&loads, speed, &mut rates, &mut order, &mut budget));
            assert!(order.is_empty());
            assert_eq!(rates, [0., 0.]);
        }
        assert!(assign(&loads, 10., &mut rates, &mut order, &mut 100));
        assert_eq!(order, [0, 1, 1, 0, 0, 1]);
        assert_eq!(rates, [10., 10.]);
    }
}
