//! One fluid-fed producer can reach a pair of machines on either side.
//! Match heavy and light cuts first, leaving their auxiliary inputs
//! and product belts attached to the sockets chosen by the allocator.
use super::*;

struct Star<'a> {
    feed: &'a BranchSpec,
    sink: &'a BranchSpec,
    key: usize,
}
impl<'a> Star<'a> {
    fn parse(sink: &'a BranchSpec, steps: &'a [BranchSpec], p: &Planner<'_, '_>) -> Option<Self> {
        if !project::dry(sink) || !(2..=3).contains(&sink.item_inputs.len()) {
            return None;
        }
        let mut choices = sink
            .item_inputs
            .iter()
            .enumerate()
            .filter_map(|(key, (k, r))| {
                if *r < p.parts.speed {
                    return None;
                }
                p.supply(steps, k, *r).map(|feed| Self { feed, sink, key })
            });
        let solo = choices.next()?;
        choices.next().is_none().then_some(solo)
    }
    fn piece(
        &self,
        data: &Extracted,
        parts: &Parts<'_>,
        sides: &[Slice],
        nets: &[Net],
        arch: bool,
    ) -> Option<Cell> {
        let (w, h) = self.sink.footprint;
        let (p, q) = self.feed.footprint;
        let size = if arch { 5 } else { 3 };
        let x = w + size + 1;
        let width = 2 * x + p;
        let mut a = empty_assembly(&data.plan);
        let sum = sides.iter().map(|s| s.amount).sum::<f64>();
        let root = scaled_branch(
            self.feed,
            sum * self.sink.item_inputs[self.key].1 / self.feed.item_outputs[0].1,
            1,
        );
        let rays = sides
            .iter()
            .map(|s| scaled_branch(self.sink, s.amount, 2))
            .collect::<Vec<_>>();
        let top = if arch {
            2
        } else if self.sink.item_inputs.len() == 3 {
            4
        } else {
            1
        };
        let y = top + h - q / 2;
        if y < 0 {
            return None;
        }
        let d = field::direction(parts, &root, &[North, South])?;
        machine(&mut a, &root, parts, x, y, d).ok()?;
        record(&mut a, &root, x, y, y + q - 1);
        let mut sources = vec![root.index];
        let mut loads = vec![(&root, x, y)];
        let mut pins = vec![];
        let r = x + p + 1;
        for (j, b) in rays.iter().enumerate() {
            let flip = j == 0;
            let mx = |u: i32, z: i32| if flip { width - u - z } else { u };
            let mut tray = empty_assembly(&data.plan);
            let mut side = b.clone();
            let (k, rate) = side.item_inputs.remove(self.key);
            let (name, count) = overlap::hands(parts, &k, rate / 2.)?;
            if count * 2 > q || count > h {
                return None;
            }
            for row in top + h - count..top + h + count {
                tray.grid
                    .place_rect(name, r - 1, row, 1, 1, Some(West), |_| {})
                    .ok()?;
            }
            let ys = [top, top + h];
            let (cols, out) = if arch {
                draw::bridge(&mut tray, parts, b, r, ys, &side)?
            } else {
                draw::side(&mut tray, parts, b, r, &ys, &side).ok()?
            };
            for p in &sides[j].pins {
                let slot = if p.out {
                    out
                } else {
                    cols[side
                        .item_inputs
                        .iter()
                        .position(|(k, _)| k == &nets[p.net].item)?]
                };
                pins.push(Pin {
                    offset: mx(slot, 1),
                    branch: j + 1,
                    ..*p
                });
            }
            if flip {
                tray.grid.reflect_columns(width - 1);
            }
            a.grid.stamp(&tray.grid, 0, 0).ok()?;
            let u = mx(r, w);
            for v in ys {
                machine(&mut a, b, parts, u, v, North).ok()?;
                loads.push((b, u, v));
            }
            record(&mut a, b, u, top, top + 2 * h - 1);
            sources.push(b.index);
        }
        let bounds = (
            0,
            0,
            if sides.len() == 1 {
                x + p - 1
            } else {
                width - 1
            },
            (y + q).max(top + 2 * h) - 1,
        );
        field::finish(a, &loads, bounds, sources, pins, data, parts)
    }

    fn build(&self, p: &Planner<'_, '_>, steps: &[BranchSpec], with_relay: bool) -> Option<Graph> {
        let Planner { data, parts, .. } = *p;
        let mut projected = self.sink.clone();
        let (_, demand) = projected.item_inputs.remove(self.key);
        // Match the half-belt scale of a high-rate cascade. Otherwise use
        // the ordinary partition so slow arms can share small output cuts.
        let cuts = if with_relay {
            2 * ((demand - EPS) / parts.speed).ceil().clamp(1., 17.) as usize
        } else {
            1
        };
        let view = project::contract(steps, &[(self.feed, demand)], None, projected, cuts)?;
        let mut g = if with_relay {
            relay::apply(p, &view)?
        } else {
            fork::apply(p, &view).or_else(|| p.cut(&view))?
        };
        let atoms = Slice::extract(&mut g, self.sink)?;
        for wanted in [4., 3., 2.5, 2., 1.75, 1.5] {
            let mut sides = Slice::partition(&atoms, wanted / self.sink.exact_machines, 24, false)?;
            let mut units = vec![];
            let goal = sides.len().div_ceil(2);
            while let Some(first) = sides.pop() {
                let mut rows = vec![first];
                if !sides.is_empty() {
                    rows.push(sides.remove(0));
                }
                let Some(cell) = [true, false]
                    .into_iter()
                    .filter_map(|arch| self.piece(data, parts, &rows, &g.nets, arch))
                    .min_by_key(area)
                else {
                    break;
                };
                units.push(cell);
            }
            if units.len() == goal {
                g.cells.extend(units);
                g.reindex(&BTreeSet::new());
                return Some(g);
            }
        }
        None
    }
}
pub(super) fn apply(p: &Planner<'_, '_>, steps: &[BranchSpec], with_relay: bool) -> Option<Graph> {
    let mut choices = steps
        .iter()
        .filter_map(|b| Star::parse(b, steps, p))
        .collect::<Vec<_>>();
    choices.sort_by(|u, v| {
        v.sink.item_inputs[v.key]
            .1
            .total_cmp(&u.sink.item_inputs[u.key].1)
    });
    choices
        .into_iter()
        .take(4)
        .find_map(|c| c.build(p, steps, with_relay))
}
