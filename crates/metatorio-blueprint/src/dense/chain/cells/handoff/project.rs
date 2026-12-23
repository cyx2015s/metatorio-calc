//! Collapse a small, acyclic neighbourhood before cutting belts. A
//! projected row is only a request for sockets. Materialize the physical
//! rows again, including any residual producer, before evaluating a layout.
use super::*;

pub(super) struct Planner<'a, 'p> {
    pub data: &'a Extracted,
    pub parts: &'a Parts<'p>,
    pub depth: Option<usize>,
}

impl Planner<'_, '_> {
    pub fn cut(&self, steps: &[BranchSpec]) -> Option<Graph> {
        let mut depths = self.depth.map(banks::Depths::fixed).unwrap_or_default();
        let mut split = banks::flexible(&self.data.plan, steps, self.parts, &mut depths).ok()?;
        split.1.compact_ends = true;
        Graph::build(self.data, self.parts, split, sorting::Discharge::Full).ok()
    }

    pub fn supply<'s>(
        &self,
        steps: &'s [BranchSpec],
        item: &str,
        required: f64,
    ) -> Option<&'s BranchSpec> {
        let plan = &self.data.plan;
        if plan
            .external_items
            .iter()
            .chain(&plan.overflow_items)
            .chain(&plan.target_outputs)
            .chain(&plan.terrain_demand_items)
            .any(|(k, _)| k == item)
        {
            return None;
        }
        let mut producers = steps
            .iter()
            .filter(|b| b.item_outputs.iter().any(|(k, _)| k == item));
        let b = producers.next()?;
        if producers.next().is_some()
            || !eligible(b)
            || !b.item_inputs.is_empty()
            || b.fluid_inputs.len() != 1
            || !b.fluid_outputs.is_empty()
            || b.item_outputs[0].1 + EPS < required
        {
            return None;
        }
        Some(b)
    }
}

pub(super) fn eligible(b: &BranchSpec) -> bool {
    !b.is_direct_drop
        && !b.is_spoil_buffer
        && b.furnace_modes.is_empty()
        && b.catalyst_items.is_empty()
        && b.item_outputs.len() == 1
        && b.item_outputs[0].1 > EPS
        && b.footprint.0 >= 2
        && b.footprint.1 >= 2
}

pub(super) fn dry(b: &BranchSpec) -> bool {
    eligible(b) && b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty()
}

/// Remove only the requested amount from each supply. All other
/// customers of that item still go through the ordinary belt allocator.
/// A middle row may disappear only if its entire output feeds this sink.
pub(super) fn contract(
    steps: &[BranchSpec],
    supplies: &[(&BranchSpec, f64)],
    middle: Option<usize>,
    projected: BranchSpec,
    copies: usize,
) -> Option<Vec<BranchSpec>> {
    if !(1..=32).contains(&copies) {
        return None;
    }
    let mut view = Vec::with_capacity(steps.len() + copies);
    let mut seen = false;
    for b in steps {
        if b.index == projected.index {
            // A previously projected row must not be claimed twice.
            if seen {
                return None;
            }
            seen = true;
            let piece = scaled_branch(
                &projected,
                1. / copies as f64,
                projected.machine_count.div_ceil(copies),
            );
            view.extend(std::iter::repeat_n(piece, copies));
        } else if Some(b.index) == middle {
            continue;
        } else if let Some(&(_, required)) = supplies.iter().find(|(s, _)| s.index == b.index) {
            let (_, total) = b.item_outputs.first()?;
            if total + EPS < required || required <= EPS || !required.is_finite() {
                return None;
            }
            if total - required > EPS {
                let rest = 1. - required / total;
                let count = (b.exact_machines * rest - EPS).ceil().max(1.) as usize;
                view.push(scaled_branch(b, rest, count));
            }
        } else {
            view.push(b.clone());
        }
    }
    seen.then_some(view)
}

/// Fraction of a solved sink, including the sockets the allocator gave
/// it. Splitting a slice scales all these sockets by the same factor.
#[derive(Clone)]
pub(super) struct Slice {
    pub(super) amount: f64,
    pub(super) pins: Vec<Pin>,
}

impl Slice {
    pub fn extract(g: &mut Graph, sink: &BranchSpec) -> Option<Vec<Self>> {
        let mut slices = Vec::new();
        let (item, total) = sink.item_outputs.first()?;
        g.cells.retain(|c| {
            if c.sources != [sink.index] {
                return true;
            }
            let amount = c
                .pins
                .iter()
                .filter(|p| p.out && g.nets[p.net].item == *item)
                .map(|p| p.rate)
                .sum::<f64>()
                / total;
            slices.push(Self {
                amount,
                pins: c.pins.clone(),
            });
            false
        });
        let sum = slices.iter().map(|s| s.amount).sum::<f64>();
        if (sum - 1.).abs() > EPS
            || slices.iter().any(|s| {
                !s.amount.is_finite()
                    || s.amount <= 0.
                    || s.pins.iter().filter(|p| p.out).count() != 1
            })
        {
            return None;
        }
        Some(slices)
    }

    fn scaled(&self, d: f64) -> Self {
        Self {
            amount: self.amount * d,
            pins: self
                .pins
                .iter()
                .map(|&p| Pin {
                    rate: p.rate * d,
                    ..p
                })
                .collect(),
        }
    }

    pub fn partition(slices: &[Self], limit: f64, budget: usize, even: bool) -> Option<Vec<Self>> {
        if !limit.is_finite() || limit <= 0. {
            return None;
        }
        let mut pieces = Vec::new();
        for s in slices {
            let n = (s.amount / limit - 1e-8).ceil().max(1.) as usize;
            if n > budget - pieces.len() {
                return None;
            }
            pieces.extend(std::iter::repeat_n(s.scaled(1. / n as f64), n));
        }
        pieces.sort_by(|u, v| u.amount.total_cmp(&v.amount));
        if even && !pieces.len().is_multiple_of(2) {
            if pieces.len() == budget {
                return None;
            }
            let v = pieces.pop()?.scaled(0.5);
            pieces.extend([v.clone(), v]);
            pieces.sort_by(|u, v| u.amount.total_cmp(&v.amount));
        }
        Some(pieces)
    }
}
