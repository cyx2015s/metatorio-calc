//! Keep a sparse pickup off the inside of a dogleg. A long hand can
//! spend the entire time an item is on the curve chasing it, picking
//! nothing until the rest of the belt fills all the way back to the arm.
use super::*;
use ends::Belt;

impl Board<'_> {
    pub(super) fn straight_pickups(&self) -> Option<Self> {
        let parts = self.problem.parts;
        let long = &parts.options.long_inserter_name;
        let sparse = |a: &Arm<'_>| a.name == long && a.limit == Some(1);
        if !self.arms.iter().any(sparse)
            || !self.dividers.is_empty()
            || !self.joins.is_empty()
            || self.problem.stream.is_some()
            || self.problem.units.iter().any(|u| u.is_direct_drop)
        {
            return None;
        }
        let mut locked = std::collections::HashSet::new();
        locked.extend(self.ports.iter().map(|p| p.1));
        locked.extend(self.ends.iter().map(|e| self.belts[e.belt].0));
        locked.extend(
            self.release
                .values()
                .chain(self.movable.values())
                .map(|&(x, y)| Point(x, y)),
        );
        let mut pickups = Vec::new();
        for a in &self.arms {
            let r = parts.ports.inserter_reach(a.name)?;
            let p = a.at.step(a.pickup, r);
            if sparse(a) && !locked.contains(&p) {
                pickups.push((p, a.pickup));
            }
            locked.insert(p);
            locked.insert(a.at.step(a.pickup, -r));
        }
        let mut changed: Option<Self> = None;
        for (p, direction) in pickups {
            let board = changed.as_ref().unwrap_or(self);
            let Some(edit) = straighten(
                &board.belts,
                p,
                direction,
                |v| locked.contains(&v),
                |v| board.free(v),
                self.problem.belt.max_underground_span(),
            ) else {
                continue;
            };
            let b = changed.get_or_insert_with(|| self.clone());
            for (i, _) in &edit {
                if let Some(old) = b.belts.get(*i) {
                    b.surface[b.shape.index(old.0)] = Space::Free;
                }
            }
            for (i, belt) in edit {
                b.surface[b.shape.index(belt.0)] = Space::Transport;
                if i == b.belts.len() {
                    b.belts.push(belt);
                } else {
                    b.belts[i] = belt;
                }
            }
        }
        changed
    }
}

/// Push the two corners one tile forward. A U gains two tiles. A
/// staggered pair instead moves the crosspiece, shortening a tunnel
/// if necessary. All contact coordinates are preserved.
///
/// ```text
///  ^ v        > v       v .       v .
///  ^ v   ->   ^ v       > v  ->   v .
///                       . v       > v
/// ```
fn straighten(
    belts: &[Belt],
    p: Point,
    arm: Direction,
    locked: impl Fn(Point) -> bool,
    free: impl Fn(Point) -> bool,
    span: i32,
) -> Option<Vec<(usize, Belt)>> {
    let find = |p| belts.iter().position(|b| b.0 == p);
    let i = find(p)?;
    let (_, across, None) = belts[i] else {
        return None;
    };
    if !crate::topology::same_axis(across, arm) {
        return None;
    }
    let q = p.step(across, 1);
    let j = find(q)?;
    let (_, exit, None) = belts[j] else {
        return None;
    };
    if locked(q) || crate::topology::same_axis(across, exit) {
        return None;
    }
    let via = DIRS.into_iter().find(|&d| {
        !crate::topology::same_axis(across, d)
            && find(p.step(d, -1)).is_some_and(|k| belts[k].1 == d && belts[k].2 != Some("input"))
    })?;
    let a = p.step(via, 1);
    let b = q.step(via, 1);
    if !free(a) {
        return None;
    }
    let mut edit = vec![(i, (p, via, None))];
    if exit != via {
        if !free(b) {
            return None;
        }
        edit.extend([
            (belts.len(), (a, across, None)),
            (belts.len() + 1, (b, exit, None)),
        ]);
    } else {
        let k = find(b)?;
        if locked(b) || belts[k].1 != via || belts[k].2 == Some("output") {
            return None;
        }
        edit.push((j, (a, across, None)));
        if belts[k].2 == Some("input") {
            let next = b.step(via, 1);
            // The first same-axis mouth is decisive, even when reversed.
            let (n, d, kind) = (1..=span).find_map(|n| {
                let (_, d, kind) = belts[find(b.step(via, n))?];
                (kind.is_some() && crate::topology::same_axis(d, via)).then_some((n, d, kind))
            })?;
            if !free(next) || n < 3 || d != via || kind != Some("output") {
                return None;
            }
            edit.extend([
                (k, (b, via, None)),
                (belts.len(), (next, via, Some("input"))),
            ]);
        }
    }
    Some(edit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hairpin_extends_past_the_hand_in_either_orientation() {
        for via in DIRS {
            for across in DIRS
                .into_iter()
                .filter(|&d| !crate::topology::same_axis(via, d))
            {
                let p = Point(3, 3);
                let q = p.step(across, 1);
                let a = p.step(via, 1);
                let b = q.step(via, 1);
                let belts = [
                    (p.step(via, -1), via, None),
                    (p, across, None),
                    (q, via.opposite(), None),
                ];
                let plan =
                    |arm, lock, block| straighten(&belts, p, arm, |v| v == lock, |v| v != block, 5);
                let expected = vec![
                    (1, (p, via, None)),
                    (3, (a, across, None)),
                    (4, (b, via.opposite(), None)),
                ];
                assert_eq!(plan(across, p, q), Some(expected.clone()));
                assert_eq!(plan(across.opposite(), p, q), Some(expected));
                assert!(plan(via, p, q).is_none());
                assert!(plan(across, q, p).is_none());
                assert!(plan(across, p, a).is_none());
                assert!(plan(across, p, b).is_none());
            }
        }
    }

    #[test]
    fn offset_uses_only_slack_in_a_matched_tunnel() {
        let p = Point(3, 2);
        let a = Point(3, 3);
        let b = Point(2, 3);
        let mut belts = vec![
            (Point(3, 1), South, None),
            (p, West, None),
            (Point(2, 2), South, None),
            (b, South, Some("input")),
        ];
        let plan = |path: &[Belt], keep| straighten(path, p, East, |v| v == keep, |_| true, 5);
        assert!(plan(&belts, p).is_none());
        belts.push((Point(2, 5), South, Some("output")));
        assert!(plan(&belts, p).is_none());
        belts[4].0 = Point(2, 6);
        assert!(plan(&belts, b).is_none());
        assert_eq!(
            plan(&belts, p),
            Some(vec![
                (1, (p, South, None)),
                (2, (a, West, None)),
                (3, (b, South, None)),
                (5, (Point(2, 4), South, Some("input")))
            ])
        );
        belts.push((Point(2, 5), North, Some("input")));
        assert!(plan(&belts, p).is_none());
        belts[3].2 = None;
        assert_eq!(
            plan(&belts, p),
            Some(vec![(1, (p, South, None)), (2, (a, West, None))])
        );
    }
}
