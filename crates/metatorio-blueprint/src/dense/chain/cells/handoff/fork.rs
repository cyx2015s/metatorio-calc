//! Contract two independent fluid-fed item supplies before the belt cuts.
//! Each output lane gets its original share of both inputs. Redirecting
//! the other customers would change their delivery, so keep them on a
//! smaller residual bank with the same physical loadout.
use super::*;

mod corner;

struct Fork<'a> {
    supplies: [&'a BranchSpec; 2],
    sink: &'a BranchSpec,
}

impl<'a> Fork<'a> {
    fn try_new(sink: &'a BranchSpec, steps: &'a [BranchSpec], p: &Planner<'_, '_>) -> Option<Self> {
        let [(a, rate), (b, load)] = sink.item_inputs.as_slice() else {
            return None;
        };
        if !project::dry(sink) || a == b || sink.item_outputs[0].1 < p.parts.speed * 0.4 {
            return None;
        }
        let u = p.supply(steps, a, *rate)?;
        let v = p.supply(steps, b, *load)?;
        if u.index == v.index {
            return None;
        }
        Some(Self {
            supplies: [u, v],
            sink,
        })
    }
    fn feeds(&self, pins: &[Pin]) -> [BranchSpec; 2] {
        let b = self.sink;
        let share = pins.iter().map(|p| p.rate).sum::<f64>() / b.item_outputs[0].1;
        [0, 1].map(|i| {
            let source = self.supplies[i];
            scaled_branch(
                source,
                share * b.item_inputs[i].1 / source.item_outputs[0].1,
                1,
            )
        })
    }

    fn cluster(&self, parts: &Parts<'_>, data: &Extracted, pins: &[Pin], gap: i32) -> Option<Cell> {
        if self.supplies[0].footprint.0 != self.supplies[1].footprint.0 {
            return None;
        }
        let mut a = empty_assembly(&data.plan);
        let b = self.sink;
        let (w, h) = b.footprint;
        let total = b.item_outputs[0].1;
        let rows = self.feeds(pins);
        let mut sources = Vec::new();
        let mut loads = Vec::new();
        let x = w + 3;
        let y = rows[0].footprint.1;
        let right = x + rows[0].footprint.0 + 1;
        let bottom = y + gap + rows[1].footprint.1;
        let mut faces = Vec::new();
        let mut placement = Vec::new();
        let spec = parts.options.effective_belt_spec();
        for (i, row) in rows.iter().enumerate() {
            let top = if i == 0 { 0 } else { y + gap };
            let v = row.footprint.1;
            let face = if i == 0 { North } else { South };
            let d = field::direction(parts, row, &[face])?;
            machine(&mut a, row, parts, x, top, d).ok()?;
            record(&mut a, row, x, top, top + v - 1);
            loads.push((row, x, top));
            sources.push(row.index);
        }
        let mut outputs = Vec::new();
        let len = pins.len().min(2);
        let wtot = if len == 1 { right - 1 } else { right + w + 2 };
        for (idx, p) in pins.iter().take(len).enumerate() {
            let more = pins
                .get(pins.len() - 1 - idx)
                .filter(|_| idx < pins.len() - len);
            let sink = scaled_branch(b, (p.rate + more.map_or(0., |a| a.rate)) / total, 1);
            let item = &sink.item_outputs[0].0;
            let load = p.rate;
            let (unload, drops) = towers::arms(parts, true, item, load)?;
            let hand = parts.hand_limit(unload, true, drops, load);
            let (u, col, drop, link, direction) = if idx == 0 {
                (2, 0, 1, x - 1, East)
            } else {
                (right, wtot - 1, wtot - 2, right - 1, West)
            };
            let (id1, k) = overlap::hands(parts, &sink.item_inputs[0].0, sink.item_inputs[0].1)?;
            let (id2, l) = overlap::hands(parts, &sink.item_inputs[1].0, sink.item_inputs[1].1)?;
            if k + l + gap > h || k > y || l > bottom - y - gap || drops > h {
                return None;
            }
            let top = (y - k - (h - k - l - gap) / 2).max(0).min(bottom - h);
            if top < 0 || top > y - k || top + h < y + gap + l {
                return None;
            }
            for (name, start, len) in [(id1, y - k, k), (id2, y + gap, l)] {
                for v in start..start + len {
                    a.grid
                        .place_rect(name, link, v, 1, 1, Some(direction), |_| {})
                        .ok()?;
                }
            }
            machine(&mut a, &sink, parts, u, top, North).ok()?;
            record(&mut a, &sink, u, top, top + h - 1);
            for v in top..top + drops {
                a.grid
                    .place_rect(unload, drop, v, 1, 1, Some(direction), |e| {
                        e.override_stack_size = hand
                    })
                    .ok()?;
            }
            if let Some(more) = more {
                let (name, cnt) = towers::arms(parts, true, item, more.rate)?;
                let limit = parts.hand_limit(name, true, cnt, more.rate);
                if top < 2 || cnt > w {
                    return None;
                }
                let edge = u + (w - cnt) / 2;
                for x in edge..edge + cnt {
                    a.grid
                        .place_rect(name, x, top - 1, 1, 1, Some(South), |e| {
                            e.override_stack_size = limit
                        })
                        .ok()?;
                }
                let slot = edge + cnt - 1;
                run(&mut a.grid, &spec, (slot, 0), top - 2, North).ok()?;
                if cnt > 1 {
                    run(&mut a.grid, &spec, (edge, top - 2), slot - 1, East).ok()?;
                }
                faces.push(Pin {
                    branch: 2 + idx,
                    face: North,
                    offset: slot,
                    ..*more
                });
            }
            run(&mut a.grid, &spec, (col, 0), top + drops - 1, North).ok()?;
            faces.push(Pin {
                branch: 2 + idx,
                face: North,
                offset: col,
                ..*p
            });
            sources.push(sink.index);
            outputs.push(sink);
            placement.push((u, top));
        }
        for (b, (u, v)) in outputs.iter().zip(placement) {
            loads.push((b, u, v));
        }
        field::finish(
            a,
            &loads,
            (0, 0, wtot - 1, bottom - 1),
            sources,
            faces,
            data,
            parts,
        )
    }

