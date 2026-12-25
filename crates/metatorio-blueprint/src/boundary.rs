//! Count physical factory connections against the lower bound for dedicated
//! external belts. Each input/output and quality has its own budget, shared
//! across all production lines. Pipes and idle relief outlets are unbounded.

use crate::{FactoryPlan, LayoutOptions, LayoutReport};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Absolute flow tolerance in items/s, matching terminal resolution.
pub(crate) const EPS: f64 = 1e-8;

/// Theoretical number of full belts for one positive flow. Never round
/// a real flow down to zero. Invalid inputs invalidate the enclosing budget.
pub fn minimum(rate: f64, speed: f64) -> usize {
    if rate > 0. && rate.is_finite() && speed > 0. && speed.is_finite() {
        ((rate - EPS) / speed).ceil().max(1.) as usize
    } else {
        0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemBudget {
    pub item: String,
    pub output: bool,
    pub rate: f64,
    pub connected_rate: f64,
    pub minimum_belts: usize,
    pub actual_belts: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    /// All physical connectors, including pipes and idle relief outlets.
    pub input_ports: usize,
    pub output_ports: usize,
    /// Belt counts below include only scheduled, positive item flows.
    pub minimum_belts: usize,
    pub actual_belts: usize,
    /// Sum of positive differences per item, quality and direction. A
    /// missing belt for one material must not offset another's extras.
    pub extra_belts: usize,
    pub items: Vec<ItemBudget>,
    /// Missing material, an overloaded outlet or an incomplete layout
    /// report cannot be mistaken for an improvement in port count.
    pub complete: bool,
}

impl Budget {
    pub fn is_minimal(&self) -> bool {
        self.complete && self.extra_belts == 0
    }
}

/// Compare the physical connectors with the full signed material balance.
/// Internal splitters, mixed lanes and peak belt occupancy stay internal.
pub fn measure(plan: &FactoryPlan, layout: &LayoutReport, options: &LayoutOptions) -> Budget {
    let speed = options.effective_belt_spec().items_per_sec;
    let mut result = Budget {
        complete: speed > 0. && speed.is_finite(),
        ..Default::default()
    };
    let mut items = BTreeMap::<(bool, &str), (f64, f64, usize)>::new();
    for (output, entries) in [
        (false, &plan.external_items),
        (true, &plan.terrain_demand_items),
        (true, &plan.overflow_items),
    ] {
        for (key, rate) in entries {
            items.entry((output, key)).or_default().0 += rate;
        }
    }
    for (key, rate) in &plan.target_outputs {
        if !key.starts_with("fluid:") {
            items.entry((true, key)).or_default().0 += rate;
        }
    }
    // Only a complete, selected target may leave the belt budget. A
    // fractional claim or a second terminal for the same item is invalid.
    let mut stored = BTreeMap::<&str, f64>::new();
    let mut bins = std::collections::BTreeSet::new();
    for d in &layout.output_chests {
        result.complete &= d.rate.is_finite() && d.rate > 0. && bins.insert(d.entity);
        *stored.entry(&d.resource).or_default() += d.rate;
    }
    result.complete &= stored.len() == options.boxed_outputs.len();
    for key in &options.boxed_outputs {
        let (Some(delivery), Some((expected, ..))) = (
            stored.get(key.as_str()),
            items.remove(&(true, key.as_str())),
        ) else {
            result.complete = false;
            continue;
        };
        result.complete &= plan
            .target_outputs
            .iter()
            .any(|(item, r)| item == key && *r > 0.)
            && expected.is_finite()
            && (*delivery - expected).abs() <= EPS.max(1e-9 * expected);
    }
    let mut tiles = std::collections::BTreeSet::new();
    for p in layout.item_ports.iter().chain(&layout.fluid_ports) {
        result.complete &=
            tiles.insert(p.tile()) && p.rate.is_finite() && (p.rate > 0. || p.relief());
        if p.output {
            result.output_ports += 1;
        } else {
            result.input_ports += 1;
        }
    }
    let mut fluids = BTreeMap::new();
    for (name, rate) in plan.fluid_terminals() {
        let key = (rate.is_sign_negative(), name);
        *fluids.entry(key).or_insert(0.) += rate.abs();
    }
    for p in &layout.fluid_ports {
        let Some(expected) = fluids.remove(&(p.output, p.resource.clone())) else {
            result.complete = false;
            continue;
        };
        result.complete &= (p.rate - expected).abs() <= EPS.max(1e-9 * expected);
    }
    result.complete &= fluids.is_empty();
    let mut relief = std::collections::BTreeSet::new();
    for port in &layout.item_ports {
        let key = (port.output, port.resource.as_str());
        if port.relief() {
            result.complete &= items.get(&key).is_some_and(|t| t.0 == 0.);
            relief.insert(key);
            continue;
        }
        result.complete &= port.rate <= speed + EPS;
        let (_, connected, belts) = items.entry(key).or_default();
        *connected += port.rate;
        *belts += 1;
    }
    for ((output, item), (rate, connected_rate, actual_belts)) in items {
        if rate == 0. && actual_belts == 0 {
            result.complete &= relief.contains(&(output, item));
            continue;
        }
        let minimum_belts = minimum(rate, speed);
        result.complete &= rate.is_finite()
            && rate > 0.
            && actual_belts >= minimum_belts
            && (rate - connected_rate).abs() <= EPS.max(1e-9 * rate);
        result.minimum_belts = result.minimum_belts.saturating_add(minimum_belts);
        result.actual_belts += actual_belts;
        result.extra_belts += actual_belts.saturating_sub(minimum_belts);
        result.items.push(ItemBudget {
            item: item.to_owned(),
            output,
            rate,
            connected_rate,
            minimum_belts,
            actual_belts,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProductionPort, schema::Direction};

    #[test]
    fn nearly_full_does_not_buy_an_extra_belt() {
        assert_eq!(minimum(0., 45.), 0);
        assert_eq!(minimum(1e-10, 45.), 1);
        assert_eq!(minimum(90. + 1e-10, 45.), 2);
        assert_eq!(minimum(90. + 1e-6, 45.), 3);
    }

    fn fixture(lanes: &[(&str, f64)]) -> (FactoryPlan, LayoutReport) {
        let mut layout = LayoutReport::default();
        for (i, &(key, rate)) in lanes.iter().enumerate() {
            layout.item_ports.push(ProductionPort {
                resource: key.into(),
                x: 0,
                y: i as i32,
                side: Direction::West,
                output: false,
                rate,
            });
        }
        (FactoryPlan::default(), layout)
    }
    #[test]
    fn count_parallel_branches_before_rounding() {
        let (mut plan, mut layout) = fixture(&[("ore", 20.), ("ore", 20.)]);
        plan.external_items = vec![("ore".into(), 40.)];
        let stacked = LayoutOptions {
            belt_stack_size: 2,
            ..Default::default()
        };
        let b = measure(&plan, &layout, &stacked);
        assert!(b.complete);
        assert_eq!((b.minimum_belts, b.extra_belts), (1, 1));
        assert!(measure(&plan, &layout, &LayoutOptions::default()).is_minimal());
        layout.item_ports.pop();
        assert!(!measure(&plan, &layout, &stacked).complete);
    }
    #[test]
    fn pipes_and_zero_rate_relief_must_still_have_distinct_real_tiles() {
        let (mut plan, mut layout) = fixture(&[("ore", 1.)]);
        plan.external_items = vec![("ore".into(), 1.)];
        plan.overflow_items = vec![("dust".into(), 0.)];
        plan.target_outputs = vec![("fluid:oil".into(), 10.)];
        layout.item_ports.push(ProductionPort {
            resource: "dust".into(),
            x: 0,
            y: 1,
            side: Direction::South,
            output: true,
            rate: 0.,
        });
        let opts = LayoutOptions::default();
        assert!(!measure(&plan, &layout, &opts).complete);
        layout.fluid_ports.push(ProductionPort {
            resource: "oil".into(),
            x: 1,
            y: 0,
            side: Direction::North,
            output: true,
            rate: 10.,
        });
        let b = measure(&plan, &layout, &opts);
        assert!(b.is_minimal());
        assert_eq!((b.input_ports, b.output_ports, b.actual_belts), (1, 2, 1));
        let mut blocked = layout.clone();
        blocked.item_ports.retain(|p| !p.relief());
        assert!(!measure(&plan, &blocked, &opts).complete);
        layout.fluid_ports[0].x = 0;
        assert!(!measure(&plan, &layout, &opts).complete);
        layout.fluid_ports[0].x = 1;
        layout.fluid_ports[0].rate = 9.;
        assert!(!measure(&plan, &layout, &opts).complete);
    }
    #[test]
    fn missing_or_overloaded_ports_never_improve_a_budget() {
        let (mut plan, layout) = fixture(&[("ore", 35.), ("coal", 1.), ("coal", 1.)]);
        plan.external_items = vec![("ore".into(), 35.), ("coal".into(), 2.)];
        let b = measure(&plan, &layout, &LayoutOptions::default());
        assert!(!b.complete);
        assert!(!b.is_minimal());
        assert_eq!(b.minimum_belts, b.actual_belts);
        assert_eq!(b.extra_belts, 1);
    }
}
