//! Connected construction coverage in the free rectangles of an existing
//! installation. A summed-area table scores every candidate in constant
//! time, including holes within a belt run and partially inset edge sites.
use super::super::power;
use super::*;
use crate::layout::power::Coverage;

#[derive(Clone)]
struct Mask {
    bounds: Bounds,
    stride: usize,
    values: Vec<u32>,
}

impl Mask {
    fn new(bounds: Bounds) -> Self {
        let (_, _, w, h) = bounds.rect();
        let stride = w as usize + 1;
        Self {
            bounds,
            stride,
            values: vec![0; stride * (h as usize + 1)],
        }
    }
    fn index(&self, x: i32, y: i32) -> usize {
        (x - self.bounds.0) as usize + (y - self.bounds.1) as usize * self.stride
    }
    // A modded construction square can dwarf the layout. Always clip to
    // the installation before iterating, also for negative coordinates.
    fn indices(&self, (x, y, w, h): Rect) -> impl Iterator<Item = usize> + use<> {
        let Self {
            bounds: Bounds(l, t, r, b),
            stride,
            ..
        } = *self;
        (y.max(t)..(y + h).min(b + 1)).flat_map(move |j| {
            let row = (j - t + 1) as usize * stride;
            (x.max(l)..(x + w).min(r + 1)).map(move |i| row + (i - l + 1) as usize)
        })
    }
    fn mark(&mut self, rect: Rect, value: u32) {
        for i in self.indices(rect) {
            self.values[i] = value;
        }
    }
    fn integral(&self) -> Self {
        let mut values = self.values.clone();
        for y in 1..values.len() / self.stride {
            let mut sum = 0;
            for i in y * self.stride + 1..(y + 1) * self.stride {
                sum += values[i];
                values[i] = values[i - self.stride] + sum;
            }
        }
        Self {
            bounds: self.bounds,
            stride: self.stride,
            values,
        }
    }
    fn sum(&self, (x, y, w, h): Rect) -> u32 {
        let l = x.max(self.bounds.0);
        let t = y.max(self.bounds.1);
        let r = (x + w).min(self.bounds.2 + 1);
        let b = (y + h).min(self.bounds.3 + 1);
        if l >= r || t >= b {
            return 0;
        }
        let at = |x, y| self.values[self.index(x, y)];
        at(r, b) + at(l, t) - at(l, b) - at(r, t)
    }
}

#[derive(Clone, Copy)]
struct Spot {
    body: Rect,
    field: Rect,
    powered: bool,
}

fn field((x, y, w, h): Rect, radius: f64) -> Rect {
    // Strict interior of the prototype square, evaluated at tile centres.
    let span = |w: i32| (radius - f64::from(w - 1) / 2.).ceil() as i32 - 1;
    let a = span(w);
    let b = span(h);
    (x - a, y - b, w + 2 * a, h + 2 * b)
}

fn apart(a: Rect, b: Rect) -> bool {
    a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1
}

/// Later stations can take over the entire job of an early choice. A
/// station without unique coverage can still be the only network bridge.
/// Test both conditions on the remaining set after each removal.
fn prune(chosen: &mut Vec<Rect>, wanted: &Mask, base: Bounds, spec: &RoboportSpec) {
    if chosen.len() < 2 || chosen.len() > 128 {
        return;
    }
    let mut depth = vec![0u8; wanted.values.len()];
    let region = |r| wanted.indices(field(r, spec.construction_radius));
    for &r in chosen.iter() {
        for i in region(r) {
            depth[i] += 1;
        }
    }
    // First try to recover space beyond the production outline.
    chosen.sort_by_key(|&r| base.add(r).area());
    for k in (0..chosen.len()).rev() {
        let r = chosen[k];
        if region(r).any(|i| wanted.values[i] != 0 && depth[i] == 1) {
            continue;
        }
        let others = chosen
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != k)
            .map(|(_, &(x, y, _, _))| (f64::from(x), f64::from(y)))
            .collect::<Vec<_>>();
        // All stations have the same footprint and centre offset.
        if network(&others, spec) {
            chosen.remove(k);
            for i in region(r) {
                depth[i] -= 1;
            }
        }
    }
}

