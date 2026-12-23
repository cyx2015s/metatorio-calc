//! A pair of suppliers can each reach a different square on one face.
//! Try the opposite pair too. A liquid-fed supplier can take the last
//! position, or the entire rear face if the short side runs out of hands.
use super::*;

pub(super) struct Station {
    pub left: BranchSpec,
    pub right: BranchSpec,
    pub rear: Option<BranchSpec>,
    pub sink: BranchSpec,
    pub intake: Pin,
    pub extra: Option<Pin>,
    pub product: Pin,
}

struct Shape {
    top: i32,
    shift: i32,
    outlet: i32,
    across: bool,
}

impl Station {
    pub fn best(&self, p: &Planner<'_, '_>) -> Option<Cell> {
        let mut best = None;
        let grouped = self.rear.is_some();
        let (w, _) = self.sink.footprint;
        let side = self.left.footprint.1;
        let limit = (side + if grouped { 2 } else { 4 }).min(8);
        for top in 0..=limit {
            for shift in -1..=1 {
                for outlet in 0..if grouped { 4 } else { w.min(12) } {
                    for &across in if grouped {
                        &[false, true][..]
                    } else {
                        &[false][..]
                    } {
                        let shape = Shape {
                            top,
                            shift,
                            outlet,
                            across,
                        };
                        if let Some(cell) = self.draw(p, shape)
                            && best.as_ref().is_none_or(|c: &Cell| {
                                area(&cell) < area(c)
                                    || !grouped
                                        && area(&cell) == area(c)
                                        && cell.a.report.total_beacons < c.a.report.total_beacons
                            })
                        {
                            best = Some(cell);
                        }
                    }
                }
            }
        }
        best
    }

