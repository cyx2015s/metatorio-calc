//! Exact sign implications for the nonnegative activity model. No epsilon,
//! reachability from a game's "raw materials", or presumed recipe direction.
//! The full matrix remains available through the ordinary Builder::finish.
use super::{Builder, Columns, Error, IndexKey, Program, Row};
use metatorio_tasks::check_cancelled;

const NEG: usize = 0;
const POS: usize = 1;

fn sign(a: f64) -> usize {
    usize::from(a > 0.)
}

/// Can removing other terms leave a contribution of this sign on the
/// wrong side of a bound? Equality has both sides.
fn opposed(row: Row, direction: usize) -> bool {
    match row {
        Row::AtMost(_) => direction == POS,
        Row::AtLeast(_) => direction == NEG,
        Row::Equal(_) => true,
    }
}

impl<I: IndexKey, A: IndexKey> Builder<I, A> {
    /// Finish an optimization-only program, omitting activities that can
    /// provably be set to zero without worsening the objective. Row keys
    /// remain valid, retained activity keys stay in declaration order.
    /// Do not use this to list all feasible activities or quote alternatives.
    pub fn finish_relevant(mut self) -> Result<Program<I, A>, Error> {
        let keep = self.objective_support()?;
        // In the trivial, zero-optimum case preserve the regular program
        // contract (at least one activity). Do not invent a dummy variable.
        if keep.iter().any(|&k| k) && keep.iter().any(|&k| !k) {
            let mut mask = keep.iter();
            self.keys
                .retain(|_| *mask.next().expect("one bit per activity"));
            let mut mask = keep.iter();
            self.costs
                .retain(|_| *mask.next().expect("one bit per activity"));
            self.columns.project(&keep);
        }
        self.finish().map_err(Error::Str)
    }

    fn objective_support(&self) -> Result<Vec<bool>, Error> {
        let n = self.keys.len();
        let m = self.rows.len();
        let mut by_sign: Vec<[Vec<usize>; 2]> = (0..m).map(|_| [Vec::new(), Vec::new()]).collect();
        for i in 0..n {
            if i.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            for &(r, a) in self.columns.terms(i) {
                by_sign[r][sign(a)].push(i);
            }
        }
        // If a lower bound is nonnegative and no positive term remains,
        // every negative term is forced to zero. Symmetric for upper bounds.
        // Process each emptied side once. A cycle is never cut merely for
        // lacking an initial inventory at steady state.
        let mut remaining: Vec<_> = by_sign.iter().map(|[n, p]| [n.len(), p.len()]).collect();
        let mut absent = Vec::new();
        for (r, counts) in remaining.iter().enumerate() {
            for (side, &size) in counts.iter().enumerate() {
                if size == 0 {
                    absent.push((r, side));
                }
            }
        }
        let mut forced = vec![false; n];
        while let Some((r, side)) = absent.pop() {
            if absent.len().is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let row = self.rows[r];
            if !opposed(row, 1 - side) {
                continue;
            }
            let b = row.rhs();
            if b != 0. {
                if sign(b) == side {
                    return Err(Error::Infeasible);
                }
                continue;
            }
            for &i in &by_sign[r][1 - side] {
                if std::mem::replace(&mut forced[i], true) {
                    continue;
                }
                for &(row, a) in self.columns.terms(i) {
                    let s = sign(a);
                    remaining[row][s] -= 1;
                    if remaining[row][s] == 0 {
                        absent.push((row, s));
                    }
                }
            }
        }
        // Start with rows violated at zero and with every possible reward.
        // A retained negative term can require a positive counterpart only
        // for a finite lower bound. An upper bound is the converse.
        // Thus, zeroing the complement of the closure preserves feasibility:
        // if a discarded positive could be needed for a lower bound, the
        // RHS was positive or a retained term was negative. Either would
        // have included that entire side. All discarded non-forced costs
        // are nonnegative, so the projection cannot increase cost.
        let mut keep = vec![false; n];
        let mut decisions = Vec::new();
        let mut needed = Vec::new();
        let mut visited = vec![[false; 2]; m];
        for (r, &row) in self.rows.values().enumerate() {
            let b = row.rhs();
            if b != 0. && opposed(row, 1 - sign(b)) {
                needed.push((r, sign(b)));
            }
        }
        for (i, &cost) in self.costs.iter().enumerate() {
            if cost < 0. && !forced[i] {
                keep[i] = true;
                decisions.push(i);
            }
        }
        loop {
            while let Some((r, side)) = needed.pop() {
                if std::mem::replace(&mut visited[r][side], true) {
                    continue;
                }
                for &i in &by_sign[r][side] {
                    if !forced[i] && !std::mem::replace(&mut keep[i], true) {
                        decisions.push(i);
                    }
                }
            }
            let Some(i) = decisions.pop() else {
                break;
            };
            if decisions.len().is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            for &(row, a) in self.columns.terms(i) {
                if opposed(self.rows[row], sign(a)) {
                    needed.push((row, 1 - sign(a)));
                }
            }
        }
        Ok(keep)
    }
}

