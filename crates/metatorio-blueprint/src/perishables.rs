//! End-of-line cleanup for perishable ingredients. Spoiled material can be
//! ejected through a machine's ordinary product inserter too, including onto
//! a catalyst belt whose own item has no spoil result.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::{
    BeltSpec, BusLaneSummary, BusPlan, Direction, FluidPortRegistry, GridBuilder, ItemFilter,
    LayoutError, parse_item_signal,
};

pub(super) struct Cleanup<'a> {
    ports: &'a FluidPortRegistry,
    products: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Cleanup<'a> {
    pub(super) fn new(plan: &'a BusPlan, ports: &'a FluidPortRegistry) -> Self {
        let mut products = BTreeMap::<&str, BTreeSet<&str>>::new();
        for b in &plan.branches {
            let waste: BTreeSet<_> = b
                .item_inputs
                .iter()
                .chain(&b.item_outputs)
                .filter_map(|(k, _)| ports.spoil_result(k))
                .collect();
            for (item, _) in &b.item_outputs {
                if ports.spoil_ticks(item).is_some() && !waste.is_empty() {
                    products.entry(item).or_default().extend(&waste);
                }
            }
        }
        Self { ports, products }
    }

    /// A burner may eject spoiled fuel onto its ordinary output belt. A
    /// passing inserter can miss a fast stack, so positively filter the
    /// product on the final straight *before* the player's export port.
    /// Preserve the belt ID for the recorded bus path and adjust its half.
    pub(super) fn sort_exports(
        &self,
        grid: &mut GridBuilder,
        spec: &BeltSpec,
        plan: &BusPlan,
        lanes: &mut [BusLaneSummary],
    ) -> Result<Vec<String>, LayoutError> {
        let mut unsorted = Vec::new();
        for lane in lanes {
            if !self.products.contains_key(lane.item.as_str())
                || lane.direction != Direction::East.as_u8()
                || !plan
                    .bus_opt
                    .item_tracks
                    .get(lane.lane_index)
                    .is_some_and(|track| track.is_overflow || track.end_cut >= plan.branches.len())
                || !plan
                    .target_outputs
                    .iter()
                    .chain(&plan.overflow_items)
                    .chain(&plan.terrain_demand_items)
                    .any(|(k, _)| k == &lane.item)
            {
                continue;
            }
            let y = lane.y;
            let mut placed = false;
            // Keep the terminal and any port helpers intact, and never span
            // a branch takeoff, a bridge, or an unrelated splitter outlet.
            if let Some(arm) = self.ports.cleanup_arm(1) {
                'search: for x in (lane.x_start + 1..lane.x_end).rev() {
                    let Some(e) = grid.entity_at(x, y) else { break };
                    if e.name != spec.belt_name || e.direction != Some(Direction::East.as_u8()) {
                        break;
                    }
                    if x + 3 > lane.x_end {
                        continue;
                    }
                    let id = e.entity_number;
                    for dy in [1, -1] {
                        let row = y + dy;
                        if !(x - 1..=x + 3).all(|cx| grid.belt_tile_is_free(cx, row))
                            || !grid.is_free(x + 1, row + dy)
                        {
                            continue;
                        }
                        let e = &mut grid.entities[id as usize - 1];
                        e.name = spec.splitter_name.clone();
                        e.position.y += f64::from(dy) * 0.5;
                        e.output_priority = Some(if dy == 1 { "left" } else { "right" }.into());
                        e.filter = Some(parse_item_signal(&lane.item));
                        grid.occupied.insert((x, row), id);
                        for (entity, half) in &mut lane.belt_checkpoints {
                            if *entity == id {
                                *half = u16::from(dy < 0);
                            }
                        }
                        grid.place_belt_spec(spec, x + 1, row, Direction::East)?;
                        grid.place_inserter(arm, x + 2, row, Direction::West)?;
                        grid.place_rect("steel-chest", x + 3, row, 1, 1, None, |_| {})?;
                        placed = true;
                        break 'search;
                    }
                }
            }
            if !placed {
                unsorted.push(lane.item.clone());
            }
        }
        Ok(unsorted)
    }

    /// A tail beyond the final pickup can fill with fresh stacks, permanently
    /// trapping trash at the pickup. Both arms must see the very same tile.
    pub(super) fn column(
        &self,
        grid: &mut GridBuilder,
        spec: &BeltSpec,
        x: i32,
        rows: Range<i32>,
        items: &[(String, f64)],
    ) -> Result<(), LayoutError> {
        let mut end = rows.end;
        let mut waste = BTreeSet::new();
        for (item, _) in items {
            if let Some(result) = self.ports.spoil_result(item) {
                waste.insert(result);
            }
            if let Some(others) = self.products.get(item.as_str()) {
                waste.extend(others);
            }
        }
        // Never extract another requested ingredient on a shared belt.
        for (k, _) in items {
            waste.remove(k.split('@').next().unwrap_or(k));
        }
        let arm = self.ports.cleanup_arm(waste.len());
        let turn = items.iter().any(|(k, _)| self.ports.spoils_without_item(k));
        let last = super::last_transfer(grid, self.ports, x, rows.clone(), true);
        let mut tail = None;
        if let Some(y) = last {
            end = y + 1;
            // Eggs produce units, not trash. Stop at the last pickup and
            // turn the final tile outwards. A straight dead end still leaves
            // two positions beyond the long inserter's pickup point.
            if turn {
                tail = [Direction::East, Direction::West]
                    .into_iter()
                    .find(|d| grid.is_free(x + d.delta().0, y));
            }
            if let Some(name) = arm
                && grid.is_free(x, y + 1)
                && grid.is_free(x, y + 2)
            {
                grid.place_rect(name, x, end, 1, 1, Some(Direction::North), |e| {
                    e.use_filters = Some(true);
                    e.filters = waste
                        .iter()
                        .enumerate()
                        .map(|(i, name)| ItemFilter {
                            index: (i + 1) as u32,
                            name: (*name).to_owned(),
                            quality: None,
                        })
                        .collect();
                })?;
                grid.place_rect("steel-chest", x, end + 1, 1, 1, None, |_| {})?;
            }
        }
        for y in rows.start..end {
            let dir = if y + 1 == end {
                tail.unwrap_or(Direction::South)
            } else {
                Direction::South
            };
            grid.place_belt_spec(spec, x, y, dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn an_input_belt_stops_at_its_own_last_pickup() {
    let ports = FluidPortRegistry::default();
    let plan = crate::tests::many_plan(2, 1);
    let mut grid = GridBuilder::new();
    let spec = super::LayoutOptions::default().effective_belt_spec();
    grid.place_inserter("fast-inserter", 2, 3, Direction::West)
        .unwrap();
    grid.place_inserter("long-handed-inserter", 2, 4, Direction::West)
        .unwrap();
    grid.place_inserter("fast-inserter", 2, 5, Direction::East)
        .unwrap();
    let policy = Cleanup::new(&plan, &ports);
    for (i, x) in [1, 0].into_iter().enumerate() {
        policy
            .column(
                &mut grid,
                &spec,
                x,
                1..8,
                &plan.branches[0].item_inputs[i..i + 1],
            )
            .unwrap();
    }
    assert!(grid.entity_at(1, 3).is_some());
    assert!(grid.is_free(1, 4));
    assert!(grid.entity_at(0, 4).is_some());
    assert!(grid.is_free(0, 5));
    assert_eq!(super::last_transfer(&grid, &ports, 1, 1..8, false), Some(5));
}