fn select(
    spots: &[Spot],
    mut uncovered: Mask,
    mut bounds: Bounds,
    connection: f64,
    opts: &LayoutOptions,
    bias: usize,
) -> Option<Vec<Rect>> {
    let mut chosen: Vec<Rect> = vec![];
    // Large modded stations may have a small construction zone. Bound
    // aggregate search work rather than assuming a vanilla station count.
    let limit = (24_000_000 / (spots.len() + uncovered.values.len())).clamp(8, 2048);
    for _ in 0..=limit {
        let score = uncovered.integral();
        let remaining = *score.values.last()?;
        if remaining == 0 {
            return Some(chosen);
        }
        let (_, _, width, height) = bounds.rect();
        if chosen.len() == limit {
            break;
        }
        let reachable = |(x, y, w, h): Rect| {
            let mut linked = chosen.is_empty();
            for &b in &chosen {
                if !apart(b, (x, y, w, h)) {
                    return false;
                }
                linked |= f64::from((x - b.0).abs().max((y - b.1).abs())) <= connection * 2.;
            }
            linked && bounds.add((x, y, w, h)).fits(opts)
        };
        let key = |s: &Spot| {
            let (x, y, w, h) = s.body;
            let gain = score.sum(s.field);
            if gain == 0 || !reachable(s.body) {
                return None;
            }
            let expanded = bounds.add(s.body);
            let dx = 2 * x + w - 2 * bounds.0 - width;
            let dy = 2 * y + h - 2 * bounds.1 - height;
            // Vary the first centre to escape a dead end in a narrow
            // aisle. On the other passes favour reusable interior holes.
            let cost = expanded.area() - bounds.area();
            let priority = match bias {
                1 => i64::from(gain) * bounds.area() / expanded.area(),
                // Anchor at the last position that still covers the end
                // of a long line. Starting in the middle sometimes leaves
                // just a few tiles at each end needing another station.
                2 if chosen.is_empty() => -i64::from(if width > height {
                    (s.field.0 - bounds.0).abs()
                } else {
                    (s.field.1 - bounds.1).abs()
                }),
                3 if chosen.is_empty() => -i64::from(if width > height {
                    (s.field.0 + s.field.2 - 1 - bounds.2).abs()
                } else {
                    (s.field.1 + s.field.3 - 1 - bounds.3).abs()
                }),
                _ => i64::from(gain),
            };
            Some((
                gain == remaining,
                priority,
                -cost,
                s.powered,
                gain,
                -(dx.abs() + dy.abs()),
            ))
        };
        let best = spots
            .iter()
            .filter_map(|s| Some((key(s)?, s)))
            .max_by_key(|p| p.0);
        let spot = if let Some((_, spot)) = best {
            spot
        } else {
            // Across an empty underground span a short-range network may
            // need a relay that covers no *new* entity yet. Only advance
            // towards a reachable target, never keep adding idle bases.
            let i = uncovered.values.iter().position(|&n| n != 0)?;
            let x = uncovered.bounds.0 + (i % uncovered.stride) as i32 - 1;
            let y = uncovered.bounds.1 + (i / uncovered.stride) as i32 - 1;
            let distance =
                |(a, b, w, h): Rect| (2 * (a - x) + w - 1).abs().max((2 * (b - y) + h - 1).abs());
            let before = chosen.iter().copied().map(distance).min()?;
            spots
                .iter()
                .filter(|s| distance(s.body) < before && reachable(s.body))
                .min_by_key(|s| (distance(s.body), bounds.add(s.body).area(), !s.powered))?
        };
        chosen.push(spot.body);
        bounds = bounds.add(spot.body);
        uncovered.mark(spot.field, 0);
    }
    None
}

/// A single movable pole can block an otherwise perfect site. Reuse the
/// compactor's lift guard (circuit relays must stay put), then solve the
/// power cover with all station footprints in the obstacle set.
pub(super) fn refit(
    c: &Candidate,
    opts: &LayoutOptions,
    spec: &RoboportSpec,
    edges: super::Edges,
    store: &metatorio_data::store::PrototypeStore,
    ports: &FluidPortRegistry,
) -> Option<Candidate> {
    let bare = super::super::slide::lift_poles(c, opts)?;
    let geom = Geometry::new(&bare.plan, opts);
    let loads: Vec<_> = bare
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            ports.inserter_reach(&e.name).is_some()
                || crate::verify::requires_electricity(&e.name, Some(store), ports)
        })
        .map(|e| geom.rect(e))
        .collect();
    install(&bare, opts, spec, edges, &loads)
}

