//! Lift physical contacts into directed item-lane connections for material tracing.
use super::{Edge, Graph, INSERTER_CONTACT, RECYCLER_CHUTE, UNDERGROUND_BELT_PORT, dir};
use crate::belt_lanes::{BeltSide, LaneConnection};
use crate::belt_routing::BeltPort;
use crate::schema::BlueprintEntity;
use crate::{BeltSpec, FluidPortRegistry};
use std::collections::HashMap;

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
pub(super) struct Point(pub u32, pub Option<BeltSide>);

pub(super) struct Lanes {
    belts: HashMap<u32, BeltPort>,
    pub outgoing: HashMap<Point, Vec<(Point, Edge)>>,
    pub incoming: HashMap<Point, Vec<(Point, Edge)>>,
}

fn chute_side(
    machine: &BlueprintEntity,
    belt: &BlueprintEntity,
    ports: &FluidPortRegistry,
) -> Option<BeltSide> {
    let (x, y) = ports.direct_drop_position(
        &machine.name,
        (machine.position.x, machine.position.y),
        dir(machine),
    )?;
    // Project the exact landing point onto the belt's right-hand normal.
    let (dx, dy) = dir(belt).delta();
    let offset = (x - belt.position.x) * f64::from(-dy) + (y - belt.position.y) * f64::from(dx);
    if offset.abs() < 1e-7 {
        None
    } else if offset < 0. {
        Some(BeltSide::Left)
    } else {
        Some(BeltSide::Right)
    }
}

impl Lanes {
    pub fn points(&self, id: u32) -> impl Iterator<Item = Point> {
        let belt = self.belts.contains_key(&id);
        [
            Point(id, belt.then_some(BeltSide::Left)),
            Point(id, Some(BeltSide::Right)),
        ]
        .into_iter()
        .take(if belt { 2 } else { 1 })
    }

    // A broken return can still supply every pickup on its first
    // pass. Check both lanes using the physical connections, including
    // the effect of side loads on bends. Ignore inserter pick-ups.
    pub(super) fn returns_to_both_lanes(&self, id: u32) -> bool {
        if self.belts.get(&id) != Some(&BeltPort::Surface) {
            return false;
        }
        self.points(id).all(|start| {
            let mut cursor = start;
            let mut seen = std::collections::HashSet::new();
            while seen.insert(cursor.0) {
                let mut next = self
                    .outgoing
                    .get(&cursor)
                    .into_iter()
                    .flatten()
                    .filter(|(q, _)| q.1.is_some());
                let Some(&(q, _)) = next.next() else {
                    return false;
                };
                if next.next().is_some()
                    || q.1 != start.1
                    || self.belts.get(&q.0) != Some(&BeltPort::Surface)
                {
                    return false;
                }
                cursor = q;
            }
            cursor == start && seen.len() >= 4
        })
    }

