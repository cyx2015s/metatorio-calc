//! Connect branch terminals to the belt lanes carrying their signed bus transfer.
use super::{BeltSpec, BusFabric, BusTrack, Direction, GridBuilder, LayoutError};
use std::collections::BTreeMap;

pub(super) struct ItemPort<'a> {
    pub item: &'a str,
    pub rate: f64,
    pub x: i32,
}

pub(super) struct ItemRouter<'a> {
    tracks: BTreeMap<&'a str, Vec<&'a BusTrack>>,
    flow: BTreeMap<String, f64>,
    capacity: f64,
}

impl<'a> ItemRouter<'a> {
    pub(super) fn new(tracks: &'a [BusTrack], external: &[(String, f64)], capacity: f64) -> Self {
        let mut by_item = BTreeMap::<_, Vec<_>>::new();
        for track in tracks {
            by_item
                .entry(track.resource.as_str())
                .or_default()
                .push(track);
        }
        Self {
            tracks: by_item,
            flow: external.iter().cloned().collect(),
            capacity,
        }
    }

    pub(super) fn has_multiple_tracks(&self, item: &str) -> bool {
        self.tracks.get(item).is_some_and(|t| t.len() > 1)
    }

    // Each lane carries one belt-width band of the signed cut flow. A single
    // terminal fits on a belt, so its change can intersect at most two bands.
    fn transfer(&mut self, port: &ItemPort) -> Result<Vec<&'a BusTrack>, LayoutError> {
        let missing = || LayoutError::ItemTrackCapacity(port.item.to_owned());
        let tracks = self.tracks.get(port.item).ok_or_else(missing)?;
        let net = self.flow.entry(port.item.to_owned()).or_default();
        let before = *net;
        *net += port.rate;
        let (lo, hi) = (before.min(*net), before.max(*net));
        let mut chosen = Vec::new();
        let mut covered = 0.0;
        for (dir, start, end) in [(Direction::West, -hi, -lo), (Direction::East, lo, hi)] {
            for (i, &track) in tracks.iter().filter(|t| t.dir() == dir).enumerate() {
                let low = i as f64 * self.capacity;
                let overlap = end.min(low + self.capacity) - start.max(low);
                if overlap > 1e-9 {
                    chosen.push(track);
                    covered += overlap;
                }
            }
        }
        if chosen.len() == 2 && chosen[0].dir() == chosen[1].dir() && port.rate < 0.0 {
            chosen.reverse();
        }
        if chosen.is_empty() && port.rate.abs() < 1e-6 {
            return Ok(vec![tracks[0]]);
        }
        if chosen.is_empty() || chosen.len() > 2 || (covered - port.rate.abs()).abs() > 1e-6 {
            return Err(missing());
        }
        Ok(chosen)
    }

    pub(super) fn connect_branch(
        &mut self,
        grid: &mut GridBuilder,
        bus: &mut BusFabric,
        spec: &BeltSpec,
        ports: &[ItemPort],
        fluid_columns: &[i32],
        local_top: i32,
        right_end: i32,
    ) -> Result<i32, LayoutError> {
        let bus_top = bus.y_bus_end();
        let adapter = local_top != bus_top;
        let mut end = right_end;
        for (i, port) in ports.iter().enumerate() {
            let tracks = self.transfer(port)?;
            let input = port.rate < 0.0;
            let a = if adapter {
                right_end + 5 + 8 * i as i32
            } else {
                port.x
            };
            for (j, track) in tracks.iter().enumerate() {
                let x = a + j as i32 * 4;
                if input {
                    bus.tap_item(grid, track, x)?;
                } else {
                    bus.feed_item(grid, track, x)?;
                }
            }
            if adapter {
                let dir = if input {
                    Direction::South
                } else {
                    Direction::North
                };
                grid.place_belt_spec(spec, a, bus_top, dir)?;
                grid.place_belt_spec(spec, a, bus_top + 1, dir)?;
                if tracks.len() == 2 {
                    grid.place_belt_spec(spec, a + 4, bus_top, dir)?;
                    for x in a + 1..=a + 4 {
                        let facing = match (input, x - a) {
                            (true, 1) => Direction::South,
                            (true, _) => Direction::West,
                            (false, 4) => Direction::North,
                            (false, _) => Direction::East,
                        };
                        grid.place_belt_spec(spec, x, bus_top + 1, facing)?;
                    }
                    let priority = if input { "right" } else { "left" };
                    grid.place_rect(&spec.splitter_name, a, bus_top + 2, 2, 1, Some(dir), |e| {
                        e.output_priority = Some(priority.into());
                        e.input_priority = Some(priority.into());
                    })?;
                } else {
                    grid.place_belt_spec(spec, a, bus_top + 2, dir)?;
                }
                let row = bus_top + 5 + i as i32 * 3;
                let horizontal = if input {
                    Direction::West
                } else {
                    Direction::East
                };
                for x in port.x..=a {
                    let turns = if input { x == port.x } else { x == a };
                    grid.place_belt_spec(spec, x, row, if turns { dir } else { horizontal })?;
                }
                end = a + 5;
            }
        }
        if adapter {
            // All crossing rows are now occupied. Pair underground endpoints on
            // either side of each crossing, with room for the turn at either end.
            for (i, port) in ports.iter().enumerate() {
                let a = right_end + 5 + 8 * i as i32;
                let row = bus_top + 5 + i as i32 * 3;
                let dir = if port.rate < 0.0 {
                    Direction::South
                } else {
                    Direction::North
                };
                vertical_belts(grid, spec, a, bus_top + 3, row, dir)?;
                vertical_belts(grid, spec, port.x, row + 1, local_top, dir)?;
            }
            for &x in fluid_columns {
                let mut y = bus_top + 1;
                while y <= local_top {
                    if !grid.is_free(x, y + 1) && y < local_top {
                        grid.place_pipe_to_ground(x, y, Direction::North)?;
                        grid.place_pipe_to_ground(x, y + 2, Direction::South)?;
                        y += 3;
                    } else {
                        grid.place_pipe(x, y)?;
                        y += 1;
                    }
                }
            }
        }
        Ok(end)
    }
}

