//! Count physical factory connections against the lower bound for dedicated
//! external belts. Each input/output and quality has its own budget, shared
//! across all production lines. Pipes and idle relief outlets are unbounded.

use crate::{BusPlan, LayoutOptions, LayoutReport};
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

/// Measure a rendered factory. The plan defines net demand, while resolved
/// ports determine actual connections. Two tracks merged onto the same final
/// belt therefore count once, regardless of their internal peak throughput.
pub fn measure(plan: &BusPlan, layout: &LayoutReport, options: &LayoutOptions) -> Budget {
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
    for i in 0..plan.bus_opt.lines.len().max(1) {
        let Some(ports) = layout.production_ports(plan, i) else {
            result.complete = false;
            continue;
        };
        for port in ports {
            if port.output {
                result.output_ports += 1;
            } else {
                result.input_ports += 1;
            }
            if port.fluid || port.rate == 0. {
                continue;
            }
            result.complete &= port.rate.is_finite() && port.rate > 0. && port.rate <= speed + EPS;
            let (_, connected, belts) = items.entry((port.output, port.resource)).or_default();
            *connected += port.rate;
            *belts += 1;
        }
    }
    for ((output, item), (rate, connected_rate, actual_belts)) in items {
        if rate == 0. && actual_belts == 0 {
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
    use crate::{
        BusTrack,
        bus_opt::ProductionLine,
        layout::{BusLaneSummary, FluidLaneSummary},
        schema::Direction,
    };

    #[test]
    fn nearly_full_does_not_buy_an_extra_belt() {
        assert_eq!(minimum(0., 45.), 0);
        assert_eq!(minimum(1e-10, 45.), 1);
        assert_eq!(minimum(90. + 1e-10, 45.), 2);
        assert_eq!(minimum(90. + 1e-6, 45.), 3);
    }

    fn fixture(lanes: &[(&str, f64)]) -> (BusPlan, LayoutReport) {
        let mut plan = BusPlan {
            name: "test".into(),
            branches: vec![],
            bus_items: vec![],
            bus_fluids: vec![],
            fluid_temperatures: Default::default(),
            external_items: vec![],
            external_fluids: vec![],
            target_outputs: vec![],
            overflow_items: vec![],
            overflow_fluids: vec![],
            terrain_demand_items: vec![],
            terrain_demand_fluids: vec![],
            converted_terrain_mechanics: vec![],
            bus_opt: Default::default(),
            cold_start_loops: vec![],
        };
        let mut layout = LayoutReport {
            bounding_box: (0, 0, 5, lanes.len() as i32),
            ..Default::default()
        };
        let direction = Direction::East.as_u8();
        for (i, &(item, rate)) in lanes.iter().enumerate() {
            let y = i as i32;
            plan.bus_opt.item_tracks.push(BusTrack {
                track_id: i,
                resource: item.into(),
                is_fluid: false,
                direction,
                rate_per_sec: rate,
                physical_row: i,
                start_cut: 0,
                end_cut: 0,
                is_overflow: rate == 0.,
            });
            layout.bus_item_lanes.push(BusLaneSummary {
                item: item.into(),
                lane_index: i,
                path: vec![(0, y), (5, y)],
                physical_row: i,
                belt_checkpoints: vec![],
                direction,
                y,
                x_start: 0,
                x_end: 5,
                rate_per_sec: rate,
                is_overflow: rate == 0.,
            });
        }
        (plan, layout)
    }

    #[test]
    fn key_includes_direction_and_quality_without_netting_or_penalizing_relief_and_pipes() {
        let (mut p, mut l) = fixture(&[
            ("iron", 20.),
            ("iron", 20.),
            ("iron@rare", 2.),
            ("slag", 0.),
        ]);
        p.external_items = vec![("iron".into(), 40.), ("iron@rare".into(), 2.)];
        p.target_outputs = vec![
            ("iron".into(), 14.),
            ("iron".into(), 7.),
            ("fluid:iron".into(), 9000.),
        ];
        p.overflow_items = vec![("slag".into(), 0.)];
        l.bus_fluid_lanes.push(FluidLaneSummary {
            inlet_side: None,
            fluid: "iron".into(),
            path: vec![(0, 4), (5, 4)],
            physical_row: 4,
            y: 4,
            x_start: 0,
            x_end: 5,
            rate_per_sec: 9000.,
            is_overflow: false,
        });
        let result = measure(&p, &l, &LayoutOptions::default());
        assert!(result.complete);
        assert_eq!((result.input_ports, result.output_ports), (3, 4));
        assert_eq!(
            (
                result.minimum_belts,
                result.actual_belts,
                result.extra_belts
            ),
            (4, 5, 1)
        );
        assert_eq!(result.items.len(), 3);
        let iron = result.items.iter().find(|x| x.output).unwrap();
        assert_eq!(
            (iron.rate, iron.minimum_belts, iron.actual_belts),
            (21., 1, 2)
        );

        // Two side loads share their final tile. Count the physical outlet once.
        l.bus_item_lanes[1].path[1] = (5, 0);
        assert!(measure(&p, &l, &LayoutOptions::default()).is_minimal());
    }

    #[test]
    fn aggregate_lanes_across_panels_before_rounding() {
        let (mut plan, mut layout) = fixture(&[("ore", 20.), ("ore", 20.)]);
        plan.external_items = vec![("ore".into(), 40.)];
        for i in 0..2 {
            plan.bus_opt.item_tracks[i].start_cut = i;
            plan.bus_opt.lines.push(ProductionLine {
                branches: i..i + 1,
                external_items: vec![("ore".into(), 20.)],
                external_fluids: vec![],
                targets: vec![],
                terrain_demand_items: vec![],
                allocation: Default::default(),
            });
            layout.line_bounds.push((0, i as i32, 5, i as i32));
        }
        let stacked = LayoutOptions {
            belt_stack_size: 2,
            ..Default::default()
        };
        let b = measure(&plan, &layout, &stacked);
        assert!(b.complete);
        assert_eq!((b.minimum_belts, b.extra_belts), (1, 1));
        assert!(measure(&plan, &layout, &LayoutOptions::default()).is_minimal());
        layout.line_bounds.pop();
        assert!(!measure(&plan, &layout, &stacked).complete);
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