/// Cover only the new loads and connect them to the original grid. Keep
/// rooms on constrained edges closed once routing has picked those edges.
#[allow(clippy::too_many_arguments)]
pub(super) fn power_additions(
    bp: &mut Blueprint,
    opts: &LayoutOptions,
    outline: Bounds,
    edges: Edges,
    obstacles: &[Rect],
    need: &[Rect],
    old: &[(u32, i32, i32)],
) -> Option<(Bounds, usize)> {
    let (pw, ph) = opts.pole_size();
    let mut bounds = outline;
    let mut added = 0;
    if !need.is_empty() {
        let mut rooms = vec![outline];
        let mut all = outline;
        for side in DIRECTIONS {
            if !edges.contains(side) {
                let extra = if matches!(side, West | East) { pw } else { ph };
                rooms.push(outline.expand(side, extra));
                all = all.expand(side, extra);
            }
        }
        rooms.push(all);
        rooms.sort_by_key(|b| b.area());
        let grid = rooms.into_iter().find_map(|b| {
            power::extend_coverage(b.rect(), obstacles, need, next_id(bp), opts, old)
        })?;
        added = grid.poles.len();
        for (id, x, y) in grid.poles {
            bounds = bounds.add((x, y, pw, ph));
            bp.entities.push(BlueprintEntity::new(
                id,
                &opts.pole.as_ref()?.name,
                x as f64 + pw as f64 / 2.,
                y as f64 + ph as f64 / 2.,
            ));
        }
        bp.wires.extend(grid.wires);
    }
    Some((bounds, added))
}

