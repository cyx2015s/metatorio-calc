//! Dependent edits are part of the initiating transaction. A host must
//! never repair a newer document by executing an older command receipt.
use super::*;
use crate::prototype::effective_module_slots;
use crate::settings::{SettingField as _, fields};
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord};
use metatorio_data::{
    CraftingMachineComponent, MiningDrillComponent, RecipeComponent, ResourceEntityComponent,
};

impl Edit<'_> {
    /// The same controls edit an ordinary row and a local row in a universe.
    /// Keep the original command trace for clients displaying the checks.
    pub(super) fn edit_mechanic(
        &mut self,
        project: ProjectId,
        scope: AnalysisScope,
        mechanic: MechanicId,
        action: MechanicAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let (compat, clamp) = mechanic_repair_needs(&action);
        let preferences = if compat && store.is_some() {
            self.setting::<crate::settings::fields::MachinePreferences>(project, Some(scope))?
                .clone()
        } else {
            Vec::new()
        };
        let row = match self.stage_row(project, scope, mechanic)? {
            row::Row::Factory(_, entry) => &mut entry.mechanic,
            row::Row::Universe(_, entry) => {
                let LocatedMechanic::Local(local) = &mut entry.mechanic else {
                    return Err(RuntimeError::InvalidValue(
                        "轨道货运不支持普通机制编辑".into(),
                    ));
                };
                &mut local.mechanic
            }
        };
        // A new machine may fall back to the one already in use.
        // Only this operation can turn the original change into a no-op.
        let before = (compat && clamp && store.is_some()).then(|| row.clone());
        if !apply_mechanic_action(mechanic, row, action, store)? {
            return Ok(Outcome::none());
        }

        if let Some(store) = store
            && (compat || clamp)
        {
            let replaced = compat && select_machine(row, store, &preferences);
            if replaced || clamp {
                let fields = row.components_mut();
                if let (Some(machine), Some(config)) = (fields.machine, fields.modules) {
                    truncate(config, machine, store);
                }
            }
        }

        if before.as_ref() == Some(row) {
            return Ok(Outcome::none());
        }
        let mut outcome = Outcome::meta(project);
        match scope {
            AnalysisScope::Factory(factory) => {
                outcome.factory = Some(factory);
                if compat {
                    outcome.commands.push(RuntimeCommand::EnsureMachineCompat {
                        project,
                        factory,
                        mechanic,
                    });
                }
                if clamp {
                    outcome.commands.push(RuntimeCommand::ClampModules {
                        project,
                        factory,
                        mechanic,
                    });
                }
            }
            AnalysisScope::Universe(universe) => {
                outcome.universe = Some(universe);
                if compat || clamp {
                    outcome
                        .commands
                        .push(RuntimeCommand::RepairUniverseMechanic {
                            project,
                            universe,
                            mechanic,
                            compat,
                            clamp,
                        });
                }
            }
        }
        Ok(outcome)
    }
}

fn truncate(config: &mut ModuleConfig, machine: &IdWithQuality, store: &PrototypeStore) {
    let max = effective_module_slots(store, &machine.id, &machine.quality);
    config.modules.truncate(max);
}

// A compatible machine always wins. Otherwise prefer the first compatible
// user preference, then the fastest machine, breaking ties by prototype ID.
fn choose(
    current: &mut IdWithQuality,
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
    score: impl Fn(PrototypeRecord<'_>) -> Option<f64>,
) -> bool {
    if !current.id.is_empty()
        && store
            .get(PrototypeGroup::Entity, &current.id)
            .and_then(&score)
            .is_some()
    {
        return false;
    }
    let preferred = prefs.iter().find_map(|p| {
        let record = store.get(PrototypeGroup::Entity, &p.id)?;
        score(record).map(|_| record)
    });
    let candidate = preferred.or_else(|| {
        store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| Some((r, score(r)?)))
            .min_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.name.cmp(&b.0.name))
            })
            .map(|(r, _)| r)
    });
    let Some(record) = candidate else {
        return false;
    };
    current.id.clone_from(&record.name);
    if current.quality.is_empty() {
        current.quality = "normal".into();
    }
    true
}

