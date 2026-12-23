//! Two independent feeders flank a pair of intermediate machines.
//! Each intermediate delivers directly to two finishing machines. Its
//! third input and the last two ingredients remain on their original nets.
use super::*;

struct Network<'a> {
    root: [&'a BranchSpec; 2],
    feeds: [usize; 2],
    third: usize,
    middle: &'a BranchSpec,
    finish: &'a BranchSpec,
}

impl<'a> Network<'a> {
    fn parse(middle: &'a BranchSpec, steps: &'a [BranchSpec], p: &Planner<'_, '_>) -> Option<Self> {
        if !project::dry(middle) || middle.item_inputs.len() != 3 {
            return None;
        }
        let (item, rate) = &middle.item_outputs[0];
        if *rate <= p.parts.speed
            || steps
                .iter()
                .any(|b| b.index != middle.index && b.item_outputs.iter().any(|(k, _)| k == item))
        {
            return None;
        }
        let mut sinks = steps
            .iter()
            .filter(|b| b.item_inputs.iter().any(|(k, _)| k == item));
        let finish = sinks.next()?;
        if sinks.next().is_some()
            || !project::dry(finish)
            || finish.index == middle.index
            || finish.item_inputs.len() != 3
            || !finish
                .item_inputs
                .iter()
                .any(|(k, r)| k == item && (rate - r).abs() < EPS)
        {
            return None;
        }
        let mut roots = middle
            .item_inputs
            .iter()
            .enumerate()
            .filter_map(|(i, (k, r))| p.supply(steps, k, *r).map(|q| (i, q)));
        let (i, a) = roots.next()?;
        let (j, b) = roots.next()?;
        if a.index == b.index || a.footprint.0 != b.footprint.0 {
            return None;
        }
        Some(Self {
            root: [a, b],
            feeds: [i, j],
            third: 3 - i - j,
            middle,
            finish,
        })
    }

