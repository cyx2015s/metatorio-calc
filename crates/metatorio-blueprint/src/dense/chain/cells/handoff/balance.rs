//! Independent conservation checks at the three cuts we can change:
//! each LP row, the boundary of each cell, and each external belt.
//! Do not let an omitted intermediate cancel against another row.
use super::*;

#[derive(Default)]
struct Balance {
    supplied: f64,
    consumed: f64,
}

impl Balance {
    fn add(&mut self, out: bool, rate: f64) {
        if out {
            self.supplied += rate;
        } else {
            self.consumed += rate;
        }
    }
    fn matches(&self) -> bool {
        (self.supplied - self.consumed).abs() <= EPS * self.supplied.max(self.consumed).max(1.)
    }
}

fn gross<'a>(
    b: &'a BranchSpec,
    source: usize,
    planned: bool,
    totals: &mut BTreeMap<(usize, usize, &'a str), Balance>,
) {
    for (i, v) in [
        &b.item_inputs,
        &b.item_outputs,
        &b.fluid_inputs,
        &b.fluid_outputs,
    ]
    .into_iter()
    .enumerate()
    {
        for (item, rate) in v {
            totals
                .entry((source, i, item))
                .or_default()
                .add(planned, *rate);
        }
    }
}

pub(super) fn conserved(g: &Graph, steps: &[BranchSpec], speed: f64) -> bool {
    let mut totals = BTreeMap::new();
    for b in steps {
        gross(b, b.index, true, &mut totals);
    }
    let mut carried = g
        .nets
        .iter()
        .map(|n| Balance {
            supplied: n.imports,
            consumed: n.exports.unwrap_or(0.),
        })
        .collect::<Vec<_>>();
    for c in &g.cells {
        if c.sources.len() != c.a.plan.branches.len() {
            return false;
        }
        let mut boundary = BTreeMap::<&str, Balance>::new();
        for (&source, b) in c.sources.iter().zip(&c.a.plan.branches) {
            gross(b, source, false, &mut totals);
            for (out, items) in [(true, &b.item_outputs), (false, &b.item_inputs)] {
                for (item, rate) in items {
                    boundary.entry(item).or_default().add(out, *rate);
                }
            }
        }
        for p in &c.pins {
            if p.branch >= c.sources.len() || !p.rate.is_finite() || p.rate <= 0. {
                return false;
            }
            let Some(n) = g.nets.get(p.net) else {
                return false;
            };
            boundary.entry(&n.item).or_default().add(!p.out, p.rate);
            carried[p.net].add(p.out, p.rate);
        }
        if !boundary.values().all(Balance::matches) {
            return false;
        }
    }
    totals.values().all(Balance::matches)
        && carried.iter().zip(&g.nets).all(|(b, n)| {
            let cap = if n.imports > 0. { speed } else { speed * 0.5 };
            b.matches() && b.supplied <= cap + EPS
        })
}
