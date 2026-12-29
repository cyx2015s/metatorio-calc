//! Cover the machines and arms on a completed layout. A site is a possible
//! top-left pole tile, so a pole may occupy any hole, including an arm slot.
use std::collections::HashMap;

use crate::layout::power::{bridge, extend};
use crate::schema::{Blueprint, BlueprintEntity, WIRE_CONNECTOR_POLE_COPPER};
use crate::{LayoutOptions, verify::top_left};

type Rect = (i32, i32, i32, i32);
type Point = (u32, i32, i32);

#[derive(Clone)]
struct Sites {
    left: i32,
    top: i32,
    cols: i32,
    rows: i32,
    pole: (i32, i32),
    free: Vec<bool>,
}

impl Sites {
    fn xy(&self, id: usize) -> (i32, i32) {
        (
            self.left + id as i32 % self.cols,
            self.top + id as i32 / self.cols,
        )
    }

    fn available(&self, (x, y): (i32, i32)) -> bool {
        let (x, y) = (x - self.left, y - self.top);
        (0..self.cols).contains(&x)
            && (0..self.rows).contains(&y)
            && self.free[(y * self.cols + x) as usize]
    }

    fn range(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> impl Iterator<Item = usize> + use<> {
        let xs = (x0 - self.left).max(0)..(x1 - self.left).min(self.cols);
        let ys = (y0 - self.top).max(0)..(y1 - self.top).min(self.rows);
        let stride = self.cols;
        ys.flat_map(move |y| xs.clone().map(move |x| (y * stride + x) as usize))
    }

    fn block(&mut self, (x, y, w, h): Rect) {
        for i in self.range(x - self.pole.0 + 1, y - self.pole.1 + 1, x + w, y + h) {
            self.free[i] = false;
        }
    }
}

pub(crate) struct Network {
    pub(crate) poles: Vec<Point>,
    pub(crate) wires: Vec<[u32; 4]>,
}

// A short-wire pole can cover all consumers but leave a disconnected
// grid every few machines. Each horizontal gap wider than one wire needs
// its own relay. Try all such gaps before running individual path searches.
fn relay_gaps(sites: &mut Sites, poles: &[Point], reach: f64) -> Vec<(i32, i32)> {
    let mut order: Vec<_> = poles.iter().map(|&(_, x, y)| (x, y)).collect();
    order.sort_unstable();
    let mut relays = Vec::new();
    let (pw, ph) = sites.pole;
    for pair in order.windows(2) {
        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
        if f64::from(x1 - x0) <= reach {
            continue;
        }
        let x = x0 + (x1 - x0) / 2;
        for y in [y0 + (y1 - y0) / 2, y0, y1] {
            if sites.available((x, y))
                && f64::from(x - x0).hypot(f64::from(y - y0)) <= reach
                && f64::from(x - x1).hypot(f64::from(y - y1)) <= reach
            {
                sites.block((x, y, pw, ph));
                relays.push((x, y));
                break;
            }
        }
    }
    relays
}

mod passage;
fn span(p: i32, radius: f64) -> (i32, i32) {
    let half = f64::from(p) / 2.;
    (
        (-radius - half).floor() as i32 + 1,
        (radius - half).ceil() as i32,
    )
}

/// A joined bank can trap a receiver even if every tile outside the
/// bank is empty. Reject that pairing before committing either face.
/// This is only a necessary condition. Sharing sites, connecting the
/// poles, and leaving room for neighbouring banks come later.
pub(super) fn accessible(a: &super::Assembly, options: &LayoutOptions) -> bool {
    let (pw, ph) = options.pole_size();
    if (pw, ph) == (1, 1) {
        // A small pole can still replace a belt tile via passage::openings.
        return true;
    }
    let Some((l, t, r, b)) = a.grid.occupied_bounds() else {
        return true;
    };
    let radius = options.supply_distance();
    let (x0, x1) = span(pw, radius);
    let (y0, y1) = span(ph, radius);
    let possible = |(x, y, w, h): Rect| {
        let (left, right) = (x + x0, x + w + x1);
        let (top, bottom) = (y + y0, y + h + y1);
        if left + pw <= l || right - 1 > r || top + ph <= t || bottom - 1 > b {
            return true;
        }
        (top..bottom).any(|v| {
            (left..right).any(|u| (v..v + ph).all(|j| (u..u + pw).all(|i| a.grid.is_free(i, j))))
        })
    };
    a.machines
        .iter()
        .all(|&(id, w, h)| possible(top_left(&a.grid.entities[id as usize - 1], (w, h))))
        && a.grid
            .entities
            .iter()
            .filter(|e| {
                e.name == options.inserter_name
                    || e.name == options.long_inserter_name
                    || options.output_inserter_name.as_ref() == Some(&e.name)
            })
            .all(|e| possible(top_left(e, (1, 1))))
}

pub(crate) fn cover(
    bounds: Rect,
    obstacles: &[Rect],
    loads: &[Rect],
    first: u32,
    options: &LayoutOptions,
) -> Option<Network> {
    extend_coverage(bounds, obstacles, loads, first, options, &[])
}

pub(super) fn extend_coverage(
    bounds: Rect,
    obstacles: &[Rect],
    loads: &[Rect],
    first: u32,
    options: &LayoutOptions,
    fixed: &[Point],
) -> Option<Network> {
    let (left, top, width, height) = bounds;
    let (pw, ph) = options.pole.as_ref()?.footprint;
    let (cols, rows) = (width - pw + 1, height - ph + 1);
    if cols <= 0 || rows <= 0 {
        return None;
    }
    let mut sites = Sites {
        left,
        top,
        cols,
        rows,
        pole: (pw, ph),
        free: vec![true; cols.checked_mul(rows)? as usize],
    };
    for &rect in obstacles {
        sites.block(rect);
    }

    // The supply square must *strictly* overlap a consumer. Clip the
    // integer interval of valid pole origins for each axis independently.
    let radius = options.supply_distance();
    let ((x0, x1), (y0, y1)) = (span(pw, radius), span(ph, radius));
    let mut serves = vec![Vec::new(); sites.free.len()];
    let mut choices = Vec::with_capacity(loads.len());
    for (i, &(x, y, w, h)) in loads.iter().enumerate() {
        let mut ids = Vec::new();
        for id in sites.range(x + x0, y + y0, x + w + x1, y + h + y1) {
            if sites.free[id] {
                ids.push(id);
                serves[id].push(i);
            }
        }
        if ids.is_empty() {
            return None;
        }
        choices.push((i, ids));
    }

    let select = |sites: &mut Sites, order: &[(usize, Vec<usize>)]| {
        let mut powered = vec![false; loads.len()];
        let mut poles = fixed.to_vec();
        for (i, ids) in order {
            if powered[*i] {
                continue;
            }
            let id = ids
                .iter()
                .copied()
                .filter(|&s| sites.free[s])
                .max_by_key(|&s| {
                    let (x, y) = sites.xy(s);
                    let nearest = fixed
                        .iter()
                        .map(|&(_, a, b)| i64::from(x - a).pow(2) + i64::from(y - b).pow(2))
                        .min()
                        .unwrap_or_default();
                    (serves[s].iter().filter(|&&j| !powered[j]).count(), -nearest)
                })?;
            for &j in &serves[id] {
                powered[j] = true;
            }
            let (x, y) = sites.xy(id);
            sites.block((x, y, pw, ph));
            poles.push((first + (poles.len() - fixed.len()) as u32, x, y));
        }
        Some(poles)
    };

    // Cover the least flexible loads first. A second sweep follows the
    // arm columns from the left so that a hole beside the end machine
    // can cover its neighbour too. Only accept a strict improvement that
    // needs no relays, keeping the original grid intact as a fallback.
    let reach = options.wire_reach();
    choices.sort_unstable_by_key(|(i, ids)| (ids.len(), loads[*i]));
    let mut primary = sites.clone();
    let mut poles = select(&mut primary, &choices)?;
    if fixed.is_empty() && poles.len() > 1 {
        choices.sort_unstable_by_key(|(i, _)| {
            let (x, y, w, h) = loads[*i];
            (w, h, x, y)
        });
        if let Some(trial) = select(&mut sites, &choices)
            && trial.len() < poles.len()
        {
            let wires = extend(&trial, 0, reach, WIRE_CONNECTOR_POLE_COPPER);
            if wires.len() + 1 == trial.len() {
                return Some(Network {
                    poles: trial,
                    wires,
                });
            }
        }
    }
    let mut sites = primary;
    loop {
        let wires = extend(&poles, fixed.len(), reach, WIRE_CONNECTOR_POLE_COPPER);
        let components = poles.len() - wires.len() - fixed.len().saturating_sub(1);
        if components == 1 {
            poles.drain(..fixed.len());
            return Some(Network { poles, wires });
        }
        if components > 2 {
            let relays = relay_gaps(&mut sites, &poles, reach);
            if !relays.is_empty() {
                for (x, y) in relays {
                    poles.push((first + (poles.len() - fixed.len()) as u32, x, y));
                }
                continue;
            }
        }
        let path = bridge(&poles, reach, (pw, ph), |p| sites.available(p));
        if path.is_empty() {
            return None;
        }
        for (x, y) in path {
            if !sites.available((x, y)) {
                return None;
            }
            sites.block((x, y, pw, ph));
            poles.push((first + (poles.len() - fixed.len()) as u32, x, y));
        }
    }
}

/// Utility poles must not obstruct a terminal, even when the pole
/// search extends the production envelope by a strip above or below.
/// Block the complete approach so external equipment can be attached.
pub(super) fn approaches(report: &crate::LayoutReport) -> Vec<Rect> {
    use crate::schema::Direction;
    let mut reserved = Vec::new();
    let mut protect = |(x, y): (i32, i32), dir: Direction| {
        let (dx, dy) = dir.delta();
        reserved.push((
            x + dx.min(3 * dx),
            y + dy.min(3 * dy),
            1 + 2 * dx.abs(),
            1 + 2 * dy.abs(),
        ));
    };
    for port in report.item_ports.iter().chain(&report.fluid_ports) {
        protect(port.tile(), port.side);
    }
    reserved
}

// Auxiliary transfer arms need power even when they differ from both
// ordinary and stacked inserters selected for the rest of the factory.
pub(super) fn loads<'a>(
    machines: &'a [(u32, i32, i32)],
    report: &crate::LayoutReport,
) -> std::borrow::Cow<'a, [(u32, i32, i32)]> {
    let mut loads = std::borrow::Cow::Borrowed(machines);
    for q in &report.recovery_loops {
        loads
            .to_mut()
            .extend([q.feed, q.hands[0], q.hands[1]].map(|id| (id, 1, 1)));
    }
    loads
}

