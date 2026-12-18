//! Resolve dead ends together, after all transport tiles have been assigned.
//! Two opposing fronts cannot exchange items. A perpendicular neighbour
//! would side-load, even if a hand normally removes everything in time.
use super::*;

pub(super) type Belt = (Point, Direction, Option<&'static str>);

#[derive(Clone, Copy)]
pub(super) struct End {
    pub belt: usize,
    pub arrival: Option<Direction>,
    pub fixed: Option<Direction>,
    pub prefer: Option<Direction>,
    pub pickup: bool,
}

impl End {
    fn permits(self, face: Direction) -> bool {
        self.fixed.is_none_or(|d| d == face) && self.arrival != Some(face.opposite())
    }

    fn stop(self, belts: &[Belt], span: i32) -> Option<Direction> {
        // A stand-alone input is safe only on a straight approach with
        // a real pickup. Do not cut an existing tunnel or risk the game
        // joining two loose mouths when the blueprint is constructed.
        let d = self.arrival?;
        if !self.pickup || self.fixed.is_some() || span < 2 {
            return None;
        }
        let at = belts[self.belt].0;
        let mut fed = false;
        for &(tile, face, kind) in belts {
            if tile == at.step(d, -1) && face == d && kind.is_none() {
                fed = true;
            }
            if kind.is_some() && crate::topology::same_axis(d, face) {
                let distance = at.dist(tile);
                if distance <= span
                    && (at.step(d, distance) == tile || at.step(d, -distance) == tile)
                {
                    return None;
                }
            }
        }
        fed.then_some(d)
    }
}

/// A non-empty result lists the intentional underground terminals, by
/// belt index. Other underground inputs must still have a matching exit.
pub(super) fn resolve(
    ends: &[End],
    belts: &mut [Belt],
    free_front: impl Fn(Point) -> bool,
    span: i32,
) -> Option<BTreeSet<usize>> {
    let mut stops = BTreeSet::new();
    if ends.is_empty() {
        return Some(stops);
    }
    let mut blocked = vec![];
    for (i, end) in ends.iter().enumerate() {
        let (at, original, _) = belts[end.belt];
        let preferences = [
            end.prefer,
            end.arrival.filter(|_| end.prefer.is_some()),
            Some(original),
        ];
        let free = preferences
            .into_iter()
            .flatten()
            .chain(DIRS)
            .find(|&d| end.permits(d) && free_front(at.step(d, 1)));
        if let Some(face) = free {
            belts[end.belt].1 = face;
        } else {
            blocked.push(i);
        }
    }
    if blocked.is_empty() {
        return Some(stops);
    }

    // A path of four ends has a perfect pairing, but matching its middle
    // edge first strands both outer ends. Enumerate the legal neighbours
    // once and backtrack on conflicts. Only dead ends may be redirected.
    let mut choices = Vec::with_capacity(blocked.len());
    for &i in &blocked {
        let end = ends[i];
        let from = belts[end.belt].0;
        let mut pairs: Vec<_> = ends
            .iter()
            .enumerate()
            .filter_map(|(j, other)| {
                let to = belts[other.belt].0;
                DIRS.into_iter()
                    .find(|&d| {
                        from.step(d, 1) == to && end.permits(d) && other.permits(d.opposite())
                    })
                    .map(|d| (j, d))
            })
            .collect();
        pairs.sort_by_key(|&(j, _)| !blocked.contains(&j));
        choices.push(Choice { i, pairs });
    }
    choices.sort_by_key(|c| c.pairs.len());
    // Try surface-only pairings before spending a hood. Keep this a
    // small local repair even in pathological multi-output factories.
    let mut used = vec![false; ends.len()];
    for limit in [0, span] {
        let mut search = Pairing {
            ends,
            used: &mut used,
            belts,
            span: limit,
            budget: 256,
        };
        if search.assign(&choices) {
            for &i in &blocked {
                let id = ends[i].belt;
                if belts[id].2 == Some("input") {
                    stops.insert(id);
                }
            }
            return Some(stops);
        }
    }
    None
}

struct Choice {
    i: usize,
    pairs: Vec<(usize, Direction)>,
}

struct Pairing<'a> {
    ends: &'a [End],
    used: &'a mut [bool],
    belts: &'a mut [Belt],
    span: i32,
    budget: usize,
}

