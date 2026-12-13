//! Consecutive recipes can share one machine row. Give each item an
//! interval from its source through its last consumer. Intervals may reuse
//! a belt line if the two actual runs are separated by an empty tile.
use super::demand::{Demand, Node};
use super::pack::{Arm, Design, Parts, Port, Row};
use crate::schema::Direction;

struct Run<'a> {
    item: &'a str,
    rate: f64,
    start: usize,
    end: usize,
    track: usize,
}

// Tracks 0 and 1 are near the top and bottom. Tracks 2 and 3 are
// reached across them by long arms. All four carry items east.
fn draw<'a>(
    nodes: &[&'a Node],
    runs: &[Run<'a>],
    parts: &Parts<'a>,
    offset: i32,
) -> Option<Design<'a>> {
    let height = nodes[0].footprint.1;
    let mut depth = [0; 2];
    for r in runs {
        let side = r.track % 2;
        depth[side] = depth[side].max(2 + (r.track / 2) as i32);
    }
    let top = depth[0];
    let bottom = top + height;
    let mut d = Design {
        height: bottom + depth[1],
        ..Design::default()
    };
    let mut ends = vec![(i32::MAX, -1); runs.len()];
    for node in nodes {
        let (w, h) = node.footprint;
        let x: Vec<_> = (0..node.machine_count)
            .map(|i| d.width + i as i32 * w)
            .collect();
        let mut used = [0; 2];
        for (output, ports) in [(false, &node.inputs), (true, &node.outputs)] {
            for (item, rate) in ports {
                let i = runs.iter().position(|r| r.item == item)?;
                let track = runs[i].track;
                let side = track % 2;
                let reach = 1 + (track / 2) as i32;
                if reach > h {
                    return None;
                }
                let load = rate / node.machine_count as f64;
                let (name, n) = parts.hands(reach, output, item, load)?;
                if n > w - used[side] {
                    return None;
                }
                let pickup = if (side == 0) ^ output {
                    Direction::North
                } else {
                    Direction::South
                };
                let y = if side == 0 { top - 1 } else { bottom };
                let hand_limit = parts.hand_limit(name, output, n, load);
                for &start in &x {
                    for k in used[side]..used[side] + n {
                        let x = start + (k + offset) % w;
                        if output {
                            ends[i].0 = ends[i].0.min(x);
                        } else {
                            ends[i].1 = ends[i].1.max(x);
                        }
                        d.arms.push(Arm {
                            name,
                            hand_limit,
                            pickup,
                            x,
                            y,
                            tap: None,
                        });
                    }
                }
                used[side] += n;
            }
        }
        d.width += w * node.machine_count as i32;
        d.rows.push(Row {
            node,
            share: 1.,
            x,
            y: top,
        });
    }
    let mut last = [-2; 4];
    for (r, (a, b)) in runs.iter().zip(ends) {
        let input = r.start == 0;
        let output = r.end > nodes.len();
        let x0 = if input { 0 } else { a };
        let x1 = if output { d.width - 1 } else { b };
        if x1 < x0 || x0 <= last[r.track] + 1 {
            return None;
        }
        last[r.track] = x1;
        let y = [top - 2, bottom + 1, top - 3, bottom + 2][r.track];
        if input || output {
            d.belts.push((
                Port {
                    item: r.item,
                    rate: r.rate,
                    output,
                    upper: if output && r.track % 2 == 1 {
                        r.rate
                    } else {
                        0.
                    },
                    tip: if input { x1 } else { x0 },
                },
                y,
            ));
        } else {
            d.internal.push((x0, x1, y));
        }
    }
    Some(d)
}

fn assign<'a>(
    nodes: &[&'a Node],
    runs: &mut [Run<'a>],
    i: usize,
    parts: &Parts<'a>,
    budget: &mut usize,
    visit: &mut impl FnMut(Design<'a>),
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if i == runs.len() {
        for offset in 0..3 {
            if let Some(d) = draw(nodes, runs, parts, offset) {
                visit(d);
            }
        }
        return;
    }
    for track in 0..4 {
        // Reflect the whole layout once, not individual recipes.
        if (i == 0 && track % 2 != 0)
            || runs[..i]
                .iter()
                .any(|r| r.track == track && r.end >= runs[i].start)
        {
            continue;
        }
        runs[i].track = track;
        assign(nodes, runs, i + 1, parts, budget, visit);
    }
}

fn order<'a>(
    d: &'a Demand,
    nodes: &[&'a Node],
    parts: &Parts<'a>,
    budget: &mut usize,
    visit: &mut impl FnMut(Design<'a>),
) -> Option<()> {
    let mut runs: Vec<_> = d
        .inputs
        .iter()
        .map(|(item, rate)| Run {
            item: item.as_str(),
            rate: *rate,
            start: 0,
            end: 0,
            track: 0,
        })
        .collect();
    for (i, node) in nodes.iter().enumerate() {
        for (item, _) in &node.inputs {
            runs.iter_mut().find(|r| r.item == item)?.end = i + 1;
        }
        let (item, rate) = &node.outputs[0];
        if *rate > parts.speed / 2. + 1e-8 || runs.iter().any(|r| r.item == item) {
            return None;
        }
        runs.push(Run {
            item,
            rate: *rate,
            start: i + 1,
            end: i + 1,
            track: 0,
        });
    }
    for (item, _) in &d.outputs {
        let run = runs.iter_mut().find(|r| r.item == item)?;
        // A tap along an exported intermediate would require a separate
        // account for its gross load and its external rate.
        if run.start != run.end {
            return None;
        }
        run.end = nodes.len() + 1;
    }
    // An unmetered final product can consume at the rounded machine
    // rate. Never let it take the last consumer's share of a common feed.
    // Try placing such a sink last, or leave distribution to the manifold.
    for (i, node) in nodes.iter().enumerate() {
        if node.machine_count as f64 > node.exact_machines + 1e-8
            && d.outputs.iter().any(|(k, _)| *k == node.outputs[0].0)
            && node
                .inputs
                .iter()
                .any(|(k, _)| runs.iter().any(|r| r.item == k && r.end > i + 1))
        {
            return None;
        }
    }
    assign(nodes, &mut runs, 0, parts, budget, visit);
    Some(())
}

pub(super) fn search<'a>(d: &'a Demand, parts: &Parts<'a>, visit: &mut impl FnMut(Design<'a>)) {
    if d.nodes.len() < 2
        || d.inputs.len() > 4
        || d.outputs.len() > 4
        || d.inputs.iter().any(|(_, rate)| *rate > parts.speed + 1e-8)
        || d.nodes
            .iter()
            .any(|n| n.footprint.1 != d.nodes[0].footprint.1)
    {
        return;
    }
    let mut nodes: Vec<_> = d.nodes.iter().collect();
    let mut budget = 512;
    order(d, &nodes, parts, &mut budget, visit);
    // Reordering adjacent independent recipes can retire an input before
    // another product needs the same track. 'order' rejects backward flows.
    for i in 1..nodes.len() {
        if budget == 0 {
            break;
        }
        nodes.swap(i - 1, i);
        order(d, &nodes, parts, &mut budget, visit);
        nodes.swap(i - 1, i);
    }
}
