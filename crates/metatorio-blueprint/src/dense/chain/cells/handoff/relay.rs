//! Two independent feeders serve the same intermediate machine from
//! one side. It delivers directly to one or two receivers on the other.
//! All remaining ingredients stay on their original nets.
use super::*;

mod staggered;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Single,
    Staggered,
}

#[derive(Clone, Copy)]
enum Bank {
    Single {
        gap: i32,
    },
    Shared {
        inlet: staggered::Inlet,
        single: bool,
        flush: bool,
    },
}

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

    fn build(&self, p: &Planner<'_, '_>, steps: &[BranchSpec], form: Form) -> Option<Graph> {
        let Planner { data, parts, .. } = *p;
        let total = self.middle.item_outputs[0].1;
        let chunks = ((total - EPS) / parts.speed).ceil().max(1.) as usize;
        if chunks > 32 {
            return None;
        }
        let chunks = if form == Form::Staggered {
            self.shared_cuts(chunks, parts)?
        } else {
            chunks
        };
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
        if form == Form::Staggered {
            let segments = Slice::partition(&atoms, 0.5 / chunks as f64, 32, true)?;
            let groups = self.staggered(&segments, parts, data, &g.nets)?;
            g.cells.extend(groups);
            g.reindex(&BTreeSet::new());
            return Some(g);
        }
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
                    .filter_map(|gap| self.unit([l, r], Bank::Single { gap }, parts, data, &g.nets))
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
    fn unit<const N: usize>(
        &self,
        edges: [&Slice; N],
        bank: Bank,
        parts: &Parts<'_>,
        data: &Extracted,
        nets: &[Net],
    ) -> Option<Cell> {
        let supply = |i: usize, amount: f64| {
            scaled_branch(
                self.root[i],
                amount * self.middle.item_inputs[self.feeds[i]].1 / self.root[i].item_outputs[0].1,
                1,
            )
        };
        let flush = matches!(bank, Bank::Shared { flush: true, .. });
        let (gap, rows) = match (bank, edges.as_slice()) {
            (Bank::Single { gap }, [a, b]) => {
                let total = a.amount + b.amount;
                (gap, vec![supply(0, total), supply(1, total)])
            }
            (Bank::Shared { .. }, [a, b, c, d]) => {
                let top = a.amount + b.amount;
                let bottom = c.amount + d.amount;
                // A side-facing pipe allows both gaps to disappear.
                // Otherwise the centre needs an access tile.
                (
                    i32::from(!flush),
                    vec![supply(0, top), supply(1, top + bottom), supply(0, bottom)],
                )
            }
            _ => return None,
        };
        let bridges = edges.map(|edge| scaled_branch(self.middle, edge.amount, 1));
        let single = matches!(bank, Bank::Shared { single: true, .. });
        let receivers = if single { 1 } else { 2 };
        let sinks = edges.map(|edge| scaled_branch(self.finish, edge.amount, receivers));
        let (p, q) = rows[0].footprint;
        let v = rows[1].footprint.1;
        let (w, h) = self.middle.footprint;
        let (u, f) = self.finish.footprint;
        let x = u + w + if flush { 4 } else { 7 };
        let r = x + p + 1;
        let full = 2 * x + p;
        let mut a = empty_assembly(&data.plan);
        let spec = parts.options.effective_belt_spec();
        let mut loads = Vec::new();
        let mut sources = vec![];
        let mut faces = vec![];
        let mut bottom = -1;
        for (i, b) in rows.iter().enumerate() {
            let y = if i == 0 { 0 } else { bottom + 1 + gap };
            bottom = y + b.footprint.1 - 1;
            let face = if i + 1 == rows.len() { South } else { North };
            let d = if flush && i == 1 {
                field::direction(parts, b, &[West])
                    .or_else(|| field::direction(parts, b, &[East]))?
            } else {
                field::direction(parts, b, &[face])?
            };
            machine(&mut a, b, parts, x, y, d).ok()?;
            record(&mut a, b, x, y, y + b.footprint.1 - 1);
            loads.push((b, x, y));
            sources.push(b.index);
        }
        for j in 0..N {
            let lower = j >= 2;
            let first = sources.len();
            let b = &bridges[j];
            let d = &sinks[j];
            let mid = &b.item_outputs[0];
            let share = |i: usize| {
                let (key, rate) = &b.item_inputs[self.feeds[i]];
                overlap::hands(parts, key, *rate)
            };
            let (a0, k) = share(0)?;
            let (a1, l) = share(1)?;
            let (cross, n) = overlap::hands(parts, &mid.0, mid.1 / receivers as f64)?;
            if k > q || l > v || k > h - gap - l || n > h / receivers as i32 || n > f {
                return None;
            }
            // Round towards the outside on the compact face. Both
            // groups of arms must still meet the same intermediate.
            let y = q - k - (h - k - l - gap + i32::from(flush)) / 2;
            let ys = match bank {
                Bank::Single { .. } => [y + n - f, y + h - n],
                Bank::Shared { single: true, .. } => [y, y],
                Bank::Shared { .. } if h - n <= f => [y + n - f, y + n],
                Bank::Shared { .. } => return None,
            };
            let (item, rate) = &b.item_inputs[self.third];
            let (feed, arms) = towers::arms(parts, false, item, *rate)?;
            if arms > w || ys[0] < 2 || y < 2 {
                return None;
            }
            let pickup = r + (w - arms) / 2;
            let outer = r + w + 1;
            let reflect = j % 2 == 0;
            let mx = |u: i32, size: i32| if reflect { full - u - size } else { u };
            let mut tray = empty_assembly(&data.plan);
            for (name, x, start, count) in [
                (a0, r - 1, q - k, k),
                (a1, r - 1, q + gap, l),
                (cross, outer - 1, y, n),
                (cross, outer - 1, y + h - n, if single { 0 } else { n }),
            ] {
                for ty in start..start + count {
                    tray.grid
                        .place_rect(name, x, ty, 1, 1, Some(West), |_| {})
                        .ok()?;
                }
            }
            for u in pickup..pickup + arms {
                tray.grid
                    .place_rect(feed, u, y - 1, 1, 1, Some(North), |_| {})
                    .ok()?;
            }
            let mut side = d.clone();
            side.item_inputs.retain(|(key, _)| key != &mid.0);
            let (inlet, extra, out) = match bank {
                Bank::Single { .. } => {
                    if arms == 1 {
                        run(&mut tray.grid, &spec, (pickup, 0), y - 2, South).ok()?;
                    } else {
                        run(&mut tray.grid, &spec, (pickup, 0), y - 3, South).ok()?;
                        run(
                            &mut tray.grid,
                            &spec,
                            (pickup, y - 2),
                            pickup + arms - 1,
                            East,
                        )
                        .ok()?;
                    }
                    let (extra, out) = draw::bridge(&mut tray, parts, d, outer, ys, &side)?;
                    (pickup, extra, out)
                }
                Bank::Shared { inlet, .. } => {
                    let face = draw::bridge_hands(&mut tray.grid, parts, d, outer, ys, &side)?;
                    if lower {
                        // All of its belts are already on the upper
                        // tray. Mirror only the arms and machines.
                        tray.grid.reflect_rows(bottom);
                        (0, vec![], 0)
                    } else {
                        let pins = staggered::service(
                            &mut tray.grid,
                            &spec,
                            face,
                            bottom,
                            (pickup, arms, y),
                            inlet,
                            flush,
                        )?;
                        (pins.feed, pins.ingredients, pins.out)
                    }
                }
            };
            if reflect {
                tray.grid.reflect_columns(full - 1);
            }
            a.grid.stamp(&tray.grid, 0, 0).ok()?;
            let (y, ys) = if lower {
                (
                    bottom + 1 - y - h,
                    [bottom + 1 - ys[1] - f, bottom + 1 - ys[0] - f],
                )
            } else {
                (y, ys)
            };
            let left = mx(r, w);
            machine(&mut a, b, parts, left, y, North).ok()?;
            record(&mut a, b, left, y, y + h - 1);
            loads.push((b, left, y));
            sources.push(b.index);
            let right = mx(outer, u);
            for &t in &ys[..receivers] {
                machine(&mut a, d, parts, right, t, North).ok()?;
                loads.push((d, right, t));
            }
            record(&mut a, d, right, ys[0], ys[1] + f - 1);
            sources.push(d.index);
            if lower {
                continue;
            }
            if let Bank::Single { .. } = bank {
                bottom = bottom.max(ys[1] + f - 1);
            }
            for &pin in &edges[j].pins {
                let name = &nets[pin.net].item;
                let (id, col) = if pin.out {
                    (first + 1, out)
                } else if name == item {
                    (first, inlet)
                } else {
                    (
                        first + 1,
                        extra[side.item_inputs.iter().position(|(k, _)| k == name)?],
                    )
                };
                // Matching proves the other side has the same
                // channel and demand. Use a single physical socket.
                let rate = if let Bank::Shared { .. } = bank {
                    pin.rate
                        + edges[j + 2]
                            .pins
                            .iter()
                            .find(|p| p.net == pin.net && p.out == pin.out)?
                            .rate
                } else {
                    pin.rate
                };
                faces.push(Pin {
                    offset: mx(col, 1),
                    branch: id,
                    rate,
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

pub(super) fn apply(p: &Planner<'_, '_>, steps: &[BranchSpec], form: Form) -> Option<Graph> {
    steps
        .iter()
        .filter_map(|b| Network::parse(b, steps, p))
        .take(4)
        .find_map(|c| c.build(p, steps, form))
}
