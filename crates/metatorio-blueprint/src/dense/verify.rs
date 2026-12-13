//! Capacity audit of the emitted, straight-belt dense rows. The common
//! verifier checks physical paths. Reachability alone can count one
//! handoff towards several simultaneous transfers or overload one belt side.
use super::machines::Machines;
use super::transport_lanes::{Lanes, Point};
use super::{
    Blueprint, BlueprintEntity, BusPlan, Direction, FluidPortRegistry, LayoutOptions, Tile,
};
use crate::LayoutReport;
use crate::belt_lanes::{BeltSide, lane_capacity};
use std::collections::HashMap;

const EPS: f64 = 1e-8;

/// Each machine output, input and physical port has a prescribed flow.
/// Items have disjoint networks: each producer and each belt carries one
/// item; every arm therefore has exactly one capacity edge.
pub(super) fn audit(
    bp: &Blueprint,
    plan: &BusPlan,
    layout: &LayoutReport,
    options: &LayoutOptions,
    ports: &FluidPortRegistry,
    machines: &Machines<'_>,
    tiles: &HashMap<Tile, &BlueprintEntity>,
    lanes: &Lanes,
) -> Vec<String> {
    let spec = options.effective_belt_spec();
    let mut flow = Flow::default();
    let mut supply = HashMap::new();
    let mut demand = HashMap::new();
    for e in &bp.entities {
        let id = e.entity_number;
        let Some(b) = machines.get(&id) else { continue };
        let [(item, output)] = b.item_outputs.as_slice() else {
            return vec![format!("dense: expected a single product at #{}", id)];
        };
        if b.machine_count == 0 {
            return vec![format!("dense: zero machine count at #{id}")];
        }
        let count = b.machine_count as f64;
        let node = flow.node(output / count, item);
        supply.insert(id, (item.as_str(), node));
        for (item, input) in &b.item_inputs {
            demand.insert(
                (Point(id, None), item.as_str()),
                flow.node(-input / count, item),
            );
        }
    }

    // A straight input can use its full belt. Each output arm can only
    // reach its far side, determined by the actual inserter orientation.
    for (lane, terminal) in layout
        .bus_item_lanes
        .iter()
        .zip(layout.terminals(plan).items)
    {
        let item = lane.item.as_str();
        let inlet = terminal.input.map(|rate| flow.node(rate, item));
        let outlet = terminal.output.map(|rate| {
            let exit = flow.node(-rate, item);
            BeltSide::BOTH.map(|side| {
                let node = flow.node(0., item);
                flow.link(node, exit, lane_capacity(spec.items_per_sec));
                (side, node)
            })
        });
        if terminal.input.is_some_and(|r| r > spec.items_per_sec + EPS) {
            return vec![format!(
                "dense: {item} input exceeds belt capacity at y={}",
                lane.y
            )];
        }
        for x in lane.x_start..=lane.x_end {
            let Some(belt) = tiles.get(&(x, lane.y)) else {
                return vec![format!("dense: missing {item} belt at ({x},{})", lane.y)];
            };
            if belt.name != spec.belt_name || super::dir(belt) != Direction::East {
                return vec![format!("dense: unexpected {item} belt at ({x},{})", lane.y)];
            }
            if let Some(node) = inlet {
                supply.insert(belt.entity_number, (item, node));
            }
            if let Some(sides) = outlet {
                for (side, node) in sides {
                    demand.insert((Point(belt.entity_number, Some(side)), item), node);
                }
            }
        }
    }

    for arm in &bp.entities {
        if ports.inserter_reach(&arm.name).is_none() {
            continue;
        }
        let hand = Point(arm.entity_number, None);
        // Both sides of a pickup refer to the same supply. Use one edge
        // per arm even when the topology graph exposes both belt sides.
        let Some(&(from, _)) = lanes.incoming.get(&hand).and_then(|v| v.first()) else {
            continue;
        };
        let Some(&(to, _)) = lanes.outgoing.get(&hand).and_then(|v| v.first()) else {
            continue;
        };
        if !machines.contains_key(&from.0) && !machines.contains_key(&to.0) {
            continue; // sandbox feeder
        }
        let Some(&(item, source)) = supply.get(&from.0) else {
            return vec![format!(
                "dense: unregistered pickup at arm #{}",
                arm.entity_number
            )];
        };
        let Some(&target) = demand.get(&(to, item)) else {
            return vec![format!(
                "dense: unexpected {item} at arm #{}",
                arm.entity_number
            )];
        };
        if to.1.is_some() && ports.arm_stack_limit(&arm.name) < options.belt_stack_size {
            return vec![format!(
                "dense: output arm #{} cannot stack {} high",
                arm.entity_number, options.belt_stack_size
            )];
        }
        if arm.use_filters == Some(true)
            && !arm
                .filters
                .iter()
                .any(|f| super::item_matches(item, &f.name, f.quality.as_deref()))
        {
            continue;
        }
        let rate =
            ports.arm_rate_with_limit(&arm.name, options.tech_bonuses, arm.override_stack_size);
        flow.link(source, target, rate);
    }
    match flow.deficit() {
        None => vec![],
        Some((item, amount)) => vec![format!(
            "dense: {item} has {amount:.6}/s unmatched between machines, inserters and belt sides"
        )],
    }
}

