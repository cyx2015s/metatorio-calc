//! Interleave two independent suppliers along one face of a row.
//! Every consumer straddles a boundary: AB / BA / AB ... . Interior
//! suppliers serve both neighbours. End suppliers only serve one.
//! This avoids an intermediate belt for *each* of the two products.
use super::{Assembly, Candidate, Demand, Parts, constraints, contact, demand::Node, pack::Row};
use crate::{
    boundary::EPS,
    schema::Direction::{East, North, South},
};

mod bank;
mod pickups;

struct Pattern<'a> {
    sources: [&'a Node; 2],
    finish: &'a Node,
    // Left edge and width of each upstream donor, in alternating order.
    donors: Vec<(i32, i32)>,
    receivers: Vec<i32>,
    direct: [(&'a str, i32); 2],
    width: i32,
}

impl<'a> Pattern<'a> {
    fn new(sources: [&'a Node; 2], finish: &'a Node, n: usize, parts: &Parts<'a>) -> Option<Self> {
        let [Some(a), Some(b)] = sources.map(|x| {
            let [(item, rate)] = x.outputs.as_slice() else {
                return None;
            };
            parts.direct_hands(1, item, *rate / n as f64)
        }) else {
            return None;
        };
        let direct = [a, b];
        // Leave exactly the overlap needed by the hands, even for
        // unequal modded footprints. Widths in one row need not match.
        let mut arcs = vec![vec![]; 2 * n + 1];
        let mut donors = vec![];
        let first = n + 1;
        let w = finish.footprint.0;
        for i in 0..=n {
            let source = sources[i % 2];
            let width = source.footprint.0;
            if i < n {
                arcs[i].push((i + 1, width));
            }
            let mut share = 0;
            for j in i.saturating_sub(1)..=(i.min(n - 1)) {
                contact::overlap(&mut arcs, (i, width), (first + j, w), direct[i % 2].1)?;
                share += 1;
            }
            if source.exact_machines * f64::from(share) > n as f64 + EPS {
                return None;
            }
            donors.push((0, width));
        }
        for i in 1..n {
            arcs[first + i - 1].push((first + i, w));
        }
        let x = constraints::least(&arcs)?;
        for (i, slot) in donors.iter_mut().enumerate() {
            slot.0 = x[i];
        }
        let width = (x[n] + donors[n].1).max(x[2 * n] + w);
        Some(Self {
            sources,
            finish,
            donors,
            receivers: x[first..].to_vec(),
            direct,
            width,
        })
    }

    fn build(
        &self,
        mut a: Assembly,
        demand: &Demand,
        parts: &Parts<'_>,
        feeds: &pickups::Feeds<'_>,
        extra: Option<(&str, f64)>,
        output_reach: i32,
    ) -> Result<Candidate, String> {
        let count = self.receivers.len();
        let n = count as f64;
        let start = feeds.header.width;
        let width = start + self.width;
        let supply_y = feeds.depth + 1;
        let transfer_y = supply_y + self.sources[0].footprint.1;
        let receiver_y = transfer_y + 1;
        let sink_y = receiver_y + self.finish.footprint.1;
        let height = sink_y + 2 + i32::from(extra.is_some());
        let columns: Vec<_> = self.donors.iter().map(|&(x, w)| (start + x, w)).collect();
        feeds.place(&mut a, parts, &columns, width)?;
        for (i, &(x, _)) in columns.iter().enumerate() {
            // Each isolated branch carries exactly what the connected
            // receivers consume. No assumed cross-feed between donors.
            let neighbours = if i == 0 || i == count { 1. } else { 2. };
            a.group(
                &Row {
                    node: self.sources[i % 2],
                    share: neighbours / n,
                    x: vec![x],
                    y: supply_y,
                },
                0,
                None,
                false,
            )?;
        }
        a.group(
            &Row {
                node: self.finish,
                share: 1.,
                x: self.receivers.clone(),
                y: receiver_y,
            },
            start,
            None,
            false,
        )?;
        let (product, rate) = &self.finish.outputs[0];
        let (out, drop_count) = parts
            .hands(output_reach, true, product, *rate / n)
            .ok_or("缺少出料臂")?;
        let limit = parts.hand_limit(out, true, drop_count, *rate / n);
        let spec = parts.options.effective_belt_spec();
        let out_y = sink_y + output_reach;
        let w = self.finish.footprint.0;
        if drop_count > w {
            return Err("出料臂超过机器宽度".into());
        }
        let pickup = if let Some((item, amount)) = extra {
            let reach = 3 - output_reach;
            let (arm, hands) = parts
                .hands(reach, false, item, amount / n)
                .ok_or("缺少末级进料臂")?;
            if hands + drop_count > w {
                return Err("末级取放超过机身宽度".into());
            }
            let y = sink_y + reach;
            a.terminal(item, amount, false, width, y);
            for x in 0..start + self.receivers[count - 1] + hands {
                a.grid
                    .place_belt_spec(&spec, x, y, East)
                    .map_err(|e| e.to_string())?;
            }
            Some((arm, hands))
        } else {
            None
        };
        a.terminal(product, *rate, true, width, out_y);
        for x in start + self.receivers[0] + w - drop_count..width {
            a.grid
                .place_belt_spec(&spec, x, out_y, East)
                .map_err(|e| e.to_string())?;
        }
        let mut arm = |name: &str, x, y, d, limit| {
            a.grid
                .place_rect(name, x, y, 1, 1, Some(d), |e| e.override_stack_size = limit)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        for (j, &offset) in self.receivers.iter().enumerate() {
            let x = start + offset;
            for i in [j, j + 1] {
                let (hand, hands) = self.direct[i % 2];
                let u = x.max(columns[i].0);
                for k in 0..hands {
                    arm(hand, u + k, transfer_y, North, None)?;
                }
            }
            if let Some((hand, hands)) = pickup {
                for k in 0..hands {
                    arm(hand, x + k, sink_y, South, None)?;
                }
            }
            for k in 0..drop_count {
                arm(out, x + w - 1 - k, sink_y, North, limit)?;
            }
        }
        a.finish(demand, parts.options, width, height)
    }
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    bound: &std::cell::Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    if let [node] = demand.nodes.as_slice() {
        return bank::search(name, demand, node, parts, bound, consider);
    }
    let [a, b, finish] = demand.nodes.as_slice() else {
        return;
    };
    if a.footprint.1 != b.footprint.1
        || !demand.surplus.is_empty()
        || demand.outputs.len() != 1
        || demand.nodes.iter().any(|u| {
            u.outputs.len() != 1
                || u.inputs.is_empty()
                || !u.fluid_inputs.is_empty()
                || u.is_direct_drop
                || u.has_return()
                || u.perishable(parts.ports)
                || u.footprint.0 < 2
                || u.footprint.1 < 2
        })
        || finish.outputs[0].1 > parts.speed * 0.5 + EPS
        || a.outputs[0].0 == b.outputs[0].0
        || ![a, b].iter().all(|src| {
            finish
                .inputs
                .iter()
                .any(|(k, r)| *k == src.outputs[0].0 && (*r - src.outputs[0].1).abs() <= EPS)
        })
    {
        return;
    }
    let mut extra = finish
        .inputs
        .iter()
        .filter(|(k, _)| k != &a.outputs[0].0 && k != &b.outputs[0].0);
    let supply = extra.next().map(|(k, r)| (k.as_str(), *r));
    if extra.next().is_some()
        || supply.is_some_and(|(item, rate)| {
            rate > parts.speed + EPS || a.inputs.iter().chain(&b.inputs).any(|(k, _)| k == item)
        })
    {
        return;
    }
    let raw: Vec<_> = demand
        .inputs
        .iter()
        .filter(|(k, _)| supply.is_none_or(|(t, _)| t != k))
        .map(|(item, rate)| (item.as_str(), *rate))
        .collect();
    // The boundary supplier count can change at n=1 or n=2. Once n
    // reaches three, both recipes have at least one donor serving two.
    let needed = (2. * a.exact_machines.max(b.exact_machines) - EPS).ceil() as usize;
    for sources in [[a, b], [b, a]] {
        let min = finish.machine_count;
        let n = if min == 1 && needed <= 2 {
            1
        } else if min <= 2 && sources[1].exact_machines <= 1. + EPS && needed <= 4 {
            2
        } else {
            min.max(needed)
        };
        if n > super::MAX_BANKS
            || (2 * n + 1).saturating_sub(a.machine_count + b.machine_count + min)
                > parts
                    .options
                    .search
                    .max_extra_machines
                    .unwrap_or(usize::MAX)
        {
            continue;
        }
        let Some(pattern) = Pattern::new(sources, finish, n, parts) else {
            continue;
        };
        let shares = [0, 1].map(|i| {
            if (1..n).any(|j| j % 2 == i) {
                2. / n as f64
            } else {
                1. / n as f64
            }
        });
        let layouts = pickups::plans(&raw, sources, shares, parts, None);
        for feeds in layouts {
            let h =
                feeds.depth + 4 + a.footprint.1 + finish.footprint.1 + i32::from(supply.is_some());
            if i64::from(pattern.width + feeds.header.width) * i64::from(h) > bound.get() {
                continue;
            }
            for out in 1..=1 + i32::from(supply.is_some()) {
                consider(pattern.build(
                    Assembly::new(name, demand),
                    demand,
                    parts,
                    &feeds,
                    supply,
                    out,
                ));
            }
        }
    }
}
