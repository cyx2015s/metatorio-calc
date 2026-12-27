//! One source of recipe and mining candidates for both full enumeration and pricing.
//! A family borrows prototypes and slot templates only during the callback. The
//! delayed planner copies compact counts, never a Mechanic for every combination.

use super::*;
use metatorio_core::{AIndexMap, BeaconConfig, Fuel, MiningMechanic, RecipeMechanic};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct ModuleCounts {
    pub counts: Arc<[usize]>,
}

impl ModuleCounts {
    pub fn materialize(&self, modules: &[IdWithQuality]) -> Vec<IdWithQuality> {
        debug_assert_eq!(modules.len(), self.counts.len());
        modules
            .iter()
            .zip(self.counts.iter())
            .flat_map(|(module, count)| std::iter::repeat_n(module, *count).cloned())
            .collect()
    }
}

struct Templates {
    choices: Vec<ModuleCounts>,
    limited: bool,
}

// Extend the former single-type fallback only when the actual search is small.
// This is a per-family growth bound, never applied to *reduce* older searches.
// Compute C(m+b,b) until the first crossing, without factorials or overflow.
fn small_mixed_pool(modules: usize, slots: usize) -> bool {
    const EXTRA_POOL_LIMIT: usize = 1024;
    let mut count = 1usize;
    for i in 1..=slots.min(modules) {
        let Some(next) = slots
            .max(modules)
            .checked_add(i)
            .and_then(|n| count.checked_mul(n))
        else {
            return false;
        };
        count = next / i;
        if count > EXTRA_POOL_LIMIT {
            return false;
        }
    }
    true
}