    fn build(&self, p: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
        let Planner { data, parts, .. } = *p;
        let total = self.middle.item_outputs[0].1;
        let chunks = ((total - EPS) / parts.speed).ceil().max(1.) as usize;
        let mut projected = self.finish.clone();
        projected
            .item_inputs
            .retain(|(k, _)| *k != self.middle.item_outputs[0].0);
        let aux = &self.middle.item_inputs[self.third];
        if projected.item_inputs.iter().any(|(k, _)| *k == aux.0) {
            return None;
        }
        projected.item_inputs.insert(0, aux.clone());
        let supplies = [0, 1].map(|i| (self.root[i], self.middle.item_inputs[self.feeds[i]].1));
        let view = project::contract(steps, &supplies, Some(self.middle.index), projected, chunks)?;
        let mut g = fork::apply(p, &view).or_else(|| p.cut(&view))?;
        let atoms = Slice::extract(&mut g, self.finish)?;
        for divisor in 1..=5 {
            let segments =
                Slice::partition(&atoms, parts.speed / (total * f64::from(divisor)), 32, true)?;
            // A bundle installs four finishers. Don't spend a whole
            // cluster on very small fractions of an overloaded lane.
            if segments.len() / 2 * 3 > self.finish.machine_count {
                return None;
            }
            let mut bundles = vec![];
            let count = segments.len() / 2;
            for i in 0..count {
                let (l, r) = (&segments[i], &segments[segments.len() - 1 - i]);
                let best = [1, 0]
                    .into_iter()
                    .filter_map(|gap| self.unit([l, r], gap, parts, data, &g.nets))
                    .min_by_key(area);
                if let Some(c) = best {
                    bundles.push(c);
                } else {
                    break;
                }
            }
            if bundles.len() == count {
                g.cells.extend(bundles);
                g.reindex(&BTreeSet::new());
                return Some(g);
            }
        }
        None
    }
    fn unit(
        &self,
        edges: [&Slice; 2],
        gap: i32,
        parts: &Parts<'_>,
        data: &Extracted,
        nets: &[Net],
    ) -> Option<Cell> {
        let sum = edges[0].amount + edges[1].amount;
        let supply = |i: usize| {
            scaled_branch(
                self.root[i],
                sum * self.middle.item_inputs[self.feeds[i]].1 / self.root[i].item_outputs[0].1,
                1,
            )
        };
        let row = [supply(0), supply(1)];
        let bridges = edges.map(|edge| scaled_branch(self.middle, edge.amount, 1));
        let sinks = edges.map(|edge| scaled_branch(self.finish, edge.amount, 2));
        let (p, q) = row[0].footprint;
        let v = row[1].footprint.1;
        let (w, h) = self.middle.footprint;
        let (u, f) = self.finish.footprint;
        let x = u + w + 7;
        let r = x + p + 1;
        let full = 2 * x + p;
        let mut a = empty_assembly(&data.plan);
        let spec = parts.options.effective_belt_spec();
        let mut loads = Vec::new();
        let mut sources = vec![];
        let mut faces = vec![];
        let mut bottom = q + gap + v - 1;
        for (i, b) in row.iter().enumerate() {
            let y = if i == 0 { 0 } else { q + gap };
            let face = if i == 0 { North } else { South };
            let d = field::direction(parts, b, &[face])?;
            machine(&mut a, b, parts, x, y, d).ok()?;
            record(&mut a, b, x, y, y + b.footprint.1 - 1);
            loads.push((b, x, y));
            sources.push(b.index);
        }
        for j in 0..2 {
            let b = &bridges[j];
            let d = &sinks[j];
            let mid = &b.item_outputs[0];
            let share = |i: usize| {
                let (key, rate) = &b.item_inputs[self.feeds[i]];
                overlap::hands(parts, key, *rate)
            };
            let (a0, k) = share(0)?;
            let (a1, l) = share(1)?;
            let (cross, n) = overlap::hands(parts, &mid.0, mid.1 / 2.)?;
            if k + l + gap > h || k > q || l > v || 2 * n > h || n > f {
                return None;
            }
            let y = q - k - (h - k - l - gap) / 2;
            let ys = [y + n - f, y + h - n];
            let (item, rate) = &b.item_inputs[self.third];
            let (feed, arms) = towers::arms(parts, false, item, *rate)?;
            if arms > w || ys[0] < 2 || y < 2 {
                return None;
            }
            let belt = r + (w - arms) / 2;
            let outer = r + w + 1;
            let reflect = j == 0;
            let mx = |u: i32, size: i32| if reflect { full - u - size } else { u };
            let mut tray = empty_assembly(&data.plan);
            for (name, x, start, count) in [
                (a0, r - 1, q - k, k),
                (a1, r - 1, q + gap, l),
                (cross, outer - 1, y, n),
                (cross, outer - 1, y + h - n, n),
            ] {
                for ty in start..start + count {
                    tray.grid
                        .place_rect(name, x, ty, 1, 1, Some(West), |_| {})
                        .ok()?;
                }
            }
            for u in belt..belt + arms {
                tray.grid
                    .place_rect(feed, u, y - 1, 1, 1, Some(North), |_| {})
                    .ok()?;
            }
            if arms == 1 {
                run(&mut tray.grid, &spec, (belt, 0), y - 2, South).ok()?;
            } else {
                run(&mut tray.grid, &spec, (belt, 0), y - 3, South).ok()?;
                run(&mut tray.grid, &spec, (belt, y - 2), belt + arms - 1, East).ok()?;
            }
            let mut side = d.clone();
            side.item_inputs.retain(|(key, _)| key != &mid.0);
            let (extra, out) = draw::bridge(&mut tray, parts, d, outer, ys, &side)?;
            if reflect {
                tray.grid.reflect_columns(full - 1);
            }
            a.grid.stamp(&tray.grid, 0, 0).ok()?;
            let left = mx(r, w);
            machine(&mut a, b, parts, left, y, North).ok()?;
            record(&mut a, b, left, y, y + h - 1);
            loads.push((b, left, y));
            sources.push(b.index);
            let right = mx(outer, u);
            for t in ys {
                machine(&mut a, d, parts, right, t, North).ok()?;
                loads.push((d, right, t));
            }
            record(&mut a, d, right, ys[0], ys[1] + f - 1);
            sources.push(d.index);
            bottom = bottom.max(ys[1] + f - 1);
            for &pin in &edges[j].pins {
                let name = &nets[pin.net].item;
                let (id, col) = if pin.out {
                    (3 + 2 * j, out)
                } else if name == item {
                    (2 + 2 * j, belt)
                } else {
                    (
                        3 + 2 * j,
                        extra[side.item_inputs.iter().position(|(k, _)| k == name)?],
                    )
                };
                faces.push(Pin {
                    offset: mx(col, 1),
                    branch: id,
                    ..pin
                });
            }
        }
        field::finish(
            a,
            &loads,
            (0, 0, full - 1, bottom),
            sources,
            faces,
            data,
            parts,
        )
    }
}

pub(super) fn apply(p: &Planner<'_, '_>, steps: &[BranchSpec]) -> Option<Graph> {
    steps
        .iter()
        .filter_map(|b| Network::parse(b, steps, p))
        .take(4)
        .find_map(|c| c.build(p, steps))
}
