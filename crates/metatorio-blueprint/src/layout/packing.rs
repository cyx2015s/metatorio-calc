//! Pack a small set of already routed lines, without rotating machines
//! or changing a single belt. For each subset retain all nondominated
//! width/height pairs reachable with horizontal or vertical cuts.
use crate::extract::lines::{MAX_COPIES, MAX_LINES};
use std::collections::BTreeMap;

type Tile = (i32, i32);
type Origins = [Tile; MAX_LINES];

/// Leave space on both sides of a horizontal cut for each line's
/// loader, chest and label. If a line already starts with a dedicated
/// pole row, the adjacent panel cannot touch any of its pipes or belts.
const H_GAP: i32 = 9;
const V_GAP: i32 = 2;

pub(super) fn pack(sizes: &[Tile], has_pole_row: bool) -> Option<Vec<Tile>> {
    let vertical = if has_pole_row { 0 } else { V_GAP };
    let n = sizes.len();
    if n == 0 || n > MAX_COPIES || sizes.iter().any(|&(w, h)| w <= 0 || h <= 0) {
        return None;
    }
    if sizes.iter().all(|&s| s == sizes[0]) {
        // Every complete rectangular grid costs the same when counting
        // access aisles on its outer edge. Choose the shortest long side,
        // then the smallest clean footprint. Keep the ordering stable.
        let (w, h) = sizes[0];
        let pitch_x = i64::from(w) + i64::from(H_GAP);
        let pitch_y = i64::from(h) + i64::from(vertical);
        let columns = (1..=n)
            .filter(|cols| n.is_multiple_of(*cols))
            .min_by_key(|&cols| {
                let width = cols as i64 * pitch_x - i64::from(H_GAP);
                let height = (n / cols) as i64 * pitch_y - i64::from(vertical);
                (width.max(height), i128::from(width) * i128::from(height))
            })?;
        let x = i32::try_from(pitch_x).ok()?;
        let y = i32::try_from(pitch_y).ok()?;
        x.checked_mul((columns - 1) as i32)?.checked_add(w)?;
        y.checked_mul((n / columns - 1) as i32)?.checked_add(h)?;
        return Some(
            (0..n)
                .map(|i| ((i % columns) as i32 * x, (i / columns) as i32 * y))
                .collect(),
        );
    }
    if n > MAX_LINES {
        return None;
    }
    let mut memo: Vec<BTreeMap<Tile, Origins>> = vec![BTreeMap::new(); 1 << n];
    for mask in 1usize..(1 << n) {
        if mask.is_power_of_two() {
            memo[mask].insert(sizes[mask.trailing_zeros() as usize], [(0, 0); MAX_LINES]);
            continue;
        }
        let mut candidates = BTreeMap::new();
        let mut right = (mask - 1) & mask;
        while right > 0 {
            let left = mask ^ right;
            // Mirror-equivalent placements have the same cost.
            if left < right {
                for (&(w, h), a) in &memo[left] {
                    for (&(x, y), b) in &memo[right] {
                        let dx = w.checked_add(H_GAP)?;
                        let dy = h.checked_add(vertical)?;
                        for (size, offset) in [
                            ((dx.checked_add(x)?, h.max(y)), (dx, 0)),
                            ((w.max(x), dy.checked_add(y)?), (0, dy)),
                        ] {
                            candidates.entry(size).or_insert_with(|| {
                                let mut result = *a;
                                for i in 0..n {
                                    if right & (1 << i) != 0 {
                                        result[i] = (b[i].0 + offset.0, b[i].1 + offset.1);
                                    }
                                }
                                result
                            });
                        }
                    }
                }
            }
            right = (right - 1) & mask;
        }
        let mut min_height = i32::MAX;
        candidates.retain(|&(_, h), _| {
            if h >= min_height {
                return false;
            }
            min_height = h;
            true
        });
        memo[mask] = candidates;
    }
    let (_, positions) = memo
        .last()?
        .iter()
        .min_by_key(|&(&(w, h), _)| (i64::from(w) * i64::from(h), w.max(h)))?;
    Some(positions[..n].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_cuts_fit_complementary_shapes() {
        // The two small lines fit beside the tall one.
        let sizes = [(50, 62), (31, 30), (31, 30)];
        let p = pack(&sizes, false).unwrap();
        let width = (0..3).map(|i| p[i].0 + sizes[i].0).max().unwrap();
        let height = (0..3).map(|i| p[i].1 + sizes[i].1).max().unwrap();
        assert_eq!((width, height), (90, 62));
        assert_eq!(p, pack(&sizes, false).unwrap());
    }
    #[test]
    fn repeated_strips_share_access_rows_and_limit_the_longest_side() {
        for (sealed, height) in [(true, 112), (false, 126)] {
            let p = pack(&[(177, 14); 8], sealed).unwrap();
            let mut origins = p.clone();
            origins.sort_unstable();
            assert_eq!(origins.iter().map(|q| q.0).max(), Some(0));
            let step = (height - 14) / 7;
            assert!(
                origins
                    .iter()
                    .enumerate()
                    .all(|(i, &q)| q == (0, i as i32 * step))
            );
        }
    }
    #[test]
    fn no_overlap_even_with_helpers_and_full_search_limit() {
        let sizes = [
            (26, 40),
            (90, 37),
            (27, 19),
            (150, 60),
            (55, 28),
            (97, 20),
            (31, 18),
            (15, 13),
        ];
        let p = pack(&sizes, false).unwrap();
        for (i, &(x, y)) in p.iter().enumerate() {
            for (j, &(u, v)) in p[..i].iter().enumerate() {
                assert!(
                    x + sizes[i].0 + H_GAP <= u
                        || u + sizes[j].0 + H_GAP <= x
                        || y + sizes[i].1 + V_GAP <= v
                        || v + sizes[j].1 + V_GAP <= y
                );
            }
        }
        assert!(pack(&[], false).is_none());
        let mut heterogeneous = [(11, 10); MAX_LINES + 1];
        heterogeneous[0] = (12, 20);
        assert!(pack(&heterogeneous, false).is_none());
        assert!(pack(&[(11, 10); MAX_COPIES + 1], false).is_none());
        assert!(pack(&[(i32::MAX, i32::MAX); 2], false).is_none());
        let grid = pack(&[(51, 18); 36], false).unwrap();
        assert_eq!(grid.len(), 36);
        assert_eq!(grid.iter().max(), Some(&(180, 160)));
    }
}