/// A machine with unknown energy metadata is conservatively powered.
pub(super) fn machine_load(ports: &crate::FluidPortRegistry, name: &str) -> bool {
    ports.crafting_entity(name).and_then(|p| p.electric) != Some(false)
}

/// Multi-tile storage blocks poles even when the building is passive.
/// Any powered buffer must be covered, but is not a production machine.
pub(super) fn power_layout(
    bp: &mut Blueprint,
    options: &LayoutOptions,
    plan: &crate::FactoryPlan,
    report: &crate::LayoutReport,
    mut loads: std::borrow::Cow<'_, [(u32, i32, i32)]>,
    ports: &crate::FluidPortRegistry,
) -> Result<usize, String> {
    let mut access = approaches(report);
    if !plan.transfer_inventories.is_empty() {
        for e in &bp.entities {
            if let Some(inventory) = plan.transfer_inventories.get(&e.entity_number) {
                let (w, h) = inventory.footprint;
                if e.recipe.is_some() {
                    loads.to_mut().push((e.entity_number, w, h));
                } else {
                    access.push(top_left(e, (w, h)));
                }
            }
        }
    }
    power(bp, options, &loads, &access, ports)
}

/// Machines have explicit footprints. Account for multi-tile logistics
/// entities before searching for free pole positions.
pub(super) fn power(
    bp: &mut Blueprint,
    options: &LayoutOptions,
    machines: &[(u32, i32, i32)],
    access: &[Rect],
    ports: &crate::FluidPortRegistry,
) -> Result<usize, String> {
    let sizes: HashMap<_, _> = machines.iter().map(|&(id, w, h)| (id, (w, h))).collect();
    let mut obstacles = Vec::with_capacity(bp.entities.len());
    let mut loads = Vec::new();
    let splitter = options.effective_belt_spec().splitter_name;
    let mut first = 1;
    for e in &bp.entities {
        first = first.max(e.entity_number + 1);
        let size = sizes.get(&e.entity_number);
        let pump = ports.pipes.is_pump(&e.name);
        let control = pump
            || matches!(
                e.name.as_str(),
                "arithmetic-combinator" | "decider-combinator"
            );
        let shape = if control {
            crate::topology::oriented_size((1, 2), false, crate::topology::dir(e))
        } else if e.name == splitter {
            crate::topology::oriented_size((2, 1), false, crate::topology::dir(e))
        } else {
            size.copied().unwrap_or((1, 1))
        };
        let rect = top_left(e, shape);
        obstacles.push(rect);
        // Preserve the complete footprint even for machines that burn fuel.
        if size.is_some() && machine_load(ports, &e.name)
            || control
            || e.name == options.inserter_name
            || e.name == options.long_inserter_name
            || options.output_inserter_name.as_ref() == Some(&e.name)
        {
            loads.push(rect);
        }
    }
    if loads.is_empty() {
        return Ok(0);
    }
    let left = obstacles.iter().map(|r| r.0).min().unwrap();
    let top = obstacles.iter().map(|r| r.1).min().unwrap();
    let width = obstacles.iter().map(|r| r.0 + r.2).max().unwrap() - left;
    let height = obstacles.iter().map(|r| r.1 + r.3).max().unwrap() - top;
    let pole = options
        .pole
        .as_ref()
        .ok_or("无法布置电网：缺少可用电线杆")?;
    let (pw, ph) = pole.footprint;
    obstacles.extend_from_slice(access);
    // Only try boundary strips after exhausting the original envelope.
    // Commit no entities until a fully connected solution exists.
    let mut passages = Vec::new();
    for retry in [false, true] {
        if retry {
            passages = passage::openings(bp, &obstacles, &loads, options);
            if passages.is_empty() {
                break;
            }
            let holes: std::collections::HashSet<_> =
                passages.iter().flat_map(passage::Passage::holes).collect();
            obstacles.retain(|&(x, y, w, h)| w != 1 || h != 1 || !holes.contains(&(x, y)));
        }
        for extra in 0..=2 * ph {
            let best = (0.max(extra - ph)..=extra.min(ph))
                .filter_map(|above| {
                    cover(
                        (left, top - above, width, height + extra),
                        &obstacles,
                        &loads,
                        first,
                        options,
                    )
                })
                .min_by_key(|n| n.poles.len());
            if let Some(network) = best {
                if retry {
                    passage::apply(
                        bp,
                        &passages,
                        &options.effective_belt_spec().underground_name,
                        &network.poles,
                        (pw, ph),
                    );
                }
                let count = network.poles.len();
                for (id, x, y) in network.poles {
                    let cx = f64::from(x) + f64::from(pw) / 2.;
                    let cy = f64::from(y) + f64::from(ph) / 2.;
                    bp.entities
                        .push(BlueprintEntity::new(id, &pole.name, cx, cy));
                }
                bp.wires.extend(network.wires);
                return Ok(count);
            }
        }
    }
    Err(format!(
        "no connected {} coverage for dense strip",
        pole.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify_blueprint_with_prototypes;

    fn power(
        bp: &mut Blueprint,
        options: &LayoutOptions,
        machines: &[(u32, i32, i32)],
        access: &[Rect],
    ) -> Result<usize, String> {
        super::power(
            bp,
            options,
            machines,
            access,
            &crate::FluidPortRegistry::default(),
        )
    }

    #[test]
    fn bury_only_the_untapped_middle_of_a_straight_belt_for_an_unpowered_load() {
        let options = LayoutOptions {
            pole: Some(crate::PoleSpec {
                supply_radius: 1.5,
                wire_reach: 9.,
                ..Default::default()
            }),
            ..LayoutOptions::default()
        };
        let spec = options.effective_belt_spec();
        let mut bp = Blueprint::new("pole gap", None, vec![]);
        for y in 0..5 {
            for x in 0..5 {
                let name = if y == 2 {
                    spec.belt_name.as_str()
                } else if (x, y) == (2, 1) {
                    &options.inserter_name
                } else {
                    "steel-chest"
                };
                let mut e =
                    BlueprintEntity::new(1 + x + 5 * y, name, x as f64 + 0.5, y as f64 + 0.5);
                e.direction = Some(4);
                bp.entities.push(e);
            }
        }

        // One arm picks up at the future input, the other drops at
        // the output. Neither uses the tile the pole would replace.
        let mut tapped = bp.clone();
        tapped.entities[7].name = "steel-chest".into();
        for (idx, dir) in [(6, 8), (8, 0)] {
            tapped.entities[idx].name = options.inserter_name.clone();
            tapped.entities[idx].direction = Some(dir);
        }
        power(&mut tapped, &options, &[], &[]).unwrap();
        for (x, kind) in [(1.5, "input"), (3.5, "output")] {
            assert!(tapped.entities.iter().any(|e| e.position.x == x
                && e.position.y == 2.5
                && e.name == spec.underground_name
                && e.io_type.as_deref() == Some(kind)));
        }

        for conflict in 0..4 {
            let mut blocked = bp.clone();
            match conflict {
                0 => blocked.entities[7].direction = Some(8),
                1 => blocked.entities[12].control_behavior = Some(serde_json::json!({})),
                2 => blocked.wires.push([12, 1, 13, 1]),
                _ => {
                    let side = &mut blocked.entities[17];
                    side.name = spec.belt_name.clone();
                    side.direction = Some(0);
                }
            }
            let before = blocked.entities.len();
            assert!(power(&mut blocked, &options, &[], &[]).is_err());
            assert_eq!(blocked.entities.len(), before);
            assert!(!blocked.entities.iter().any(|e| e.io_type.is_some()));
        }
        assert_eq!(power(&mut bp, &options, &[], &[]).unwrap(), 1);
        assert_eq!(bp.entities.len(), 25);
        assert!(options.is_pole(&bp.entities.last().unwrap().name));
        assert_eq!(bp.entities.last().unwrap().position.x, 2.5);
        assert_eq!(bp.entities.last().unwrap().position.y, 2.5);
        let ends: Vec<_> = bp
            .entities
            .iter()
            .filter(|e| e.name == spec.underground_name)
            .map(|e| (e.entity_number, e.io_type.as_deref()))
            .collect();
        assert_eq!(ends, [(12, Some("input")), (14, Some("output"))]);
    }

    #[test]
    fn a_large_pole_can_bury_parallel_tracks_in_either_direction() {
        use crate::schema::Direction;
        for (pw, ph, horizontal) in [(2, 2, true), (3, 2, true), (2, 3, false)] {
            let mut options = LayoutOptions::default();
            options.set_pole(&crate::PoleSpec {
                name: "distributor".into(),
                footprint: (pw, ph),
                wire_reach: 16.,
                supply_radius: 2.,
            });
            let spec = options.effective_belt_spec();
            let mut bp = Blueprint::new("crossing", None, vec![]);
            let mut motors = Vec::new();
            for y in 0..ph + 4 {
                for x in 0..pw + 4 {
                    let id = 1 + bp.entities.len() as u32;
                    let (along, across, len) = if horizontal { (x, y, ph) } else { (y, x, pw) };
                    let track = (2..2 + len).contains(&across);
                    let name = if track {
                        &spec.belt_name
                    } else if across == 1 && along == 2 {
                        motors.push((id, 1, 1));
                        "motor"
                    } else {
                        "fixture"
                    };
                    let mut e =
                        BlueprintEntity::new(id, name, f64::from(x) + 0.5, f64::from(y) + 0.5);
                    if track {
                        e.direction = Some(match (horizontal, across % 2 == 0) {
                            (true, true) => Direction::East,
                            (true, false) => Direction::West,
                            (false, true) => Direction::South,
                            (false, false) => Direction::North,
                        } as u8);
                    }
                    bp.entities.push(e);
                }
            }
            let count = bp.entities.len();
            for reason in 0..3 {
                let mut blocked = bp.clone();
                let i = (2 * (pw + 4) + 2) as usize;
                let mut access = vec![];
                match reason {
                    0 => blocked.entities[i].control_behavior = Some(serde_json::json!({})),
                    1 => blocked
                        .wires
                        .push([blocked.entities[i].entity_number, 1, motors[0].0, 1]),
                    _ => access.push((2, 2, 1, 1)),
                }
                assert!(power(&mut blocked, &options, &motors, &access).is_err());
                assert_eq!(blocked.entities.len(), count);
                assert!(blocked.entities.iter().all(|e| e.io_type.is_none()));
            }
            assert_eq!(power(&mut bp, &options, &motors, &[]).unwrap(), 1);
            assert_eq!(bp.entities.len(), count - (pw * ph) as usize + 1);
            let pole = bp.entities.last().unwrap();
            assert_eq!(top_left(pole, (pw, ph)), (2, 2, pw, ph));
            let ends = bp
                .entities
                .iter()
                .filter(|e| e.name == spec.underground_name)
                .collect::<Vec<_>>();
            assert_eq!(ends.len(), 4);
            for e in ends {
                let (x, y, _, _) = top_left(e, (1, 1));
                let (along, across) = if horizontal { (x, y) } else { (y, x) };
                let forward = across % 2 == 0;
                let kind = if forward == (along == 1) {
                    "input"
                } else {
                    "output"
                };
                assert_eq!(e.io_type.as_deref(), Some(kind));
            }
        }
    }

    #[test]
    fn ten_flush_machines_share_their_arm_rows_with_poles() {
        let options = LayoutOptions::default();
        let mut bp = Blueprint::new("flush", None, vec![]);
        let mut machines = Vec::new();
        for i in 0..10 {
            let x = -15. + 3. * f64::from(i);
            let id = 10 * i + 1;
            machines.push((id, 3, 3));
            bp.entities.push(BlueprintEntity::new(
                id,
                "assembling-machine-3",
                x + 1.5,
                0.5,
            ));
            for (offset, y) in [(1, -1.5), (5, 2.5)] {
                bp.entities.push(BlueprintEntity::new(
                    id + offset,
                    &options.inserter_name,
                    x + 0.5,
                    y,
                ));
                for j in 0..3 {
                    bp.entities.push(BlueprintEntity::new(
                        id + offset + j + 1,
                        "transport-belt",
                        x + f64::from(j) + 0.5,
                        y + y.signum(),
                    ));
                }
            }
        }
        let before = bp.entities.len();
        power(&mut bp, &options, &machines, &[]).unwrap();
        let poles = &bp.entities[before..];
        // Each side needs 5 poles. Any reachable free site can serve at
        // most 2 arms on that side and cannot reach the far side.
        assert_eq!(poles.len(), 10);
        for p in poles {
            assert!((-15.0..15.0).contains(&p.position.x));
            assert!(matches!(p.position.y, -1.5 | 2.5));
        }
        let report = verify_blueprint_with_prototypes(&bp, &options, &crate::tests::DATA.1);
        assert!(report.tile_collisions.is_empty());
        assert!(report.unpowered_entities.is_empty());
        assert!(report.invalid_wires.is_empty());
        assert_eq!(report.power_grid_components, 1);
    }

    #[test]
    fn two_tile_pole_fits_outside_a_solid_machine_without_blocking_ends() {
        let mut options = LayoutOptions::default();
        options.set_pole(&crate::PoleSpec {
            name: "substation".into(),
            footprint: (2, 2),
            wire_reach: 18.,
            supply_radius: 9.,
        });
        let mut bp = Blueprint::new("power", None, vec![]);
        bp.entities
            .push(BlueprintEntity::new(1, "assembling-machine-3", 1.5, 1.5));
        power(&mut bp, &options, &[(1, 3, 3)], &[]).unwrap();
        assert_eq!(bp.entities.len(), 2);
        let p = bp.entities[1].position;
        assert!(p.x == 1. || p.x == 2.);
        assert!(p.y == -1. || p.y == 4.);
        let report = verify_blueprint_with_prototypes(&bp, &options, &crate::tests::DATA.1);
        assert!(report.tile_collisions.is_empty() && report.unpowered_entities.is_empty());
    }

    #[test]
    fn disconnected_loads_are_bridged_inside_the_existing_envelope() {
        let options = LayoutOptions {
            pole: Some(crate::PoleSpec {
                supply_radius: 1.5,
                wire_reach: 5.,
                ..Default::default()
            }),
            ..LayoutOptions::default()
        };
        let ends = [(0, 0, 1, 1), (25, 0, 1, 1)];
        let grid = cover((0, 0, 26, 1), &ends, &ends, 3, &options).unwrap();
        assert_eq!(grid.poles.len(), 6);
        assert_eq!(grid.wires.len(), 5);
        assert!(
            grid.poles
                .iter()
                .all(|&(_, x, y)| (1..25).contains(&x) && y == 0)
        );
    }

    #[test]
    fn short_wire_poles_need_one_relay_per_wide_gap() {
        let options = LayoutOptions {
            pole: Some(crate::PoleSpec {
                supply_radius: 1.5,
                wire_reach: 4.,
                ..Default::default()
            }),
            ..LayoutOptions::default()
        };
        let loads = [(0, 0, 1, 1), (7, 0, 1, 1), (14, 0, 1, 1)];
        let grid = cover((0, 0, 15, 1), &loads, &loads, 4, &options).unwrap();
        assert_eq!(grid.poles.len(), 5);
        assert_eq!(grid.wires.len(), 4);
    }

    #[test]
    fn facing_rows_share_power_without_spare_poles_at_the_ends() {
        // Two rows of four 3x3 machines sharing a central belt. At each
        // end of the strip there is a free column. Prioritizing the arms
        // with the fewest options alone puts seven poles in this strip.
        let mut loads = Vec::new();
        for y in [2, 8] {
            for x in [1, 4, 7, 10] {
                loads.extend([(x, y, 3, 3), (x + 1, y - 1, 1, 1), (x + 1, y + 3, 1, 1)]);
            }
        }
        let mut obstacles = loads.clone();
        obstacles.extend([0, 6, 12].map(|y| (0, y, 14, 1)));
        let grid = cover(
            (0, 0, 14, 13),
            &obstacles,
            &loads,
            1,
            &LayoutOptions::default(),
        )
        .unwrap();
        assert_eq!(grid.poles.len(), 6);
        assert_eq!(grid.wires.len(), 5);
        for (x, y, w, h) in loads {
            assert!(grid.poles.iter().any(|&(_, px, py)| {
                px + 3 >= x && px - 3 < x + w && py + 3 >= y && py - 3 < y + h
            }));
        }
    }

    #[test]
    fn touching_supply_square_does_not_power_and_failed_search_is_atomic() {
        let options = LayoutOptions {
            pole: Some(crate::PoleSpec {
                supply_radius: 0.5,
                wire_reach: 9.,
                ..Default::default()
            }),
            ..LayoutOptions::default()
        };
        let mut bp = Blueprint::new("touching", None, vec![]);
        bp.entities
            .push(BlueprintEntity::new(8, "assembling-machine-3", 1.5, 1.5));
        let saved = bp.clone();
        assert!(power(&mut bp, &options, &[(8, 3, 3)], &[]).is_err());
        assert_eq!(bp, saved);
    }
}
