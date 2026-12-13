//! Keep whole transfers on one track when both the supplying and the
//! consuming side have compatible boundaries. Never split a terminal
//! into several small bands to fill a gap.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Allocation {
    #[default]
    Standard,
    Balanced,
    /// End a local feed when its entire production has been consumed.
    Local,
    /// Independent point-of-use producers. Share each remaining
    /// splitter until both of its consumers have received stock.
    Dedicated,
    /// Match band widths to whole groups of taps.
    Aligned {
        imports: bool,
    },
    /// Each machine has dedicated belts that terminate at its pickups.
    /// The input bands then match entire machines instead of long rows.
    Individual,
    /// A renewable loop can produce faster than its nominal LP rates.
    Reserve(f64),
}

impl Allocation {
    pub(crate) fn balanced(self) -> bool {
        matches!(
            self,
            Self::Balanced | Self::Local | Self::Dedicated | Self::Aligned { .. }
        )
    }

    pub(super) fn edges(self, cuts: &[f64], peak: f64, cap: f64, import: f64) -> Vec<f64> {
        let Self::Aligned { imports } = self else {
            return vec![];
        };
        if peak <= cap + EPS
            || cap <= EPS
            || import > EPS && (!imports || (import - peak).abs() > EPS)
        {
            return vec![];
        }
        aligned(cuts, peak, cap, import > EPS).unwrap_or_default()
    }
}

const EPS: f64 = 1e-7;

/// Before the peak, cumulative production must only increase. After
/// the peak, demand must only decrease it. Candidate boundaries are
/// the intersection of the two lists. Taking the farthest reachable
/// cut minimizes the number of tracks for this fixed consumer order.
/// For imports the boundary is free on the supplying side.
///
/// Return interior cuts only. A partial result could force a branch
/// to use three or more tracks. If any gap is too wide, use the normal
/// uniform allocation for the whole resource.
fn aligned(cuts: &[f64], peak: f64, cap: f64, external: bool) -> Option<Vec<f64>> {
    if cuts.last()?.abs() > EPS {
        return None;
    }
    let top = cuts.iter().position(|&x| x >= peak - EPS)?;
    let rising = &cuts[..=top];
    let falling = &cuts[top..];
    if rising.windows(2).any(|w| w[1] + EPS < w[0]) || falling.windows(2).any(|w| w[0] + EPS < w[1])
    {
        return None;
    }
    let mut boundaries = vec![];
    let mut previous = 0.;
    let mut reachable = 0.;
    let mut supply = rising.iter().copied().peekable();
    for &demand in falling.iter().rev() {
        if demand <= reachable + EPS {
            continue;
        }
        if !external {
            while supply.peek().is_some_and(|s| *s < demand - EPS) {
                supply.next();
            }
            if !supply.peek().is_some_and(|s| (*s - demand).abs() <= EPS) {
                continue;
            }
        }
        if demand > previous + cap + EPS {
            if reachable <= previous + EPS || demand > reachable + cap + EPS {
                return None;
            }
            boundaries.push(reachable);
            previous = reachable;
        }
        reachable = demand;
    }
    ((peak - reachable).abs() <= EPS).then_some(boundaries)
}

/// A continuous belt would let spare output from one group fill a
/// later, unrelated group even though the planned transfer between
/// them is zero. Separate spans can share a row when they are disjoint.
pub(super) fn local_runs(cuts: &[f64]) -> Vec<(usize, usize, f64)> {
    let mut runs = Vec::new();
    let mut start = None;
    let mut peak = 0.0f64;
    for (i, &rate) in cuts.iter().enumerate() {
        if rate > EPS {
            start.get_or_insert(i.saturating_sub(1));
            peak = peak.max(rate);
        } else if let Some(first) = start.take() {
            runs.push((first, i, peak));
            peak = 0.;
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_rows_stop_at_a_zero_transfer() {
        assert_eq!(
            local_runs(&[0., 3., 8., 2., 0., 0., 5., 0., 1., 0.]),
            [(0, 4, 8.), (5, 7, 5.), (7, 9, 1.)]
        );
    }
    #[test]
    fn shared_boundaries_are_whole_on_both_sides() {
        let policy = Allocation::Aligned { imports: false };
        // 4 and 22 only occur on one side each. 8 and 18 are common.
        let cuts = [0., 8., 18., 22., 26., 26., 18., 8., 4., 0.];
        assert_eq!(policy.edges(&cuts, 26., 10., 0.), [8., 18.]);
        assert_eq!(policy.edges(&cuts, 26., 18., 0.), [18.]);
        assert!(policy.edges(&cuts, 26., 9., 0.).is_empty());
        assert!(
            policy
                .edges(&[0., 8., 4., 14., 8., 0.], 14., 10., 0.)
                .is_empty()
        );
        assert!(
            policy
                .edges(&[0., 8., 14., 8., 1.], 14., 10., 0.)
                .is_empty()
        );
        assert!(policy.edges(&[14., 8., 0.], 14., 10., 14.).is_empty());
        let imported = Allocation::Aligned { imports: true };
        assert_eq!(imported.edges(&[14., 8., 0.], 14., 10., 14.), [8.]);
        assert!(imported.edges(&[14., 3., 0.], 14., 10., 14.).is_empty());
    }
}
