//! Find a simultaneous direction in the solved material balances along
//! which whole groups can slow down without removing any net supply.
//! Only an independently certified, internal outlet may take up the
//! difference. This proves a sign pattern, never the speed of an outlet.
use super::FactoryPlan;
use metatorio_solver::{
    lp::solve_lp,
    lp_model::{Expression, ProblemVariables, variable},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// All referenced branches run together at their original ratios.
/// Their combined net output is zero except for the stated withdrawals.
/// Indices are positions in the supplied plan, not IDs before splitting.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Absorption {
    pub branches: BTreeSet<usize>,
    pub withdrawals_per_sec: BTreeMap<String, f64>,
}

#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Material<'a> {
    Item(&'a str),
    Fluid(&'a str),
}

impl FactoryPlan {
    /// Find a sink within existing rows. Never create a recipe, alter the
    /// plan, or rely on unrequested exports. An absent result leaves the
    /// ordinary routing policy in force.
    pub fn absorption<'a>(&self, outlets: impl IntoIterator<Item = &'a str>) -> Option<Absorption> {
        let sinks: BTreeSet<_> = outlets.into_iter().collect();
        if sinks.is_empty()
            || !self.cold_start_loops.is_empty()
            || !self.overflow_items.is_empty()
            || !self.overflow_fluids.is_empty()
        {
            return None;
        }
        let internal = |key: &str| {
            sinks.contains(key)
                && !self
                    .target_outputs
                    .iter()
                    .chain(&self.external_items)
                    .chain(&self.terrain_demand_items)
                    .any(|(x, _)| x == key)
        };
        let mut vars = ProblemVariables::new();
        let mut objective = Expression::default();
        let mut groups = BTreeMap::new();
        let mut columns = vec![];
        let mut rows = BTreeMap::<Material, BTreeMap<usize, f64>>::new();
        for (j, b) in self.branches.iter().enumerate() {
            // Subdivision into machine banks must not give one recipe a
            // greater objective weight or select just one parallel copy.
            let v = *groups
                .entry((&b.recipe, &b.recipe_quality))
                .or_insert_with(|| {
                    let v = vars.add(variable().min(0.).max(1.));
                    objective -= v;
                    v
                });
            columns.push(v);
            for (inputs, outputs, fluid) in [
                (&b.item_inputs, &b.item_outputs, false),
                (&b.fluid_inputs, &b.fluid_outputs, true),
            ] {
                for (set, sign) in [(inputs, -1.), (outputs, 1.)] {
                    for (k, r) in set {
                        if !r.is_finite() || *r < 0. {
                            return None;
                        }
                        let m = if fluid {
                            Material::Fluid(k)
                        } else {
                            Material::Item(k)
                        };
                        *rows.entry(m).or_default().entry(j).or_default() += sign * r;
                    }
                }
            }
        }
        // A z <= 0 for solids with physical backup, A z = 0 otherwise.
        // Withdrawing z from the full plan only frees material. Balancing
        // constraints include cold resources, fluids and quality signals.
        let mut constraints = vec![];
        for (&key, row) in &rows {
            let scale: f64 = row.values().map(|x| x.abs()).sum();
            if scale == 0. {
                continue;
            }
            let mut sum = Expression::default();
            for (&j, &value) in row {
                sum += (value / scale) * columns[j];
            }
            constraints.push(if matches!(key,Material::Item(k) if internal(k)) {
                sum.leq(0.)
            } else {
                sum.eq(0.)
            });
        }
        let solution = solve_lp(objective, constraints, vars).ok()?;
        let mut out = Absorption::default();
        for (i, &v) in columns.iter().enumerate() {
            if (solution.value(v) - 1.).abs() <= 1e-8 {
                out.branches.insert(i);
            }
        }
        // Fractional membership cannot grant a whole bank lower priority.
        // Re-evaluate the proposed subset in unscaled items/s after
        // dropping fractions. Any positive net output invalidates it.
        for (key, row) in rows {
            let (mut net, mut scale) = (0., 0.);
            for (i, r) in row {
                if out.branches.contains(&i) {
                    net += r;
                    scale += r.abs();
                }
            }
            if net.abs() <= 1e-9 * scale {
                continue;
            }
            let Material::Item(k) = key else { return None };
            if net > 0. || !internal(k) {
                return None;
            }
            out.withdrawals_per_sec.insert(k.to_owned(), -net);
        }
        (!out.withdrawals_per_sec.is_empty()).then_some(out)
    }
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use crate::extract::BranchSpec;

    fn row(recipe: &str, inputs: &[(&str, f64)], outputs: &[(&str, f64)]) -> BranchSpec {
        serde_json::from_value(serde_json::json!({
            "index":0, "recipe":recipe, "recipe_quality":"normal", "machine":"press",
            "machine_quality":"normal", "exact_machines":1., "machine_count":1,
            "footprint":[3,3], "machine_modules":[], "item_inputs":inputs,
            "item_outputs":outputs, "fluid_inputs":[], "fluid_outputs":[]
        }))
        .unwrap()
    }

    fn closed() -> FactoryPlan {
        FactoryPlan {
            external_items: vec![("ore".into(), 1.)],
            target_outputs: vec![("chip".into(), 5.)],
            branches: vec![
                row("sort", &[("ore", 1.)], &[("wire", 11.), ("flake", 3.)]),
                row("assemble", &[("wire", 5.)], &[("chip", 5.)]),
                row("pack", &[("wire", 2.), ("flake", 1.)], &[("brick", 1.)]),
                row("pack", &[("wire", 6.), ("flake", 3.)], &[("brick", 3.)]),
                row("crush", &[("brick", 4.)], &[("wire", 2.), ("flake", 1.)]),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_joint_direction_frees_all_inputs_of_the_disposal_cycle_at_once() {
        let plan = closed();
        let d = plan.absorption(["wire", "flake"]).unwrap();
        assert_eq!(d.branches, BTreeSet::from([2, 3, 4]));
        assert_eq!(
            d.withdrawals_per_sec,
            BTreeMap::from([("flake".to_string(), 3.), ("wire".to_string(), 6.)])
        );
        // Dropping only this share while keeping the same output may
        // require two independent outlets, even if one input is scarce.
        assert!(plan.absorption(["wire"]).is_none());
        assert!(plan.absorption(["flake"]).is_none());
        assert!(plan.absorption([]).is_none());
    }

    #[test]
    fn protect_targets_quality_and_distinct_fluid_names() {
        let mut plan = closed();
        plan.target_outputs.push(("flake".into(), 0.1));
        assert!(plan.absorption(["wire", "flake"]).is_none());
        plan.target_outputs.pop();
        plan.branches[4].item_outputs[1].0 = "flake@rare".to_owned();
        assert!(plan.absorption(["wire", "flake", "flake@rare"]).is_none());
        let mut plan = closed();
        plan.branches[4].fluid_outputs.push(("wire".into(), 0.001));
        assert!(plan.absorption(["wire", "flake"]).is_none());
    }

    #[test]
    fn never_promote_a_fractional_witness_to_a_complete_bank() {
        // Taking all of 'pack' and half of 'unpack' could close the
        // loop. Taking just 'pack' leaves an unaccounted product.
        let plan = FactoryPlan {
            branches: vec![
                row("pack", &[("ore", 10.)], &[("brick", 1.)]),
                row("unpack", &[("brick", 2.)], &[("ore", 1.)]),
            ],
            ..Default::default()
        };
        assert!(plan.absorption(["ore"]).is_none());
    }
}
