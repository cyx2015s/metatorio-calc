//! One source of recipe and mining candidates for both full enumeration and pricing.
//! Full enumeration materializes each visit. Delayed pricing can hold just
//! a physical loadout ordinal and reconstruct winning modules on demand.

pub(crate) mod effects;
#[cfg(all(test, feature = "highs"))]
mod selection_tests;
mod slots;

use super::*;
use metatorio_core::{BeaconConfig, Fuel, MiningMechanic, RecipeMechanic};
pub(crate) use slots::Slots;
pub(crate) use slots::{Load, Unranked, Walk};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

/// One universe traversal. The same machine and work can be admitted at
/// several sites, each with independent fuels, modules, towers and exclusions.
/// Keep only the unconfigured selections, never a decision about admission.
#[derive(Default)]
pub(crate) struct SelectionPool {
    machines: HashMap<IdWithQuality, HashMap<Box<str>, Vec<LocalActivity>>>,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation<'a> {
    Recipe {
        recipe: &'a RecipeComponent,
        machine: &'a CraftingMachineComponent,
    },
    Mining(&'a MiningDrillComponent),
}

impl<'a> Operation<'a> {
    pub(crate) fn host(self) -> metatorio_core::modules::ModuleHost<'a> {
        use metatorio_core::modules::ModuleHost;
        match self {
            Self::Recipe { recipe, machine } => ModuleHost::Crafting(machine, Some(recipe)),
            Self::Mining(drill) => ModuleHost::Drill(drill),
        }
    }

    /// Rank the bare machine per tile, before player loadouts and research.
    /// An empty loadout still receives its private tower and receiver limits.
    fn score(self, ctx: &Context, record: PrototypeRecord<'_>, quality: &str) -> f64 {
        use metatorio_core::expand::{equipment_area_cost, mining_effects, recipe_effects};
        let Some(entity) = record.component::<EntityComponent>() else {
            return 0.;
        };
        let host = self.host();
        let slots = host.slots(ctx.prototype, quality);
        let raw = ModuleConfig::default().combined_effect(ctx, &record.name, host);
        let (speed, energy, base) = match self {
            Self::Recipe { recipe, machine } => (
                machine.crafting_speed,
                &machine.energy_source,
                recipe_effects(machine, recipe, 0., raw),
            ),
            Self::Mining(drill) => (
                drill.mining_speed,
                &drill.energy_source,
                mining_effects(drill, 0., raw),
            ),
        };
        let mut score = speed / equipment_area_cost(Some(entity));
        score *= 1. + base.speed;
        score *= 1. + base.productivity * 2.;
        if matches!(energy, EnergySource::Electric(_)) {
            score *= 8.;
        }
        score * (1. + slots as f64)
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
    missing_layout: bool,
    omitted: Option<OmittedMachine<'a>>,
}

impl Family<'_> {
    /// Recipe quality is outside the loadout axes. A materialized candidate
    /// retains this selection by reference, including under exhaustive replay.
    pub fn activity(&self, ctx: &Context, q: usize) -> LocalActivity {
        match self.operation {
            Operation::Recipe { .. } => LocalActivity::recipe(RecipeMechanic {
                recipe: IdWithQuality::new(self.name, quality_name(ctx, q)),
                machine: self.machine.clone(),
                module_config: ModuleConfig::default(),
                fuel: None,
            }),
            Operation::Mining(_) => LocalActivity::mining(MiningMechanic {
                resource: self.name.to_owned(),
                machine: self.machine.clone(),
                module_config: ModuleConfig::default(),
                fuel: None,
            }),
        }
    }

    fn build_selections(&self, ctx: &Context) -> Vec<LocalActivity> {
        (0..self.qualities).map(|q| self.activity(ctx, q)).collect()
    }

