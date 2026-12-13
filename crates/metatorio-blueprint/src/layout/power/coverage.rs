//! Coverage is a strict overlap of the supply square with any part
//! of the consumer rectangle. Coordinates always refer to top-left
//! tiles, including after rotation and translation of a panel.
use metatorio_data::store::PrototypeStore;
use std::collections::{HashMap, HashSet};

use super::{Point, Tile};
use crate::{FluidPortRegistry, LayoutOptions, schema::BlueprintEntity, topology::Geometry};

type Rect = (i32, i32, i32, i32);

pub(super) fn consumers<'a>(
    entities: &'a [BlueprintEntity],
    geom: &'a Geometry,
    ports: &'a FluidPortRegistry,
    store: Option<&'a PrototypeStore>,
) -> impl Iterator<Item = Rect> + 'a {
    entities
        .iter()
        .filter(move |e| {
            let name = e.name.as_str();
            store
                .and_then(|s| crate::catalog::is_electric_entity(s, name))
                .or_else(|| ports.crafting_entity(name)?.electric)
                .unwrap_or_else(|| {
                    crate::verify::is_electric_consumer(name) || geom.is_production_entity(name)
                })
                || ports.inserter_reach(name).is_some()
        })
        .map(|e| geom.rect(e))
}

pub(super) struct Coverage {
    buckets: HashMap<Tile, Vec<(usize, Tile)>>,
    size: Tile,
    reach: f64,
    side: i32,
}

impl Coverage {
    pub(super) fn new(points: &[Point], options: &LayoutOptions) -> Self {
        let size = options.pole_size();
        let reach = options.supply_distance();
        let side = ((reach * 2.).ceil() as i32).max(size.0).max(size.1).max(1);
        let mut this = Self {
            buckets: HashMap::new(),
            size,
            reach,
            side,
        };
        for (i, &(_, x, y)) in points.iter().enumerate() {
            this.add(i, (x, y));
        }
        this
    }

    fn add(&mut self, index: usize, (x, y): Tile) {
        self.buckets
            .entry((x.div_euclid(self.side), y.div_euclid(self.side)))
            .or_default()
            .push((index, (x, y)));
    }

    fn overlaps(&self, (px, py): Tile, (x, y, w, h): Rect) -> bool {
        let cx = f64::from(px) + f64::from(self.size.0) / 2.;
        let cy = f64::from(py) + f64::from(self.size.1) / 2.;
        cx - self.reach < f64::from(x + w)
            && cx + self.reach > f64::from(x)
            && cy - self.reach < f64::from(y + h)
            && cy + self.reach > f64::from(y)
    }

    pub(super) fn suppliers(&self, rect: Rect) -> impl Iterator<Item = usize> + '_ {
        let (x, y, w, h) = rect;
        let r = self.reach.ceil() as i32;
        let cols = (x - r - self.size.0).div_euclid(self.side)..=(x + w + r).div_euclid(self.side);
        let rows = (y - r - self.size.1).div_euclid(self.side)..=(y + h + r).div_euclid(self.side);
        cols.flat_map(move |a| rows.clone().map(move |b| (a, b)))
            .filter_map(|key| self.buckets.get(&key))
            .flatten()
            .filter_map(move |&(i, p)| self.overlaps(p, rect).then_some(i))
    }
}

/// Fill gaps left by the regular pole rows. A newly supplied tile is
/// immediately available to later consumers. No entity ids are allocated
/// until all sites have been chosen.
pub(crate) fn missing(
    entities: &[BlueprintEntity],
    poles: &[Point],
    geom: &Geometry,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    free: impl Fn(Tile) -> bool,
) -> Vec<Tile> {
    let mut grid = Coverage::new(poles, options);
    let mut result = Vec::new();
    let mut reserved = HashSet::new();
    let (pw, ph) = grid.size;
    for rect @ (x, y, w, h) in consumers(entities, geom, ports, None) {
        if grid.suppliers(rect).next().is_some() {
            continue;
        }
        let cx = x + w / 2;
        let cy = y + h / 2;
        let max_rad = options.pole_supply_radius + w.max(h) + pw.max(ph);
        'find: for rad in 1..=max_rad {
            for dy in -rad..=rad {
                for dx in -rad..=rad {
                    if dx.abs().max(dy.abs()) != rad {
                        continue;
                    }
                    let p = (cx + dx, cy + dy);
                    if !grid.overlaps(p, rect) {
                        continue;
                    }
                    let tiles = || (0..pw).flat_map(|i| (0..ph).map(move |j| (p.0 + i, p.1 + j)));
                    if tiles().all(|q| !reserved.contains(&q) && free(q)) {
                        reserved.extend(tiles());
                        grid.add(poles.len() + result.len(), p);
                        result.push(p);
                        break 'find;
                    }
                }
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supply_uses_the_prototype_and_requires_strict_overlap() {
        let mut options = LayoutOptions::default();
        let poles = [(1, -3, -9), (2, 8, -9)];
        let g = Coverage::new(&poles, &options);
        assert_eq!(g.suppliers((0, -10, 1, 3)).collect::<Vec<_>>(), [0]);
        assert!(g.suppliers((1, -9, 4, 2)).next().is_none());
        options.set_pole(&crate::PoleSpec {
            name: "mod-substation".into(),
            footprint: (2, 2),
            supply_radius: 4.,
            wire_reach: 15.,
        });
        let g = Coverage::new(&poles, &options);
        assert_eq!(g.suppliers((1, -9, 4, 2)).collect::<Vec<_>>(), [0]);
        assert_eq!(g.suppliers((1, -9, 5, 2)).count(), 2);
        assert_eq!(g.suppliers((2, -9, 3, 2)).count(), 0);
        options.set_pole(&crate::PoleSpec {
            name: "mod-small".into(),
            footprint: (1, 1),
            supply_radius: 3.75,
            wire_reach: 6.,
        });
        assert_eq!(
            Coverage::new(&poles, &options)
                .suppliers((1, -9, 4, 2))
                .count(),
            2
        );
    }
}
