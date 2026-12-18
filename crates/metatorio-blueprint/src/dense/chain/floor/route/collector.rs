//! Spread saturated multi-machine collections over both sides. A belt
//! filled by several asynchronous hands can have persistent gaps even if
//! their individual swing rates are adequate.
use super::*;
use crate::belt_lanes::BeltSide;
use crate::topology::relative;
use ends::Belt;

impl Board<'_> {
    /// All routes are complete. No subsequent tunnel search needs the
    /// buried mask, but the cap resolver still needs the surface state.
    pub(super) fn spread_drops(&mut self) {
        if self.collectors.is_empty() {
            return;
        }
        let ports = self.problem.parts.ports;
        let mut protected = std::collections::HashSet::new();
        let mut drops = Vec::with_capacity(self.arms.len());
        for arm in &self.arms {
            let Some(reach) = ports.inserter_reach(arm.name) else {
                return;
            };
            let out = arm.at.step(arm.pickup, -reach);
            protected.insert(arm.at.step(arm.pickup, reach));
            protected.insert(out);
            drops.push((out, arm.pickup.opposite()));
        }
        protected.extend(self.ports.iter().map(|p| p.1));
        protected.extend(self.ends.iter().map(|end| self.belts[end.belt].0));
        for range in &self.collectors {
            let Some(edit) = shortcut(
                &self.belts,
                &drops[range.clone()],
                |p| protected.contains(&p),
                |p| self.free(p),
                self.problem.belt.max_underground_span(),
            ) else {
                continue;
            };
            for &(i, _) in &edit.changes {
                self.surface[self.shape.index(self.belts[i].0)] = Space::Free;
            }
            for (i, belt) in edit.changes {
                self.belts[i] = belt;
                self.surface[self.shape.index(belt.0)] = Space::Transport;
            }
            for i in edit.remove.into_iter().rev() {
                let tile = self.belts.remove(i).0;
                self.surface[self.shape.index(tile)] = Space::Free;
                for end in &mut self.ends {
                    debug_assert_ne!(end.belt, i);
                    if end.belt > i {
                        end.belt -= 1;
                    }
                }
            }
        }
    }
}

struct Shortcut {
    changes: Vec<(usize, Belt)>,
    remove: Vec<usize>,
}

