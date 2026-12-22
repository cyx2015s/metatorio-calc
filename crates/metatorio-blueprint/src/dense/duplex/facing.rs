//! A pair of opposing machine rows shares a feed and a collector.
//! Near arms reach one track, long arms reach across it to the other.
//! If a mixed feed exceeds a single lane for either ingredient, turn a
//! second pair around and merge the two discharges on opposite sides
//! of the outlet.
use super::{Assembly, Candidate, Demand, EPS, East, North, Parts, South, demand, pack};

#[derive(Clone, Copy, PartialEq)]
enum Contacts {
    Aligned,
    Alternating,
    AlternatingWithTunnels,
}

pub(in crate::dense) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    let [node] = demand.nodes.as_slice() else {
        return;
    };
    let [(product, total)] = node.outputs.as_slice() else {
        return;
    };
    let (w, h) = node.footprint;
    let n = node.machine_count;
    if !(2..=1024).contains(&n)
        || w < 2
        || h < 2
        || node.is_direct_drop
        || node.has_return()
        || !node.fluid_inputs.is_empty()
        || !demand.surplus.is_empty()
        || node
            .inputs
            .iter()
            .chain(&node.outputs)
            .any(|(item, _)| parts.ports.spoil_ticks(item).is_some())
        || *total > parts.speed + EPS
        || node.inputs.iter().any(|(_, r)| *r > parts.speed + EPS)
    {
        return;
    }
    let half = parts.speed * 0.5;
    let paired = match node.inputs.as_slice() {
        [_] => false,
        [(_, a), (_, b)] => a.max(*b) > half + EPS,
        _ => return,
    };
    let banks = if paired { 2 } else { 1 };
    let mut count = n;
    // A single bank fills opposite lanes from its two rows. With two
    // banks the discharge of each bank must fit one side of the exit.
    let peak = if paired {
        node.inputs.iter().fold(*total, |p, (_, r)| p.max(*r))
    } else {
        *total
    };
    if peak * n.div_ceil(2) as f64 > half * n as f64 + EPS {
        count += 1;
    }
    if count < 2 * banks || count > 1024 {
        return;
    }
    let share = 1. / count as f64;
    let mut hands = [[""; 2]; 2];
    for (side, pair) in hands.iter_mut().enumerate() {
        let reach = side as i32 + 1;
        let input = match node.inputs.as_slice() {
            [(key, rate)] => {
                let Some((arm, 1)) = parts.hands(reach, false, key, *rate * share) else {
                    return;
                };
                arm
            }
            [(a, ra), (b, rb)] => {
                let arm = if side == 0 {
                    &parts.options.inserter_name
                } else {
                    &parts.options.long_inserter_name
                };
                if parts.ports.inserter_reach(arm) != Some(reach)
                    || !parts.shared_duty_fits(arm, [(a, *ra * share), (b, *rb * share)], 1.)
                {
                    return;
                }
                arm
            }
            _ => return,
        };
        let Some((output, 1)) = parts.hands(3 - reach, true, product, *total * share) else {
            return;
        };
        *pair = [input, output];
    }
    for spacing in [
        Contacts::Aligned,
        Contacts::Alternating,
        Contacts::AlternatingWithTunnels,
    ] {
        let a = Assembly::new(name, demand);
        consider(build(a, node, parts, count, banks, hands, spacing));
    }
}

