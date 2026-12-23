//! One fluid-fed producer can reach a pair of machines on either side.
//! Preserve each receiver's auxiliary inputs and product sockets. Compare
//! a heavy/light pair with a pair that fits the same service geometry.
use super::*;

mod allocation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pairing {
    Opposite,
    Similar,
    Redistribute,
}
impl Pairing {
    fn copies(self, demand: f64, speed: f64) -> usize {
        // Only partition the virtual row. Its primary ingredient travels
        // by hand. The remaining belts are still cut by the real allocator.
        let n = ((demand - EPS) / speed).ceil().clamp(1., 33.) as usize;
        match self {
            Self::Opposite => 2 * n,
            Self::Similar | Self::Redistribute => n,
        }
    }

    fn next(self, sides: &mut Vec<Slice>) -> Option<Vec<Slice>> {
        let mut pair = vec![sides.pop()?];
        // A short receiver can share a wide set of beacons with
        // another short one. Mixing it with a tall neighbour can
        // reserve the full height on both sides of the supplier.
        if !sides.is_empty() {
            let i = match self {
                Self::Opposite => 0,
                Self::Similar | Self::Redistribute => sides.len() - 1,
            };
            pair.push(sides.remove(i));
        }
        Some(pair)
    }
}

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
        // Keep the larger cut on two receivers. A lighter cut can
        // use one centered receiver if both faces admit its full rate.
        single: Option<i32>,
    ) -> Option<Cell> {
        let (w, h) = self.sink.footprint;
        let (p, q) = self.feed.footprint;
        let size = if arch { 5 } else { 3 };
        let x = w + size + 1;
        // The reflection axis stays anchored to the two-machine arm.
        // The other side needs only the width of its own belt service.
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
            .enumerate()
            .map(|(i, s)| {
                let count = if i == 1 && single.is_some() { 1 } else { 2 };
                scaled_branch(self.sink, s.amount, count)
            })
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
        let mut end = (y + q).max(top + 2 * h) - 1;
        for (j, b) in rays.iter().enumerate() {
            let flip = j == 0;
            let mx = |u: i32, z: i32| if flip { width - u - z } else { u };
            let mut tray = empty_assembly(&data.plan);
            let mut side = b.clone();
            let (k, rate) = side.item_inputs.remove(self.key);
            let (name, count) = overlap::hands(parts, &k, rate / b.machine_count as f64)?;
            let need = count * b.machine_count as i32;
            if need > q || count > h {
                return None;
            }
            let mut ys = vec![top, top + h];
            let mut start = top + h - count;
            if b.machine_count == 1 {
                let entry = if side.item_inputs.len() == 2 { 4 } else { 1 };
                let v = (y + (q - h) / 2 + single?).max(entry);
                ys = vec![v];
                start = y.max(v);
                if start + need > (y + q).min(v + h) {
                    return None;
                }
                end = end.max(v + h - 1);
            }
            for row in start..start + need {
                tray.grid
                    .place_rect(name, r - 1, row, 1, 1, Some(West), |_| {})
                    .ok()?;
            }
            let (cols, out) = if arch && ys.len() == 2 {
                draw::bridge(&mut tray, parts, b, r, [ys[0], ys[1]], &side)?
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
            for &v in &ys {
                machine(&mut a, b, parts, u, v, North).ok()?;
                loads.push((b, u, v));
            }
            record(&mut a, b, u, ys[0], *ys.last()? + h - 1);
            sources.push(b.index);
        }
        let right = if sides.len() == 1 {
            x + p - 1
        } else if single.is_some() {
            r + w + 2
        } else {
            width - 1
        };
        let bounds = (0, 0, right, end);
        field::finish(a, &loads, bounds, sources, pins, data, parts)
    }

    fn build(
        &self,
        p: &Planner<'_, '_>,
        steps: &[BranchSpec],
        form: Option<relay::Form>,
        pairing: Pairing,
    ) -> Option<Graph> {
        let Planner { data, parts, .. } = *p;
        let mut projected = self.sink.clone();
        let (_, demand) = projected.item_inputs.remove(self.key);
        let cuts = form.map_or(1, |_| pairing.copies(demand, parts.speed));
        let view = project::contract(steps, &[(self.feed, demand)], None, projected, cuts)?;
        let mut g = if let Some(form) = form {
            relay::apply(p, &view, form)?
        } else {
            fork::apply(p, &view).or_else(|| p.cut(&view))?
        };
        let atoms = Slice::extract(&mut g, self.sink)?;
        let build = |mut sides: Vec<Slice>| {
            let mut units = vec![];
            while let Some(rows) = pairing.next(&mut sides) {
                let choices = [true, false].map(|arch| (arch, None)).into_iter();
                let centered = [true, false]
                    .into_iter()
                    .flat_map(|arch| [0, -1, 1].map(|shift| (arch, Some(shift))));
                let cell = choices
                    .chain(centered.filter(|_| rows.len() == 2))
                    .filter_map(|(arch, single)| {
                        self.piece(data, parts, &rows, &g.nets, arch, single)
                    })
                    .min_by_key(area)?;
                units.push(cell);
            }
            Some(units)
        };
        let exact = self.sink.exact_machines;
        let units = match pairing {
            Pairing::Redistribute => allocation::Cuts::new(&atoms)?
                .candidates(exact)
                .into_iter()
                .filter(|s| {
                    s.iter()
                        .flat_map(|s| &s.pins)
                        .all(|p| p.rate <= parts.speed * 0.5 + EPS)
                })
                .filter_map(build)
                .min_by_key(|units| units.iter().map(area).sum::<i32>())?,
            _ => [4., 3., 2.5, 2., 1.75, 1.5]
                .into_iter()
                .find_map(|wanted| build(Slice::partition(&atoms, wanted / exact, 24, false)?))?,
        };
        g.cells.extend(units);
        g.reindex(&BTreeSet::new());
        Some(g)
    }
}
pub(super) fn apply(
    p: &Planner<'_, '_>,
    steps: &[BranchSpec],
    form: Option<relay::Form>,
    pairing: Pairing,
) -> Option<Graph> {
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
        .find_map(|c| c.build(p, steps, form, pairing))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_preserves_the_odd_tail_and_all_allocated_sockets() {
        let parts = [1., 2., 3., 4., 5.].map(|amount| Slice {
            amount: amount / 15.,
            pins: vec![Pin {
                net: amount as usize,
                offset: 1,
                branch: 0,
                face: North,
                out: true,
                rate: amount,
            }],
        });
        for (pairing, expected) in [
            (Pairing::Opposite, [5, 1, 4, 2, 3]),
            (Pairing::Similar, [5, 4, 3, 2, 1]),
            (Pairing::Redistribute, [5, 4, 3, 2, 1]),
        ] {
            let mut sides = parts.to_vec();
            let mut seen = vec![];
            while let Some(pair) = pairing.next(&mut sides) {
                for s in pair {
                    let pin = s.pins[0];
                    assert_eq!(pin.net as f64, pin.rate);
                    assert!((s.amount * 15. - pin.rate).abs() < EPS);
                    seen.push(pin.net);
                }
            }
            assert_eq!(seen, expected);
        }
        assert_eq!(Pairing::Opposite.copies(30., 15.), 4);
        assert_eq!(Pairing::Similar.copies(30., 15.), 2);
        assert_eq!(Pairing::Similar.copies(30.01, 15.), 3);
    }
}
