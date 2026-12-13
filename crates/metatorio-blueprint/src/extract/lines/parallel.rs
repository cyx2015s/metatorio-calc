//! Repeat an independently routed fraction of the same solved factory.
//! This can remove long chains of taps and let identical transfers reuse
//! one another's belt rows. A copy always has its own imports and exports.
use super::{
    BranchSpec, BusPlan, Design, DesignKind, EPS, FluidPortRegistry, LayoutOptions, MAX_COPIES,
    MAX_LINES, Partitions, machine_count, make_line, splittable,
};
use crate::belt_lanes::lane_capacity;

/// Count whole, fully loaded one-lane transfers. Only internal items
/// can be localized. Reordering an external supply would move a port.
pub(crate) fn whole_transfers(plan: &BusPlan, speed: f64) -> usize {
    if plan.target_outputs.len() != 1 || !plan.bus_fluids.is_empty() {
        return 0;
    }
    let capacity = lane_capacity(speed);
    plan.bus_opt
        .segment_flows
        .iter()
        .filter_map(|f| {
            if f.is_fluid
                || f.cut_net_flows.first()?.abs() > EPS
                || f.cut_net_flows.last()?.abs() > EPS
                || plan.external_items.iter().any(|(k, _)| k == &f.resource)
            {
                return None;
            }
            let mut loads = 0;
            for pair in f.cut_net_flows.windows(2) {
                let delta = pair[1] - pair[0];
                if delta.abs() <= EPS {
                    continue;
                }
                if (delta.abs() - capacity).abs() > EPS {
                    return None;
                }
                if delta > 0. {
                    loads += 1;
                }
            }
            Some(loads)
        })
        .max()
        .unwrap_or(0)
}

// Estimate repeated terminal costs before routing. Allow no more than
// one extra belt per three original belts for an already balanced bus.
fn belt_count(plan: &BusPlan, speed: f64, copies: usize) -> usize {
    let lanes = |rate: f64, cap: f64| (rate / (cap * copies as f64) - EPS).ceil() as usize;
    let inputs = plan
        .external_items
        .iter()
        .map(|(_, r)| lanes(*r, speed))
        .sum::<usize>();
    let outputs = plan
        .target_outputs
        .iter()
        .map(|(_, r)| lanes(*r, lane_capacity(speed)))
        .sum::<usize>();
    (inputs + outputs) * copies
}

/// Find slow final recipes that also consume entire belts, or whose
/// unsplit columns could span more than half a pipeline. Keep upstream
/// and downstream work together when cutting such a line into copies.
fn slow_columns(
    raw: &[BranchSpec],
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    speed: f64,
) -> usize {
    let mut copies = 1;
    for b in raw {
        if !b
            .item_outputs
            .iter()
            .any(|(out, _)| plan.target_outputs.iter().any(|(k, _)| k == out))
        {
            continue;
        }
        let internal = || {
            b.item_inputs
                .iter()
                .filter(|(key, _)| !plan.external_items.iter().any(|(k, _)| k == key))
        };
        if !internal().any(|(_, r)| *r <= 0.1 * b.machine_count as f64 + EPS) {
            continue;
        }
        let peak = internal().map(|(_, r)| *r).fold(0., f64::max);
        let belts = (peak / lane_capacity(speed) - EPS).ceil() as usize;
        if belts >= 3 {
            copies = copies.max(belts);
        }
        if !plan.bus_fluids.is_empty() {
            let height = b
                .machine_count
                .saturating_mul((b.footprint.1 + 1).max(1) as usize);
            copies = copies.max(height.div_ceil((ports.pipeline_extent() / 2).max(1) as usize));
        }
    }
    copies
}

pub(crate) fn equal_shares(
    raw: &[BranchSpec],
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<Partitions> {
    let speed = options.effective_belt_spec().items_per_sec;
    let full = whole_transfers(plan, speed);
    let mut counts = Vec::new();
    if full >= 4 {
        let original = belt_count(plan, speed, 1);
        for n in 2..=MAX_COPIES.min(full) {
            if full.is_multiple_of(n) && belt_count(plan, speed, n) * 3 <= original * 4 {
                counts.push(n);
            }
        }
    } else {
        let n = slow_columns(raw, plan, ports, speed).min(MAX_LINES);
        // Try one fewer copy if rounding up every recipe would be
        // expensive. Keep at least three panels for wide terminal rows.
        if n >= 4 {
            counts.push(n - 1);
        }
        if n >= 2 {
            counts.push(n);
        }
    }
    if counts.is_empty() || !splittable(raw, plan, ports, options) {
        return None;
    }
    let all = (0..plan.target_outputs.len()).collect::<Vec<_>>();
    let mut lines = Vec::new();
    let mut designs = Vec::new();
    for n in counts {
        // Attribute the whole material balance to the template, then
        // divide once. Rounding the existing machines first would
        // duplicate spares and can change the ratio of two co-products.
        let Some(line) = make_line(raw, plan, std::iter::repeat(1.), &all, n, ports, options)
        else {
            continue;
        };
        let installed = machine_count(&line) * n;
        let budget = machine_count(plan);
        if installed > budget * 9 / 8 || (full >= 4 && installed > budget) {
            continue;
        }
        designs.push(Design {
            templates: vec![lines.len(); n],
            kind: DesignKind::EqualShares,
        });
        lines.push(line);
    }
    (!designs.is_empty()).then_some(Partitions { lines, designs })
}
