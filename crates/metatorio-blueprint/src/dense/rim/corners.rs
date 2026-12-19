//! A long inserter just outside the footprint can deliver two tiles
//! deep. Put another one behind it, supplying the near tile. A tunnel
//! carries the inner feed under the outer one, whose tip turns away
//! into an empty tile above the tunnel.
use super::*;

pub(super) type Double<'a> = [Tap<'a>; 2];

pub(super) fn take<'a>(
    taps: &mut Vec<Tap<'a>>,
    pairs: &[header::Pair<'a>],
    parts: &Parts<'a>,
    extra: i32,
) -> Option<Vec<Double<'a>>> {
    if extra == 0 {
        return Some(Vec::new());
    }
    if parts.options.effective_belt_spec().max_underground_gap < 2 {
        return None;
    }
    let mut doubles = Vec::new();
    let mut pick = || {
        let (i, t) = taps.iter().enumerate().rev().find_map(|(i, t)| {
            if t.hands != 1 {
                return None;
            }
            let (arm, hands) = parts.hands(2, false, t.item, t.rate)?;
            if hands != 1 || pairs.iter().any(|p| !p.fits(t.item, arm, parts)) {
                return None;
            }
            Some((i, Tap { arm, ..*t }))
        })?;
        taps.remove(i);
        Some(t)
    };
    for _ in 0..extra {
        doubles.push([pick()?, pick()?]);
    }
    Some(doubles)
}

impl<'a> Pattern<'a> {
    pub(super) fn double(&mut self, [inner, outer]: Double<'a>, row: i32, side: Direction) {
        let x = self.x;
        let y = row + side.delta().1;
        self.inlet(inner, row, x - 6);
        self.tunnels.push((x - 6, row));
        self.inlet(outer, y, x - 4);
        self.belts.push((x - 4, y, side.opposite()));
        self.belts.push((x - 4, row, West));
        self.arms.push((x - 1, row, West, inner));
        self.arms.push((x - 2, row, West, outer));
    }
}
