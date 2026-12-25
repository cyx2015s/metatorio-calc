//! A row of independent work cells for recipes that exhaust parallel rails.
//! A material owns a contiguous interval of the machine perimeter. Nest turns
//! outside shorter intervals instead of dedicating a whole face to one belt.
//! The local drawing and the external belt partition have separate budgets.
mod corners;
mod header;

use std::cell::Cell;

use crate::boundary::{EPS, minimum};
use crate::schema::Direction::{self, East, North, South, West};

use super::{
    Assembly, Candidate, Demand, MAX_AREA, Parts,
    demand::Node,
    header::{Header, Inlet},
    manifold::Side,
    pack::{Port, Row},
};

#[derive(Clone, Copy)]
struct Tap<'a> {
    item: &'a str,
    rate: f64,
    arm: &'a str,
    hands: i32,
    limit: Option<u32>,
}

impl<'a> Tap<'a> {
    fn new(parts: &Parts<'a>, item: &'a str, rate: f64, out: bool) -> Option<Self> {
        let (arm, hands) = parts.hands(1, out, item, rate)?;
        Some(Self {
            item,
            rate,
            arm,
            hands,
            limit: parts.hand_limit(arm, out, hands, rate),
        })
    }
}

type Faces<'a> = [Vec<Tap<'a>>; 4];

// A material needs consecutive sites on one face. The drawn header
// prefers to fill the near edge first. Independent routed sockets
// prefer to spread out to leave space for their incoming turns.
#[derive(Clone, Copy)]
pub(super) enum Order {
    Near,
    Spread,
}

pub(super) fn distribute(
    hands: impl Iterator<Item = i32>,
    free: [i32; 4],
    order: Order,
) -> Option<Vec<usize>> {
    struct Search {
        order: Order,
        probes: usize,
        failed: std::collections::BTreeSet<[i32; 4]>,
    }
    impl Search {
        fn fit(&mut self, hands: &[i32], left: [i32; 4], faces: &mut [usize]) -> bool {
            let Some((&need, rest)) = hands.split_first() else {
                return true;
            };
            if self.probes == 0 || self.failed.contains(&left) {
                return false;
            }
            self.probes -= 1;
            let mut order = [0, 1, 2, 3];
            if matches!(self.order, Order::Spread) {
                order.sort_by_key(|&j| std::cmp::Reverse(left[j]));
            }
            for (i, &side) in order.iter().enumerate() {
                if left[side] < need || order[..i].iter().any(|&j| left[j] == left[side]) {
                    continue;
                }
                let mut next = left;
                next[side] -= need;
                if self.fit(rest, next, &mut faces[1..]) {
                    faces[0] = side;
                    return true;
                }
            }
            // Positive run lengths make the remaining sum identify
            // which prefix we have placed, independent of face order.
            self.failed.insert(left);
            false
        }
    }
    let hands: Vec<_> = hands.collect();
    if hands.iter().any(|&n| n <= 0)
        || hands.iter().copied().map(i64::from).sum::<i64>()
            > free.iter().copied().map(i64::from).sum::<i64>()
    {
        return None;
    }
    let mut faces = vec![0; hands.len()];
    let mut search = Search {
        order,
        probes: 4096,
        failed: Default::default(),
    };
    search.fit(&hands, free, &mut faces).then_some(faces)
}