fn vertical_belts(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    x: i32,
    mut y: i32,
    end: i32,
    dir: Direction,
) -> Result<(), LayoutError> {
    let (top, bottom) = if dir == Direction::South {
        ("input", "output")
    } else {
        ("output", "input")
    };
    while y < end {
        if y + 1 < end && !grid.is_free(x, y + 1) {
            grid.place_underground_spec(spec, x, y, dir, top)?;
            grid.place_underground_spec(spec, x, y + 2, dir, bottom)?;
            y += 3;
        } else {
            grid.place_belt_spec(spec, x, y, dir)?;
            y += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transfer_uses_each_parallel_or_opposing_track_it_crosses() {
        let tracks = [Direction::East, Direction::East, Direction::West]
            .into_iter()
            .enumerate()
            .map(|(track_id, dir)| BusTrack {
                track_id,
                resource: "ore".into(),
                is_fluid: false,
                direction: dir.as_u8(),
                rate_per_sec: 30.0,
                physical_row: track_id,
                start_cut: 0,
                end_cut: 1,
                is_overflow: false,
            })
            .collect::<Vec<_>>();
        let mut router = ItemRouter::new(&tracks, &[("ore".into(), 45.0)], 30.0);
        let mut transfer = |rate| {
            router
                .transfer(&ItemPort {
                    item: "ore",
                    x: 0,
                    rate,
                })
                .unwrap()
                .iter()
                .map(|t| t.track_id)
                .collect::<Vec<_>>()
        };
        // 45 -> 25 crosses the seam between two eastbound belts.
        assert_eq!(transfer(-20.0), [1, 0]);
        assert_eq!(transfer(20.0), [0, 1]);
        assert_eq!(transfer(-30.0), [1, 0]);
        // 15 -> -5 consumes eastbound supply and westbound feedback.
        assert_eq!(transfer(-20.0), [2, 0]);
        assert_eq!(transfer(20.0), [2, 0]);
    }
}
