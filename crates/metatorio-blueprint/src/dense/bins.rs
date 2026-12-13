//! Pack physical row terminals onto the theoretical minimum number of
//! belts. Neither side can be flipped.
use crate::boundary::{EPS, minimum};

type Load = (f64, f64);

fn add(a: Load, b: Load, capacity: f64) -> Option<Load> {
    let sum = (a.0 + b.0, a.1 + b.1);
    (sum.0 <= capacity && sum.1 <= capacity).then_some(sum)
}

pub(super) fn partition(loads: &[Load], speed: f64) -> Option<Vec<Vec<usize>>> {
    if !speed.is_finite() || speed <= 0. {
        return None;
    }
    if loads.is_empty() {
        return Some(vec![]);
    }
    let cap = speed / 2. + EPS;
    let mut total = (0., 0.);
    for &(a, b) in loads {
        if !(0.0..=cap).contains(&a) || !(0.0..=cap).contains(&b) {
            return None;
        }
        total.0 += a;
        total.1 += b;
    }
    let count = minimum(total.0 + total.1, speed);
    if count == 0 || count > loads.len() || total.0.max(total.1) > count as f64 * cap {
        return None;
    }

    // Non-negative loads make maximal prefixes optimal among contiguous
    // partitions. Leave one terminal per remaining belt even at tolerance.
    let mut groups = Vec::with_capacity(count);
    let mut next = 0;
    for remaining in (0..count).rev() {
        let first = next;
        let mut used = (0., 0.);
        while next < loads.len() - remaining {
            let Some(merged) = add(used, loads[next], cap) else {
                break;
            };
            used = merged;
            next += 1;
        }
        groups.push((first..next).collect());
    }
    if next == loads.len() {
        return Some(groups);
    }

    // Largest side first. Prefer the tightest combined load on ties and
    // keep identical loads together so their bin order can be canonical.
    let mut order: Vec<_> = (0..loads.len()).collect();
    order.sort_by(|&i, &j| {
        let (a, b) = loads[i];
        let (c, d) = loads[j];
        c.max(d)
            .total_cmp(&a.max(b))
            .then_with(|| (c + d).total_cmp(&(a + b)))
            .then_with(|| c.total_cmp(&a))
    });

    // Iterative depth-first search. Bound candidate probes, not solutions.
    // Exhaustion skips this layout without adding belts or exceeding a lane.
    let mut used = vec![(0., 0.); count];
    let mut stack = Vec::with_capacity(loads.len());
    let mut bin = 0;
    for _ in 0..loads.len().saturating_mul(32).max(16_384) {
        if bin == count {
            let (previous, before) = stack.pop()?;
            used[previous] = before;
            // All previously empty belts are interchangeable.
            bin = if before == (0., 0.) {
                count
            } else {
                previous + 1
            };
            continue;
        }
        let load = loads[order[stack.len()]];
        let Some(merged) = add(used[bin], load, cap) else {
            bin += 1;
            continue;
        };
        stack.push((bin, used[bin]));
        used[bin] = merged;
        if stack.len() == loads.len() {
            for group in &mut groups {
                group.clear();
            }
            for (id, (slot, _)) in order.into_iter().zip(stack) {
                groups[slot].push(id);
            }
            for group in &mut groups {
                group.sort_unstable();
            }
            groups.sort_unstable_by_key(|group| group.first().copied());
            return groups.iter().all(|g| !g.is_empty()).then_some(groups);
        }
        // For equal loads, assigning to lower-numbered bins first removes
        // permutations and keeps long runs of identical rows linear.
        if loads[order[stack.len()]] != load {
            bin = 0;
        }
    }
    None
}