fn select_machine(row: &mut Mechanic, store: &PrototypeStore, prefs: &[IdWithQuality]) -> bool {
    match row {
        Mechanic::Recipe(m) => {
            let recipe = store
                .get(PrototypeGroup::Recipe, &m.recipe.id)
                .and_then(|r| r.component::<RecipeComponent>());
            choose(&mut m.machine, store, prefs, |record| {
                let machine = match recipe {
                    Some(recipe) => record.candidate_for_recipe(&m.recipe.id, recipe)?,
                    None => record.component::<CraftingMachineComponent>()?,
                };
                Some(machine.crafting_speed)
            })
        }
        Mechanic::Mining(m) => {
            let resource = store
                .get(PrototypeGroup::Entity, &m.resource)
                .and_then(|r| r.component::<ResourceEntityComponent>());
            choose(&mut m.machine, store, prefs, |record| {
                let drill = record.component::<MiningDrillComponent>()?;
                (drill.supports_resource(resource?) == Some(true)).then_some(0.)
            })
        }
        _ => false,
    }
}

fn level(qualities: &[String], name: &str) -> usize {
    qualities.iter().position(|q| q == name).unwrap_or(0)
}

fn flow_level(qualities: &[String], flow: &DualVar) -> usize {
    match flow {
        DualVar::Item(id) | DualVar::Entity(id) => level(qualities, &id.quality),
        _ => 0,
    }
}

/// Include explicit references even when the current expansion doesn't
/// consume them (e.g. accumulator, fuel and beacon module quality).
pub fn mechanic_quality_level(qualities: &[String], mechanic: &Mechanic) -> usize {
    mechanic
        .references()
        .quality_ids()
        .map(|i| level(qualities, &i.quality))
        .max()
        .unwrap_or(0)
}

pub(super) fn located_quality_level(qualities: &[String], mechanic: &LocatedMechanic) -> usize {
    match mechanic {
        LocatedMechanic::Local(local) => mechanic_quality_level(qualities, &local.mechanic),
        LocatedMechanic::RocketExport(cargo) | LocatedMechanic::OrbitalDrop(cargo) => {
            level(qualities, &cargo.item.quality)
        }
    }
}

fn preference_level(
    qualities: &[String],
    settings: &crate::ProjectSettings,
    prefs: &PlanningPreferences,
) -> usize {
    let major = level(qualities, &settings.major_quality);
    prefs
        .machine_preferences
        .iter()
        .chain(&prefs.enumerate_modules)
        .chain(
            prefs
                .enumerate_beacons
                .iter()
                .flat_map(|b| b.module_config.quality_ids()),
        )
        .fold(major, |above, id| above.max(level(qualities, &id.quality)))
}

// Compute the lower bound for each actual owner, not a maximum across
// unrelated scenarios. No allocation for a consistent, inherited project.
#[derive(Default)]
struct Increases {
    shared: usize,
    local: Vec<(AnalysisScope, usize)>,
}

// Sparse, transient dependencies for exact history replay. The generation
// index already compares the stored defaults and overrides by value.
#[derive(Default, PartialEq)]
pub(super) struct ImplicitQuality {
    pub shared: usize,
    pub factories: std::collections::BTreeMap<FactoryId, usize>,
    pub universes: std::collections::BTreeMap<crate::UniverseId, usize>,
}

impl RuntimeState {
    /// Resolve the live owner links before applying implicit bounds from
    /// the same committed generation of the project.
    pub fn resolved_inputs(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
        store: &PrototypeStore,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        let selected = self.resolved_settings(project, scope)?;
        let owns_limit = scope.is_some_and(|s| {
            self.scope_entity(project, s).is_some_and(|id| {
                matches!(
                    self.world()
                        .get::<crate::settings::Setting<crate::settings::fields::QualityLimit>>(id),
                    Some(crate::settings::Setting::Own(_))
                )
            })
        });
        Ok(self
            .project(project)?
            .increases(store)
            .apply(store, scope, owns_limit, selected))
    }
}

impl ProjectDocument {
    pub(super) fn implicit_quality(&self, store: &PrototypeStore) -> ImplicitQuality {
        let Increases { shared, local } = self.increases(store);
        let mut out = ImplicitQuality {
            shared,
            ..Default::default()
        };
        if shared > 0 {
            for f in &self.factories {
                if !f.overrides.contains(fields::QualityLimit::KEY) {
                    out.factories.insert(f.id, shared);
                }
            }
            for u in &self.universes {
                if !u.overrides.contains(fields::QualityLimit::KEY) {
                    out.universes.insert(u.id, shared);
                }
            }
        }
        for (scope, above) in local {
            match scope {
                AnalysisScope::Factory(id) => {
                    out.factories.insert(id, above);
                }
                AnalysisScope::Universe(id) => {
                    out.universes.insert(id, above);
                }
            }
        }
        out
    }