/// An empty slot is an implicit extra choice. Even without quality effects,
/// speed and productivity multiply, so partial fills can strictly beat both
/// endpoints. With m modules and a slot budget b, this gives C(b + m, m)
/// multisets in lexicographic order, empty machine first. The large-catalog
/// fallback below retains the old order of single-module choices.
fn slot_templates(modules: usize, slots: usize, single_quality: bool) -> Templates {
    fn visit(counts: &mut [usize], i: usize, free: usize, out: &mut Vec<ModuleCounts>) {
        if i == counts.len() {
            out.push(ModuleCounts {
                counts: Arc::from(&*counts),
            });
            return;
        }
        for n in 0..=free {
            counts[i] = n;
            visit(counts, i + 1, free - n, out);
        }
    }

    fn pure_fills(counts: &mut [usize], n: usize, out: &mut Vec<ModuleCounts>) {
        counts.fill(0);
        for i in 0..counts.len() {
            counts[i] = n;
            out.push(ModuleCounts {
                counts: Arc::from(&*counts),
            });
            counts[i] = 0;
        }
    }

    // Preserve the two historical cutoffs. With 3–5 modules, 17–24 slots
    // use 16, but >24 use 24. A single positive-quality module previously
    // had no cutoff.
    let budget = match (modules, slots) {
        (1, _) if single_quality => slots,
        (3..=5, 17..=24) => 16,
        _ => slots.min(24),
    };
    let mut out = Vec::new();
    let mut counts = vec![0; modules];
    let sparse = slots == 0 || (modules > 5 && (slots == 1 || !small_mixed_pool(modules, slots)));
    if sparse {
        // With one slot the historical order is exhaustive, even in a huge catalogue.
        out.push(ModuleCounts {
            counts: Arc::from(&*counts),
        });
        if budget > 0 {
            pure_fills(&mut counts, budget, &mut out);
        }
    } else {
        visit(&mut counts, 0, budget, &mut out);
    }
    // Appending one endpoint per module preserves the previous search order.
    // Adding a second module must not remove a feasible full machine (Py moss).
    if slots > budget {
        pure_fills(&mut counts, slots, &mut out);
    }
    Templates {
        choices: out,
        limited: if sparse {
            slots > 1
        } else {
            modules > 0 && slots > budget && !(modules == 1 && slots == budget + 1)
        },
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Operation<'a> {
    Recipe {
        recipe: &'a RecipeComponent,
        machine: &'a CraftingMachineComponent,
    },
    Mining(&'a MiningDrillComponent),
}

#[derive(Clone, Debug)]
pub(crate) enum Activity {
    Recipe(IdWithQuality),
    Mining(String),
}

impl Activity {
    pub fn materialize(
        self,
        machine: IdWithQuality,
        module_config: ModuleConfig,
        fuel: Option<Fuel>,
    ) -> Mechanic {
        match self {
            Self::Recipe(recipe) => Mechanic::Recipe(RecipeMechanic {
                recipe,
                machine,
                module_config,
                fuel,
            }),
            Self::Mining(resource) => Mechanic::Mining(MiningMechanic {
                resource,
                machine,
                module_config,
                fuel,
            }),
        }
    }
}

pub(crate) struct Family<'a> {
    pub name: &'a str,
    pub machine: IdWithQuality,
    pub operation: Operation<'a>,
    pub qualities: usize,
    pub fuels: &'a [Option<Arc<Fuel>>],
    pub allowed_modules: Vec<IdWithQuality>,
    pub beacons: Vec<Vec<BeaconConfig>>,
    slots: &'a [ModuleCounts],
    limited_slots: Option<usize>,
    omitted: Option<OmittedMachine<'a>>,
}

impl Family<'_> {
    pub fn activity(&self, ctx: &Context, q: usize) -> Activity {
        match self.operation {
            Operation::Recipe { .. } => {
                Activity::Recipe(IdWithQuality::new(self.name, quality_name(ctx, q)))
            }
            Operation::Mining(_) => Activity::Mining(self.name.to_owned()),
        }
    }

    pub fn choices(&self) -> &[ModuleCounts] {
        self.slots
    }

    pub fn record_limits(
        &self,
        first: &mut Option<ModuleSearchLimit>,
        machines: &mut MachineSearch,
    ) {
        machines.record(self.name, self.omitted);
        if let Some(slots) = self.limited_slots {
            first.get_or_insert_with(|| ModuleSearchLimit {
                machine: self.machine.id.clone(),
                operation: self.name.to_owned(),
                slots,
                compatible_modules: self.allowed_modules.len(),
                combinations: self.slots.len(),
            });
        }
    }

    pub fn enumerate(&self, ctx: &Context, out: &mut Vec<Mechanic>) {
        self.visit_candidates(ctx, |mechanic| {
            out.push(mechanic);
            true
        });
    }

    /// Stop early once all the requested thermal outputs are witnessed.
    pub(super) fn visit_candidates(&self, ctx: &Context, mut next: impl FnMut(Mechanic) -> bool) {
        // Keep enumeration order stable: modules, quality, beacons.
        for (i, choice) in self.choices().iter().enumerate() {
            if i % 256 == 0 && metatorio_solver::control::check_cancelled().is_err() {
                return;
            }
            let modules = choice.materialize(&self.allowed_modules);
            for q in 0..self.qualities {
                for beacons in &self.beacons {
                    for (i, fuel) in self.fuels.iter().enumerate() {
                        if i > 0
                            && i % 256 == 0
                            && metatorio_solver::control::check_cancelled().is_err()
                        {
                            return;
                        }
                        let module_config = ModuleConfig {
                            modules: modules.clone(),
                            beacons: beacons.clone(),
                        };
                        let mechanic = self.activity(ctx, q).materialize(
                            self.machine.clone(),
                            module_config,
                            fuel.as_deref().cloned(),
                        );
                        if !next(mechanic) {
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Apply all availability/compatibility checks before multiplying by slot
/// combinations. Both planning paths check unlocks once per buildable recipe.
pub(crate) fn visit_families(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    mut include_recipe: impl FnMut(&str) -> bool,
    mut visit: impl FnMut(Family<'_>),
) {
    let major_quality = quality_name(ctx, options.major_quality);
    let plans = buildable_beacon_plans(store, options, environment);
    let mut templates = AIndexMap::default();
    let mut emit = |name: &str,
                    machine: IdWithQuality,
                    operation: Operation<'_>,
                    qualities,
                    omitted: Option<OmittedMachine<'_>>| {
        use metatorio_core::modules::ModuleHost;
        let (host, recipe) = match operation {
            Operation::Recipe { recipe, machine } => {
                (ModuleHost::Crafting(machine, Some(recipe)), Some(recipe))
            }
            Operation::Mining(drill) => (ModuleHost::Drill(drill), None),
        };
        let receiver = host.receiver();
        let mut allowed_modules = Vec::new();
        let mut quality_involved = false;
        if receiver.is_none_or(|r| r.uses_module_effects) {
            for id in &options.enumerate_modules {
                if let Some(module) = store
                    .item(&id.id)
                    .and_then(|r| r.component::<ModuleComponent>())
                    && host.accepts(module)
                {
                    quality_involved |= module.effect.quality > 0.;
                    allowed_modules.push(id.clone());
                }
            }
        }
        let num_slots = host.slots(store, &machine.quality);
        let single_quality = allowed_modules.len() == 1 && num_slots > 24 && quality_involved;
        let slots = templates
            .entry((allowed_modules.len(), num_slots, single_quality))
            .or_insert_with(|| slot_templates(allowed_modules.len(), num_slots, single_quality));
        let beacons = beacon_variants(
            store,
            &plans,
            &machine.id,
            recipe,
            receiver.is_none_or(|r| r.uses_beacon_effects),
        );
        visit(Family {
            name,
            fuels: environment.fuels.choices(&machine.id),
            machine,
            operation,
            qualities,
            allowed_modules,
            beacons,
            slots: &slots.choices,
            limited_slots: slots.limited.then_some(num_slots),
            omitted,
        });
    };
    let crafters: Vec<_> = store
        .group(PrototypeGroup::Entity)
        .filter(|&record| {
            record.component::<CraftingMachineComponent>().is_some()
                && entity_available(store, record, options, environment)
                && !environment.fuels.choices(&record.name).is_empty()
        })
        .collect();
    for record in store.group(PrototypeGroup::Recipe) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        if let Some(properties) = &environment.properties
            && !crate::planet::surface_condition_satisfied(
                store,
                &recipe.surface_conditions,
                properties,
            )
        {
            continue;
        }
        let qualities = if recipe
            .ingredients
            .iter()
            .any(|i| matches!(i, metatorio_data::types::Ingredient::Item(_)))
        {
            options.quality_limit + 1
        } else {
            1
        };
        let (machines, mut omitted) = pick_machines(
            crafters.iter().copied(),
            &options.machine_preferences,
            options.alternative_count,
            &major_quality,
            |r| r.candidate_for_recipe(&record.name, recipe).is_some(),
            |r| {
                r.component::<CraftingMachineComponent>()
                    .zip(r.component::<EntityComponent>())
                    .map(|(m, e)| {
                        let slots = crate::prototype::effective_module_slots(
                            store,
                            &r.name,
                            &major_quality,
                        );
                        crafter_score(
                            m,
                            Some(e),
                            slots,
                            recipe,
                            store.scripted_beacon_effect(&r.name),
                        )
                    })
                    .unwrap_or(0.)
            },
        );
        if machines.is_empty() || !include_recipe(&record.name) {
            continue;
        }
        for id in machines {
            if let Some(machine) = store
                .entity(&id.id)
                .and_then(|r| r.component::<CraftingMachineComponent>())
            {
                emit(
                    &record.name,
                    id,
                    Operation::Recipe { recipe, machine },
                    qualities,
                    omitted.take(),
                );
            }
        }
    }

    // Asteroids are space inputs, not ground resources.
    if !environment.allows_ground() {
        return;
    }
    for record in store.group(PrototypeGroup::Entity) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        if record.type_ != "resource" || !buildable_on_surface(store, record, environment) {
            continue;
        }
        let Some(resource) = record.component::<ResourceEntityComponent>() else {
            continue;
        };
        let (machines, mut omitted) = pick_machines(
            store.group(PrototypeGroup::Entity),
            &options.machine_preferences,
            options.alternative_count,
            &major_quality,
            |r| {
                r.component::<MiningDrillComponent>()
                    .is_some_and(|m| m.supports_resource(resource) == Some(true))
                    && entity_available(store, r, options, environment)
                    && !environment.fuels.choices(&r.name).is_empty()
            },
            |r| {
                r.component::<MiningDrillComponent>()
                    .zip(r.component::<EntityComponent>())
                    .map(|(m, e)| {
                        let slots = crate::prototype::effective_module_slots(
                            store,
                            &r.name,
                            &major_quality,
                        );
                        miner_score(m, Some(e), slots)
                    })
                    .unwrap_or(0.)
            },
        );
        for id in machines {
            if let Some(machine) = store
                .entity(&id.id)
                .and_then(|r| r.component::<MiningDrillComponent>())
            {
                emit(
                    &record.name,
                    id,
                    Operation::Mining(machine),
                    1,
                    omitted.take(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::slot_templates;
    use std::collections::HashSet;

    #[test]
    fn each_small_slot_assignment_has_one_multiset_including_empty_positions() {
        // Independent oracle: label each physical slot, then forget slot order.
        for modules in 0..=7usize {
            for slots in 0..=4usize {
                let mut expected = HashSet::new();
                for mut code in 0..(modules + 1).pow(slots as u32) {
                    let mut counts = vec![0; modules];
                    for _ in 0..slots {
                        let option = code % (modules + 1);
                        if option != modules {
                            counts[option] += 1;
                        }
                        code /= modules + 1;
                    }
                    expected.insert(counts);
                }
                let pool = slot_templates(modules, slots, false);
                assert!(!pool.limited);
                let choices = pool.choices;
                assert_eq!(choices[0].counts.as_ref(), vec![0; modules]);
                assert_eq!(choices.len(), expected.len());
                if modules <= 5 || slots != 1 {
                    assert!(choices.windows(2).all(|w| w[0].counts < w[1].counts));
                }
                for choice in choices {
                    assert!(expected.remove(choice.counts.as_ref()));
                }
                assert!(expected.is_empty());
            }
        }
    }

    #[test]
    fn large_slot_budgets_retain_the_historical_endpoints() {
        for (modules, slots, count, maximum) in [
            (2, 25, 325, 24),
            (3, 17, 969, 16),
            (3, 24, 969, 16),
            (3, 25, 2925, 24),
            (6, 0, 1, 0),
            (6, 30, 7, 24),
        ] {
            let pool = slot_templates(modules, slots, false);
            assert_eq!(pool.limited, maximum < slots);
            let (choices, full_fills) = pool.choices.split_at(count);
            assert_eq!(full_fills.len(), if maximum < slots { modules } else { 0 });
            assert!(
                choices
                    .iter()
                    .all(|c| c.counts.iter().sum::<usize>() <= maximum)
            );
            for module in 0..modules {
                let mut full = vec![0; modules];
                full[module] = maximum;
                assert!(choices.iter().any(|c| c.counts.as_ref() == full.as_slice()));
                if maximum < slots {
                    full[module] = slots;
                    assert_eq!(full_fills[module].counts.as_ref(), full.as_slice());
                }
            }
        }
        let large = usize::from(u16::MAX);
        let choices = slot_templates(1, large, false).choices;
        assert_eq!(choices.len(), 26);
        assert_eq!(choices[24].counts[0], 24);
        assert_eq!(choices[25].counts[0], large);
        assert_eq!(slot_templates(1, 30, true).choices.len(), 31);
        assert!(!slot_templates(1, 25, false).limited);
        assert!(slot_templates(1, 26, false).limited);
        assert!(!slot_templates(6, 6, false).limited);
        assert!(slot_templates(6, 7, false).limited);
        assert!(!super::small_mixed_pool(usize::MAX, usize::MAX));
    }
}