/// Use contiguous groups when some rows must feed *two* belts. A pair of
/// outer rows accepts half of the middle row each. This permits e.g. three
/// 10/s rows on two yellow belts even when no two rows fit on one belt.
/// The shortest path records (belt count, previous prefix, shared middle).
pub(super) fn bundles(loads: &[Load], speed: f64) -> Option<Vec<(Vec<usize>, bool)>> {
    if let Some(groups) = partition(loads, speed) {
        return Some(groups.into_iter().map(|g| (g, false)).collect());
    }
    let n = loads.len();
    let cap = speed / 2. + EPS;
    let mut best = vec![(usize::MAX, 0, false); n + 1];
    best[0] = (0, 0, false);
    for i in 0..n {
        let cost = best[i].0;
        if cost == usize::MAX {
            return None;
        }
        let mut pair = (0., 0.);
        for j in i..n {
            let Some(next) = add(pair, loads[j], cap) else {
                break;
            };
            pair = next;
            best[j + 1] = best[j + 1].min((cost + 1, i, false));
        }
        if i + 3 <= n {
            let (a, b) = loads[i + 1];
            let half = (a / 2., b / 2.);
            if a <= cap
                && b <= cap
                && add(loads[i], half, cap).is_some()
                && add(loads[i + 2], half, cap).is_some()
            {
                best[i + 3] = best[i + 3].min((cost + 2, i, true));
            }
        }
    }
    if best[n].0 != minimum(loads.iter().map(|(a, b)| a + b).sum(), speed) {
        return None;
    }
    let mut end = n;
    let mut groups = Vec::new();
    while end > 0 {
        let (_, start, shared) = best[end];
        groups.push(((start..end).collect(), shared));
        end = start;
    }
    groups.reverse();
    Some(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_row_can_cross_a_belt_boundary_but_not_a_side_limit() {
        assert_eq!(
            bundles(&[(5., 5.); 3], 15.),
            Some(vec![(vec![0, 1, 2], true)])
        );
        assert_eq!(
            bundles(&[(5., 5.), (5., 5.), (5., 5.), (5., 0.)], 15.),
            Some(vec![(vec![0], false), (vec![1, 2, 3], true)])
        );
        assert!(bundles(&[(6., 4.), (5., 5.), (4., 6.)], 15.).is_none());
    }

    #[test]
    fn adjacent_rows_win_even_when_sorted_first_fit_would_mix_them() {
        let loads = [(4., 4.), (5., 5.), (6., 6.), (4., 4.)];
        assert_eq!(partition(&loads, 20.), Some(vec![vec![0, 1], vec![2, 3]]));
    }

    #[test]
    fn preserve_physical_sides_and_pair_distant_opposites() {
        let loads = [(8., 2.), (8., 2.), (2., 8.), (2., 8.)];
        assert_eq!(partition(&loads, 20.), Some(vec![vec![0, 2], vec![1, 3]]));
        assert!(partition(&[(6., 0.), (6., 0.)], 20.).is_none());
        assert!(partition(&[(6., 6.); 3], 20.).is_none());
    }

    #[test]
    fn undo_greedy_six_plus_three_to_fit_both_belts() {
        let loads = [6., 5., 3., 2., 2., 2.].map(|x| (x, x));
        assert_eq!(
            partition(&loads, 20.),
            Some(vec![vec![0, 3, 4], vec![1, 2, 5]])
        );
    }

    #[test]
    fn solve_large_repeated_groups_without_recursive_search() {
        let mut loads = vec![(10., 0.); 1000];
        loads.extend([(0., 10.); 1000]);
        let result = partition(&loads, 20.).unwrap();
        assert_eq!(result.len(), 1000);
        for (i, group) in result.iter().enumerate() {
            assert_eq!(group.as_slice(), [i, 1000 + i]);
        }
    }

    #[test]
    fn tolerate_roundoff_but_reject_invalid_or_overloaded_rows() {
        assert_eq!(
            partition(&[(5., 5.), (5. + EPS / 4., 5.)], 20.),
            Some(vec![vec![0, 1]])
        );
        assert!(partition(&[(10. + 2. * EPS, 0.)], 20.).is_none());
        assert!(partition(&[(f64::NAN, 0.)], 20.).is_none());
        assert!(partition(&[(1., 0.)], 0.).is_none());
        assert_eq!(partition(&[], 20.), Some(vec![]));
    }
}
