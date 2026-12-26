//! An interior-point solver can leave tiny nonzero amounts on closed
//! balances. Infer zeros only from the constraints, independently of the
//! amounts or their units. Requires nonnegative variables and rows in
//! equality or <= form.
use super::ParsedRow;

/// Reuse the transpose from column coalescing (the last row is the cost).
/// Each homogeneous row becomes one-sided at most once. Each fixed
/// variable visits each of its incident rows at most once.
pub(super) fn restore(rows: &[ParsedRow], columns: &[Vec<(usize, u64)>], values: &mut [f64]) {
    let mut counts = vec![[0usize; 2]; rows.len()];
    let mut queue = vec![];
    let one_sided =
        |eq, [pos, neg]: [usize; 2]| (pos > 0 && neg == 0) || (eq && pos == 0 && neg > 0);
    for (i, row) in rows.iter().enumerate() {
        if row.rhs == 0. {
            for &(_, a) in &row.terms {
                if a != 0. {
                    counts[i][usize::from(a < 0.)] += 1;
                }
            }
            if one_sided(row.is_equality, counts[i]) {
                queue.push(i);
            }
        }
    }
    if queue.is_empty() {
        return;
    }
    let mut fixed = vec![false; values.len()];
    while let Some(i) = queue.pop() {
        for &(j, a) in &rows[i].terms {
            if a == 0. || fixed[j] {
                continue;
            }
            fixed[j] = true;
            values[j] = 0.;
            for &(k, bits) in &columns[j] {
                if k == rows.len() || rows[k].rhs != 0. {
                    continue;
                }
                let sign = usize::from(f64::from_bits(bits) < 0.);
                counts[k][sign] -= 1;
                if counts[k][sign] == 0 && one_sided(rows[k].is_equality, counts[k]) {
                    queue.push(k);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propagate_exact_zeros_through_reversed_balances_and_leave_a_small_live_flow() {
        let row = |is_equality, rhs, terms| ParsedRow {
            is_equality,
            rhs,
            terms,
        };
        let rows = [
            row(false, 0., vec![(1, -2.), (2, 1.)]),
            row(true, 0., vec![(0, 1.), (1, -3.)]),
            row(false, 0., vec![(0, 1.)]),
            row(false, 0., vec![(2, 1.), (3, -1.)]),
            row(true, 1e-24, vec![(3, 1.)]),
        ];
        let mut columns = vec![vec![]; 4];
        for (i, r) in rows.iter().enumerate() {
            for &(j, a) in &r.terms {
                columns[j].push((i, a.to_bits()));
            }
        }
        columns[0].push((rows.len(), 1_f64.to_bits()));
        let mut values = [1e-15, 1e-15, 1e-15, 1e-24];
        restore(&rows, &columns, &mut values);
        assert_eq!(values, [0., 0., 0., 1e-24]);
    }
}
