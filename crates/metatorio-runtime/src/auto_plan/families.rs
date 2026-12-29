//! One source of recipe and mining candidates for both full enumeration and pricing.
//! Full enumeration materializes each visit. Delayed pricing can hold just
//! a physical loadout ordinal and reconstruct winning modules on demand.

pub(crate) mod effects;
mod slots;

use super::*;
use metatorio_core::{BeaconConfig, Fuel, MiningMechanic, RecipeMechanic};
pub(crate) use slots::Slots;
pub(crate) use slots::{Load, Unranked, Walk};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) enum Operation<'a> {
    Recipe {
        recipe: &'a RecipeComponent,
        machine: &'a CraftingMachineComponent,
    },
    Mining(&'a MiningDrillComponent),
}

#[derive(Clone, Debug)]
pub enum Activity {
    Recipe(IdWithQuality),
    Mining(String),
}

impl Activity {
    pub(crate) fn materialize(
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

#[derive(Clone)]
pub(crate) struct Family<'a> {
    pub name: &'a str,
    pub machine: IdWithQuality,
    pub operation: Operation<'a>,
    pub qualities: usize,
    pub fuels: &'a [Option<Arc<Fuel>>],
    pub allowed_modules: Vec<IdWithQuality>,
    pub beacons: Vec<Vec<BeaconConfig>>,
    pub slots: Slots,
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

    pub fn record_machines(&self, machines: &mut CandidateCoverage) {
        machines.record(self.name, self.omitted);
    }

    pub fn enumerate(&self, ctx: &Context, out: &mut Vec<Mechanic>) {
        self.visit_candidates(ctx, |mechanic| {
            out.push(mechanic);
            true
        });
    }

    /// Stop early once all the requested thermal outputs are witnessed.
    pub(crate) fn visit_candidates(&self, ctx: &Context, next: impl FnMut(Mechanic) -> bool) {
        self.walk_candidates(ctx, false, next);
    }

    /// Inspect at most the matching disabled physical rows and one witness,
    /// even when the whole product is too large to count or index. No
    /// equality of effects is sufficient here: the actual module IDs matter.
    fn available(&self, ctx: &Context, exclusions: &existing::Exclusions<'_>) -> bool {
        let mut found = false;
        self.walk_candidates(ctx, true, |row| {
            found = exclusions.find(&row).is_none();
            !found
        });
        found
    }

    fn walk_candidates(&self, ctx: &Context, unique: bool, mut next: impl FnMut(Mechanic) -> bool) {
        // Keep enumeration order stable: modules, quality, beacons.
        let mut visited = 0usize;
        self.slots.walk(&[], |_, choice| {
            if visited.is_multiple_of(256) && metatorio_tasks::check_cancelled().is_err() {
                return Walk::Stop;
            }
            visited += 1;
            if unique && !choice.first_extension(&self.allowed_modules) {
                return Walk::SkipExtensions;
            }
            let modules = choice.materialize(&self.allowed_modules);
            for q in 0..self.qualities {
                for beacons in &self.beacons {
                    for (i, fuel) in self.fuels.iter().enumerate() {
                        if i > 0 && i % 256 == 0 && metatorio_tasks::check_cancelled().is_err() {
                            return Walk::Stop;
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
                            return Walk::Stop;
                        }
                    }
                }
            }
            Walk::Continue
        });
    }
}

/// Apply all availability/compatibility checks before multiplying by slot
/// combinations. Both planning paths check unlocks once per buildable recipe.
pub(crate) fn visit_families<'a>(
    store: &'a PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &'a SurfaceEnvironment,
    accessibility: Option<&Accessibility>,
    mut visit: impl FnMut(Family<'_>),
) -> Result<usize, String> {
    let mut skipped = 0;
    let major_quality = quality_name(ctx, options.major_quality);
    // Equipment has its own optional access input on raw enumerators. Low-level
    // pricing can also supply only the graph used for checking recipe unlocks.
    let equipment = options.accessibility.as_ref().or(accessibility);
    let plans = buildable_beacon_plans(store, options, environment, equipment);
    let modules: Vec<_> = options
        .enumerate_modules
        .iter()
        .filter(|id| equipment.is_none_or(|a| !a.module_locked(&id.id)))
        .filter_map(|id| Some((id, store.item(&id.id)?.component::<ModuleComponent>()?)))
        .collect();
    let family = |name: &'a str, machine: IdWithQuality, operation: Operation<'a>, qualities| {
        use metatorio_core::modules::ModuleHost;
        let (host, recipe) = match operation {
            Operation::Recipe { recipe, machine } => {
                (ModuleHost::Crafting(machine, Some(recipe)), Some(recipe))
            }
            Operation::Mining(drill) => (ModuleHost::Drill(drill), None),
        };
        let receiver = host.receiver();
        let mut allowed_modules = Vec::new();
        if receiver.is_none_or(|r| r.uses_module_effects) {
            for &(id, module) in &modules {
                if host.accepts(module) {
                    allowed_modules.push(id.clone());
                }
            }
        }
        let num_slots = host.slots(store, &machine.quality);
        let slots = Slots::new(allowed_modules.len(), num_slots);
        let beacons = beacon_variants(
            store,
            &plans,
            &machine.id,
            recipe,
            receiver.is_none_or(|r| r.uses_beacon_effects),
        );
        Family {
            name,
            fuels: environment.fuels.choices(&machine.id),
            machine,
            operation,
            qualities,
            allowed_modules,
            beacons,
            slots,
            omitted: None,
        }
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
        if metatorio_tasks::check_cancelled().is_err() {
            return Ok(skipped);
        }
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        if record.recipe_inlets().is_err() {
            continue;
        }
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
        // A provider need not see inaccessible recipes. Preserve the count
        // of locked recipes that have at least one usable crafter.
        if accessibility.is_some_and(|a| !recipe_available(a, record, recipe)) {
            if crafters
                .iter()
                .any(|r| r.candidate_for_recipe(&record.name, recipe).is_some())
            {
                skipped += 1;
            }
            continue;
        }
        let craft = |id: IdWithQuality| {
            let machine = store
                .entity(&id.id)?
                .component::<CraftingMachineComponent>()?;
            Some(family(
                &record.identity().name,
                id,
                Operation::Recipe { recipe, machine },
                qualities,
            ))
        };
        let (machines, mut omitted) = pick_machines(
            ctx,
            record,
            options,
            environment,
            crafters.iter().copied(),
            |r| {
                let m = r.candidate_for_recipe(&record.name, recipe)?;
                Some(
                    r.component::<EntityComponent>()
                        .map(|e| {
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
                        .unwrap_or(0.),
                )
            },
            |id, grade| environment.exclusions.affects(record, id, grade),
            |id| craft(id).is_some_and(|f| f.available(ctx, &environment.exclusions)),
        )?;
        for id in machines {
            if let Some(mut f) = craft(id) {
                f.omitted = omitted.take();
                visit(f);
            }
        }
    }

    // Asteroids are space inputs, not ground resources.
    if !environment.allows_ground() {
        return Ok(skipped);
    }
    for record in store.group(PrototypeGroup::Entity) {
        if metatorio_tasks::check_cancelled().is_err() {
            return Ok(skipped);
        }
        if record.type_ != "resource" || !buildable_on_surface(store, record, environment) {
            continue;
        }
        let Some(resource) = record.component::<ResourceEntityComponent>() else {
            continue;
        };
        let drill = |id: IdWithQuality| {
            let machine = store.entity(&id.id)?.component::<MiningDrillComponent>()?;
            Some(family(
                &record.identity().name,
                id,
                Operation::Mining(machine),
                1,
            ))
        };
        let (machines, mut omitted) = pick_machines(
            ctx,
            record,
            options,
            environment,
            store.group(PrototypeGroup::Entity),
            |r| {
                let m = r.component::<MiningDrillComponent>()?;
                if m.supports_resource(resource) != Some(true)
                    || !entity_available(store, r, options, environment)
                    || environment.fuels.choices(&r.name).is_empty()
                {
                    return None;
                }
                Some(
                    r.component::<EntityComponent>()
                        .map(|e| {
                            let slots = crate::prototype::effective_module_slots(
                                store,
                                &r.name,
                                &major_quality,
                            );
                            miner_score(m, Some(e), slots)
                        })
                        .unwrap_or(0.),
                )
            },
            |id, grade| environment.exclusions.affects(record, id, grade),
            |id| drill(id).is_some_and(|f| f.available(ctx, &environment.exclusions)),
        )?;
        for id in machines {
            if let Some(mut f) = drill(id) {
                f.omitted = omitted.take();
                visit(f);
            }
        }
    }
    Ok(skipped)
}
