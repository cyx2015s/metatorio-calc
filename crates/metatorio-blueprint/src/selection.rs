//! Compare emitted layouts. Keep throughput risks separate from area: a
//! smaller blueprint with worse routing is not a reliable improvement.
use super::{BandPressure, GeneratedBlueprint, band_pressure};

/// Compare whole routed layouts. A lower count of split transfers
/// alone cannot justify making a longer bus or arbitrarily duplicating
/// upstream equipment. The final multi-line comparison still applies
/// the joint area, cost and connectivity requirements.
pub(crate) fn prefer_grouped(
    base: &GeneratedBlueprint,
    candidate: &GeneratedBlueprint,
    options: &crate::LayoutOptions,
) -> bool {
    use crate::bus_opt::Allocation;
    let speed = options.effective_belt_spec().items_per_sec;
    let before = band_pressure(&base.plan);
    let after = band_pressure(&candidate.plan);
    if candidate.plan.bus_opt.allocation == Allocation::Local
        && before == BandPressure::default()
        && after == before
    {
        return candidate.plan.bus_opt.packed_item_rows < base.plan.bus_opt.packed_item_rows
            && candidate.layout_report.total_machines <= base.layout_report.total_machines
            && candidate.layout_report.area() < base.layout_report.area();
    }
    if after.split_transfers >= before.split_transfers
        || after.reverse_tracks > before.reverse_tracks
    {
        return false;
    }
    let clear = after.split_transfers == 0 && after.reverse_tracks == 0;
    let x = &base.layout_report;
    let y = &candidate.layout_report;
    let (a, b) = (x.area(), y.area());
    let (m, n) = (x.total_machines, y.total_machines);
    if !clear {
        // Only stacked rows need spare hand capacity for full stacks.
        // With ordinary belts, spending that budget on a partial fix
        // can displace a smaller set of independent production lines.
        return b <= a
            && (n <= m
                || (options.belt_stack_size > 1
                    && candidate.plan.bus_opt.allocation == Allocation::Local
                    && candidate.verification.arm_rate_gaps.is_empty()
                    && after.split_transfers <= before.split_transfers / 2
                    && n <= m + m / 40
                    && i128::from(b) * n as i128 <= i128::from(a) * m as i128));
    }
    match candidate.plan.bus_opt.allocation {
        Allocation::Dedicated => {
            if n > m * 9 / 8 {
                return false;
            }
            // On a small line, pay for any new machine with savings
            // in floor area. Four or more lanes would require a second
            // stage of splits, so allow a local area premium there.
            let cap = crate::belt_lanes::lane_capacity(speed);
            let wide = base.plan.bus_items.iter().any(|(k, r)| {
                *r > 3. * cap + 1e-7
                    && base
                        .plan
                        .branches
                        .iter()
                        .any(|branch| branch.item_outputs.iter().any(|(item, _)| item == k))
            });
            if wide {
                b <= a + a / 4
            } else {
                b <= a && b * n as i64 <= a * m as i64
            }
        }
        Allocation::Aligned { .. } => b <= a + a / 20 && n <= m,
        Allocation::Local => b <= a + a / 20 && n <= m + m / 40,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LayoutDecision {
    NoAlternative,
    BuildFailed,
    SamePlan,
    FailedVerification,
    OnlyValid,
    UnmeteredInputs,
    UnsortedExports,
    MoreReverseTracks,
    MoreSplitTransfers,
    NoAreaSaving,
    PipePenalty,
    Adopted,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ClusteredLayoutComparison {
    pub baseline_area: Option<i64>,
    pub candidate_area: Option<i64>,
    pub baseline_pipe_extent: Option<i32>,
    pub candidate_pipe_extent: Option<i32>,
    pub baseline_pressure: Option<BandPressure>,
    pub candidate_pressure: Option<BandPressure>,
    pub candidate_verified: bool,
    pub used_candidate: bool,
    pub decision: LayoutDecision,
}

#[derive(Clone, Copy)]
struct Facts {
    passed: bool,
    area: i64,
    extent: i32,
    pressure: BandPressure,
    unmetered: usize,
    unsorted: usize,
}

impl From<&GeneratedBlueprint> for Facts {
    fn from(bp: &GeneratedBlueprint) -> Self {
        Self {
            passed: bp.verification.passed,
            area: bp.layout_report.area(),
            extent: bp.verification.max_pipe_extent,
            pressure: band_pressure(&bp.plan),
            unmetered: bp.layout_report.unmetered_inputs.len(),
            unsorted: bp.layout_report.unsorted_exports.len(),
        }
    }
}

fn decide(base: Option<Facts>, next: Facts) -> LayoutDecision {
    use LayoutDecision::*;
    if !next.passed {
        return FailedVerification;
    }
    let Some(base) = base.filter(|v| v.passed) else {
        return OnlyValid;
    };
    if next.unmetered > base.unmetered {
        return UnmeteredInputs;
    }
    if next.unsorted > base.unsorted {
        return UnsortedExports;
    }
    if next.pressure.reverse_tracks > base.pressure.reverse_tracks {
        return MoreReverseTracks;
    }
    if next.pressure.split_transfers > base.pressure.split_transfers {
        return MoreSplitTransfers;
    }
    if next.area >= base.area {
        return NoAreaSaving;
    }
    let cost = |s: Facts| i128::from(s.area) * i128::from(s.extent.max(1));
    if cost(next) >= cost(base) {
        return PipePenalty;
    }
    Adopted
}

impl ClusteredLayoutComparison {
    pub(crate) fn evaluate(
        baseline: Option<&GeneratedBlueprint>,
        candidate: Result<&GeneratedBlueprint, LayoutDecision>,
    ) -> Self {
        let base = baseline.map(Facts::from);
        let mut next = candidate.ok().map(Facts::from);
        let decision = match candidate {
            Ok(bp) if baseline.is_some_and(|b| b.blueprint_string == bp.blueprint_string) => {
                LayoutDecision::SamePlan
            }
            Ok(_) => decide(base, next.expect("candidate was present")),
            Err(reason) => reason,
        };
        if decision == LayoutDecision::SamePlan {
            next = base;
        }
        Self {
            baseline_area: base.map(|s| s.area),
            baseline_pipe_extent: base.map(|s| s.extent),
            candidate_area: next.map(|s| s.area),
            candidate_pipe_extent: next.map(|s| s.extent),
            baseline_pressure: base.map(|s| s.pressure),
            candidate_pressure: next.map(|s| s.pressure),
            candidate_verified: next.is_some_and(|s| s.passed),
            used_candidate: matches!(
                decision,
                LayoutDecision::Adopted | LayoutDecision::OnlyValid
            ),
            decision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_small_footprint_cannot_outvote_transport() {
        use LayoutDecision::*;
        let a = Facts {
            passed: true,
            area: 100,
            extent: 3,
            pressure: BandPressure::default(),
            unmetered: 0,
            unsorted: 0,
        };
        let b = Facts { area: 77, ..a };
        let choose = |c| decide(Some(a), c);
        assert_eq!(choose(b), Adopted);
        assert_eq!(choose(Facts { unmetered: 1, ..b }), UnmeteredInputs);
        assert_eq!(choose(a), NoAreaSaving);
        assert_eq!(choose(Facts { passed: false, ..b }), FailedVerification);
        assert_eq!(choose(Facts { unsorted: 1, ..b }), UnsortedExports);
        assert_eq!(choose(Facts { extent: 4, ..b }), PipePenalty);
        assert_eq!(
            choose(Facts {
                pressure: BandPressure {
                    reverse_tracks: 1,
                    split_transfers: 0
                },
                ..b
            }),
            MoreReverseTracks
        );
        assert_eq!(
            choose(Facts {
                pressure: BandPressure {
                    reverse_tracks: 0,
                    split_transfers: 1
                },
                ..b
            }),
            MoreSplitTransfers
        );
        assert_eq!(decide(None, b), OnlyValid);
    }
}