    pub(super) fn has_implicit_quality(&self, qualities: &[String]) -> bool {
        let current = self.increases_with(qualities, None, None);
        current.shared > 0 || !current.local.is_empty()
    }

    fn increases(&self, store: &PrototypeStore) -> Increases {
        self.increases_with(store.quality_order(), None, None)
    }

    // Standalone callers can pass an edited scope next to its original
    // project. Replace the old rows for that ID, retaining siblings which
    // still share their quality setting. Never clone a candidate document.
    fn increases_with(
        &self,
        qualities: &[String],
        factory: Option<&FactoryDocument>,
        universe: Option<&crate::UniverseDocument>,
    ) -> Increases {
        let mut out = Increases::default();
        if qualities.len() < 2 {
            return out;
        }
        let current = |t: &crate::ProjectSettings| {
            t.quality_limit
                .as_deref()
                .map_or(0, |q| level(qualities, q))
        };
        let shared = current(&self.settings);
        let last = qualities.len() - 1;
        let defaults = if self.settings.all_accessible || shared == last {
            0
        } else {
            preference_level(qualities, &self.settings, &self.planning)
        };
        if defaults > shared {
            out.shared = defaults;
        }
        let mut collect = |scope, local: &crate::LocalSettings, rows: &dyn Fn() -> usize| {
            let own = local.contains(fields::QualityLimit::KEY);
            if !own && (shared == last || out.shared == last) {
                return;
            }
            let (limit, selected) = if local.is_empty() {
                if self.settings.all_accessible {
                    return;
                }
                (shared, defaults)
            } else {
                let resolved = local.resolve(self);
                if resolved.settings.all_accessible {
                    return;
                }
                (
                    current(&resolved.settings),
                    preference_level(qualities, &resolved.settings, &resolved.planning),
                )
            };
            if limit == last {
                return;
            }
            let required = selected.max(rows());
            if required > limit {
                if own {
                    out.local.push((scope, required));
                } else {
                    out.shared = out.shared.max(required);
                }
            }
        };
        for f in self
            .factories
            .iter()
            .filter(|f| factory.is_none_or(|draft| f.id != draft.id))
            .chain(factory)
        {
            collect(AnalysisScope::Factory(f.id), &f.overrides, &|| {
                let flows = f
                    .targets
                    .iter()
                    .map(|t| &t.flow)
                    .chain(
                        f.target_expressions
                            .iter()
                            .flat_map(|e| e.terms.iter().map(|t| &t.flow)),
                    )
                    .chain(f.external_inputs.iter().map(|i| &i.flow));
                flows
                    .map(|f| flow_level(qualities, f))
                    .chain(
                        f.mechanics
                            .iter()
                            .map(|e| mechanic_quality_level(qualities, &e.mechanic)),
                    )
                    .max()
                    .unwrap_or(0)
            });
        }
        for u in self
            .universes
            .iter()
            .filter(|u| universe.is_none_or(|draft| u.id != draft.id))
            .chain(universe)
        {
            collect(AnalysisScope::Universe(u.id), &u.overrides, &|| {
                let flows = u
                    .targets
                    .iter()
                    .map(|t| &t.flow)
                    .chain(
                        u.target_expressions
                            .iter()
                            .flat_map(|e| e.terms.iter().map(|t| &t.flow)),
                    )
                    .chain(u.external_inputs.iter().map(|i| &i.flow));
                flows
                    .map(|f| flow_level(qualities, &f.flow))
                    .chain(
                        u.mechanics
                            .iter()
                            .map(|e| located_quality_level(qualities, &e.mechanic)),
                    )
                    .max()
                    .unwrap_or(0)
            });
        }
        out
    }

