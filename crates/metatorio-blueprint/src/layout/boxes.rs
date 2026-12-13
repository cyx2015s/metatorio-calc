//! Search the rectangular envelope of a bus tap. Widening a short box
//! repeatedly can be expensive when another row alone would suffice.
//! Interleave heights, in order of the cheapest area still possible at
//! each width step. A tie goes to the lower height, regardless of timing.

/// Return (actual width, solution). Ranges cover every integral width
/// between two adjacent coarse steps. On a hit, refine within the range.
/// The negotiated-congestion solver is heuristic: an unsuccessful
/// probe does not certify that a box is physically impossible.
pub(super) fn search<T>(
    width: i32,
    body_height: i32,
    heights: &[i32],
    extensions: &[i32],
    mut solve: impl FnMut(i32, i32) -> Option<T>,
) -> Option<(i32, T)> {
    let score = |y: i32, w: i32| {
        (
            i64::from(w) * (i64::from(y) + 1 + i64::from(body_height)),
            y,
        )
    };
    let mut probes = Vec::with_capacity(heights.len() * extensions.len());
    let mut lower = width;
    for &extension in extensions {
        let upper = width + extension;
        for (row, &y) in heights.iter().enumerate() {
            probes.push((score(y, lower), row, lower, upper));
        }
        lower = upper + 1;
    }
    probes.sort_unstable();
    let mut best = None;
    let mut winner = (i64::MAX, i32::MAX);
    for (bound, row, mut lo, upper) in probes {
        if bound >= winner {
            break;
        }
        let y = heights[row];
        // There is no reason to try a width that cannot beat the best
        // actual area, even at the coarsest search step.
        let available = winner.0 - i64::from(y >= winner.1);
        let max_width = available / (i64::from(y) + 1 + i64::from(body_height));
        let mut hi = i64::from(upper).min(max_width) as i32;
        let Some(mut solution) = solve(y, hi) else {
            continue;
        };
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if let Some(smaller) = solve(y, mid) {
                solution = smaller;
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        winner = score(y, hi);
        best = Some((hi, solution));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_wide_dead_ends_if_one_more_row_is_cheaper() {
        let mut calls = Vec::new();
        let result = search(32, 24, &[27, 28, 29], &[0, 2, 6, 12, 22], |y, w| {
            calls.push((y, w));
            (y >= 28).then_some(y)
        });
        assert_eq!(result, Some((32, 28)));
        assert_eq!(calls, [(27, 32), (28, 32)]);
    }

    #[test]
    fn interleaved_search_matches_exhaustive_for_monotone_boxes() {
        let heights = [1, 2, 3, 5];
        for w0 in 4..=13 {
            for w1 in 4..=13 {
                for w2 in 4..=13 {
                    let required = [w0, w1, w2, 13];
                    let solve = |y: i32, w: i32| {
                        let i = heights.iter().position(|&h| h == y).unwrap();
                        (w >= required[i]).then_some(y)
                    };
                    let expected = heights
                        .into_iter()
                        .flat_map(|y| (4..=12).map(move |w| (w, y)))
                        .filter(|&(w, y)| solve(y, w).is_some())
                        .min_by_key(|&(w, y)| (w * (y + 1 + 5), y));
                    assert_eq!(search(4, 5, &heights, &[0, 2, 5, 8], solve), expected);
                }
            }
        }
    }
}