    pub(crate) fn selections<'p>(
        &self,
        ctx: &Context,
        pool: Option<&'p mut SelectionPool>,
    ) -> Cow<'p, [LocalActivity]> {
        let Some(pool) = pool else {
            return Cow::Owned(self.build_selections(ctx));
        };
        // Borrow both keys. A hit needs neither owned identifiers nor a
        // temporary quality list. Check the actual sequence, not just its
        // length: a grade ordinal has meaning only within a given order.
        let cached = pool
            .machines
            .get(&self.machine)
            .and_then(|m| m.get(self.name));
        if !cached.is_some_and(|rows| {
            rows.len() == self.qualities
                && rows
                    .iter()
                    .enumerate()
                    .all(|(q, row)| match self.operation {
                        Operation::Recipe { .. } => row
                            .components()
                            .recipe
                            .is_some_and(|work| work.quality == quality_at(ctx, q)),
                        Operation::Mining(_) => row.components().resource.is_some(),
                    })
        }) {
            pool.machines
                .entry(self.machine.clone())
                .or_default()
                .insert(self.name.into(), self.build_selections(ctx));
        }
        Cow::Borrowed(&pool.machines[&self.machine][self.name])
    }

    pub fn record_machines(&self, machines: &mut CandidateCoverage) {
        if self.missing_layout && machines.missing_layout.is_none() {
            machines.missing_layout = Some(self.machine.id.clone());
        }
        machines.record(self.name, self.omitted);
    }

    /// Stop early once all the requested thermal outputs are witnessed.
    pub(crate) fn visit_candidates(&self, ctx: &Context, next: impl FnMut(LocalActivity) -> bool) {
        self.visit_selected(&self.build_selections(ctx), next);
    }

    pub(super) fn visit_selected(
        &self,
        selections: &[LocalActivity],
        next: impl FnMut(LocalActivity) -> bool,
    ) {
        self.walk_candidates(selections, false, next);
    }

    /// Inspect at most the matching disabled physical rows and one witness,
    /// even when the whole product is too large to count or index. No
    /// equality of effects is sufficient here: the actual module IDs matter.
    fn available(&self, ctx: &Context, exclusions: &existing::Exclusions<'_>) -> bool {
        let mut found = false;
        self.walk_candidates(&self.build_selections(ctx), true, |row| {
            found = exclusions.find(ctx, &row).is_none();
            !found
        });
        found
    }

    fn walk_candidates(
        &self,
        selections: &[LocalActivity],
        unique: bool,
        mut next: impl FnMut(LocalActivity) -> bool,
    ) {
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
            for selection in selections {
                for beacons in &self.beacons {
                    for (i, fuel) in self.fuels.iter().enumerate() {
                        if i > 0 && i % 256 == 0 && metatorio_tasks::check_cancelled().is_err() {
                            return Walk::Stop;
                        }
                        let module_config = ModuleConfig {
                            modules: modules.clone(),
                            beacons: beacons.clone(),
                        };
                        let mechanic = selection
                            .with_loadout(module_config, fuel.as_deref().cloned())
                            .expect("loadout family");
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
    if environment.logistics_only() {
        return Ok(0);
    }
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
        let host = operation.host();
        let recipe = match operation {
            Operation::Recipe { recipe, .. } => Some(recipe),
            Operation::Mining(_) => None,
        };
        let active = host.reception();
        let mut allowed_modules = Vec::new();
        if active.modules {
            for &(id, module) in &modules {
                if host.accepts(module) {
                    allowed_modules.push(id.clone());
                }
            }
        }
        let num_slots = host.slots(store, &machine.quality);
        let slots = Slots::new(allowed_modules.len(), num_slots);
        let (beacons, missing_layout) =
            beacon_variants(store, &plans, &machine.id, recipe, active.beacons);
        Family {
            name,
            fuels: environment.fuels.choices(&machine.id),
            machine,
            operation,
            qualities,
            allowed_modules,
            beacons,
            missing_layout,
            slots,
            omitted: None,
        }
    };
    let crafters: Vec<_> = store
        .group(PrototypeGroup::Entity)
        .filter(|&record| {
            record.component::<CraftingMachineComponent>().is_some()
                && entity_available(record, options, environment)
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
        if let Some(properties) = &environment.site.properties
            && !metatorio_core::planet::surface_condition_satisfied(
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
                let machine = r.candidate_for_recipe(&record.name, recipe)?;
                Some(Operation::Recipe { recipe, machine }.score(ctx, r, &major_quality))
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
    if !environment.site.allows_ground() {
        return Ok(skipped);
    }
    for record in store.group(PrototypeGroup::Entity) {
        if metatorio_tasks::check_cancelled().is_err() {
            return Ok(skipped);
        }
        let Some(resource) = record.mining_resource(store) else {
            continue;
        };
        if !environment.site.allows(record) {
            continue;
        }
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
                if !resource.candidate(m)
                    || !entity_available(r, options, environment)
                    || environment.fuels.choices(&r.name).is_empty()
                {
                    return None;
                }
                Some(Operation::Mining(m).score(ctx, r, &major_quality))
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
