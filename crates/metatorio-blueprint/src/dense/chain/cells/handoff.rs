//! Direct transfers with a belt for the unmatched fraction. Preserve
//! LP allocations and channel identities. Treat each contraction as
//! another placement candidate, never a prerequisite for generation.
use super::*;
use crate::extract::scaled_branch;
use project::{Planner, Slice};

mod balance;
mod boost;
mod draw;
mod field;
mod fork;
mod liquid;
mod overlap;
mod project;
mod relay;
mod repeat;
mod star;
mod surround;

#[cfg(test)]
mod tests;

pub(super) fn search(
    data: &Extracted,
    parts: &Parts<'_>,
    steps: &[BranchSpec],
    depths: &banks::Depths,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    if steps.len() < 2
        || steps.iter().any(|b| {
            b.item_inputs
                .iter()
                .chain(&b.item_outputs)
                .any(|(key, _)| parts.ports.spoil_ticks(key).is_some())
        })
    {
        return;
    }
    let p = Planner {
        data,
        parts,
        depth: depths.alternatives().first().copied(),
    };
    let base = p.cut(steps);
    let heavy = base
        .as_ref()
        .is_none_or(|g| g.cells.iter().map(|c| c.pins.len()).sum::<usize>() >= refine::MANY_PINS);
    use refine::Trials;
    use star::Pairing;
    let mut evaluate = |mut g: Graph, extended, pairing: Option<Pairing>, opposed: bool| {
        let shared = pairing.is_some() || (heavy && opposed);
        join(&mut g, data, parts, extended);
        if extended {
            repeat::pairs(&mut g, data, parts);
        }
        direct::fold(&mut g, data, parts);
        if let Some(k) = direct::serial(&g, data, parts) {
            g = k;
        }
        let phase = if heavy { 2 } else { 0 };
        let mut place = |g: Graph, dense: bool, trials: Trials| {
            if !balance::conserved(&g, steps, parts.speed) {
                return false;
            }
            let found = std::cell::Cell::new(bound.get());
            let mut alt = |r: Result<Candidate>| {
                if let Ok(c) = &r {
                    let (l, t, r, b) = c.layout.bounding_box;
                    found.set(found.get().min(i64::from(r - l + 1) * i64::from(b - t + 1)));
                }
                consider(r.map(Candidate::deferred))
            };
            refine::interleave(
                &g,
                data,
                parts,
                minimum,
                &found,
                refine::Packing {
                    phase,
                    dense,
                    shared,
                    trials,
                },
                &mut alt,
            );
            found.get() < bound.get()
        };
        let mut emit = |mut g: Graph, dense: bool| {
            // Keep the regular trial and its full routing budget. For a
            // second seam, compare the two resource constraints separately:
            // room alongside a pipe column and access to internal poles.
            let redistributed = !opposed && pairing == Some(star::Pairing::Redistribute);
            let alternative = if redistributed {
                sharing::overlap(&g, parts.options)
            } else if dense && !heavy && extended {
                sharing::groups(&g, parts.options)
            } else {
                None
            };
            if extended && let Some(q) = sharing::sandwich(&g, parts.options) {
                g = q;
            } else {
                sharing::supported(&mut g, parts.options);
            }
            if heavy {
                connect::blend::expose(&mut g, parts);
            }
            let rear = (redistributed || (heavy && opposed))
                .then(|| sharing::back_to_back(&g, parts))
                .flatten();
            if heavy && opposed {
                let paired = rear.is_some_and(|other| place(other, dense, Trials::Opposed));
                return paired | place(g, dense, Trials::Opposed);
            }
            let mut better = false;
            if let Some(mut other) = alternative {
                if heavy {
                    connect::blend::expose(&mut other, parts);
                }
                // Different seams can give the very same graph.
                let different = other.cells.len() != g.cells.len()
                    || other
                        .cells
                        .iter()
                        .zip(&g.cells)
                        .any(|(a, b)| a.size != b.size || a.sources != b.sources);
                if different {
                    better |= place(
                        other,
                        dense,
                        if heavy {
                            Trials::Internal
                        } else {
                            Trials::Strip
                        },
                    );
                }
            }
            if let Some(other) = rear {
                better |= place(other, dense, Trials::Internal);
            }
            better | place(g, dense, Trials::All)
        };
        // Try through belts first. If no route beats the incumbent,
        // retry with the conventional service face.
        // Preserve the original layout search and its pruning bound:
        // a speculative handoff still has to pass physical verification.
        if shared {
            // The conventional bank remains available if a shared inlet fails.
            boost::apply(&mut g, data, parts, true);
            emit(g, true);
        } else if heavy && extended && parts.options.search.placement_trials >= 8 {
            let mut through = g.clone();
            if boost::apply(&mut through, data, parts, true) && emit(through, true) {
                return;
            }
            boost::apply(&mut g, data, parts, false);
            if emit(g.clone(), true) {
                return;
            }
            emit(g, false);
        } else {
            if extended {
                boost::apply(&mut g, data, parts, false);
            }
            if extended
                && !heavy
                && parts.options.search.placement_trials >= 8
                && let Some(condensed) = liquid::condense(&g, data, parts)
            {
                emit(condensed, true);
            }
            emit(g, false);
        }
    };
    let mut run = |g: Graph, extended: bool, pairing: Option<star::Pairing>| {
        // Keep the independent rows as well. The tighter station has fewer
        // pins, but it also fixes the relative positions of all its feeds.
        if extended
            && parts.options.search.placement_trials >= 8
            && pairing != Some(star::Pairing::Opposite)
            && let Some(q) = surround::apply(&g, &p, steps)
        {
            evaluate(q, extended, pairing, true);
        }
        evaluate(g, extended, pairing, false);
    };
    let cascade = |form| {
        star::apply(&p, steps, Some(form), star::Pairing::Opposite)
            .or_else(|| relay::apply(&p, steps, form))
    };
    let projected = cascade(relay::Form::Single)
        .or_else(|| star::apply(&p, steps, None, star::Pairing::Opposite))
        .or_else(|| fork::apply(&p, steps));
    if let Some(graph) = projected {
        run(graph, true, None);
    } else if let Some(g) = base {
        if !heavy && steps.iter().any(|b| b.beacon.is_some()) {
            run(g.clone(), false, None);
        }
        run(g, true, None);
    }
    if heavy && parts.options.search.placement_trials >= 8 {
        let form = relay::Form::Staggered;
        if let Some(graph) = cascade(form) {
            run(graph, true, Some(star::Pairing::Opposite));
        }
        for pairing in [star::Pairing::Similar, star::Pairing::Redistribute] {
            if let Some(graph) = star::apply(&p, steps, Some(form), pairing) {
                run(graph, true, Some(pairing));
            }
        }
    }
}