#[derive(Default)]
struct Flow<'a> {
    balance: Vec<f64>,
    item: Vec<&'a str>,
    adjacent: Vec<Vec<usize>>,
    // Forward and reverse arcs are consecutive, so swapping ends is i ^ 1.
    arcs: Vec<(usize, f64)>,
}

impl<'a> Flow<'a> {
    fn node(&mut self, amount: f64, item: &'a str) -> usize {
        self.balance.push(amount);
        self.item.push(item);
        self.adjacent.push(Vec::new());
        self.balance.len() - 1
    }

    fn link(&mut self, source: usize, target: usize, capacity: f64) {
        self.adjacent[source].push(self.arcs.len());
        self.arcs.push((target, capacity));
        self.adjacent[target].push(self.arcs.len());
        self.arcs.push((source, 0.));
    }

    /// Augment from each surplus node to any unsatisfied demand. Reverse
    /// arcs can reroute previous assignments when a later machine has no
    /// other reachable consumer. Use iterative walks even for long rows.
    fn deficit(mut self) -> Option<(&'a str, f64)> {
        let mut parent = vec![usize::MAX; self.balance.len()];
        let mut queue = Vec::new();
        for start in 0..self.balance.len() {
            while self.balance[start] > EPS {
                for node in queue.drain(..) {
                    parent[node] = usize::MAX;
                }
                queue.push(start);
                let mut index = 0;
                let mut end = start;
                'search: while index < queue.len() {
                    let node = queue[index];
                    index += 1;
                    for &arc in &self.adjacent[node] {
                        let (next, cap) = self.arcs[arc];
                        if cap <= EPS || next == start || parent[next] != usize::MAX {
                            continue;
                        }
                        parent[next] = arc;
                        queue.push(next);
                        if self.balance[next] < -EPS {
                            end = next;
                            break 'search;
                        }
                    }
                }
                if end == start {
                    return Some((self.item[start], self.balance[start]));
                }
                let mut amount = self.balance[start].min(-self.balance[end]);
                let mut node = end;
                while node != start {
                    let edge = parent[node];
                    amount = amount.min(self.arcs[edge].1);
                    node = self.arcs[edge ^ 1].0;
                }
                self.balance[start] -= amount;
                self.balance[end] += amount;
                while end != start {
                    let edge = parent[end];
                    self.arcs[edge].1 -= amount;
                    self.arcs[edge ^ 1].1 += amount;
                    end = self.arcs[edge ^ 1].0;
                }
            }
        }
        self.balance.iter().enumerate().find_map(|(i, &remaining)| {
            (remaining.abs() > EPS).then_some((self.item[i], remaining.abs()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{BranchLayoutSummary, BusLaneSummary, GridBuilder};

    #[test]
    fn reachability_alone_does_not_prove_a_single_sided_output_fits() {
        let plan = crate::tests::many_plan(1, 1);
        let branch = &plan.branches[0];
        let mut options = LayoutOptions::default();
        let mut spec = options.effective_belt_spec();
        spec.items_per_sec = 1.5;
        options.belt_spec = Some(spec.clone());
        let mut layout = LayoutReport {
            dense: true,
            ..Default::default()
        };
        layout.branch_layouts.push(BranchLayoutSummary {
            recipe: branch.recipe.clone(),
            machine: branch.machine.clone(),
            machine_count: 1,
            exact_machines: 1.,
            beacon_count: 0,
            x_start: 0,
            x_end: 2,
            machine_rows: Some((2, 4)),
            is_double_row: false,
            used_free_routing: false,
            rotated: false,
        });
        let mut grid = GridBuilder::new();
        grid.place_rect(&branch.machine, 0, 2, 3, 3, None, |e| {
            e.recipe = Some(branch.recipe.clone())
        })
        .unwrap();
        for (item, y) in [("in-00", 0), ("out", 6)] {
            let i = plan
                .bus_opt
                .item_tracks
                .iter()
                .position(|t| t.resource == item)
                .unwrap();
            let track = &plan.bus_opt.item_tracks[i];
            grid.place_belt_spec(&spec, 0, y, Direction::East).unwrap();
            layout.bus_item_lanes.push(BusLaneSummary {
                item: item.into(),
                lane_index: i,
                path: vec![(0, y)],
                physical_row: i,
                belt_checkpoints: vec![],
                direction: Direction::East.as_u8(),
                y,
                x_start: 0,
                x_end: 0,
                rate_per_sec: track.rate_per_sec,
                is_overflow: false,
            });
            grid.place_rect(
                &options.inserter_name,
                0,
                if y == 0 { 1 } else { 5 },
                1,
                1,
                Some(Direction::North),
                |_| {},
            )
            .unwrap();
        }
        let mut bp = Blueprint::new("test", None, vec![]);
        bp.entities = grid.entities;
        let check = |options: &LayoutOptions| {
            super::super::verify_item_transport(&bp, &plan, &layout, &Default::default(), options)
        };
        let errors = check(&options);
        assert!(
            errors.iter().any(|e| e.contains("out has 0.250000")),
            "{errors:?}"
        );
        options.belt_spec.as_mut().unwrap().items_per_sec = 2.;
        assert_eq!(check(&options), Vec::<String>::new());
        options.belt_spec.as_mut().unwrap().items_per_sec = 0.08;
        assert!(
            check(&options)
                .iter()
                .any(|e| e.contains("input exceeds belt capacity"))
        );
    }

    #[test]
    fn direct_transfer_can_reassign_shared_consumers() {
        let mut flow = Flow::default();
        // B can reach either consumer and is processed first. Reaching
        // full throughput requires rerouting one of its deliveries to Y.
        let [b, a, c, x, y] = [2., 2., 2., -3., -3.].map(|n| flow.node(n, "wire"));
        flow.link(b, x, 2.);
        flow.link(b, y, 2.);
        flow.link(a, x, 2.);
        flow.link(c, y, 2.);
        assert_eq!(flow.deficit(), None);
    }

    #[test]
    fn one_side_cannot_borrow_capacity_from_the_other() {
        let mut flow = Flow::default();
        let [a, b, left, right, out] = [20., 10., 0., 0., -30.].map(|n| flow.node(n, "plate"));
        flow.link(a, left, 30.);
        flow.link(b, right, 30.);
        flow.link(left, out, 15.);
        flow.link(right, out, 15.);
        assert_eq!(flow.deficit(), Some(("plate", 5.)));
    }
}