    fn draw(
        &self,
        p: &Planner<'_, '_>,
        Shape {
            top,
            shift,
            outlet,
            across,
        }: Shape,
    ) -> Option<Cell> {
        let parts = p.parts;
        let (w, h) = self.left.footprint;
        let (a, b) = self.sink.footprint;
        let (x, rx) = (w + 3, w + 4 + a);
        let edge = rx + w + 1;
        let off = if self.left.machine_count > 1 {
            h - b / 2
        } else {
            (h - b) / 2
        };
        let y = top + off + shift;
        if y < 2 {
            return None;
        }
        let spec = parts.options.effective_belt_spec();
        let mut q = empty_assembly(&p.data.plan);
        let mut pins = vec![];
        let mut sources = vec![];
        let mut loads = vec![];
        let (mut end, mut last) = (edge, y + b - 1);
        let (key, rate) = &self.left.item_outputs[0];
        let (hand, n) = overlap::hands(parts, key, rate / self.left.machine_count as f64)?;
        if n > h || n > b / self.left.machine_count as i32 {
            return None;
        }
        for (row, u, tap, feed, bridge, face) in [
            (&self.left, 2, 1, 0, x - 1, West),
            (&self.right, rx, edge - 1, edge, rx - 1, East),
        ] {
            let mut tail = top;
            for j in 0..row.machine_count as i32 {
                let v = top + j * h;
                let lo = y.max(v);
                if lo + n > (v + h).min(y + b) {
                    return None;
                }
                machine(&mut q, row, parts, u, v, North).ok()?;
                loads.push((row, u, v));
                for at in lo..lo + n {
                    q.grid
                        .place_rect(hand, bridge, at, 1, 1, Some(face), |_| {})
                        .ok()?;
                }
                let count = towers::intake(&mut q.grid, parts, row, 0, (tap, v), face).ok()?;
                if count > h {
                    return None;
                }
                tail = v + count - 1;
            }
            let bottom = top + row.machine_count as i32 * h - 1;
            last = last.max(bottom);
            record(&mut q, row, u, top, bottom);
            run(&mut q.grid, &spec, (feed, 0), tail, South).ok()?;
            pins.push(Pin {
                branch: sources.len(),
                rate: row.item_inputs[0].1,
                offset: feed,
                ..self.intake
            });
            sources.push(row.index);
        }

        if let Some(row) = &self.rear {
            let (m, n) = row.footprint;
            let (key, rate) = &row.item_outputs[0];
            let (arm, hands) = overlap::hands(parts, key, *rate)?;
            let (u, v, face) = if across {
                (x - (m - a) / 2, y + b + 1, South)
            } else {
                (rx, top + h, East)
            };
            if u < 0 || v < 0 {
                return None;
            }
            // The front of the supplier touches either the other
            // producer or the receiver's hands. Keep a port at the back.
            let d = field::direction(parts, row, &[South])?;
            machine(&mut q, row, parts, u, v, d).ok()?;
            loads.push((row, u, v));
            let (low, high) = if across {
                (u.max(x), (u + m).min(x + a))
            } else {
                (v.max(y), (v + n).min(y + b))
            };
            if low + hands > high {
                return None;
            }
            for at in low..low + hands {
                let (col, line) = if across { (at, v - 1) } else { (u - 1, at) };
                q.grid
                    .place_rect(arm, col, line, 1, 1, Some(face), |_| {})
                    .ok()?;
            }
            record(&mut q, row, u, v, v + n - 1);
            sources.push(row.index);
            end = end.max(u + m - 1);
            last = last.max(v + n - 1);
        }
        machine(&mut q, &self.sink, parts, x, y, North).ok()?;
        loads.push((&self.sink, x, y));
        record(&mut q, &self.sink, x, y, y + b - 1);
        let branch = sources.len();
        sources.push(self.sink.index);
        let (key, rate) = &self.sink.item_outputs[0];
        let (arm, hands) = towers::arms(parts, true, key, *rate)?;
        let limit = parts.hand_limit(arm, true, hands, *rate);
        let g = &mut q.grid;
        let out = if let Some(pin) = self.extra {
            if hands != 1 {
                return None;
            }
            let rear = self.rear.as_ref()?;
            let extra =
                self.sink.item_inputs.iter().find(|(k, _)| {
                    k != &self.left.item_outputs[0].0 && k != &rear.item_outputs[0].0
                })?;
            let (pickup, count) = towers::arms(parts, false, &extra.0, pin.rate)?;
            if count > a {
                return None;
            }
            let (out, origin) = if count == a {
                // No drop fits on the feed face. The first square
                // behind the short supplier can discharge directly
                // into an underground mouth below that machine.
                let drop = top + h + outlet / 2;
                if !across
                    || top < 1
                    || drop < y
                    || drop >= y + b
                    || drop - top > spec.max_underground_gap
                {
                    return None;
                }
                g.place_rect(arm, rx - 1, drop, 1, 1, Some(West), |e| {
                    e.override_stack_size = limit
                })
                .ok()?;
                g.place_underground_spec(&spec, rx, drop, North, "input")
                    .ok()?;
                g.place_underground_spec(&spec, rx, top - 1, North, "output")
                    .ok()?;
                if top >= 2 {
                    run(g, &spec, (rx, 0), top - 2, North).ok()?;
                }
                (rx, x)
            } else {
                let left = outlet % 2 == 0;
                let xo = if left { x } else { x + a - 1 };
                g.place_rect(arm, xo, y - 1, 1, 1, Some(South), |e| {
                    e.override_stack_size = limit
                })
                .ok()?;
                run(g, &spec, (xo, 0), y - 2, North).ok()?;
                (xo, x + i32::from(left) + (outlet / 2).min(a - 1 - count))
            };
            for col in origin..origin + count {
                g.place_rect(pickup, col, y - 1, 1, 1, Some(North), |_| {})
                    .ok()?;
                if col != origin {
                    belt(g, &spec, col, y - 2, East).ok()?;
                }
            }
            if count > 1 {
                if y < 3 || out == origin + count {
                    return None;
                }
                run(g, &spec, (origin, 0), y - 3, South).ok()?;
                belt(g, &spec, origin, y - 2, East).ok()?;
            } else {
                run(g, &spec, (origin, 0), y - 2, South).ok()?;
            }
            pins.push(Pin {
                offset: origin,
                branch,
                ..pin
            });
            out
        } else {
            if outlet + hands > a {
                return None;
            }
            for u in x + outlet..x + outlet + hands {
                g.place_rect(arm, u, y - 1, 1, 1, Some(South), |e| {
                    e.override_stack_size = limit
                })
                .ok()?;
                if u != x + outlet {
                    belt(g, &spec, u, y - 2, West).ok()?;
                }
            }
            run(g, &spec, (x + outlet, 0), y - 2, North).ok()?;
            x + outlet
        };
        pins.push(Pin {
            offset: out,
            branch,
            ..self.product
        });
        field::finish(q, &loads, (0, 0, end, last), sources, pins, p.data, parts)
    }
}