fn restore(c: &Cell, data: &Extracted, parts: &Parts<'_>) -> Option<BranchSpec> {
    let [source] = c.sources[..] else {
        return None;
    };
    let mut b = c.a.plan.branches.first()?.clone();
    if b.is_direct_drop
        || b.is_spoil_buffer
        || !b.catalyst_items.is_empty()
        || !b.furnace_modes.is_empty()
        || !c.wires.is_empty()
        || !c.a.report.metered_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.item_outputs.len() != 1
        || b.item_inputs.len() > 3
        || b.item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(k, _)| parts.ports.spoil_ticks(k).is_some())
        || c.pins.iter().any(|p| p.face != North)
    {
        return None;
    }
    b.index = source;
    b.beacon = data.plan.branches[source].beacon.clone();
    if let Some(w) = c.a.report.beacon_adjustments.first() {
        b.exact_machines = w.required;
    }
    Some(b)
}

fn area(c: &Cell) -> i32 {
    c.size.0 * c.size.1
}

// Realise only the uncommitted fraction of the original bank as a
// normal belt-fed row. The chosen channel for every other item stays
// the same, so a hand-off cannot spare capacity on an unrelated belt.
fn remainder(
    b: &BranchSpec,
    pins: &[Pin],
    data: &Extracted,
    parts: &Parts<'_>,
    nets: &[Net],
) -> Option<Cell> {
    let mut patch = Links {
        compact_ends: true,
        opposite: 1,
        service: Some(Service::Paired),
        template: data.plan.branches.iter().find_map(|b| b.beacon.clone()),
        exposures: data.exposures.clone(),
        ..Default::default()
    };
    let mut channels = BTreeMap::new();
    for pin in pins {
        let n = &nets[pin.net];
        if channels.insert(n.item.clone(), 0).is_some() {
            return None;
        }
        patch.allocate(&n.item, 0, n.imports);
        let edge = patch.get(&n.item, 0);
        edge.track = Track::Pin(-1);
        edge.y = 0;
    }
    let m = (b.exact_machines - 1e-9).ceil().max(1.) as usize;
    let mut branch = b.clone();
    branch.machine_count = towers::installed(&branch, parts, 1., m).ok()?;
    let block = Block {
        branch,
        channels,
        perimeter: false,
        rows: vec![],
        inlet: 0,
        local: None,
    };
    let wet = !b.fluid_inputs.is_empty();
    let mut a = empty_assembly(&data.plan);
    place(
        &mut a,
        &mut patch,
        parts,
        &block,
        2,
        1,
        false,
        if wet && b.beacon.is_none() { 4 } else { 0 },
    )
    .ok()?;
    let (l, t, r, d) = a.grid.occupied_bounds()?;
    if t != 0 || a.plan.branches.len() != 1 || !patch.wires.is_empty() {
        return None;
    }
    let mut pins = pins.to_vec();
    for p in &mut pins {
        let Track::Pin(x) = patch.index(&nets[p.net].item, 0).track else {
            return None;
        };
        a.grid.entity_at(x, t)?;
        p.offset = x - l;
    }
    Some(Cell {
        a,
        wires: vec![],
        pins,
        origin: (l, t),
        size: (r - l + 1, d - t + 1),
        wet,
        sources: vec![b.index],
        margin: 0,
    })
}