    pub(super) fn new(
        graph: &Graph,
        entities: &HashMap<u32, &BlueprintEntity>,
        spec: &BeltSpec,
        ports: &FluidPortRegistry,
    ) -> Self {
        let belts = entities
            .iter()
            .filter_map(|(&id, e)| BeltPort::from_entity(e, spec).map(|b| (id, b)))
            .collect();
        let mut lanes = Self {
            belts,
            outgoing: HashMap::new(),
            incoming: HashMap::new(),
        };
        // A surface tile bends only when it has exactly one incoming belt and
        // that belt enters from a side. Inserter drops do not straighten a bend.
        let mut entrances = HashMap::<u32, u16>::new();
        for &(from, to) in &graph.edges {
            if from.1 < UNDERGROUND_BELT_PORT
                && to.1 < UNDERGROUND_BELT_PORT
                && lanes.belts.get(&to.0) == Some(&BeltPort::Surface)
            {
                *entrances.entry(to.0).or_default() |= 1 << (to.1 % 4);
            }
        }
        for &edge @ (from, to) in &graph.edges {
            let relative = to.1 % 4;
            let near = BeltSide::receiving_side(relative);
            let bend = entrances.get(&to.0).and_then(|&mask| match mask {
                2 => Some(1_u16),
                8 => Some(3_u16),
                _ => None,
            });
            let receiver = lanes.belts.get(&to.0).copied();
            let connection = match (receiver, near) {
                (Some(BeltPort::UndergroundInput), Some(side)) => LaneConnection::Hood {
                    open: side.opposite(),
                    destination: side,
                },
                (Some(BeltPort::UndergroundOutput), Some(side)) => LaneConnection::Hood {
                    open: side,
                    destination: side,
                },
                (Some(BeltPort::Surface), Some(side)) if bend.is_none() => {
                    LaneConnection::SideLoad(side)
                }
                _ => LaneConnection::Continuous,
            };
            let drop_side = if to.1 >= INSERTER_CONTACT && to.1 < RECYCLER_CHUTE {
                // The far lane of a curve is relative to its diagonal tangent.
                near.or_else(|| {
                    bend.and_then(|entry| BeltSide::receiving_side((relative + 4 - entry) % 4))
                })
                .map_or(BeltSide::Right, BeltSide::opposite)
            } else {
                BeltSide::Right
            };
            let mut add = |a: Point, b: Point| {
                lanes.outgoing.entry(a).or_default().push((b, edge));
                lanes.incoming.entry(b).or_default().push((a, edge));
            };
            match (lanes.belts.contains_key(&from.0), receiver.is_some()) {
                (true, true) => {
                    for side in BeltSide::BOTH {
                        if let Some(dest) = connection.destination(side) {
                            add(Point(from.0, Some(side)), Point(to.0, Some(dest)));
                        }
                    }
                }
                (true, false) => {
                    // An inserter can pick up from either lane.
                    for side in BeltSide::BOTH {
                        add(Point(from.0, Some(side)), Point(to.0, None));
                    }
                }
                (false, true) if from.1 == RECYCLER_CHUTE => {
                    // A row of chutes cannot borrow capacity from the other
                    // lane. Retain both possibilities on curved or special
                    // tiles and for a prototype landing on the center line.
                    if receiver == Some(BeltPort::Surface)
                        && bend.is_none()
                        && let Some(side) = chute_side(entities[&from.0], entities[&to.0], ports)
                    {
                        add(Point(from.0, None), Point(to.0, Some(side)));
                    } else {
                        for side in BeltSide::BOTH {
                            add(Point(from.0, None), Point(to.0, Some(side)));
                        }
                    }
                }
                (false, true) => add(Point(from.0, None), Point(to.0, Some(drop_side))),
                (false, false) => add(Point(from.0, None), Point(to.0, None)),
            }
        }
        lanes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::belt_lanes::BeltSide::{Left, Right};
    use crate::layout::GridBuilder;
    use crate::schema::Direction::{East, North, South, West};
    use crate::topology::{Geometry, network};
    use crate::{Blueprint, FluidPortRegistry, LayoutOptions};
    use std::collections::HashSet;

    fn trace(grid: GridBuilder, offset: f64) -> Lanes {
        let opt = LayoutOptions::default();
        let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
            "furnace": {"recycler": {"vector_to_place_result": [-0.35, offset]}}
        }));
        let mut bp = Blueprint::new("chute lanes", None, vec![]);
        bp.entities = grid.entities;
        let physical = network(&bp, &Geometry::new_opt(None, &opt), &ports, &opt).unwrap();
        let ids = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
        Lanes::new(&physical.belts, &ids, &opt.effective_belt_spec(), &ports)
    }

    #[test]
    fn facing_chutes_use_opposite_lanes_and_parallel_chutes_share_one() {
        let spec = LayoutOptions::default().effective_belt_spec();
        for (direction, west, east) in [(North, Left, Right), (South, Right, Left)] {
            let mut grid = GridBuilder::new();
            let a = grid
                .place_rect("recycler", -5, -4, 4, 2, Some(East), |_| {})
                .unwrap();
            let b = grid
                .place_rect("recycler", 0, -4, 4, 2, Some(West), |_| {})
                .unwrap();
            let c = grid
                .place_rect("recycler", -5, -2, 4, 2, Some(East), |_| {})
                .unwrap();
            for y in -4..=-2 {
                grid.place_belt_spec(&spec, -1, y, direction).unwrap();
            }
            let lanes = trace(grid, -2.3);
            for (id, side) in [(a, west), (b, east), (c, west)] {
                let contacts = &lanes.outgoing[&Point(id, None)];
                assert_eq!(contacts.len(), 1);
                assert_eq!(contacts[0].0.1, Some(side));
            }
        }
    }

    #[test]
    fn chute_lane_follows_the_prototype_bias_only_on_straight_surface_belts() {
        let spec = LayoutOptions::default().effective_belt_spec();
        let sides = |offset, bend| {
            let mut grid = GridBuilder::new();
            let id = grid
                .place_rect("recycler", -4, 0, 4, 2, Some(East), |_| {})
                .unwrap();
            grid.place_belt_spec(&spec, 0, 0, North).unwrap();
            if bend {
                grid.place_belt_spec(&spec, 1, 0, West).unwrap();
            }
            let lanes = trace(grid, offset);
            lanes.outgoing[&Point(id, None)]
                .iter()
                .map(|(p, _)| p.1.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(sides(-2.3, false), [Left]);
        assert_eq!(sides(-2.7, false), [Right]);
        assert_eq!(sides(-2.5, false), [Left, Right]);
        assert_eq!(sides(-2.3, true), [Left, Right]);
    }

    #[test]
    fn opposite_side_loads_stay_separate_through_splitter_hood_and_bend() {
        let opt = LayoutOptions::default();
        let spec = opt.effective_belt_spec();
        let mut grid = GridBuilder::new();
        let north = grid.place_belt_spec(&spec, 0, -1, South).unwrap();
        let south = grid.place_belt_spec(&spec, 0, 1, North).unwrap();
        let merge = grid.place_belt_spec(&spec, 0, 0, East).unwrap();
        grid.place_horiz_splitter_spec(&spec, 1, 0, East, None, None)
            .unwrap();
        grid.place_belt_spec(&spec, 2, 0, East).unwrap();
        // Eastbound left lane is exposed at the north half of the southbound entrance.
        grid.place_underground_spec(&spec, 3, 0, South, "input")
            .unwrap();
        grid.place_underground_spec(&spec, 3, 3, South, "output")
            .unwrap();
        let bend = grid.place_belt_spec(&spec, 3, 4, East).unwrap();
        let mut bp = Blueprint::new("lane separator", None, vec![]);
        bp.entities = grid.entities;
        let physical = network(
            &bp,
            &Geometry::new_opt(None, &opt),
            &FluidPortRegistry::default(),
            &opt,
        )
        .unwrap();
        let ids = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
        let lanes = Lanes::new(&physical.belts, &ids, &spec, &FluidPortRegistry::default());
        let reachable = |source| {
            let mut seen = HashSet::new();
            let mut queue: Vec<_> = lanes.points(source).collect();
            while let Some(p) = queue.pop() {
                if seen.insert(p) {
                    queue.extend(
                        lanes
                            .outgoing
                            .get(&p)
                            .into_iter()
                            .flatten()
                            .map(|&(q, _)| q),
                    );
                }
            }
            seen
        };
        let top = reachable(north);
        let bottom = reachable(south);
        assert!(top.contains(&Point(merge, Some(Left))));
        assert!(!top.contains(&Point(merge, Some(Right))));
        assert!(bottom.contains(&Point(merge, Some(Right))));
        assert!(!bottom.contains(&Point(merge, Some(Left))));
        assert!(top.contains(&Point(bend, Some(Right))));
        assert!(!top.contains(&Point(bend, Some(Left))));
        assert!(!lanes.points(bend).any(|point| bottom.contains(&point)));
        assert!(
            crate::verify_blueprint(&bp, &opt)
                .unpaired_undergrounds
                .is_empty()
        );
    }
}
