use crate::bus_fabric::BeltSpec;
use crate::layout::{GridBuilder, LayoutError};
use crate::schema::{BlueprintEntity, Direction};

pub(crate) type Tile = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteStep {
    Surface {
        x: i32,
        y: i32,
        dir: Direction,
    },
    Underground {
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        dir: Direction,
    },
}

impl RouteStep {
    pub(crate) fn placed_tiles(self) -> impl Iterator<Item = (i32, i32)> {
        let (first, last) = match self {
            Self::Surface { x, y, .. } => ((x, y), None),
            Self::Underground { x0, y0, x1, y1, .. } => ((x0, y0), Some((x1, y1))),
        };
        std::iter::once(first).chain(last)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RoutedNet {
    pub steps: Vec<RouteStep>,
}

impl RoutedNet {
    pub(crate) fn shifted_x(&self, offset: i32) -> Self {
        Self {
            steps: self
                .steps
                .iter()
                .map(|step| match *step {
                    RouteStep::Surface { x, y, dir } => RouteStep::Surface {
                        x: x + offset,
                        y,
                        dir,
                    },
                    RouteStep::Underground {
                        x0,
                        y0,
                        x1,
                        y1,
                        dir,
                    } => RouteStep::Underground {
                        x0: x0 + offset,
                        y0,
                        x1: x1 + offset,
                        y1,
                        dir,
                    },
                })
                .collect(),
        }
    }

    pub(crate) fn clears_existing_tunnels(&self, grid: &GridBuilder, spec: &BeltSpec) -> bool {
        self.steps.iter().all(|step| {
            let RouteStep::Underground {
                x0,
                y0,
                x1,
                y1,
                dir,
            } = *step
            else {
                return true;
            };
            let (dx, dy) = dir.delta();
            let distance = (x1 - x0).abs() + (y1 - y0).abs();
            (1..distance).all(|offset| {
                grid.entity_at(x0 + dx * offset, y0 + dy * offset)
                    .is_none_or(|e| {
                        e.name != spec.underground_name
                            || !crate::topology::same_axis(crate::topology::dir(e), dir)
                    })
            })
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BeltPort {
    Surface,
    UndergroundInput,
    UndergroundOutput,
    Splitter,
}

impl BeltPort {
    pub(crate) fn from_entity(entity: &BlueprintEntity, spec: &BeltSpec) -> Option<Self> {
        let name = entity.name.as_str();
        if name == spec.splitter_name || name.ends_with("splitter") {
            Some(Self::Splitter)
        } else if name == spec.underground_name || name.ends_with("underground-belt") {
            match entity.io_type.as_deref() {
                Some("input") => Some(Self::UndergroundInput),
                Some("output") => Some(Self::UndergroundOutput),
                _ => None,
            }
        } else if name == spec.belt_name || name.ends_with("transport-belt") {
            Some(Self::Surface)
        } else {
            None
        }
    }

    /// Whether the emitter feeds the adjacent tile one step ahead of it.
    pub(crate) fn connects_to(self, travel: Direction, receiver: Self, facing: Direction) -> bool {
        self != Self::UndergroundInput
            && travel != facing.opposite()
            && match receiver {
                Self::Splitter => travel == facing,
                Self::UndergroundOutput => travel != facing,
                _ => true,
            }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LineTile {
    Free,
    #[cfg(test)]
    PreferUnderground,
    Blocked,
    /// A mouth of the same tier and direction can capture a crossing tunnel.
    UndergroundMouth,
}

impl LineTile {
    fn placement_cost(self) -> Option<usize> {
        match self {
            Self::Free => Some(1),
            #[cfg(test)]
            Self::PreferUnderground => Some(5),
            Self::Blocked | Self::UndergroundMouth => None,
        }
    }
}

pub(crate) fn line_tile(
    grid: &GridBuilder,
    spec: &BeltSpec,
    (x, y): Tile,
    dir: Direction,
) -> LineTile {
    if grid.belt_tile_is_free(x, y) {
        LineTile::Free
    } else if grid.entity_at(x, y).is_some_and(|entity| {
        entity.name == spec.underground_name
            && crate::topology::same_axis(crate::topology::dir(entity), dir)
    }) {
        LineTile::UndergroundMouth
    } else {
        LineTile::Blocked
    }
}

/// Find a shortest path through a fixed one-tile corridor. The state is a tile,
/// and each edge places a surface belt or a complete underground pair.
pub(crate) fn route_line(
    start: Tile,
    len: usize,
    dir: Direction,
    max_jump: i32,
    surface_only: Option<Tile>,
    classify: impl Fn(Tile) -> LineTile,
) -> Result<RoutedNet, LayoutError> {
    let (dx, dy) = dir.delta();
    let tile = |offset: usize| (start.0 + dx * offset as i32, start.1 + dy * offset as i32);
    let cells: Vec<_> = (0..len).map(|i| classify(tile(i))).collect();
    let surface_only = surface_only.and_then(|target| (0..len).find(|&i| tile(i) == target));
    let max_jump = max_jump.max(0) as usize;
    let mut best = vec![None; len + 1];
    best[len] = Some((0, len));
    for i in (0..len).rev() {
        let Some(cost) = cells[i].placement_cost() else {
            continue;
        };
        best[i] = best[i + 1].map(|(rest, _)| (cost + rest, i + 1));
        for landing in i + 1..=i.saturating_add(max_jump).min(len - 1) {
            if matches!(cells[landing], LineTile::UndergroundMouth)
                || surface_only.is_some_and(|at| (i..=landing).contains(&at))
            {
                break;
            }
            if landing > i + 1
                && let Some(other_end) = cells[landing].placement_cost()
                && let Some((rest, _)) = best[landing + 1]
            {
                let total = cost + other_end + (landing - i) + rest;
                if best[i].is_none_or(|(current, _)| total < current) {
                    best[i] = Some((total, landing + 1));
                }
            }
        }
    }
    if best[0].is_none() {
        return Err(LayoutError::BlockedBeltRoute {
            start,
            end: tile(len - 1),
        });
    }
    let mut steps = Vec::new();
    let mut i = 0;
    while i < len {
        let (_, next) = best[i].expect("path was found");
        let (x, y) = tile(i);
        if next == i + 1 {
            steps.push(RouteStep::Surface { x, y, dir });
        } else {
            let (x1, y1) = tile(next - 1);
            steps.push(RouteStep::Underground {
                x0: x,
                y0: y,
                x1,
                y1,
                dir,
            });
        }
        i = next;
    }
    Ok(RoutedNet { steps })
}