impl Pairing<'_> {
    fn assign(&mut self, choices: &[Choice]) -> bool {
        let Some((c, rest)) = choices.split_first() else {
            return true;
        };
        if self.used[c.i] {
            return self.assign(rest);
        }
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        self.used[c.i] = true;
        let end = self.ends[c.i];
        let original = self.belts[end.belt];
        for &(j, d) in &c.pairs {
            if self.used[j] {
                continue;
            }
            let other = self.ends[j].belt;
            let prev = self.belts[other].1;
            self.belts[end.belt].1 = d;
            self.belts[other].1 = d.opposite();
            self.used[j] = true;
            if self.assign(rest) {
                return true;
            }
            self.used[j] = false;
            self.belts[other].1 = prev;
        }
        if let Some(d) = end.stop(self.belts, self.span) {
            self.belts[end.belt] = (original.0, d, Some("input"));
            if self.assign(rest) {
                return true;
            }
        }
        self.belts[end.belt] = original;
        self.used[c.i] = false;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tail(belt: usize, arrival: Direction) -> End {
        End {
            belt,
            arrival: Some(arrival),
            fixed: None,
            prefer: None,
            pickup: true,
        }
    }

    #[test]
    fn two_trapped_bends_can_face_each_other_but_cannot_reverse() {
        let mut belts = [(Point(1, 1), South, None), (Point(2, 1), South, None)];
        let ends = [tail(0, South), tail(1, South)];
        let stops = resolve(&ends, &mut belts, |_| false, 5).unwrap();
        assert!(stops.is_empty());
        assert_eq!((belts[0].1, belts[1].1), (East, West));
        assert!(resolve(&[tail(0, West), ends[1]], &mut belts, |_| false, 5).is_none());
        // Do not redirect an intervening through belt.
        assert!(resolve(&ends[..1], &mut belts, |_| false, 5).is_none());
    }

    #[test]
    fn pairing_uses_all_four_ends_before_resorting_to_underground_inputs() {
        let mut belts = [0, 1, 2, 3].map(|x| (Point(x, 0), South, None));
        let ends = [1, 2, 0, 3].map(|i| tail(i, South));
        let stops = resolve(&ends, &mut belts, |_| false, 5).unwrap();
        assert!(stops.is_empty());
        assert_eq!(belts.map(|b| b.1), [East, West, East, West]);
    }

    #[test]
    fn fixed_exit_faces_an_adjacent_end_without_changing_tunnel_direction() {
        let mut belts = [
            (Point(1, 1), East, Some("output")),
            (Point(2, 1), South, None),
        ];
        let exit = End {
            fixed: Some(East),
            ..tail(0, East)
        };
        let ends = [exit, tail(1, South)];
        let stops = resolve(&ends, &mut belts, |point| point == Point(2, 2), 5).unwrap();
        assert!(stops.is_empty());
        assert_eq!(belts[0], (Point(1, 1), East, Some("output")));
        assert_eq!(belts[1].1, West);
        let closed = End {
            fixed: Some(South),
            ..ends[1]
        };
        assert!(resolve(&[exit, closed], &mut belts, |_| false, 5).is_none());
    }

    #[test]
    fn busy_pickup_keeps_the_last_tile_straight_if_the_preferred_front_is_busy() {
        let mut belts = [(Point(1, 1), West, None)];
        let ends = [End {
            prefer: Some(East),
            ..tail(0, North)
        }];
        resolve(&ends, &mut belts, |_| true, 5).unwrap();
        assert_eq!(belts[0].1, East);
        resolve(&ends, &mut belts, |p| p != Point(2, 1), 5).unwrap();
        assert_eq!(belts[0].1, North);
    }

    #[test]
    fn a_pickup_stop_requires_a_straight_feed_and_no_inline_tunnel() {
        let ends = [tail(1, East)];
        let belts = [
            (Point(0, 1), East, None),
            (Point(1, 1), North, None),
            (Point(2, 1), North, None),
        ];
        let mut fitted = belts;
        let stops = resolve(&ends, &mut fitted, |_| false, 5).unwrap();
        assert_eq!(stops, BTreeSet::from([1]));
        assert_eq!(fitted[1], (Point(1, 1), East, Some("input")));
        assert_eq!(fitted[2], belts[2]);
        let mut line = belts;
        let no_pickup = End {
            pickup: false,
            ..ends[0]
        };
        assert!(resolve(&[no_pickup], &mut line, |_| false, 5).is_none());
        let mut bent = belts;
        bent[0].1 = South;
        assert!(resolve(&ends, &mut bent, |_| false, 5).is_none());
        for x in [-4, 2, 6] {
            for face in [East, West] {
                for kind in ["input", "output"] {
                    let mut line = belts.to_vec();
                    line.push((Point(x, 1), face, Some(kind)));
                    assert!(resolve(&ends, &mut line, |_| false, 5).is_none());
                }
            }
        }
        let mut cross = belts;
        cross[2].2 = Some("input");
        assert!(resolve(&ends, &mut cross, |_| false, 5).is_some());
    }
}