impl Columns {
    /// Compact in place without another copy of the matrix.
    fn project(&mut self, keep: &[bool]) {
        let (mut count, mut written) = (0, 0);
        for (i, &retain) in keep.iter().enumerate() {
            if !retain {
                continue;
            }
            let start = self.offsets[i];
            let end = self.offsets[i + 1];
            self.terms.copy_within(start..end, written);
            written += end - start;
            count += 1;
            self.offsets[count] = written;
        }
        self.offsets.truncate(count + 1);
        self.terms.truncate(written);
        self.terms.shrink_to_fit();
        self.offsets.shrink_to_fit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent exhaustive witness check for each small matrix. Covers
    // signed inputs, negative rewards, lower/upper/equal and zero rows.
    #[test]
    fn projecting_feasible_vectors_never_breaks_a_bound_or_increases_cost() {
        let mut state = 1109_u32;
        let mut draw = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            ((state >> 16) % 5) as i32 - 2
        };
        let mut witnesses = 0;
        let mut omitted = 0;
        for _ in 0..1500 {
            let mut b = Builder::new();
            let a: [[i32; 4]; 3] = std::array::from_fn(|_| std::array::from_fn(|_| draw()));
            let bounds: [Row; 3] = std::array::from_fn(|_| {
                let rhs = f64::from(draw());
                match draw().signum() {
                    -1 => Row::AtMost(rhs),
                    0 => Row::Equal(rhs),
                    _ => Row::AtLeast(rhs),
                }
            });
            let costs: [i32; 4] = std::array::from_fn(|_| draw());
            for (i, &row) in bounds.iter().enumerate() {
                b.row(i, row).unwrap();
            }
            for (j, &cost) in costs.iter().enumerate() {
                b.activity(j, f64::from(cost), (0..3).map(|i| (i, f64::from(a[i][j]))))
                    .unwrap();
            }
            let mask = b.objective_support();
            let dot = |x: &[i32; 4], y: &[i32; 4]| (0..4).map(|j| x[j] * y[j]).sum::<i32>();
            let valid = |x: &[i32; 4]| {
                bounds.iter().enumerate().all(|(i, row)| {
                    let y = f64::from(dot(x, &a[i]));
                    match row {
                        Row::Equal(t) => y == *t,
                        Row::AtMost(t) => y <= *t,
                        Row::AtLeast(t) => y >= *t,
                    }
                })
            };
            for v in 0usize..81 {
                let x = std::array::from_fn(|j| ((v / 3usize.pow(j as u32)) % 3) as i32);
                if !valid(&x) {
                    continue;
                }
                witnesses += 1;
                let m = mask.as_ref().unwrap();
                let p = std::array::from_fn(|j| if m[j] { x[j] } else { 0 });
                if x != p {
                    omitted += 1;
                }
                assert!(valid(&p) && dot(&p, &costs) <= dot(&x, &costs));
            }
        }
        assert!(witnesses > 1000 && omitted > 100);
    }
}