    pub fn required_quality_increase<'a>(&self, store: &'a PrototypeStore) -> Option<&'a str> {
        let above = self.increases(store).shared;
        (above > 0).then(|| store.quality_order()[above].as_str())
    }

    /// Choose the project defaults or one factory's effective settings.
    /// Includes any implicit quality increase required by older documents.
    pub fn resolved_inputs(
        &self,
        scope: Option<AnalysisScope>,
        store: &PrototypeStore,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        let empty = crate::LocalSettings::default();
        let overrides = scope
            .map(|target| self.overrides(target))
            .transpose()?
            .unwrap_or(&empty);
        Ok(self.with_quality_floor(store, scope, overrides, self.increases(store)))
    }

    /// Keep the selected settings independent of further changes to the rows
    /// being expanded, including temporary columns added by the planner.
    pub(crate) fn settings_only(&self, selected: crate::ResolvedSettings) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            settings: selected.settings,
            planning: selected.planning,
            inspection_settings: crate::settings::InspectionSettings::capture(selected.extensions),
            context_id: self.context_id.clone(),
            factories: Vec::new(),
            universes: Vec::new(),
        }
    }

    pub(crate) fn for_factory_draft(
        &self,
        store: &PrototypeStore,
        factory: &FactoryDocument,
    ) -> Self {
        self.settings_only(self.with_quality_floor(
            store,
            Some(AnalysisScope::Factory(factory.id)),
            &factory.overrides,
            self.increases_with(store.quality_order(), Some(factory), None),
        ))
    }

    pub(crate) fn for_universe_draft(
        &self,
        store: &PrototypeStore,
        universe: &crate::UniverseDocument,
    ) -> Self {
        self.settings_only(self.with_quality_floor(
            store,
            Some(AnalysisScope::Universe(universe.id)),
            &universe.overrides,
            self.increases_with(store.quality_order(), None, Some(universe)),
        ))
    }

    fn with_quality_floor(
        &self,
        store: &PrototypeStore,
        scope: Option<AnalysisScope>,
        overrides: &crate::LocalSettings,
        required: Increases,
    ) -> crate::ResolvedSettings {
        required.apply(
            store,
            scope,
            overrides.contains(fields::QualityLimit::KEY),
            overrides.resolve(self),
        )
    }
}

impl Increases {
    fn apply(
        &self,
        store: &PrototypeStore,
        scope: Option<AnalysisScope>,
        own: bool,
        mut result: crate::ResolvedSettings,
    ) -> crate::ResolvedSettings {
        let above = if own {
            self.local
                .iter()
                .find_map(|&(s, l)| (Some(s) == scope).then_some(l))
                .unwrap_or(0)
        } else {
            self.shared
        };
        if above > 0 {
            result.settings.quality_limit = Some(store.quality_order()[above].clone());
        }
        result
    }
}

impl ProjectDocument {
    // Old documents can have an implicit floor, even when opened offline.
    // Persist it in the same transaction as the edit that removed the last
    // high-quality row. Explicit changes of owner or limit take precedence.
    pub(super) fn reconcile_quality(&mut self, old: Option<&Self>, store: &PrototypeStore) -> bool {
        use crate::SettingValue;
        let mut required = self.increases(store);
        if let Some(old) = old.filter(|p| p.context_id == self.context_id) {
            let prior = old.increases(store);
            if self.settings.quality_limit == old.settings.quality_limit {
                required.shared = required.shared.max(prior.shared);
            }
            for (scope, above) in prior.local {
                if self.overrides(scope).is_ok_and(|o| {
                    o.get(fields::QualityLimit::KEY)
                        == old
                            .overrides(scope)
                            .ok()
                            .and_then(|v| v.get(fields::QualityLimit::KEY))
                }) {
                    if let Some((_, target)) = required.local.iter_mut().find(|e| e.0 == scope) {
                        *target = (*target).max(above);
                    } else {
                        required.local.push((scope, above));
                    }
                }
            }
        }
        let order = store.quality_order();
        if required.shared > 0 {
            self.settings.quality_limit = Some(order[required.shared].clone());
        }
        let changed = required.shared > 0 || !required.local.is_empty();
        for (scope, above) in required.local {
            let target = match scope {
                AnalysisScope::Factory(f) => self
                    .factories
                    .iter_mut()
                    .find(|s| s.id == f)
                    .map(|s| &mut s.overrides),
                AnalysisScope::Universe(u) => self
                    .universes
                    .iter_mut()
                    .find(|s| s.id == u)
                    .map(|s| &mut s.overrides),
            };
            if let Some(target) = target {
                target.set(SettingValue::new::<crate::settings::fields::QualityLimit>(
                    Some(order[above].clone()),
                ));
            }
        }
        changed
    }
}
