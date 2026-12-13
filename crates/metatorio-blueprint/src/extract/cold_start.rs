//! Break the remaining startup dependencies with finite initial stock.
use std::collections::BTreeSet;

use metatorio_data::{
    RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::Ingredient,
};

use super::{BranchSpec, ColdStartLoop, ColdStartSeed};

/// Time for upstream deliveries to arrive. This is a starting allowance,
/// not a claim of minimality for an arbitrary modded or very long bus.
const IGNITION_SECONDS: f64 = 40.0;

pub(crate) fn plan_seeds(
    component: &mut ColdStartLoop,
    branches: &[BranchSpec],
    store: &PrototypeStore,
) {
    // A fluid loop needs an initial fill at a physical port. Do not model it
    // by adding continuous external fluid, or promise a partial item seed.
    if !component.loop_fluids.is_empty() {
        return;
    }
    let members: Vec<_> = branches
        .iter()
        .filter(|b| component.recipes.contains(&b.recipe))
        .collect();
    let internal = |key: &str| component.loop_items.iter().any(|k| k == key);
    let mut available = BTreeSet::<&str>::new();
    let mut chosen = Vec::new();
    loop {
        let mut changed = false;
        for b in &members {
            if b.item_inputs
                .iter()
                .all(|(k, _)| !internal(k) || available.contains(k.as_str()))
            {
                for (k, _) in &b.item_outputs {
                    if internal(k) {
                        changed |= available.insert(k);
                    }
                }
            }
        }
        if changed {
            continue;
        }
        // A seed used by its own producer is indispensable in a simple
        // self-loop. In particular, bioflux alone cannot power a burner.
        let next = component
            .loop_items
            .iter()
            .filter(|k| !available.contains(k.as_str()))
            .max_by_key(|k| {
                let consumes = |b: &&&BranchSpec| b.item_inputs.iter().any(|(i, _)| i == *k);
                let self_loop = members
                    .iter()
                    .filter(consumes)
                    .any(|b| b.item_outputs.iter().any(|(o, _)| o == *k));
                (
                    self_loop,
                    members.iter().filter(consumes).count(),
                    std::cmp::Reverse(*k),
                )
            });
        let Some(k) = next else { break };
        chosen.push(k.as_str());
        available.insert(k);
    }
    let mut seeds = Vec::<ColdStartSeed>::new();
    for item in chosen {
        for b in &members {
            let Some((_, rate)) = b.item_inputs.iter().find(|(k, _)| k == item) else {
                continue;
            };
            let Some(recipe) = store
                .get(PrototypeGroup::Recipe, &b.recipe)
                .and_then(|p| p.component::<RecipeComponent>())
            else {
                continue;
            };
            let name = item.split('@').next().unwrap_or(item);
            let count: u32 = recipe
                .ingredients
                .iter()
                .filter_map(|ingredient| match ingredient {
                    Ingredient::Item(i) if i.name == name => Some(u32::from(i.amount)),
                    _ => None,
                })
                .sum();
            // An item in the physical expansion but absent from the ingredient
            // list is the fuel assigned to this recipe's burner.
            let fuel = count == 0;
            let per_machine = if fuel {
                (rate * IGNITION_SECONDS / b.exact_machines - 1e-8)
                    .ceil()
                    .max(1.) as u32
            } else {
                count
            };
            if let Some(seed) = seeds.iter_mut().find(|s| {
                s.item == item
                    && s.recipe == b.recipe
                    && s.recipe_quality == b.recipe_quality
                    && s.machine == b.machine
                    && s.machine_quality == b.machine_quality
            }) {
                seed.machines += b.machine_count;
                seed.per_machine = seed.per_machine.max(per_machine);
            } else {
                seeds.push(ColdStartSeed {
                    recipe: b.recipe.clone(),
                    recipe_quality: b.recipe_quality.clone(),
                    machine: b.machine.clone(),
                    machine_quality: b.machine_quality.clone(),
                    item: item.into(),
                    fuel,
                    per_machine,
                    machines: b.machine_count,
                });
            }
        }
    }
    if let Some(first) = seeds.first() {
        component.suggested_seed = first.item.clone();
        component.seeds = seeds;
    }
}
