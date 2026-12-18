//! Validate the actual production rows returned by the router. A single
//! source can have receivers at different rates, or several identical
//! receivers grouped in a bank. Never pool rows based on recipe name.
use crate::{
    extract::{BranchSpec, capacity::Curve},
    layout::{BeaconAdjustment, ReceiverLoad},
};

pub(super) fn rate(b: &BranchSpec, curve: Option<&Curve>, n: usize) -> Option<f64> {
    if n == b.beacon.as_ref().map_or(0, |bc| bc.count_per_machine) {
        Some(1.)
    } else {
        curve?.ratios.get(n).copied().flatten()
    }
}

pub(super) fn certificate<'a>(
    b: &BranchSpec,
    curve: Option<&Curve>,
    served: impl IntoIterator<Item = (usize, &'a BranchSpec)>,
) -> Option<BeaconAdjustment> {
    let equal = |a: f64, b: f64| {
        a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-8 * a.abs().max(b.abs())
    };
    let mut audit = BeaconAdjustment {
        recipe: b.recipe.clone(),
        planned_coverage: b.beacon.as_ref().map_or(0, |bc| bc.count_per_machine),
        required: b.exact_machines,
        installed: 0.,
        receivers: vec![],
    };
    let mut total = 0.;
    for (i, unit) in served {
        if let Some(t) = &unit.beacon {
            let bc = b.beacon.as_ref()?;
            if bc.beacon != t.beacon
                || bc.quality != t.quality
                || bc.modules_per_beacon != t.modules_per_beacon
                || t.count_per_machine == 0
            {
                return None;
            }
        }
        let n = unit.beacon.as_ref().map_or(0, |bc| bc.count_per_machine);
        let speed = rate(b, curve, n)?;
        let m = unit.machine_count;
        let duty = unit.exact_machines / m as f64;
        let share = unit.exact_machines * speed / b.exact_machines;
        if m == 0
            || !(0. < duty && duty <= 1. + 1e-9)
            || unit.recipe != b.recipe
            || unit.machine != b.machine
            || unit.machine_quality != b.machine_quality
            || unit.recipe_quality != b.recipe_quality
            || unit.machine_modules != b.machine_modules
        {
            return None;
        }
        for (src, dst) in [
            (&b.item_inputs, &unit.item_inputs),
            (&b.item_outputs, &unit.item_outputs),
            (&b.fluid_inputs, &unit.fluid_inputs),
            (&b.fluid_outputs, &unit.fluid_outputs),
        ] {
            if src.len() != dst.len()
                || src
                    .iter()
                    .zip(dst)
                    .any(|((k, a), (l, v))| k != l || !equal(a * share, *v))
            {
                return None;
            }
        }
        total += unit.exact_machines * speed;
        audit.installed += m as f64 * speed;
        audit.receivers.extend((0..m).map(|ordinal| ReceiverLoad {
            branch: i,
            ordinal,
            coverage: n,
            relative_capacity: speed,
            utilization: duty,
        }));
    }
    equal(total, b.exact_machines).then_some(audit)
}
