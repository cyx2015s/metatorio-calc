//! Compact finite beacon columns. The integer prefix at y is the number
//! of beacon starts strictly before y. A receiver sees the difference of
//! two prefixes. The same representation limits starts in *every* window
//! of one tower height, so the selected rectangles can never overlap.
use super::super::constraints;

/// Each request describes a half-open interval of candidate top edges
/// and a closed interval of allowed hit counts. Identical parallel
/// columns can be solved together when they cover the same receivers.
/// Colour successive starts cyclically: at most `columns` starts occur
/// within a tower height, so the next use of a colour is far enough away.
pub(super) fn pack(
    height: i32,
    tower: i32,
    columns: i32,
    requests: impl IntoIterator<Item = (i32, i32, i32, i32)>,
) -> Option<Vec<i32>> {
    if tower < 1 || columns < 1 || height < tower {
        return None;
    }
    let end = height - tower + 1;
    let mut arcs = vec![vec![]; end as usize + 1];
    for i in 1..=end {
        arcs[i as usize - 1].push((i as usize, 0));
        arcs[i as usize].push(((i - tower).max(0) as usize, -columns));
    }
    for (left, right, low, high) in requests {
        let l = left.clamp(0, end);
        let r = right.clamp(0, end);
        if r < l || low > high || (r - l + tower - 1) / tower * columns < low {
            return None;
        }
        arcs[l as usize].push((r as usize, low));
        arcs[r as usize].push((l as usize, -high));
    }
    let prefix = constraints::least(&arcs)?;
    Some(
        prefix
            .windows(2)
            .enumerate()
            .flat_map(|(y, p)| std::iter::repeat_n(y as i32, (p[1] - p[0]) as usize))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_columns_match_exhaustive_small_boards() {
        // Empty, exact, and ranged windows; compare the minimum number
        // of physical towers with full enumeration of two short columns.
        for height in 3..=7 {
            for th in 2..=3 {
                for columns in 1..=2 {
                    let n = height - th + 1;
                    let possible: Vec<_> = (0..1u32 << (n * columns))
                        .filter_map(|mask| {
                            let mut ys = vec![];
                            for c in 0..columns {
                                let mut previous = -th;
                                for y in 0..n {
                                    if mask & (1 << (y + n * c)) == 0 {
                                        continue;
                                    }
                                    if y - previous < th {
                                        return None;
                                    }
                                    previous = y;
                                    ys.push(y);
                                }
                            }
                            Some(ys)
                        })
                        .collect();
                    for a in 0..=3 {
                        for b in 0..=3 {
                            let req = [(-1, n - 1, a, a), (1, n + 1, b, b + 1)];
                            let valid = |ys: &[i32]| {
                                req.iter().all(|&(l, r, k, m)| {
                                    let hits =
                                        ys.iter().filter(|&&y| l <= y && y < r).count() as i32;
                                    (k..=m).contains(&hits)
                                })
                            };
                            let exact = possible.iter().filter(|ys| valid(ys)).map(Vec::len).min();
                            let found = pack(height, th, columns, req);
                            assert_eq!(found.as_ref().map(Vec::len), exact);
                            if let Some(ys) = found {
                                assert!(valid(&ys));
                                assert!(
                                    ys.iter()
                                        .zip(ys.iter().skip(columns as usize))
                                        .all(|(a, b)| b - a >= th)
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
