//! Decompose an ordered flow allocation into paths. Unlike stacked
//! production rows, a path has horizontal direct transfers. Its two
//! remaining faces are free to share contacts with different neighbours.
//! In particular an odd number of strips can divide the central strip's
//! output by machine, keeping both sides of the last belt usable.
use super::*;
use Direction::{East, West};

struct Strip<'a> {
    rows: [Row<'a>; 2],
    links: Vec<(i32, Direction, i32)>,
    width: i32,
    height: i32,
}

impl<'a> Strip<'a> {
    fn new(d: &'a Demand, parts: &Parts<'a>, copies: usize) -> Option<Self> {
        let share = 1. / copies as f64;
        let row = |node: &'a Node| Row {
            node,
            share,
            x: vec![],
            y: 0,
        };
        let mut rows = [row(&d.nodes[0]), row(&d.nodes[1])];
        let height = rows[0].node.footprint.1;
        let [m, n] = [0, 1].map(|i| rows[i].node.machine_count / copies);
        let (key, rate) = &d.nodes[0].outputs[0];
        let mut edges = allocation(key, m, n, rate * share, parts)?
            .into_iter()
            .peekable();
        let mut links = vec![];
        let mut width = 0;
        // The cumulative intervals are ordered. At a shared endpoint
        // two consecutive edges must have the same source or sink.
        // At simultaneous cuts a new path may abut the previous one.
        let mut tail = None;
        while let Some((i, j, hands)) = edges.next() {
            if hands > height {
                return None;
            }
            let indices = [i, j];
            let first = if let Some((side, index)) = tail {
                if indices[side] != index {
                    return None;
                }
                side
            } else {
                let side = usize::from(edges.peek().is_some_and(|e| e.0 == i));
                let r = &mut rows[side];
                if r.x.len() != indices[side] {
                    return None;
                }
                r.x.push(width);
                width += r.node.footprint.0;
                side
            };
            let other = 1 - first;
            let r = &mut rows[other];
            if r.x.len() != indices[other] {
                return None;
            }
            links.push((width, if first == 0 { West } else { East }, hands));
            width += 1;
            r.x.push(width);
            width += r.node.footprint.0;
            tail = edges
                .peek()
                .and_then(|e| (i == e.0 || j == e.1).then_some((other, indices[other])));
        }
        if rows[0].x.len() != m || rows[1].x.len() != n {
            return None;
        }
        Some(Self {
            rows,
            links,
            width,
            height,
        })
    }

    fn face(
        &self,
        d: &'a Demand,
        top: bool,
        mask: usize,
        out: Outlet,
        speed: f64,
    ) -> Option<Face<'a>> {
        let mut ports = vec![];
        for (i, (item, rate)) in d.inputs.iter().enumerate() {
            if (mask & (1 << i) != 0) == top {
                ports.push(Port {
                    item,
                    rate: *rate * self.rows[0].share,
                    output: false,
                    upper: 0.,
                    tip: 0,
                });
            }
        }
        let n = self.rows[1].x.len();
        let before = match out {
            Outlet::Above => n,
            Outlet::Below => 0,
            Outlet::Divide => n / 2,
        };
        let count = if top { before } else { n - before };
        if count > 0 {
            let (item, rate) = &d.outputs[0];
            let rate = *rate * self.rows[1].share * count as f64 / n as f64;
            if rate > speed * 0.5 + EPS {
                return None;
            }
            ports.push(Port {
                item,
                rate,
                output: true,
                upper: 0.,
                tip: i32::MAX,
            });
        }
        if ports.len() > 2 {
            return None;
        }
        let mut groups = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let mut loads = [0.; 2];
            for (j, port) in ports.iter().enumerate().filter(|(_, p)| !p.output) {
                let rate = row
                    .node
                    .inputs
                    .iter()
                    .find(|(k, _)| k == port.item)
                    .map_or(0., |v| v.1);
                loads[j] = rate * row.share / row.x.len() as f64;
            }
            let mut add = |x: &[i32], per_machine: [f64; 2]| {
                if !x.is_empty() && per_machine.iter().any(|&r| r > 0.) {
                    groups.push(Contacts {
                        footprint: row.node.footprint,
                        x: x.to_vec(),
                        per_machine,
                    });
                }
            };
            if i == 1 && count > 0 {
                let (a, b) = row.x.split_at(before);
                let (take, other) = if top { (a, b) } else { (b, a) };
                add(other, loads);
                loads[ports.len() - 1] = ports.last()?.rate / count as f64;
                add(take, loads);
            } else {
                add(&row.x, loads);
            }
        }
        Some(Face { groups, ports })
    }

    fn draw(
        &self,
        choices: &[&[Face<'a>; 2]],
        parts: &Parts<'a>,
        offset: i32,
    ) -> Option<Design<'a>> {
        let mut shape = Design {
            width: self.width,
            ..Default::default()
        };
        let mut prev = None;
        for [top, bottom] in choices.iter().copied() {
            shape.join(prev, Some(top), parts, offset)?;
            let first = shape.rows.len();
            for row in &self.rows {
                // Branch rectangles must be disjoint even when both
                // recipes use the same machine prototype and quality.
                for run in row.x.chunk_by(|a, b| *a + row.node.footprint.0 == *b) {
                    shape.rows.push(Row {
                        node: row.node,
                        y: shape.height,
                        x: run.to_vec(),
                        share: row.share * run.len() as f64 / row.x.len() as f64,
                    });
                }
            }
            shape.blocks.push(first..shape.rows.len());
            for &(x, pickup, hands) in &self.links {
                for k in 0..hands {
                    shape.arms.push(Arm {
                        tap: None,
                        name: &parts.options.inserter_name,
                        hand_limit: None,
                        x,
                        y: shape.height + (offset + k) % self.height,
                        pickup,
                    });
                }
            }
            shape.height += self.height;
            prev = Some(bottom);
        }
        shape.join(prev, None, parts, offset)?;
        Some(shape)
    }
}