fn split(
    c: &Cell,
    b: &BranchSpec,
    transfer: (usize, f64),
    out: bool,
    data: &Extracted,
    parts: &Parts<'_>,
    nets: &[Net],
) -> Option<(BranchSpec, Vec<Pin>, Option<Cell>)> {
    let (link, amount) = transfer;
    let total = if out {
        b.item_outputs[0].1
    } else {
        b.item_inputs.iter().find(|(k, _)| k == &nets[link].item)?.1
    };
    let share = (amount / total).min(1.);
    if total <= EPS || share <= EPS || amount > total + EPS {
        return None;
    }
    let mut used = vec![];
    let mut rest = vec![];
    for &p in &c.pins {
        if p.net == link {
            if p.rate + EPS < amount {
                return None;
            }
            if p.rate > amount + EPS {
                rest.push(Pin {
                    rate: p.rate - amount,
                    ..p
                });
            }
        } else if p.out && out {
            rest.push(p);
        } else {
            used.push(Pin {
                rate: p.rate * share,
                branch: usize::from(!out),
                ..p
            });
            if share < 1. - EPS {
                rest.push(Pin {
                    rate: p.rate * (1. - share),
                    ..p
                });
            }
        }
    }
    let tail = if total > amount + EPS {
        if share >= 1. - EPS || rest.len() != b.item_inputs.len() + 1 {
            return None;
        }
        let row = scaled_branch(b, 1. - share, 1);
        Some(remainder(&row, &rest, data, parts, nets)?)
    } else {
        None
    };
    let n = (b.machine_count as f64 * share - 1e-8).ceil().max(1.) as usize;
    Some((scaled_branch(b, share, n), used, tail))
}

struct Offer {
    from: usize,
    to: usize,
    score: i32,
    cell: Cell,
    tail: Option<Cell>,
}

fn opt_count(row: &BranchSpec, data: &Extracted) -> usize {
    let high = row
        .beacon
        .as_ref()
        .and_then(|b| {
            data.exposures.get(row.index)?.as_ref().map(|curve| {
                (0..=16)
                    .filter_map(|n| curve.ratio(b, n))
                    .fold(1., f64::max)
            })
        })
        .unwrap_or(1.);
    (row.exact_machines / high - 1e-9).ceil().max(1.) as usize
}

#[derive(Clone, Copy)]
struct EdgePair {
    from: usize,
    to: usize,
    link: usize,
}