fn build(
    mut a: Assembly,
    node: &demand::Node,
    parts: &Parts<'_>,
    count: usize,
    banks: usize,
    hands: [[&str; 2]; 2],
    spacing: Contacts,
) -> Result<Candidate, String> {
    let s = parts.options.effective_belt_spec();
    let (w, h) = node.footprint;
    let stride = 2 * h + 4;
    let height = banks as i32 * stride;
    let start = if banks == 2 {
        3
    } else if node.inputs.len() == 2 {
        2
    } else {
        0
    };
    let end = start + w * count.div_ceil(2 * banks) as i32;
    let (item, rate) = &node.outputs[0];

    for bank in 0..banks {
        let y = bank as i32 * stride;
        let m = (count + banks - 1 - bank) / banks;
        let first = if bank == 0 { h + 1 } else { height - h - 2 };
        let second = if bank == 0 { first + 1 } else { first - 1 };
        let mut contacts = [Vec::new(), Vec::new()];
        for side in 0..2 {
            let top = side == 0;
            let qty = if top { m.div_ceil(2) } else { m / 2 };
            let row = pack::Row {
                node,
                share: qty as f64 / count as f64,
                x: (0..qty).map(|i| start + i as i32 * w).collect(),
                y: if top { y } else { y + h + 4 },
            };
            a.group(&row, 0, None, false)?;
            let [input, output] = hands[side ^ bank];
            let arm_y = if top { y + h } else { y + h + 3 };
            let dir = if top { South } else { North };
            for (i, x) in row.x.into_iter().enumerate() {
                // Match the pickup columns on both sides. The untapped
                // cells on the other track remain available to poles.
                let slot = if spacing != Contacts::Aligned && i % 2 == 1 {
                    w - 1
                } else {
                    0
                };
                if top {
                    contacts[0].push(x + slot);
                    contacts[1].push(x + w - 1 - slot);
                }
                a.grid
                    .place_rect(input, x + slot, arm_y, 1, 1, Some(dir), |_| {})
                    .map_err(|e| e.to_string())?;
                let limit = parts.hand_limit(output, true, 1, rate / count as f64);
                a.grid
                    .place_rect(
                        output,
                        x + w - 1 - slot,
                        arm_y,
                        1,
                        1,
                        Some(dir.opposite()),
                        |e| e.override_stack_size = limit,
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        for (row, taps) in [first, second].into_iter().zip(contacts) {
            let mut cursor = start;
            let mut next = 0;
            while cursor < end {
                while next < taps.len() && taps[next] <= cursor {
                    next += 1;
                }
                if spacing == Contacts::AlternatingWithTunnels
                    && let Some(&to) = taps.get(next)
                    && (3..=s.max_underground_span()).contains(&(to - cursor))
                {
                    for (x, kind) in [(cursor, "input"), (to, "output")] {
                        a.grid
                            .place_underground_spec(&s, x, row, East, kind)
                            .map_err(|e| e.to_string())?;
                    }
                    cursor = to + 1;
                } else {
                    a.grid
                        .place_belt_spec(&s, cursor, row, East)
                        .map_err(|e| e.to_string())?;
                    cursor += 1;
                }
            }
        }
    }
    let mut belt = |x, y, d| {
        a.grid
            .place_belt_spec(&s, x, y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    let feed = h + 1;
    let outlet = if banks == 1 { feed + 1 } else { stride - 1 };
    if banks == 2 {
        let other = height - feed - 1;
        // Split both raw feeds before side-loading the two tracks. One
        // short tunnel crosses the lower mixed inlet, regardless of h.
        for (x, y, d) in [
            (0, feed - 2, East),
            (1, feed - 2, South),
            (2, feed, East),
            (0, other + 3, East),
            (1, other + 3, North),
            (1, other + 1, North),
            (1, other, East),
            (2, other, East),
        ] {
            belt(x, y, d)?;
        }
        for y in feed..other {
            belt(1, y, South)?;
        }
        let resume = (other - s.max_underground_gap).max(feed + 1);
        for y in feed + 1..resume {
            belt(2, y, North)?;
        }
        for y in feed + 1..other {
            belt(
                end,
                y,
                if y < outlet {
                    South
                } else if y > outlet {
                    North
                } else {
                    East
                },
            )?;
        }
        for (y, dir) in [(feed - 1, South), (other + 2, North)] {
            a.grid
                .place_rect(&s.splitter_name, 1, y, 2, 1, Some(dir), |_| {})
                .map_err(|e| e.to_string())?;
        }
        for (y, kind) in [(other + 1, "input"), (resume, "output")] {
            a.grid
                .place_underground_spec(&s, 2, y, North, kind)
                .map_err(|e| e.to_string())?;
        }
    } else if node.inputs.len() == 2 {
        for (y, d) in [(feed - 1, South), (feed + 1, North)] {
            belt(0, y, East)?;
            belt(1, y, d)?;
        }
        belt(1, feed, East)?;
    }
    let width = end + i32::from(banks == 2);
    let lanes = if banks == 2 {
        [feed - 2, height - feed + 2]
    } else if node.inputs.len() == 2 {
        [feed - 1, feed + 1]
    } else {
        [feed, feed]
    };
    for ((key, rate), y) in node.inputs.iter().zip(lanes) {
        a.terminal(key, *rate, false, width, y);
    }
    a.terminal(item, *rate, true, width, outlet);
    a.complete(node.machine_count, parts.options, width, height)
}
