//! Coverage is a strict overlap of the supply square with any part
//! of the consumer rectangle. Coordinates always refer to top-left
//! tiles, including after rotation and translation of a panel.
use super::Tile;
use crate::LayoutOptions;
use std::collections::HashMap;
type Rect = (i32, i32, i32, i32);
pub(crate) struct Coverage {
    buckets: HashMap<Tile, Vec<(usize, Tile)>>,
    size: Tile,
    reach: f64,
    side: i32,
}

impl Coverage {
    pub(crate) fn new(points: &[(usize, i32, i32)], options: &LayoutOptions) -> Self {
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

    pub(crate) fn suppliers(&self, rect: Rect) -> impl Iterator<Item = usize> + '_ {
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
