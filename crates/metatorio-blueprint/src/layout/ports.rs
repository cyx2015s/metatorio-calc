//! Resolve the boundary flow once for labels, sandbox equipment, and the UI.
//! A belt's peak in the middle of a factory is not its terminal rate.
use super::{BusPlan, Direction, LayoutReport};
use std::collections::BTreeMap;

/// One physical connection, including its clean-blueprint tile and its
/// share of a parallel feed. Several inlets can carry the same item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProductionPort<'a> {
    pub x: i32,
    pub y: i32,
    pub output: bool,
    pub fluid: bool,
    pub resource: &'a str,
    pub rate: f64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Terminal {
    pub input: Option<f64>,
    /// Some(0) is a physical relief outlet with no scheduled flow.
    pub output: Option<f64>,
}

pub(crate) struct Terminals {
    pub items: Vec<Terminal>,
    pub fluids: Vec<Terminal>,
}

fn budgets<'a>(entries: impl Iterator<Item = (&'a str, f64)>) -> BTreeMap<&'a str, f64> {
    let mut rates = BTreeMap::new();
    for (key, rate) in entries {
        *rates.entry(key).or_default() += rate;
    }
    rates
}

impl BusPlan {
    /// Orient all loads into the production area. This sign also determines
    /// the direction of the relay pumps on a long internal pipeline.
    pub(crate) fn fluid_terminals(&self) -> Vec<(String, f64)> {
        let mut terminals = self.external_fluids.clone();
        terminals.extend(
            self.fluid_outlets()
                .into_iter()
                .map(|(k, v)| (k.to_owned(), -v)),
        );
        terminals
    }

    /// Net exports share one physical outlet per fluid even if some of
    /// the surplus is incidental and some is an explicit target.
    pub(crate) fn fluid_outlets(&self) -> BTreeMap<&str, f64> {
        budgets(
            self.overflow_fluids
                .iter()
                .chain(&self.terrain_demand_fluids)
                .map(|(k, v)| (k.as_str(), *v))
                .chain(
                    self.target_outputs
                        .iter()
                        .filter_map(|(k, v)| Some((k.strip_prefix("fluid:")?, *v))),
                ),
        )
    }
}