#[derive(Default)]
pub(super) struct Pattern<'a> {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    belts: Vec<(i32, i32, Direction)>,
    tunnels: Vec<(i32, i32)>,
    arms: Vec<(i32, i32, Direction, Tap<'a>)>,
    pairs: Vec<header::Pair<'a>>,
    pub(super) ports: Vec<(Port<'a>, i32)>,
}

impl<'a> Pattern<'a> {
    fn inlet(&mut self, tap: Tap<'a>, y: i32, tip: i32) {
        self.ports.push((
            Port {
                item: tap.item,
                rate: tap.rate,
                output: false,
                upper: 0.,
                tip,
            },
            y,
        ));
        self.belts.extend((0..tip).map(|x| (x, y, East)));
    }

    // Each pickup ends facing its own arm, so even two neighbouring
    // intervals on the same tile line cannot side-load one another.
    fn draw(
        (w, h): (i32, i32),
        [front, top, bottom, back]: Faces<'a>,
        output: Tap<'a>,
        corners: Vec<corners::Double<'a>>,
    ) -> Self {
        let over = top.len() as i32 + back.len() as i32;
        let under = bottom.len() as i32;
        let x = if corners.is_empty() {
            2 + i32::from(front.iter().any(|t| t.hands > 1))
        } else {
            7
        };
        let y = over + i32::from(over > 0 || !corners.is_empty());
        let width = x + w + 2 + (back.len() as i32 - 1).max(0);
        let height = y + h + under + i32::from(under > 0 || corners.len() == 2);
        let mut p = Self {
            x,
            y,
            width,
            height,
            ..Default::default()
        };

        let mut row = y;
        if let Some(&pair) = corners.first() {
            p.double(pair, row, North);
            row += 1;
        }
        if let Some(&pair) = corners.get(1) {
            p.double(pair, y + h - 1, South);
        }
        for t in front {
            if !corners.is_empty() && t.hands == 1 {
                // Keep a line of pole sites between the two corner feeds.
                // The adjacent hand can pick up directly from the exit.
                p.inlet(t, row, x - 5);
                p.tunnels.push((x - 5, row));
                p.arms.push((x - 1, row, West, t));
                row += 1;
                continue;
            }
            p.inlet(t, row, x - 2);
            for i in 0..t.hands {
                p.arms.push((x - 1, row, West, t));
                p.belts
                    .push((x - 2, row, if i + 1 == t.hands { East } else { South }));
                row += 1;
            }
        }
        let turns = top.len() as i32;
        for (side, rim, taps) in [(North, y - 2, top), (South, y + h + 1, bottom)] {
            let mut col = x;
            let dy = side.delta().1;
            for (i, t) in taps.into_iter().enumerate() {
                p.inlet(t, rim + dy * i as i32, col);
                for j in 1..=i as i32 {
                    p.belts.push((col, rim + dy * j, side.opposite()));
                }
                for k in 0..t.hands {
                    p.arms.push((col, rim - dy, side, t));
                    p.belts.push((
                        col,
                        rim,
                        if k + 1 == t.hands {
                            side.opposite()
                        } else {
                            East
                        },
                    ));
                    col += 1;
                }
            }
        }
        let east = x + w + 1;
        row = y;
        for (i, t) in back.into_iter().enumerate() {
            let approach = east + i as i32;
            let start = y - 2 - turns - i as i32;
            p.inlet(t, start, approach);
            p.belts.extend((start..row).map(|j| (approach, j, South)));
            p.belts
                .extend((east + 1..=approach).map(|col| (col, row, West)));
            for k in 0..t.hands {
                p.arms.push((east - 1, row, East, t));
                p.belts
                    .push((east, row, if k + 1 == t.hands { West } else { South }));
                row += 1;
            }
        }
        for _ in 0..output.hands {
            p.arms.push((east - 1, row, West, output));
            p.belts.push((east, row, South));
            row += 1;
        }
        let outlet = row - 1;
        p.belts.pop();
        p.belts.extend((east..width).map(|col| (col, outlet, East)));
        p.ports.push((
            Port {
                item: output.item,
                rate: output.rate,
                output: true,
                upper: 0.,
                tip: east,
            },
            outlet,
        ));
        p
    }

    pub(super) fn stamp(
        &self,
        grid: &mut super::GridBuilder,
        spec: &crate::BeltSpec,
        (dx, dy): (i32, i32),
        transpose: bool,
    ) -> Result<(), String> {
        let map = |x, y, d| {
            if transpose {
                (
                    dx + y,
                    dy + x,
                    match d {
                        East => South,
                        South => East,
                        West => North,
                        North => West,
                    },
                )
            } else {
                (dx + x, dy + y, d)
            }
        };
        for &(x, y, d, t) in &self.arms {
            let (x, y, d) = map(x, y, d);
            grid.place_rect(t.arm, x, y, 1, 1, Some(d), |e| {
                e.override_stack_size = t.limit
            })
            .map_err(|e| e.to_string())?;
        }
        for &(x, y) in &self.tunnels {
            for (offset, kind) in [(0, "input"), (3, "output")] {
                let (col, row, dir) = map(x + offset, y, East);
                grid.place_underground_spec(spec, col, row, dir, kind)
                    .map_err(|e| e.to_string())?;
            }
            let (col, row, _) = map(x + 1, y, East);
            grid.reserve_unused_outlet(col, row);
        }
        for &(x, y, d) in &self.belts {
            let (x, y, d) = map(x, y, d);
            grid.place_belt_spec(spec, x, y, d)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn emit(
        &self,
        mut a: Assembly,
        node: &Node,
        count: usize,
        sides: (&Side<'_>, &Side<'_>, &Header<'_>),
        parts: &Parts<'_>,
    ) -> Result<Candidate, String> {
        let (left, right, header) = sides;
        let start = left.width + header.width;
        let edge = start + self.width;
        let width = edge + right.width;
        let spec = parts.options.effective_belt_spec();
        let row = Row {
            node,
            x: vec![start + self.x],
            y: self.y,
            share: 1. / count as f64,
        };
        for i in 0..count as i32 {
            let dy = i * self.height;
            a.group(
                &Row {
                    y: self.y + dy,
                    ..row.clone()
                },
                0,
                None,
                false,
            )?;
            self.stamp(&mut a.grid, &spec, (start, dy), false)?;
        }
        header.place(&mut a, &spec, width)?;
        left.place(&mut a.grid, &spec, start)
            .map_err(|e| e.to_string())?;
        right
            .place(&mut a.grid, &spec, edge)
            .map_err(|e| e.to_string())?;
        for (port, y) in right.terminals() {
            a.terminal(port.item, port.rate, port.output, width, y);
        }
        let mut c = a.complete(
            node.machine_count,
            parts,
            width,
            (self.height * count as i32).max(header.height),
        )?;
        if header.meters {
            crate::layout::freshness::limit_inputs(
                &mut c.blueprint,
                &mut c.layout,
                &c.plan,
                parts.ports,
                parts.options,
            );
            if !c.layout.unmetered_inputs.is_empty() {
                return Err("易腐输入缺少库存保护".into());
            }
        }
        Ok(c)
    }
}

pub(super) fn pattern<'a>(
    (w, h): (i32, i32),
    inputs: &'a [(String, f64)],
    (key, rate): &'a (String, f64),
    count: usize,
    parts: &Parts<'a>,
    mixed: bool,
) -> Option<Pattern<'a>> {
    let share = 1. / count as f64;
    let out = Tap::new(parts, key, rate * share, true)?;
    if out.hands > h {
        return None;
    }
    let mut taps = inputs
        .iter()
        .map(|(k, r)| Tap::new(parts, k, r * share, false))
        .collect::<Option<Vec<_>>>()?;
    let pairs = if mixed {
        let pairs = header::combine(&mut taps, parts, count);
        if pairs.is_empty() {
            return None;
        }
        pairs
    } else {
        vec![]
    };
    let available = 2 * (w + h) - out.hands;
    let used = taps.iter().map(|t| i64::from(t.hands)).sum::<i64>();
    let extra = (used - i64::from(available)).max(0);
    if extra > i64::from(h.min(2)) || (extra > 0 && w < 2) {
        return None;
    }
    taps.sort_by_key(|t| std::cmp::Reverse(t.hands));
    let corners = corners::take(&mut taps, &pairs, parts, extra as i32)?;
    let mut faces = Faces::default();
    let slots = distribute(
        taps.iter().map(|t| t.hands),
        [h - extra as i32, w, w, h - out.hands],
        Order::Near,
    )?;
    for (tap, slot) in taps.into_iter().zip(slots) {
        faces[slot].push(tap);
    }
    let mut p = Pattern::draw((w, h), faces, out, corners);
    p.pairs = pairs;
    Some(p)
}

/// Put all inputs on the same face and the discharge around the
/// corner. This leaves a straight flank for construction coverage
/// without extending a whole line of machines to the station's width.
pub(super) fn corner(name: &str, demand: &Demand, parts: &Parts<'_>) -> Option<Candidate> {
    let [node] = demand.nodes.as_slice() else {
        return None;
    };
    let [(product, rate)] = node.outputs.as_slice() else {
        return None;
    };
    let (w, h) = node.footprint;
    if node.machine_count != 1
        || node.is_direct_drop
        || node.has_return()
        || !node.fluid_inputs.is_empty()
        || node.inputs.is_empty()
        || node.inputs.len() > w as usize
        || *rate > parts.speed * 0.5 + EPS
        || node.perishable(parts.ports)
    {
        return None;
    }
    let mut a = Assembly::new(name, demand);
    let s = parts.options.effective_belt_spec();
    a.group(
        &Row {
            node,
            share: 1.,
            x: vec![2],
            y: 2,
        },
        0,
        None,
        false,
    )
    .ok()?;
    for (i, (key, r)) in node.inputs.iter().enumerate() {
        let (arm, 1) = parts.hands(1, false, key, *r)? else {
            return None;
        };
        let x = 2 + i as i32;
        a.grid.place_belt_spec(&s, x, 0, South).ok()?;
        a.grid
            .place_rect(arm, x, 1, 1, 1, Some(North), |_| {})
            .ok()?;
        a.connector(key, *r, false, (x, 0), South);
    }
    let out = Tap::new(parts, product, *rate, true)?;
    if out.hands != 1 {
        return None;
    }
    a.grid
        .place_rect(out.arm, 1, h + 1, 1, 1, Some(East), |e| {
            e.override_stack_size = out.limit;
        })
        .ok()?;
    a.grid.place_belt_spec(&s, 0, h + 1, South).ok()?;
    a.connector(product, *rate, true, (0, h + 1), South);
    a.finish(demand, parts, w + 2, h + 2).ok()
}

pub(super) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    bound: &Cell<i64>,
    mut consider: impl FnMut(Result<Candidate, String>),
) {
    let [node] = demand.nodes.as_slice() else {
        return;
    };
    let (w, h) = node.footprint;
    if node.is_direct_drop
        || (node.inputs.len() < 5 && bound.get() < MAX_AREA)
        || node.inputs.len() > (2 * (2 * (w + h) + 1)) as usize
        || node.outputs.len() != 1
        || !node.fluid_inputs.is_empty()
        || node.outputs[0].1 > parts.speed * 0.5 + EPS
    {
        return;
    }
    let first = node
        .inputs
        .iter()
        .map(|(_, r)| minimum(*r, parts.speed))
        .max()
        .unwrap_or_default()
        .max(node.machine_count);
    for mixed in [false, true] {
        if !mixed && node.inputs.len() > (2 * (w + h) + 1) as usize {
            continue;
        }
        let mut tried = 0;
        for count in first..=256 {
            if i64::from((w + 4) * h) * count as i64 > bound.get().min(MAX_AREA) || tried >= 8 {
                break;
            }
            let Some(p) = pattern(
                node.footprint,
                &node.inputs,
                &node.outputs[0],
                count,
                parts,
                mixed,
            ) else {
                continue;
            };
            if i64::from(p.width * p.height) * count as i64 > bound.get() {
                continue;
            }
            let belts: Vec<_> = (0..count as i32)
                .flat_map(|i| {
                    p.ports
                        .iter()
                        .map(move |&(port, y)| (port, y + i * p.height))
                })
                .collect();
            let side = |out| Side::plan(&belts, parts.speed, out, p.width);
            let (Some(left), Some(right)) = (side(false), side(true)) else {
                continue;
            };
            let header = header::plan(&left, &p.pairs, parts, count);
            if i64::from(left.width + right.width + p.width + header.width)
                * i64::from((p.height * count as i32).max(header.height))
                > bound.get()
            {
                continue;
            }
            tried += 1;
            consider(p.emit(
                Assembly::new(name, demand),
                node,
                count,
                (&left, &right, &header),
                parts,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::tests::{DATA, scenario};

    fn check(size: (i32, i32), machines: usize, rates: &[f64], want_minimum: bool) {
        let (store, ports) = &*DATA;
        let (factory, solve) = scenario("assembling-machine-3", &[("copper-cable", 1.)]);
        let mut d =
            super::super::demand::extract(&factory, &solve, store, ports, &Default::default())
                .unwrap();
        d.inputs = rates
            .iter()
            .enumerate()
            .map(|(i, r)| (format!("part-{i}"), *r))
            .collect();
        d.nodes[0].footprint = size;
        d.nodes[0].inputs.clone_from(&d.inputs);
        d.nodes[0].machine_count = machines;
        d.nodes[0].exact_machines = machines as f64;
        let mut options = crate::LayoutOptions {
            belt_tier: crate::BeltTier::Blue,
            inserter_name: "fast-inserter".into(),
            ..Default::default()
        };
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        let parts = Parts {
            options: &options,
            ports,
            speed: options.effective_belt_spec().items_per_sec,
        };
        let area = Cell::new(MAX_AREA);
        let mut installed = 0;
        search("rim", &d, &parts, &area, |proposal| {
            let c = proposal.unwrap();
            let budget = crate::boundary::measure(&c.plan, &c.layout, &options);
            assert!(budget.is_minimal(), "{budget:?}");
            let audit =
                crate::verify_generated(&c.blueprint, &options, &c.plan, &c.layout, store, ports);
            if audit.passed {
                assert!(
                    (c.plan
                        .branches
                        .iter()
                        .map(|b| b.exact_machines)
                        .sum::<f64>()
                        - machines as f64)
                        .abs()
                        < 1e-8
                );
                installed = c.layout.total_machines;
                assert_eq!(c.layout.additional_machines, installed - machines);
                area.set(c.layout.area());
            }
        });
        assert_ne!(installed, 0, "{size:?} {machines} {rates:?}");
        if want_minimum {
            assert_eq!(installed, machines);
        }
    }
    #[test]
    fn repeated_cells_use_independent_lane_pairs_with_rectangular_footprints() {
        check((3, 3), 3, &[0.3; 22], true);
        check((5, 3), 3, &[0.3; 30], true);
        check((9, 9), 3, &[0.3; 70], true);
    }

    #[test]
    fn long_arms_pick_up_from_both_corners_and_tunnel_exits() {
        check((3, 3), 3, &[0.3; 23], true);
        check((3, 3), 3, &[0.3; 26], true);
        check((5, 3), 1, &[0.3; 34], true);
        check((9, 9), 3, &[0.3; 74], true);
    }

    #[test]
    fn heavy_inputs_split_before_the_perimeter_runs_out_of_hands() {
        check((3, 3), 1, &[41.67, 41.67, 8.33, 8.33, 4.17], false);
        check(
            (9, 9),
            1,
            &[1000., 1000., 100., 100., 100., 50., 20.],
            false,
        );
    }
}
