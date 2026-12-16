//! Reserve long uninterrupted pickup faces for parallel high-rate imports.
//! The two machines on each feed share their low-rate pickup corridors.
//! Going down one side and up the other joins all of the outputs in-place.
use super::*;
use route::{Arm, Board};

pub(super) fn proposal(
    base: &FactoryPlan,
    parts: &Parts<'_>,
    minimum: usize,
) -> Option<Result<Candidate>> {
    let [unit] = base.branches.as_slice() else {
        return None;
    };
    if unit.is_direct_drop
        || unit.beacon.is_some()
        || !unit.fluid_inputs.is_empty()
        || !unit.fluid_outputs.is_empty()
        || unit.item_outputs.len() != 1
        || parts.options.effective_belt_spec().max_underground_gap < 2
    {
        return None;
    }
    let mut copies = 0;
    for (_, r) in &unit.item_inputs {
        let n = crate::boundary::minimum(*r, parts.speed);
        if n > 1 {
            if copies > 0 && n != copies {
                return None;
            }
            copies = n;
        }
    }
    if copies < 2 || 2 * copies < minimum || 2 * copies > MAX_FLOOR_MACHINES {
        return None;
    }
    let mut plan = base.clone();
    plan.branches[0].machine_count = 2 * copies;
    let p = Problem::new(&plan, parts)?;
    let mut heavy = BTreeMap::<&str, Vec<usize>>::new();
    let mut slow = vec![];
    let mut product = None;
    for (i, net) in p.nets.iter().enumerate() {
        if net.export > EPS {
            if product.replace(i).is_some() || net.spill {
                return None;
            }
        } else if net.sinks.len() == 2 {
            heavy.entry(net.key).or_default().push(i);
        } else if net.sinks.len() == 2 * copies {
            slow.push(i);
        } else {
            return None;
        }
    }
    let product = product?;
    if heavy.is_empty() || heavy.len() > 2 || slow.len() > 3 {
        return None;
    }
    slow.sort_by(|&a, &b| p.nets[b].supply.total_cmp(&p.nets[a].supply));
    let (w, h) = unit.footprint;
    let across = 2 * w + 12;
    let top = 3 + slow.len() as i32;
    let pitch = h + 4;
    let last = top + (copies as i32 - 1) * pitch + h - 1;
    let f = Floor {
        w: across,
        towers: vec![],
        h: last + 6,
        rects: (0..2 * copies)
            .map(|id| Rect {
                p: Point(
                    if id % 2 == 0 { 4 } else { 8 + w },
                    top + id as i32 / 2 * pitch,
                ),
                w,
                h,
            })
            .collect(),
    };
    let mut board = Board::new(&p, &f);
    for (slot, feeds) in heavy.into_values().enumerate() {
        for (row, i) in feeds.into_iter().enumerate() {
            let y = top + row as i32 * pitch + if slot == 0 { -2 } else { h + 1 };
            board.ports.push((i, Point(0, y), East, false));
            for x in 0..across - 4 {
                board.conveyor(Point(x, y), East, None)?;
            }
            let rate = p.nets[i].supply * 0.5;
            let (name, n) = parts.hands(1, false, p.nets[i].key, rate)?;
            if n > w {
                return None;
            }
            for r in &f.rects[row * 2..row * 2 + 2] {
                for k in 0..n {
                    board.arm(Arm {
                        at: Point(r.p.0 + k, y + if slot == 0 { 1 } else { -1 }),
                        pickup: if slot == 0 { North } else { South },
                        name,
                        filter: None,
                        limit: None,
                    });
                }
            }
        }
    }
    // Two inner lanes are shared between the adjacent faces. Swap
    // the short and long arm on the opposite face. The outside lanes
    // fold around the last pair so neither needs a second terminal.
    let mut used = vec![[0, 0]; p.units.len()];
    let outlet = 3;
    for (slot, i) in slow.iter().copied().enumerate().chain([(outlet, product)]) {
        let out = slot == outlet;
        let x = [w + 6, w + 5, 2, 1][slot];
        let net = &p.nets[i];
        let rate = if out { net.export } else { net.supply } / p.units.len() as f64;
        let outer = slot >= 2;
        for (id, r) in f.rects.iter().enumerate() {
            let east = (id % 2 == 0) != outer;
            let face = if east { r.p.0 + w } else { r.p.0 - 1 };
            let lane = if outer && id % 2 == 1 {
                across - 1 - x
            } else {
                x
            };
            let reach = (face - lane).abs();
            let (name, mut n) = parts.hands(reach, out, net.key, rate)?;
            let offset = &mut used[id][usize::from(outer)];
            // Long arms near saturation lose swings to moving items.
            if !out
                && reach == 2
                && rate
                    > parts.ports.arm_rate(name, parts.options.tech_bonuses) * 0.9 * f64::from(n)
            {
                n += 1;
            }
            if *offset + n > h {
                return None;
            }
            for k in 0..n {
                board.arm(Arm {
                    at: Point(face, r.p.1 + *offset + k),
                    pickup: if east != out { East } else { West },
                    name,
                    filter: None,
                    limit: parts.hand_limit(name, out, n, rate),
                });
            }
            *offset += n;
        }
        if !out {
            let y = slot as i32;
            board.ports.push((i, Point(0, y), East, false));
            for t in 0..x {
                board.conveyor(Point(t, y), East, None)?;
            }
            for t in y..top - 3 {
                board.conveyor(Point(x, t), South, None)?;
            }
            board.conveyor(Point(x, top - 3), South, Some("input"))?;
            board.conveyor(Point(x, top - 1), South, Some("output"))?;
        }
        for row in 0..copies as i32 {
            let y = top + row * pitch;
            for t in y..y + h {
                board.conveyor(Point(x, t), South, None)?;
            }
            if row + 1 < copies as i32 {
                board.conveyor(Point(x, y + h), South, Some("input"))?;
                board.conveyor(Point(x, y + h + 3), South, Some("output"))?;
            }
        }
        if !outer {
            continue;
        }
        let back = across - 1 - x;
        let bottom = last + 4 + i32::from(out);
        board.conveyor(Point(x, last + 1), South, Some("input"))?;
        board.conveyor(Point(x, last + 3), South, Some("output"))?;
        for t in last + 4..bottom {
            board.conveyor(Point(x, t), South, None)?;
        }
        for t in x..back {
            board.conveyor(Point(t, bottom), East, None)?;
        }
        for t in top + i32::from(out)..=bottom {
            board.conveyor(Point(back, t), North, None)?;
        }
        if out {
            for t in back..across {
                board.conveyor(Point(t, top), East, None)?;
            }
            board.ports.push((i, Point(across - 1, top), East, true));
        }
    }
    Some(board.finish(minimum))
}
