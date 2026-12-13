//! Separate a consumer from cracking when both draw the same co-product.
//! On a common manifold, the faster conversion can take nearly all the
//! input until hundreds of pipes downstream of the cracker fill up.
use super::{BusPlan, Direction, GridBuilder, LayoutError, item_routing::FluidPin};
use crate::segment_router::{PipeStep, RoutedPipeNet, UnifiedSegmentSolution};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Intakes(BTreeSet<(usize, usize)>);

impl Intakes {
    pub(super) fn new(plan: &BusPlan, capacity: Option<f64>) -> Self {
        let mut out = Self::default();
        let Some(limit) = capacity else { return out };
        let mut related = BTreeMap::<&str, BTreeSet<&str>>::new();
        for b in &plan.branches {
            if b.fluid_outputs.len() < 2 {
                continue;
            }
            for (fluid, _) in &b.fluid_outputs {
                related.entry(fluid).or_default().extend(
                    b.fluid_outputs
                        .iter()
                        .filter(|(name, r)| name != fluid && *r > 0.)
                        .map(|(name, _)| name.as_str()),
                );
            }
        }
        for (fluid, others) in related {
            if plan.external_fluids.iter().any(|(key, _)| key == fluid) {
                continue;
            }
            let mut converts = false;
            let mut sinks = Vec::new();
            for b in &plan.branches {
                let Some((_, r)) = b
                    .fluid_inputs
                    .iter()
                    .find(|(key, r)| key == fluid && *r > 0.)
                else {
                    continue;
                };
                if b.item_outputs.is_empty()
                    && !b.fluid_outputs.is_empty()
                    && b.fluid_outputs
                        .iter()
                        .all(|(key, _)| others.contains(key.as_str()))
                {
                    converts = true;
                } else {
                    sinks.push((b, *r));
                }
            }
            // A single priority sink, with downstream backpressure. Never
            // put several competing pumps on a constrained inlet.
            if converts
                && let [(b, r)] = sinks.as_slice()
                && *r <= limit
                && b.item_outputs.is_empty()
                && !b.fluid_outputs.is_empty()
                && b.fluid_outputs.iter().all(|(out, _)| {
                    out != fluid
                        && plan
                            .branches
                            .iter()
                            .any(|d| d.fluid_inputs.iter().any(|(k, _)| k == out))
                        && !plan.overflow_fluids.iter().any(|(k, _)| k == out)
                        && !plan
                            .target_outputs
                            .iter()
                            .any(|(k, _)| k.strip_prefix("fluid:") == Some(out.as_str()))
                })
                && let Some(t) = plan
                    .bus_opt
                    .fluid_tracks
                    .iter()
                    .find(|t| t.resource == fluid)
            {
                out.0.insert((b.index, t.track_id));
            }
        }
        out
    }

    /// Only throttle the competing converter. The chosen sink may
    /// always take the last batch, even before its pump is placed.
    pub(super) fn competing_input<'a>(&self, plan: &'a BusPlan, index: usize) -> Option<&'a str> {
        let b = &plan.branches[index];
        self.0.iter().find_map(|&(priority, track)| {
            let key = &plan.bus_opt.fluid_tracks.get(track)?.resource;
            (priority != index && b.fluid_inputs.iter().any(|(k, r)| k == key && *r > 0.))
                .then_some(key.as_str())
        })
    }

    /// If the routed segment turns at the boundary, a straight intake
    /// may still fit below it. Use only the dedicated, untapped part of
    /// the manifold. Leave a plain pipe at each end and never double
    /// pump a stem that already has a priority intake.
    pub(super) fn extend(
        &self,
        grid: &mut GridBuilder,
        branch: usize,
        pins: &[FluidPin],
        (x, entry): (i32, i32),
        first_tap: i32,
    ) -> Result<i32, LayoutError> {
        if self.0.is_empty() || first_tap < entry + 3 {
            return Ok(entry);
        }
        let Some(pin) = pins
            .iter()
            .find(|p| p.x == x && p.signed_rate < 0. && self.0.contains(&(branch, p.track_id)))
        else {
            return Ok(entry);
        };
        if pins.iter().filter(|p| p.track_id == pin.track_id).count() != 1
            || grid
                .entity_at(x, entry - 3)
                .is_some_and(|e| e.name == "pump")
            || !(entry..=entry + 3).all(|y| grid.is_free(x, y))
        {
            return Ok(entry);
        }
        grid.place_pipe(x, entry)?;
        grid.place_pump(x, entry + 1, Direction::South)?;
        Ok(entry + 3)
    }

    pub(super) fn place(
        &self,
        grid: &mut GridBuilder,
        branch: usize,
        pins: &[FluidPin],
        sol: &UnifiedSegmentSolution,
    ) -> Result<(), LayoutError> {
        if self.0.is_empty() {
            return Ok(());
        }
        for pin in pins {
            if pin.signed_rate >= 0.
                || !self.0.contains(&(branch, pin.track_id))
                || pins.iter().filter(|p| p.track_id == pin.track_id).count() != 1
            {
                continue;
            }
            if let Some(y) = pump_site(pin.x, sol.best_y_bot, pin.track_id, &sol.pipe_nets) {
                // The pipe emitter skips occupied plain tiles. The splitter
                // and belt routes are disjoint from this already solved stem.
                grid.place_pump(pin.x, y, Direction::South)?;
            }
        }
        Ok(())
    }
}