#[derive(Clone, Copy)]
enum Outlet {
    Above,
    Below,
    Divide,
}

pub(super) fn search<'a>(d: &'a Demand, parts: &Parts<'a>, visit: &mut impl FnMut(Design<'a>)) {
    let [source, sink] = d.nodes.as_slice() else {
        return;
    };
    let [(key, rate)] = source.outputs.as_slice() else {
        return;
    };
    if d.inputs.is_empty()
        || d.inputs.len() > 3
        || d.outputs.len() != 1
        || source.footprint.1 != sink.footprint.1
        || sink.machine_count < 2
        || !sink
            .inputs
            .iter()
            .any(|(k, v)| k == key && (v - rate).abs() <= EPS * rate)
        || d.inputs.iter().any(|(k, _)| k == key)
        || sink.outputs.first().is_none_or(|p| p.0 != d.outputs[0].0)
    {
        return;
    }
    let max = source.machine_count.min(sink.machine_count).min(64);
    for copies in 1..=max {
        if !source.machine_count.is_multiple_of(copies)
            || !sink.machine_count.is_multiple_of(copies)
            || d.inputs
                .iter()
                .chain(&d.outputs)
                .any(|(_, r)| *r > parts.speed * copies as f64 + EPS)
        {
            continue;
        }
        let Some(strip) = Strip::new(d, parts, copies) else {
            continue;
        };
        let choices = |out| {
            (0..1 << d.inputs.len())
                .filter_map(|mask| {
                    Some([
                        strip.face(d, true, mask, out, parts.speed)?,
                        strip.face(d, false, mask, out, parts.speed)?,
                    ])
                })
                .collect::<Vec<_>>()
        };
        let above = choices(Outlet::Above);
        let below = choices(Outlet::Below);
        let divided = if strip.rows[1].x.len() >= 2 {
            choices(Outlet::Divide)
        } else {
            vec![]
        };
        let mut emit = |order: &[&[Face<'a>; 2]]| {
            for offset in 0..strip.height.min(3) {
                if let Some(shape) = strip.draw(order, parts, offset) {
                    visit(shape);
                } else {
                    break;
                }
            }
        };
        if copies == 1 {
            for a in below.iter().chain(&divided) {
                emit(&[a]);
            }
            continue;
        }
        // Opposed pairs give equal lane loads. With an odd strip between
        // them we can use either the complete face or a subset of machines.
        for (left, right, single_side) in [
            (&below, &above, true),
            (&above, &below, true),
            (&divided, &divided, false),
        ] {
            for a in left {
                for b in right {
                    let mut order: Vec<_> = (0..copies)
                        .map(|i| if i % 2 == 0 { a } else { b })
                        .collect();
                    emit(&order);
                    if copies % 2 == 1 && single_side {
                        for (i, t) in order.iter_mut().enumerate().skip(2) {
                            *t = if i % 2 == 0 { b } else { a };
                        }
                        for middle in &divided {
                            order[1] = middle;
                            emit(&order);
                        }
                    }
                }
            }
        }
    }
}
