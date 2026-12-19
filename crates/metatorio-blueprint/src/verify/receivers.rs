use super::*;

fn quality(q: Option<&str>) -> &str {
    q.filter(|s| !s.is_empty()).unwrap_or("normal")
}

/// Check the published witness against the exported entities, including
/// receivers that deliberately have no beacon. A missing machine cannot be
/// detected by walking only the entities that remain in the blueprint.
pub(super) fn check(
    plan: &FactoryPlan,
    report: &LayoutReport,
    actual: &[Vec<&BlueprintEntity>],
    ports: &crate::FluidPortRegistry,
    problems: &mut Vec<String>,
) {
    let mut seen = HashSet::new();
    let mut duties = vec![(0usize, 0., usize::MAX, None::<f64>); plan.branches.len()];
    for row in &report.beacon_adjustments {
        let mut total = 0.;
        let mut installed = 0.;
        for load in &row.receivers {
            let i = load.branch;
            let Some((b, machine)) = plan
                .branches
                .get(i)
                .zip(actual.get(i).and_then(|ms| ms.get(load.ordinal)))
            else {
                problems.push(format!(
                    "missing {} receiver {i}/{}",
                    row.recipe, load.ordinal
                ));
                continue;
            };
            let furnace = ports.is_furnace(&b.machine) == Some(true);
            let inventory = if furnace {
                crate::schema::INVENTORY_FURNACE_MODULES
            } else {
                crate::schema::INVENTORY_ASSEMBLING_MACHINE_MODULES
            };
            let valid = seen.insert((i, load.ordinal)) && load.ordinal < b.machine_count;
            let (n, duty, low, share) = &mut duties[i];
            *n += 1;
            *duty += load.utilization;
            *low = (*low).min(load.coverage);
            let equivalent = load.utilization * load.relative_capacity;
            let per_machine = *share.get_or_insert(equivalent);
            if !valid
                || b.recipe != row.recipe
                || machine.name != b.machine
                || actual[i].len() != b.machine_count
                || quality(machine.quality.as_deref()) != quality(Some(&b.machine_quality))
                || (!(furnace && b.is_direct_drop)
                    && (machine.recipe.as_ref() != Some(&b.recipe)
                        || quality(machine.recipe_quality.as_deref())
                            != quality(Some(&b.recipe_quality))))
                || machine.items
                    != crate::schema::build_module_insert_plans(&b.machine_modules, inventory)
                || load.coverage > 0 && b.beacon.is_none()
                // The tower count is checked against physical hits in verify.rs.
                // A certified faster receiver can also exceed the LP coverage.
                || !(load.utilization > 0.
                    && load.utilization <= 1. + 1e-9
                    && load.relative_capacity > 0.)
                // Different speeds must still deliver the same amount
                // to each physical hand and pipe of this bank.
                || (equivalent - per_machine).abs() > 1e-8 * per_machine
            {
                problems.push(format!(
                    "inconsistent {} receiver {i}/{}",
                    row.recipe, load.ordinal
                ));
            }
            installed += load.relative_capacity;
            total += load.relative_capacity * load.utilization;
        }
        let same = |a: f64, b: f64| {
            a.is_finite() && b.is_finite() && b > 0. && (a - b).abs() <= 1e-8 * a.max(b)
        };
        if !same(total, row.required) || !same(installed, row.installed) {
            problems.push(format!("invalid equivalent capacity for {}", row.recipe));
        }
    }
    for (i, (count, duty, low, _)) in duties.into_iter().enumerate() {
        let b = &plan.branches[i];
        if count != 0
            && (count != b.machine_count
                || (duty - b.exact_machines).abs() > 1e-8
                || low != b.beacon.as_ref().map_or(0, |t| t.count_per_machine))
        {
            problems.push(format!(
                "inconsistent receiver totals for {} bank {i}",
                b.recipe
            ));
        }
    }
}