/// Trace only the last vertical run above the machine manifold. Retain
/// plain pipes at each end and never replace a junction or a tunnel.
fn pump_site(x: i32, bottom: i32, id: usize, nets: &[RoutedPipeNet]) -> Option<i32> {
    let mut pipe = BTreeSet::new();
    let mut fork = BTreeSet::new();
    for net in nets.iter().filter(|n| n.fluid_id == id) {
        for step in &net.steps {
            match *step {
                PipeStep::Pipe { x: col, y } if col == x => {
                    pipe.insert(y);
                }
                PipeStep::Pipe { x: col, y } if (col - x).abs() == 1 => {
                    fork.insert(y);
                }
                PipeStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    travel,
                } => {
                    for (col, y, d) in [(x0, y0, travel.opposite()), (x1, y1, travel)] {
                        if col + d.delta().0 == x && col != x {
                            fork.insert(y);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let y = bottom - 2;
    ((y - 1..=bottom).all(|r| pipe.contains(&r)) && (y..bottom).all(|r| !fork.contains(&r)))
        .then_some(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intake_needs_a_plain_unbranched_stem() {
        let mut net = RoutedPipeNet {
            fluid_id: 2,
            steps: (0..=5).map(|y| PipeStep::Pipe { x: 7, y }).collect(),
        };
        let site = |n| pump_site(7, 5, 2, &[n]);
        assert_eq!(site(net.clone()), Some(3));
        net.steps.push(PipeStep::Pipe { x: 8, y: 3 });
        assert_eq!(site(net.clone()), None);
        *net.steps.last_mut().unwrap() = PipeStep::Underground {
            x0: 8,
            y0: 4,
            x1: 12,
            y1: 4,
            travel: Direction::East,
        };
        assert_eq!(site(net.clone()), None);
        net.steps.pop();
        net.steps.remove(3);
        assert_eq!(site(net), None);
    }

    #[test]
    fn prefer_the_only_non_cracking_consumer_if_pump_can_carry_its_demand() {
        let mut p = crate::tests::many_plan(0, 1);
        let mut source = p.branches[0].clone();
        source.item_outputs.clear();
        source.fluid_outputs = vec![("heavy".into(), 20.), ("light".into(), 20.)];
        let mut crack = source.clone();
        crack.fluid_inputs = vec![("heavy".into(), 10.)];
        crack.fluid_outputs = vec![("light".into(), 5.)];
        let mut oil = crack.clone();
        oil.fluid_outputs = vec![("oil".into(), 10.)];
        let mut finish = p.branches[0].clone();
        finish.fluid_inputs = vec![("oil".into(), 10.), ("light".into(), 25.)];
        p.branches = vec![source, crack, oil, finish];
        for (i, b) in p.branches.iter_mut().enumerate() {
            b.index = i;
        }
        p.bus_opt = crate::bus_opt::build_optimized_bus_tracks(
            &p.branches,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            &Default::default(),
            30.,
            0.,
            0.,
        );
        let track = p
            .bus_opt
            .fluid_tracks
            .iter()
            .find(|t| t.resource == "heavy")
            .unwrap()
            .track_id;
        assert_eq!(Intakes::new(&p, Some(10.)).0, BTreeSet::from([(2, track)]));
        assert!(Intakes::new(&p, Some(9.)).0.is_empty());
        assert!(Intakes::new(&p, None).0.is_empty());
        p.branches.push(p.branches[2].clone());
        assert!(Intakes::new(&p, Some(100.)).0.is_empty());
    }
}