/// A row of consecutive drop sites sometimes doubles back alongside
/// itself. Reverse the order of that prefix, cutting across at the
/// original first site. All its hands then drop on the other side.
/// No hand or receiver moves. The drawing can be rotated or mirrored.
///
/// ```text
///     v < ← hand             . v ← hand
///     v ^ ← hand     -->     . v ← hand
///     v ^ ← hand             v < ← hand
///     v                      v
/// ```
fn shortcut(
    belts: &[Belt],
    drops: &[(Point, Direction)],
    protected: impl Fn(Point) -> bool,
    free: impl Fn(Point) -> bool,
    span: i32,
) -> Option<Shortcut> {
    let &(start, out) = drops.first()?;
    let index = |p| belts.iter().position(|b| b.0 == p);
    let (_, d, kind) = belts[index(start)?];
    if kind.is_some() || crate::topology::same_axis(d, out) {
        return None;
    }
    let side = BeltSide::inserter_drop(relative(out, d), None);
    // Preserve already distributed flows. Use the very same tangent
    // rule as final lane verification, including hands on inside bends.
    for &(p, travel) in &drops[1..] {
        let (_, face, kind) = belts[index(p)?];
        let bend = if kind.is_none() {
            DIRS.into_iter().find_map(|via| {
                let (_, from, k) = belts[index(p.step(via, -1))?];
                (from == via && k != Some("input") && !crate::topology::same_axis(via, face))
                    .then(|| relative(via, face))
            })
        } else {
            None
        };
        if BeltSide::inserter_drop(relative(travel, face), bend) != side {
            return None;
        }
    }

    let back = d.opposite();
    let mut changes = vec![];
    let mut remove = vec![];
    for (n, &(p, direction)) in drops.iter().enumerate() {
        if p != start.step(d, n as i32) || direction != out {
            return None;
        }
        let i = index(p)?;
        let (_, face, kind) = belts[i];
        if kind.is_some() || !(face == d || face == out) {
            return None;
        }
        changes.push((i, (p, if n == 0 { out } else { back }, None)));
        if n > 0 {
            let adjacent = p.step(out, 1);
            let j = index(adjacent)?;
            if protected(adjacent) || belts[j] != (adjacent, back, None) {
                return None;
            }
            remove.push(j);
        }
        if face == out {
            break;
        }
    }
    if changes.len() < 2 || changes.len() == drops.len() {
        return None;
    }
    let join = start.step(out, 1);
    let i = index(join)?;
    if protected(join) || belts[i].1 != back {
        return None;
    }
    match belts[i].2 {
        None => {}
        Some("input") => {
            // Feed the mouth straight. Move it one step along its
            // existing tunnel, keeping at least one buried tile.
            let next = join.step(back, 1);
            if !free(next) {
                return None;
            }
            let (distance, output) = (2..=span).find_map(|n| {
                let b = belts[index(join.step(back, n))?];
                (b.2.is_some() && crate::topology::same_axis(b.1, back)).then_some((n, b))
            })?;
            if distance < 3 || output.1 != back || output.2 != Some("output") {
                return None;
            }
            let reuse = remove.pop()?;
            changes.push((reuse, (join, back, None)));
            changes.push((i, (next, back, Some("input"))));
        }
        _ => return None,
    }
    remove.sort_unstable();
    Some(Shortcut { changes, remove })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hairpin_can_move_a_whole_bank_to_the_idle_side_in_any_orientation() {
        for d in DIRS {
            for travel in DIRS {
                if crate::topology::same_axis(d, travel) {
                    continue;
                }
                let back = d.opposite();
                let start = Point(10, 10);
                let join = start.step(travel, 1);
                for n in 2..=4 {
                    let mut drops = vec![];
                    let mut belts = vec![];
                    for k in 0..n {
                        let p = start.step(d, k);
                        drops.push((p, travel));
                        belts.push((p, if k + 1 == n { travel } else { d }, None));
                        if k > 0 {
                            belts.push((join.step(d, k), back, None));
                        }
                    }
                    let last = start.step(back, 6);
                    drops.push((last, travel));
                    belts.push((last, d, None));
                    belts.push((join, back, None));
                    let edit = shortcut(&belts, &drops, |_| false, |_| false, 5).unwrap();
                    assert_eq!(edit.remove.len(), n as usize - 1);
                    assert_eq!(edit.changes.len(), n as usize);
                    for (i, (_, (p, dir, kind))) in edit.changes.iter().enumerate() {
                        assert_eq!(*p, start.step(d, i as i32));
                        assert_eq!(*dir, if i == 0 { travel } else { back });
                        assert_eq!(*kind, None);
                    }
                    assert!(
                        shortcut(&belts, &drops, |p| p == join.step(d, 1), |_| true, 5).is_none()
                    );
                    // Don't fold an already balanced collector onto one side.
                    drops.last_mut().unwrap().1 = travel.opposite();
                    assert!(shortcut(&belts, &drops, |_| false, |_| true, 5).is_none());
                }
            }
        }
    }

    #[test]
    fn a_hood_can_advance_only_along_its_existing_tunnel_with_clear_space() {
        let mut belts = [
            (Point(1, 1), North, None),
            (Point(1, 0), West, None),
            (Point(0, 0), South, None),
            (Point(0, 1), South, Some("input")),
            (Point(0, 4), South, Some("output")),
            (Point(3, 5), North, None),
        ];
        let drops = [
            (Point(1, 1), West),
            (Point(1, 0), West),
            (Point(3, 5), West),
        ];
        let edit = shortcut(&belts, &drops, |_| false, |p| p == Point(0, 2), 5).unwrap();
        assert!(edit.remove.is_empty());
        assert!(
            edit.changes
                .contains(&(3, (Point(0, 2), South, Some("input"))))
        );
        assert!(edit.changes.contains(&(2, (Point(0, 1), South, None))));
        assert!(shortcut(&belts, &drops, |_| false, |_| false, 5).is_none());
        assert!(shortcut(&belts, &drops, |p| p == Point(0, 1), |_| true, 5).is_none());
        belts[4].0 = Point(0, 3);
        assert!(shortcut(&belts, &drops, |_| false, |_| true, 5).is_none());
    }
}