fn offer(
    g: &Graph,
    data: &Extracted,
    parts: &Parts<'_>,
    edge: EdgePair,
    shared: bool,
    allow_spill: bool,
) -> Option<Offer> {
    let EdgePair { from, to, link } = edge;
    let l = &g.cells[from];
    let r = &g.cells[to];
    let a = restore(l, data, parts)?;
    let b = restore(r, data, parts)?;
    if !project::eligible(&a)
        || !project::eligible(&b)
        || r.wet
        || a.index == b.index
        || !l.wet && a.item_inputs.is_empty()
        || a.item_inputs.iter().any(|(k, _)| *k == b.item_outputs[0].0)
        || !a.fluid_inputs.is_empty() && (!a.item_inputs.is_empty() || a.fluid_inputs.len() != 1)
        || a.item_inputs
            .iter()
            .take(2)
            .chain(b.item_inputs.iter())
            .any(|(_, r)| *r > parts.speed * 0.5 + EPS)
    {
        return None;
    }
    let src = l.pins.iter().find(|p| p.out && p.net == link)?;
    let dst = r.pins.iter().find(|p| !p.out && p.net == link)?;
    let rate = src.rate.min(dst.rate);
    if rate < (if shared { 0.15 } else { 0.4 }) * src.rate.max(dst.rate) {
        return None;
    }
    // Shared rows take a makeup belt or emit a spill directly at the
    // row. A split row instead leaves an independent machine bank on
    // the original net. Neither option changes the other customers.
    let (mut a, mut b, pins, tail) = if shared {
        let out = a.item_outputs[0].1;
        let demand = b
            .item_inputs
            .iter()
            .find(|(k, _)| *k == g.nets[link].item)?
            .1;
        if (out - demand).abs() < EPS
            || rate + EPS < out.min(demand)
            || out > demand
                && (!l.wet && (a.item_inputs.len() > 2 || !allow_spill)
                    || g.nets[link].sources.len() != 1 && l.pins.len() != 2)
            || demand > out && (b.item_inputs.len() > 2 || g.nets[link].sinks.len() != 1)
            || (out - demand).abs() > parts.speed * 0.5 + EPS
        {
            return None;
        }
        let mut pins = Vec::new();
        for (branch, c) in [l, r].iter().enumerate() {
            for &p in &c.pins {
                let rate = if p.net == link { p.rate - rate } else { p.rate };
                if rate > EPS {
                    pins.push(Pin { rate, branch, ..p });
                }
            }
        }
        if pins.iter().filter(|p| p.out).count() != 1 + usize::from(out > demand) {
            return None;
        }
        (a, b, pins, None)
    } else {
        let (a, mut pins, al) = split(l, &a, (link, rate), true, data, parts, &g.nets)?;
        let (b, right, bl) = split(r, &b, (link, rate), false, data, parts, &g.nets)?;
        if al.is_some() && bl.is_some() {
            return None;
        }
        let tail = al.or(bl);
        pins.extend(right);
        (a, b, pins, tail)
    };
    let cost = area(l) + area(r) - tail.as_ref().map_or(0, area);
    let (ha, hb) = (a.footprint.1, b.footprint.1);
    // A deleted edge can save a whole pair of exposed sockets. This
    // allowance only ranks local offers. Final ranking uses real area.
    let margin = if shared {
        8
    } else if tail.is_none() {
        36
    } else {
        0
    };
    let mut target = cost + margin;
    let mut best = None;
    let (lo, low) = (opt_count(&a, data), opt_count(&b, data));
    let (na, nb) = (a.machine_count, b.machine_count);
    if lo > 24 || low > 24 {
        return None;
    }
    for n in lo..=(na + 1).min(lo + 4) {
        if l.wet && n > 1 {
            continue;
        }
        for m in low..=(nb + 1).min(low + 4) {
            if n + m > na + nb + 1 {
                continue;
            }
            a.machine_count = n;
            b.machine_count = m;
            let edges = overlap::contacts(parts, &g.nets[link].item, rate, n, m)?;
            let mut tried = BTreeSet::new();
            for (p, q) in [
                (ha, hb),
                (ha + 1, hb),
                (ha, hb + 1),
                (ha + 3, hb),
                (ha, hb + 3),
            ] {
                let Some(rows) = overlap::fit((n, ha, p), (m, hb, q), &edges) else {
                    continue;
                };
                if rows.height * (a.footprint.0 + b.footprint.0 + 3) >= target
                    || !tried.insert((rows.left.clone(), rows.right.clone()))
                {
                    continue;
                }
                if let Some(c) = draw::build(parts, data, [&a, &b], &rows, &edges, &pins, &g.nets)
                    && area(&c) < target
                {
                    target = area(&c);
                    best = Some(c);
                }
            }
        }
    }
    Some(Offer {
        from,
        to,
        score: cost + margin - target,
        cell: best?,
        tail,
    })
}

fn join(g: &mut Graph, data: &Extracted, parts: &Parts<'_>, allow_spill: bool) -> bool {
    let mut options = Vec::new();
    for (link, n) in g.nets.iter().enumerate() {
        if n.imports > EPS
            || n.has_tail()
            || n.pair.is_some()
            || n.sources.len() * n.sinks.len() > 48
        {
            continue;
        }
        for &from in &n.sources {
            for &to in &n.sinks {
                if from == to {
                    continue;
                }
                for shared in [true, false] {
                    if let Some(o) = offer(
                        g,
                        data,
                        parts,
                        EdgePair { from, to, link },
                        shared,
                        allow_spill,
                    ) {
                        options.push(o);
                    }
                }
            }
        }
    }
    options.sort_by_key(|x| std::cmp::Reverse(x.score));
    let mut used = BTreeSet::new();
    let mut gone = BTreeSet::new();
    for o in options {
        if used.contains(&o.from) || used.contains(&o.to) {
            continue;
        }
        used.extend([o.from, o.to]);
        g.cells[o.from] = o.cell;
        if let Some(c) = o.tail {
            g.cells[o.to] = c;
        } else {
            gone.insert(o.to);
        }
    }
    if used.is_empty() {
        return false;
    }
    let mut k = 0;
    g.cells.retain(|_| {
        k += 1;
        !gone.contains(&(k - 1))
    });
    let mut hidden = (0..g.nets.len()).collect::<BTreeSet<_>>();
    for c in &g.cells {
        for p in &c.pins {
            hidden.remove(&p.net);
        }
    }
    g.reindex(&hidden);
    true
}
