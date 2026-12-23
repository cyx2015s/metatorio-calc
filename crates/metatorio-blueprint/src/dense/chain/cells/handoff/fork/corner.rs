//! When two supplies cannot fit their hands on one receiver face,
//! put the supplies on opposite corners. Each receiver now has two
//! adjacent input faces and two outer faces for its own output.
use super::*;

struct Contacts<'a> {
    first: (&'a str, i32),
    second: (&'a str, i32),
    drop: (&'a str, i32),
}
impl<'a> Contacts<'a> {
    fn for_sink(b: &BranchSpec, parts: &Parts<'a>) -> Option<Self> {
        let [(x, u), (y, v)] = b.item_inputs.as_slice() else {
            return None;
        };
        let [(out, rate)] = b.item_outputs.as_slice() else {
            return None;
        };
        Some(Self {
            first: overlap::hands(parts, x, *u)?,
            second: overlap::hands(parts, y, *v)?,
            drop: towers::arms(parts, true, out, *rate)?,
        })
    }
    // A vertical outlet collects from the long side first. Additional
    // hands on the outer end face feed a short spur on the same net.
    fn discharge(
        &self,
        grid: &mut GridBuilder,
        parts: &Parts<'_>,
        b: &BranchSpec,
        at: Point,
        upper: bool,
    ) -> Option<(i32, i32)> {
        let (w, h) = b.footprint;
        let (x, y) = at;
        let (name, n) = self.drop;
        let extra = (n - h).max(0);
        if extra > w {
            return None;
        }
        let limit = parts.hand_limit(name, true, n, b.item_outputs[0].1);
        let spec = parts.options.effective_belt_spec();
        let arm = if upper { x + w } else { x - 1 };
        let out = arm + if upper { 1 } else { -1 };
        let mut end = y + n.min(h) - 1;
        let mut put = |u, v, dir| {
            grid.place_rect(name, u, v, 1, 1, Some(dir), |e| {
                e.override_stack_size = limit
            })
            .ok()
        };
        for row in y..=end {
            put(arm, row, if upper { West } else { East })?;
        }
        if extra > 0 {
            let (row, lo, hi, dir, side) = if upper {
                (y - 1, x + w - extra, x + w - 1, South, East)
            } else {
                (y + h, x, x + extra - 1, North, West)
            };
            for u in lo..=hi {
                put(u, row, dir)?;
            }
            let cross = if upper { row - 1 } else { row + 1 };
            if cross < 0 {
                return None;
            }
            // run() expects increasing coordinates in both directions.
            run(grid, &spec, (lo.min(arm), cross), hi.max(arm), side).ok()?;
            end = end.max(cross);
        }
        run(grid, &spec, (out, 0), end, North).ok()?;
        Some((out, end))
    }
}

impl Fork<'_> {
    pub(super) fn corner(&self, parts: &Parts<'_>, data: &Extracted, pins: &[Pin]) -> Option<Cell> {
        let [first, second] = pins else {
            return None;
        };
        let b = self.sink;
        let (w, h) = b.footprint;
        let [(p, q), (r, v)] = self.supplies.map(|s| s.footprint);
        if w > p.min(r) || h > q.min(v) || pins.iter().any(|pin| pin.rate > parts.speed * 0.5 + EPS)
        {
            return None;
        }
        let total = b.item_outputs[0].1;
        let rows = self.feeds(pins);
        let sinks = [first, second].map(|pin| scaled_branch(b, pin.rate / total, 1));
        let hands = [
            Contacts::for_sink(&sinks[0], parts)?,
            Contacts::for_sink(&sinks[1], parts)?,
        ];
        // x=p and y=split are the two hand channels at the centre.
        let top = if hands[0].drop.1 > h {
            (h + 2 - q).max(0)
        } else {
            0
        };
        let split = top + q;
        let (mut left, mut right, mut bottom) = (0, p + r, split + v);
        let mut a = empty_assembly(&data.plan);
        let mut sources = Vec::new();
        let mut loads = vec![];
        let mut faces = vec![];
        for (i, row) in rows.iter().enumerate() {
            let (x, y, face) = if i == 0 {
                (0, top, North)
            } else {
                (p + 1, split + 1, South)
            };
            let d = field::direction(parts, row, &[face])?;
            machine(&mut a, row, parts, x, y, d).ok()?;
            record(&mut a, row, x, y, y + row.footprint.1 - 1);
            loads.push((row, x, y));
            sources.push(row.index);
        }
        for (i, sink) in sinks.iter().enumerate() {
            let arm = &hands[i];
            let upper = i == 0;
            let (x, y, side, end, horizontal, vertical) = if upper {
                (p + 1, split - h, arm.first, arm.second, West, South)
            } else {
                (p - w, split + 1, arm.second, arm.first, East, North)
            };
            if side.1 > h || end.1 > w {
                return None;
            }
            for row in y..y + side.1 {
                a.grid
                    .place_rect(side.0, p, row, 1, 1, Some(horizontal), |_| {})
                    .ok()?;
            }
            for col in x..x + end.1 {
                a.grid
                    .place_rect(end.0, col, split, 1, 1, Some(vertical), |_| {})
                    .ok()?;
            }
            machine(&mut a, sink, parts, x, y, North).ok()?;
            record(&mut a, sink, x, y, y + h - 1);
            loads.push((sink, x, y));
            sources.push(sink.index);
            let (out, last) = arm.discharge(&mut a.grid, parts, sink, (x, y), upper)?;
            bottom = bottom.max(last);
            right = right.max(out);
            left = left.min(out);
            faces.push(Pin {
                branch: 2 + i,
                face: North,
                offset: out,
                ..pins[i]
            });
        }
        field::finish(
            a,
            &loads,
            (left, 0, right, bottom),
            sources,
            faces,
            data,
            parts,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::sample;
    use super::super::super::tests::{options, ports};
    use super::*;

    #[test]
    fn hands_on_both_outer_faces_drop_onto_the_same_belt_in_either_corner() {
        let options = options();
        let ports = ports();
        let parts = Parts {
            options: &options,
            ports: &ports,
            speed: 30.,
        };
        let (_, data) = sample(3);
        let mut b = data.plan.branches[1].clone();
        b.footprint = (4, 2);
        let mut hands = Contacts {
            first: ("swing", 1),
            second: ("swing", 1),
            drop: ("swing", 5),
        };
        for (upper, arm, cross, lo, hi, side, out) in
            [(true, 9, 1, 6, 9, East, 10), (false, 4, 6, 4, 7, West, 3)]
        {
            let mut grid = GridBuilder::new();
            let (x, y) = hands
                .discharge(&mut grid, &parts, &b, (5, 3), upper)
                .unwrap();
            assert_eq!((x, y), (out, 4.max(cross)));
            let direction = |x, y| {
                grid.entity_at(x, y)
                    .unwrap()
                    .direction
                    .and_then(Direction::from_u8)
                    .unwrap()
            };
            assert_eq!(direction(arm, 3), side.opposite());
            assert_eq!(direction(arm, 4), side.opposite());
            for u in lo..=hi {
                assert_eq!(direction(u, cross), side);
                if u != arm {
                    assert_eq!(
                        direction(u, if upper { 2 } else { 5 }),
                        if upper { South } else { North }
                    );
                }
            }
            for v in 0..=y {
                assert_eq!(direction(x, v), North);
            }
        }
        hands.drop.1 = 7;
        assert!(
            hands
                .discharge(&mut GridBuilder::new(), &parts, &b, (5, 3), true)
                .is_none()
        );
    }
}