    fn build(&self, planner: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
        let Planner { data, parts, .. } = *planner;
        let mut projected = self.sink.clone();
        projected.item_inputs.clear();
        let supplies = [0, 1].map(|i| (self.supplies[i], self.sink.item_inputs[i].1));
        let view = project::contract(steps, &supplies, None, projected, 1)?;
        let mut g = planner.cut(&view)?;
        let mut pins = Vec::new();
        g.cells.retain(|c| {
            if c.sources == [self.sink.index] {
                pins.extend_from_slice(&c.pins);
                false
            } else {
                true
            }
        });
        if pins.is_empty() || pins.iter().any(|p| !p.out) {
            return None;
        }
        let mut bundles = vec![];
        pins.sort_by(|a, b| a.rate.total_cmp(&b.rate));
        let count = pins.len();
        if !(4..=48).contains(&count) {
            return None;
        }
        // A branch too fast for a single physical contact may be cut
        // again, but the extra arms and copies have a finite budget.
        let mut tries = self.sink.machine_count.max(count * 2).min(96) + 2 - count;
        let mut rest = pins;
        while let Some(l) = rest.pop() {
            let make = |ps: &[Pin]| {
                [0, 1]
                    .into_iter()
                    .filter_map(|gap| self.cluster(parts, data, ps, gap))
                    .min_by_key(area)
                    .or_else(|| self.corner(parts, data, ps))
            };
            if rest.len() >= 3
                && let Some(b) = make(&[l, rest[rest.len() - 1], rest[1], rest[0]])
            {
                bundles.push(b);
                rest.pop();
                rest.drain(0..2);
            } else if rest.len() >= 2
                && let Some(b) = make(&[l, rest[rest.len() - 1], rest[0]])
            {
                bundles.push(b);
                rest.pop();
                rest.remove(0);
            } else if let Some(v) = rest
                .iter()
                .enumerate()
                .find_map(|(i, r)| make(&[l, *r]).map(|c| (i, c)))
            {
                bundles.push(v.1);
                rest.remove(v.0);
            } else if let Some(c) = make(&[l]) {
                bundles.push(c);
            } else if tries > 0 {
                let u = Pin {
                    rate: l.rate * 0.5,
                    ..l
                };
                rest.extend([u, u]);
                tries -= 1;
            } else {
                return None;
            }
        }
        if bundles.is_empty() || bundles.len() > count + 1 {
            return None;
        }
        g.cells.extend(bundles);
        g.reindex(&BTreeSet::new());
        Some(g)
    }
}
pub(super) fn apply(p: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
    let mut options = steps
        .iter()
        .filter_map(|b| Fork::try_new(b, steps, p))
        .collect::<Vec<_>>();
    options.sort_by(|a, b| {
        let traffic = |f: &Fork| f.sink.item_inputs.iter().map(|(_, r)| r).sum::<f64>();
        traffic(b).total_cmp(&traffic(a))
    });
    options.into_iter().take(4).find_map(|f| f.build(p, steps))
}