pub(super) fn install(
    c: &Candidate,
    opts: &LayoutOptions,
    spec: &RoboportSpec,
    edges: super::Edges,
    loads: &[Rect],
) -> Option<Candidate> {
    let geom = Geometry::new(&c.plan, opts);
    let (w, h) = spec.footprint;
    let base = Bounds::of(&c.layout);
    let mut room = base;
    for side in DIRECTIONS {
        if !edges.contains(side) {
            room = room.expand(side, if matches!(side, West | East) { w } else { h });
        }
    }
    if room.area() > MAX_AREA * 4 || room.area() <= 0 || spec.construction_radius > 1e7 {
        return None;
    }
    let mut obstacles = Vec::new();
    let mut old = vec![];
    let mut blocked = Mask::new(room);
    let labels = opts.include_port_labels && !opts.include_sandbox_io;
    let mut wanted = Mask::new(if labels {
        Bounds(room.0 - 1, room.1 - 1, room.2 + 1, room.3 + 1)
    } else {
        room
    });
    for e in &c.blueprint.entities {
        let rect = geom.rect(e);
        obstacles.push(rect);
        blocked.mark(rect, 1);
        wanted.mark(rect, 1);
        if opts.is_pole(&e.name) {
            old.push((e.entity_number, rect.0, rect.1));
        }
    }
    for r in power::approaches(&c.layout) {
        blocked.mark(r, 1);
        obstacles.push(r);
    }
    // Preserve a straight approach even to outlets recessed into the
    // production outline. Labels belong to the installation when enabled.
    for p in c.layout.item_ports.iter().chain(&c.layout.fluid_ports) {
        for k in 1..=room.distance(p.tile(), p.side).max(1) {
            let (x, y) = advance(p.tile(), p.side, k);
            let tile = (x, y, 1, 1);
            blocked.mark(tile, 1);
            if k > 3 {
                obstacles.push(tile);
            }
            if k == 1 && labels {
                wanted.mark(tile, 1);
            }
        }
    }
    let blocked = blocked.integral();
    let supply = Coverage::new(
        &old.iter()
            .map(|&(i, x, y)| (i as usize, x, y))
            .collect::<Vec<_>>(),
        opts,
    );
    let mut spots = vec![];
    for y in room.1..=room.3 - h + 1 {
        for x in room.0..=room.2 - w + 1 {
            let body = (x, y, w, h);
            if blocked.sum(body) == 0 && base.add(body).fits(opts) {
                spots.push(Spot {
                    body,
                    field: field(body, spec.construction_radius),
                    powered: supply.suppliers(body).next().is_some(),
                });
            }
        }
    }
    let mut best = None;
    let mut seen = std::collections::BTreeSet::new();
    let choices = (0..4)
        .filter_map(|bias| {
            select(
                &spots,
                wanted.clone(),
                base,
                spec.connection_distance,
                opts,
                bias,
            )
        })
        .flat_map(|original| {
            let mut chosen = original.clone();
            prune(&mut chosen, &wanted, base, spec);
            // Restoring a station can save a pole outside the reduced field.
            [chosen, original]
        });
    for mut chosen in choices {
        chosen.sort_unstable();
        if !seen.insert(chosen.clone()) {
            continue;
        }
        let outline = chosen.iter().copied().fold(base, Bounds::add);
        let mut obstacles = obstacles.clone();
        obstacles.extend(chosen.iter().copied());
        let need: Vec<_> = chosen
            .iter()
            .copied()
            .filter(|&rect| supply.suppliers(rect).next().is_none())
            .chain(loads.iter().copied())
            .collect();
        let first = next_id(&c.blueprint);
        let mut bp = c.blueprint.clone();
        for (i, &(x, y, _, _)) in chosen.iter().enumerate() {
            bp.entities.push(BlueprintEntity::new(
                first + i as u32,
                &spec.name,
                x as f64 + w as f64 / 2.,
                y as f64 + h as f64 / 2.,
            ));
        }
        let Some((bounds, added)) =
            power_additions(&mut bp, opts, outline, edges, &obstacles, &need, &old)
        else {
            continue;
        };
        opts.set_entity_qualities(&mut bp.entities[c.blueprint.entities.len()..], |_| false);
        if !bounds.fits(opts) {
            continue;
        }
        // Relay poles are selected after the station sites. Include every
        // new tile in the same coverage test before comparing alternatives.
        if bp.entities[c.blueprint.entities.len()..].iter().any(|e| {
            cells(geom.rect(e)).any(|(x, y)| {
                !chosen.iter().any(|&r| {
                    let (a, b, w, h) = field(r, spec.construction_radius);
                    (a..a + w).contains(&x) && (b..b + h).contains(&y)
                })
            })
        }) {
            continue;
        }
        let mut next = c.clone();
        next.blueprint = bp;
        next.layout.total_roboports = chosen.len();
        next.layout.total_poles += added;
        bounds.set(&mut next);
        if best
            .as_ref()
            .is_none_or(|b: &Candidate| next.layout.compact_score() < b.layout.compact_score())
        {
            best = Some(next);
        }
        if chosen.len() == 1 && added == 0 {
            break;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_can_require_relays_with_no_unique_construction_tiles() {
        let bounds = Bounds(-6, -1, 6, 1);
        let mut wanted = Mask::new(bounds);
        wanted.mark((-6, 0, 1, 1), 1);
        wanted.mark((6, 0, 1, 1), 1);
        let spec = RoboportSpec {
            name: "short-range".into(),
            footprint: (1, 1),
            construction_radius: 3.,
            connection_distance: 2.,
        };
        let spots: Vec<_> = [-5, -1, 1, 3, 5]
            .map(|x| {
                let body = (x, 0, 1, 1);
                Spot {
                    body,
                    field: field(body, spec.construction_radius),
                    powered: true,
                }
            })
            .into();
        let mut set = select(
            &spots,
            wanted.clone(),
            bounds,
            spec.connection_distance,
            &LayoutOptions::default(),
            2,
        )
        .unwrap();
        // A surplus choice between two necessary relays can be removed.
        set.push((1, 0, 1, 1));
        prune(&mut set, &wanted, bounds, &spec);
        set.sort();
        assert_eq!(set.iter().map(|r| r.0).collect::<Vec<_>>(), [-5, -1, 3, 5]);
        // Check that the mask clips a field many orders larger than the site.
        wanted.mark((-500000, -500000, 1000000, 1000000), 0);
        assert_eq!(wanted.integral().sum(bounds.rect()), 0);
    }

    #[test]
    fn odd_even_and_rectangular_fields_match_the_tile_centre_test() {
        for w in 1..=6 {
            for h in 1..=6 {
                for radius in [1., 1.5, 4., 4.25, 4.5, 4.75] {
                    let footprint = (-2, -3, w, h);
                    let (l, t, dx, dy) = field(footprint, radius);
                    for (x, y) in cells((-10, -10, 20, 20)) {
                        let a = f64::from(x + 2) + 0.5 - f64::from(w) / 2.;
                        let b = f64::from(y + 3) + 0.5 - f64::from(h) / 2.;
                        assert_eq!(
                            (l..l + dx).contains(&x) && (t..t + dy).contains(&y),
                            a.abs().max(b.abs()) < radius
                        );
                    }
                }
            }
        }
    }
}
