//! One or two independent two-ingredient feeds can meet at their
//! common inlet. Merge the outer drops at the far end and reserve a
//! separate outlet for any downstream operation fed by direct insertion.
use super::*;
use demand::Node;
use handoff::Pair;

struct Product<'a> {
    node: &'a Node,
    share: f64,
    count: usize,
    input: &'a str,
    output: &'a str,
}

impl<'a> Product<'a> {
    fn new(node: &'a Node, share: f64, parts: &Parts<'a>) -> Option<Self> {
        let n = count(node, share);
        let input = pickup(node, share / n as f64, parts)?;
        let (item, amount) = &node.outputs[0];
        let (output, 1) = parts.hands(1, true, item, amount * share / n as f64)? else {
            return None;
        };
        Some(Self {
            node,
            share,
            count: n,
            input,
            output,
        })
    }

    fn width(&self) -> i32 {
        self.node.footprint.0 * self.count.div_ceil(2) as i32 + 1
    }

    fn place(
        &self,
        a: &mut Assembly,
        spec: &crate::BeltSpec,
        (x, y): (i32, i32),
        east: bool,
        phase: i32,
    ) -> Result<(), String> {
        let (w, h) = self.node.footprint;
        let end = self.width() - 1;
        let at = |offset| if east { x + offset } else { x - offset };
        let forward = if east { East } else { West };
        let m = self.count.div_ceil(2);
        for (dir, n) in [(-1, m), (1, self.count - m)] {
            if n == 0 {
                continue;
            }
            let mut row = pack::Row {
                node: self.node,
                share: self.share * n as f64 / self.count as f64,
                x: (0..n)
                    .map(|i| at(w * i as i32).min(at(w * i as i32 + w - 1)))
                    .collect(),
                y: if dir < 0 { y - h - 1 } else { y + 2 },
            };
            if !east {
                row.x.reverse();
            }
            a.group(&row, 0, None, false)?;
            for i in 0..n as i32 {
                let dx = i * w;
                let arm = if phase == 0 { 0 } else { i32::from(i % 3 != 2) };
                // End the feed one tile before the collector crossing.
                let pickup = if dx + w == end { 0 } else { arm };
                for (name, offset, level) in [(self.input, pickup, 1), (self.output, arm, h + 2)] {
                    a.grid
                        .place_rect(
                            name,
                            at(dx + offset),
                            y + dir * level,
                            1,
                            1,
                            Some(if dir < 0 { South } else { North }),
                            |_| {},
                        )
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        let mut belt = |dx, level, dir| {
            a.grid
                .place_belt_spec(spec, at(dx), y + level, dir)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        let d = h + 3;
        for dx in 0..end - 1 {
            belt(dx, 0, forward)?;
        }
        // Feed the bottom row into the side of the descending belt.
        // Mirroring the entire bank swaps lanes but keeps them distinct.
        for dx in 0..end {
            belt(dx, -d, forward)?;
            belt(dx, d, forward)?;
        }
        for dy in -d..=d {
            belt(end, dy, South)?;
        }
        let (item, rate) = &self.node.outputs[0];
        a.connector(item, rate * self.share, true, (at(end), y + d), South);
        Ok(())
    }
}

struct Feeds<'a> {
    left: Option<Product<'a>>,
    direct: Option<Pair<'a>>,
    right: Option<Product<'a>>,
    common: &'a str,
    level: i32,
    bottom: i32,
}

impl<'a> Feeds<'a> {
    fn find(d: &'a Demand, parts: &Parts<'a>) -> Option<Self> {
        let half = parts.speed / 2.;
        if !(2..=3).contains(&d.nodes.len())
            || !(2..=3).contains(&d.inputs.len())
            || d.inputs.iter().chain(&d.outputs).any(|p| p.1 > half + EPS)
            || d.nodes.iter().any(|n| {
                n.outputs.len() != 1
                    || n.footprint.0 < 2
                    || n.footprint.1 < 2
                    || !(1..=512).contains(&n.machine_count)
            })
        {
            return None;
        }
        let external = |k: &str| d.inputs.iter().any(|p| p.0 == k);
        let (mut roots, tails): (Vec<_>, Vec<_>) = d
            .nodes
            .iter()
            .partition(|n| n.inputs.iter().all(|p| external(&p.0)));
        if roots.len() + 1 != d.inputs.len()
            || roots.iter().any(|n| n.inputs.len() != 2)
            || tails.len() > 1
        {
            return None;
        }
        // Point the branch with the handoff east. The opposite branch
        // can use the same raw material without taking its own inlet.
        let direct = if let Some(tail) = tails.first() {
            let j = roots
                .iter()
                .position(|p| tail.inputs.iter().any(|v| v.0 == p.outputs[0].0))?;
            roots.swap(0, j);
            let pair = Pair::new(roots[0], tail, parts)?;
            if parts.options.effective_belt_spec().max_underground_gap < 2 {
                return None;
            }
            Some(pair)
        } else {
            None
        };
        let common = d
            .inputs
            .iter()
            .find(|p| roots.iter().all(|n| n.inputs.iter().any(|v| v.0 == p.0)))?
            .0
            .as_str();
        let left = match roots.get(1) {
            Some(n) => Some(Product::new(n, 1., parts)?),
            None => None,
        };
        let share = 1. - direct.as_ref().map_or(0., |p| p.share);
        let right = if share > EPS {
            Some(Product::new(roots[0], share, parts)?)
        } else {
            None
        };
        // The downstream machine can be taller than either primary
        // producer. Only its side of the belt needs the extra clearance.
        let level = roots.iter().map(|n| n.footprint.1).max()? + 3;
        let bottom = level + d.nodes.iter().map(|n| n.footprint.1).max()? + 3;
        Some(Self {
            left,
            direct,
            right,
            common,
            level,
            bottom,
        })
    }

    fn build(
        &self,
        name: &str,
        d: &Demand,
        parts: &Parts<'_>,
        phase: i32,
    ) -> Result<Candidate, String> {
        let mut a = Assembly::new(name, d);
        let spec = parts.options.effective_belt_spec();
        let y = self.level;
        let mut x = 0;
        if let Some(p) = &self.left {
            x = p.width();
            p.place(&mut a, &spec, (x - 1, y), false, phase)?;
            a.grid
                .place_rect(&spec.splitter_name, x, y - 2, 2, 1, Some(South), |_| {})
                .map_err(|e| e.to_string())?;
            a.grid
                .place_belt_spec(&spec, x + 1, y - 1, South)
                .map_err(|e| e.to_string())?;
        }
        let mut belt = |x, y, dir| {
            a.grid
                .place_belt_spec(&spec, x, y, dir)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        for t in 0..y {
            if self.left.is_none() || t != y - 2 {
                belt(x, t, South)?;
            }
        }
        let last = x + i32::from(self.left.is_some());
        for col in x..=last {
            for t in y + 1..=self.bottom {
                belt(col, t, North)?;
            }
            belt(col, y, if col < last { West } else { East })?;
        }
        for (item, rate) in &d.inputs {
            if item == self.common {
                a.connector(item, *rate, false, (x, 0), South);
            } else {
                let west = self
                    .left
                    .as_ref()
                    .is_some_and(|p| p.node.inputs.iter().any(|k| &k.0 == item));
                a.connector(
                    item,
                    *rate,
                    false,
                    (if west { x } else { last }, self.bottom),
                    North,
                );
            }
        }
        x = last + 1;
        if let Some(pair) = &self.direct {
            let through = self.right.is_some();
            pair.place(
                &mut a,
                &spec,
                handoff::Strip {
                    start: (x, y),
                    count: pair.pairs,
                    upper: true,
                    through,
                },
                phase,
            )?;
            let end = x + pair.span(through);
            let level = y + pair.sink.footprint.1 + 3;
            for t in x + 1..end {
                a.grid
                    .place_belt_spec(&spec, t, level, West)
                    .map_err(|e| e.to_string())?;
            }
            a.grid
                .place_belt_spec(&spec, x, level, South)
                .map_err(|e| e.to_string())?;
            let (item, rate) = &pair.sink.outputs[0];
            a.connector(item, *rate, true, (x, level), South);
            x = end;
        }
        if let Some(p) = &self.right {
            p.place(&mut a, &spec, (x, y), true, phase)?;
            x += p.width();
        }
        a.finish(d, parts, x, self.bottom + 1)
    }
}

pub(super) fn search(
    name: &str,
    d: &Demand,
    parts: &Parts<'_>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    if let Some(feeds) = Feeds::find(d, parts) {
        for phase in 0..2 {
            consider(feeds.build(name, d, parts, phase));
        }
    }
}