impl LayoutReport {
    /// Track IDs follow the order of the eastbound flow bands, including
    /// unequal bands. Rows and screen coordinates can change when folded.
    pub(crate) fn terminals(&self, plan: &BusPlan) -> Terminals {
        let separate = !plan.bus_opt.lines.is_empty();
        // A line can consume part of its own export (e.g. batteries
        // inside robot frames). Allocate the net budget by boundary,
        // never from another panel's balance or a lane's gross peak.
        let mut imports = BTreeMap::new();
        let mut exports = BTreeMap::new();
        if separate {
            for line in &plan.bus_opt.lines {
                for (k, v) in &line.external_items {
                    *imports
                        .entry((line.branches.start, k.as_str()))
                        .or_default() += v;
                }
                for (k, v) in line.targets.iter().chain(&line.terrain_demand_items) {
                    *exports.entry((line.branches.end, k.as_str())).or_default() += v;
                }
            }
        } else {
            for (k, v) in &plan.external_items {
                *imports.entry((0, k.as_str())).or_default() += v;
            }
            for (k, v) in plan
                .overflow_items
                .iter()
                .chain(&plan.terrain_demand_items)
                .chain(&plan.target_outputs)
            {
                *exports
                    .entry((plan.branches.len(), k.as_str()))
                    .or_default() += v;
            }
        }
        let share = |remaining: &mut f64, peak: f64| {
            let rate = remaining.min(peak).max(0.);
            *remaining -= rate;
            rate
        };
        let mut items = vec![Terminal::default(); self.bus_item_lanes.len()];
        let mut lanes: Vec<_> = self.bus_item_lanes.iter().enumerate().collect();
        lanes.sort_unstable_by_key(|(_, l)| l.lane_index);
        for (i, lane) in lanes {
            // A physical connector may turn at any edge. Its logical
            // endpoints distinguish an inlet from an outlet.
            if !self.dense && lane.direction != Direction::East.as_u8() {
                continue;
            }
            let key = lane.item.as_str();
            let track = plan.bus_opt.item_tracks.get(lane.lane_index);
            let start = if self.dense && lane.direction != Direction::East.as_u8() {
                track.filter(|t| t.end_cut == 0).map(|_| 0)
            } else if separate {
                track.map(|t| t.start_cut)
            } else {
                (lane.x_start == 0).then_some(0)
            };
            if let Some(total) = start.and_then(|s| imports.get_mut(&(s, key))) {
                let rate = share(total, lane.rate_per_sec);
                items[i].input = (rate > 1e-8).then_some(rate);
            }
            if let Some(track) = track
                && plan.bus_opt.ends_at_exit(track, plan.branches.len())
                && let Some(total) = exports.get_mut(&(
                    if separate {
                        track.end_cut
                    } else {
                        plan.branches.len()
                    },
                    key,
                ))
            {
                let rate = share(total, lane.rate_per_sec);
                items[i].output = (rate > 1e-8 || track.is_overflow).then_some(rate);
            }
        }
        // Keep both logical tracks (and their own rate budgets) through
        // the last bend. Opposing side loads share one physical terminal,
        // so expose a single label, drain and rate to all callers.
        let mut exits = BTreeMap::new();
        for (i, lane) in self.bus_item_lanes.iter().enumerate() {
            if let (Some(rate), Some(&tile)) = (items[i].output, lane.path.last()) {
                let first = *exits.entry((lane.item.as_str(), tile)).or_insert(i);
                if first != i {
                    *items[first].output.get_or_insert(0.) += rate;
                    items[i].output = None;
                }
            }
        }
        let supplies = budgets(plan.external_fluids.iter().map(|(k, v)| (k.as_str(), *v)));
        let drains = plan.fluid_outlets();
        let fluids = self
            .bus_fluid_lanes
            .iter()
            .map(|lane| {
                let key = lane.fluid.as_str();
                let input = supplies
                    .get(key)
                    .filter(|_| lane.x_start == 0 || separate || lane.inlet_side.is_some())
                    .map(|rate| if separate { lane.rate_per_sec } else { *rate });
                let output = drains
                    .get(key)
                    .copied()
                    .or_else(|| lane.is_overflow.then_some(0.));
                Terminal { input, output }
            })
            .collect();
        Terminals { items, fluids }
    }

    /// A single bus is line 0. For a composed factory the index selects a
    /// panel in line_bounds. Positions refer to the clean connection tiles,
    /// even when labels or a sandbox extend the exported rectangle.
    pub fn production_ports(
        &self,
        plan: &BusPlan,
        index: usize,
    ) -> Option<Vec<ProductionPort<'_>>> {
        let (left, top, right, bottom) = if plan.bus_opt.lines.is_empty() {
            (index == 0).then_some(self.bounding_box)?
        } else {
            plan.bus_opt.lines.get(index)?;
            *self.line_bounds.get(index)?
        };
        let ends = self.terminals(plan);
        let mut ports = Vec::new();
        for (resource, fluid, path, end) in self
            .bus_item_lanes
            .iter()
            .zip(ends.items)
            .map(|(l, e)| (l.item.as_str(), false, &l.path, e))
            .chain(
                self.bus_fluid_lanes
                    .iter()
                    .zip(ends.fluids)
                    .map(|(l, e)| (l.fluid.as_str(), true, &l.path, e)),
            )
        {
            for (output, tile, rate) in [
                (false, path.first(), end.input),
                (true, path.last(), end.output),
            ] {
                if let (Some(&(x, y)), Some(rate)) = (tile, rate)
                    && (left..=right).contains(&x)
                    && (top..=bottom).contains(&y)
                {
                    ports.push(ProductionPort {
                        x,
                        y,
                        output,
                        fluid,
                        resource,
                        rate,
                    });
                }
            }
        }
        ports.sort_by_key(|p| (p.output, p.y, p.x));
        Some(ports)
    }
}
