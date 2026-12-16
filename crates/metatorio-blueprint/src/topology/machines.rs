//! Bind the emitted machine entities to their planned branches once, before
//! following either kind of transport. A missing consumer must not remove its
//! own verification obligation.
use std::collections::HashMap;

use crate::extract::BranchSpec;
use crate::schema::{
    INVENTORY_ASSEMBLING_MACHINE_MODULES, INVENTORY_FURNACE_MODULES, build_module_insert_plans,
};
use crate::{Blueprint, FactoryPlan, FluidPortRegistry, LayoutReport};

pub(super) type Machines<'a> = HashMap<u32, &'a BranchSpec>;

fn quality(name: &str) -> &str {
    if name.is_empty() { "normal" } else { name }
}

pub(super) fn bind<'a>(
    bp: &Blueprint,
    plan: &'a FactoryPlan,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
    errors: &mut Vec<String>,
) -> Machines<'a> {
    let mut by_type = HashMap::<&str, Vec<_>>::new();
    if layout.branch_layouts.len() != plan.branches.len() {
        errors.push(format!(
            "expected {} branches, found {}",
            plan.branches.len(),
            layout.branch_layouts.len()
        ));
    }
    for (i, (area, branch)) in layout.branch_layouts.iter().zip(&plan.branches).enumerate() {
        if branch.index != i
            || area.recipe != branch.recipe
            || area.machine != branch.machine
            || area.machine_count != branch.machine_count
        {
            errors.push(format!(
                "branch {i} does not match the plan for {}",
                branch.recipe
            ));
        }
        by_type.entry(&branch.machine).or_default().push((i, area));
    }
    let mut assigned = HashMap::new();
    let mut counts = vec![0; plan.branches.len()];
    for e in &bp.entities {
        let Some(candidates) = by_type.get(e.name.as_str()) else {
            continue;
        };
        let Some(&(i, _)) = candidates
            .iter()
            .find(|(_, area)| area.contains_machine(e.position.x, e.position.y))
        else {
            if e.recipe.is_some() {
                errors.push(format!(
                    "{} #{} outside its branch",
                    e.name, e.entity_number
                ));
            }
            continue;
        };
        let branch = &plan.branches[i];
        let id = e.entity_number;
        counts[i] += 1;
        assigned.insert(id, branch);
        // Ordinary furnaces select a recipe from their input. Older layouts
        // may also record it explicitly; validate that annotation if present.
        // With no prototype registry preserve the original chute convention.
        let furnace = ports.is_furnace(&e.name).unwrap_or(branch.is_direct_drop);
        let automatic = furnace && (branch.is_direct_drop || e.recipe.is_none());
        let expected_recipe =
            (!automatic && !branch.is_spoil_buffer).then_some(branch.recipe.as_str());
        if e.recipe.as_deref() != expected_recipe
            || (expected_recipe.is_none() && e.recipe_quality.is_some())
            || (expected_recipe.is_some()
                && quality(e.recipe_quality.as_deref().unwrap_or(""))
                    != quality(&branch.recipe_quality))
            || quality(e.quality.as_deref().unwrap_or("")) != quality(&branch.machine_quality)
        {
            errors.push(format!(
                "{} #{id} has the wrong recipe or quality (expected {}@{} on {}@{})",
                e.name,
                branch.recipe,
                quality(&branch.recipe_quality),
                branch.machine,
                quality(&branch.machine_quality)
            ));
        }
        let inventory = if furnace {
            INVENTORY_FURNACE_MODULES
        } else {
            INVENTORY_ASSEMBLING_MACHINE_MODULES
        };
        if e.items != build_module_insert_plans(&branch.machine_modules, inventory) {
            errors.push(format!(
                "{} #{id} does not request its planned modules",
                branch.recipe
            ));
        }
    }
    for (i, (b, count)) in plan.branches.iter().zip(counts).enumerate() {
        if count != b.machine_count {
            errors.push(format!(
                "branch {i} ({}): expected {} x {}, found {count}",
                b.recipe, b.machine_count, b.machine
            ));
        }
    }
    assigned
}
