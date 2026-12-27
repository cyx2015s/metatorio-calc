//! Dependent edits are part of the initiating transaction. A host must
//! never repair a newer document by executing an older command receipt.
use super::*;
use crate::prototype::effective_module_slots;
use crate::settings::{SettingField as _, fields};
use metatorio_core::{DualVar, IdWithQuality, mechanic::MechanicComponents};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord};
use metatorio_data::{
    CraftingMachineComponent, MiningDrillComponent, RecipeComponent, ResourceEntityComponent,
};

impl Edit<'_> {
    pub(super) fn replace_mechanic(
        &mut self,
        project: ProjectId,
        scope: AnalysisScope,
        replacement: crate::MechanicReplacement,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let crate::MechanicReplacement {
            mechanic,
            kind,
            mut fields,
        } = replacement;
        // A scalar machine switch repairs an old inlet. A replacement has
        // no old inlet: validate every explicit choice against the final
        // machine and never clear it as a side effect of field ordering.
        let selects_machine =
            |field: &MechanicAction| matches!(field, MechanicAction::SetMachine(_));
        if let Some(index) = fields.iter().position(selects_machine) {
            if fields[index + 1..].iter().any(selects_machine) {
                return Err(RuntimeError::InvalidValue(
                    "一次替换只能选择一台机器".into(),
                ));
            }
            fields[..=index].rotate_right(1);
        }
        let changed = self.edit_production((project, scope, mechanic), |w, id, _, before| {
            let before = before.ok_or(RuntimeError::InvalidOperation(
                "不能将轨道货运替换为本地生产",
            ))?;
            let blank = kind
                .default_mechanic()
                .ok_or(RuntimeError::UnsupportedMechanic)?;
            mechanism::write(w, id, &blank);
            // The whole row is specified by the caller. A transient machine
            // choice must not pick a different configuration or trim slots.
            for action in fields {
                mechanism::apply(w, id, mechanic, action, store)?;
            }
            let after = mechanism::query(w, id).expect("configured production row");
            if let Some(store) = store {
                crate::validate::configured_components(store, mechanic, after)?;
            }
            Ok(after != before)
        })?;
        Ok(Outcome::solve_if(changed, project, scope))
    }

    /// The same controls edit an ordinary row and a local row in a universe.
    pub(super) fn edit_mechanic(
        &mut self,
        project: ProjectId,
        scope: AnalysisScope,
        mechanic: MechanicId,
        action: MechanicAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let key = (project, scope, mechanic);
        let changed = self.edit_production(key, |w, id, state, before| {
            apply_field(
                w,
                id,
                state,
                key,
                before.and_then(|m| m.machine),
                action,
                store,
            )
        })?;
        Ok(Outcome::solve_if(changed, project, scope))
    }
}

/// Run before a new row joins the quality index, or inside a scalar edit.
/// Field setters preserve the kind, so the current row describes the roles.
pub(super) fn apply_field(
    w: &mut metatorio_ecs::World,
    id: Entity,
    state: &RuntimeState,
    (project, scope, mechanic): row::Key,
    old_machine: Option<&IdWithQuality>,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    let machine_edit = matches!(action, MechanicAction::SetMachine(_));
    let selection = matches!(
        action,
        MechanicAction::SetRecipe(_) | MechanicAction::SetResource(_)
    );
    if !mechanism::apply(w, id, mechanic, action, store)? {
        return Ok(false);
    }
    let Some(store) = store.filter(|_| selection || machine_edit) else {
        return Ok(true);
    };
    let current = mechanism::query(w, id).expect("edited local roles");
    let compat = selection || (machine_edit && current.recipe.is_some());
    let clamp = machine_edit && current.modules.is_some();
    let selected = if compat {
        let prefs = state.setting::<fields::MachinePreferences>(project, Some(scope))?;
        select_machine(current, store, prefs)
    } else {
        None
    };
    if !clamp && selected.is_none() {
        return Ok(true);
    }
    let machine = selected.as_ref().or(current.machine).expect("machine role");
    let max = effective_module_slots(store, &machine.id, &machine.quality);
    // Only a machine edit can fall back to the original machine
    // and leave the row unchanged. A real slot clamp still counts.
    let restored = clamp && old_machine == Some(machine);
    let trimmed = mechanism::repair(w, id, selected, max);
    Ok(!restored || trimmed)
}

// A compatible machine always wins. Otherwise prefer the first compatible
// user preference, then the fastest machine, breaking ties by prototype ID.
fn choose(
    current: &IdWithQuality,
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
    score: impl Fn(PrototypeRecord<'_>) -> Option<f64>,
) -> Option<IdWithQuality> {
    if !current.id.is_empty()
        && store
            .get(PrototypeGroup::Entity, &current.id)
            .and_then(&score)
            .is_some()
    {
        return None;
    }
    let compatible = prefs.iter().find(|p| {
        store
            .get(PrototypeGroup::Entity, &p.id)
            .and_then(&score)
            .is_some()
    });
    // An empty slot has no user-selected grade to protect. A saved preference
    // can outlive its catalog, so only use a grade this catalog still exposes.
    if let Some(p) = compatible
        && current.id.is_empty()
        && (current.quality.is_empty() || current.quality == "normal")
        && store.quality_order().contains(&p.quality)
    {
        return Some(p.clone());
    }
    let candidate = compatible.map(|p| p.id.clone()).or_else(|| {
        store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| Some((r, score(r)?)))
            .min_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.name.cmp(&b.0.name))
            })
            .map(|(r, _)| r.name.to_string())
    });
    let quality = if current.quality.is_empty() {
        "normal"
    } else {
        &current.quality
    };
    Some(IdWithQuality::new(candidate?, quality))
}

fn select_machine(
    row: MechanicComponents<'_>,
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
) -> Option<IdWithQuality> {
    let current = row.machine?;
    match (row.recipe, row.resource) {
        (Some(selected), _) => {
            let recipe = store
                .get(PrototypeGroup::Recipe, &selected.id)
                .and_then(|r| r.component::<RecipeComponent>());
            choose(current, store, prefs, |record| {
                let machine = match recipe {
                    Some(recipe) => record.candidate_for_recipe(&selected.id, recipe)?,
                    None => record.component::<CraftingMachineComponent>()?,
                };
                Some(machine.crafting_speed)
            })
        }
        (_, Some(selected)) => {
            let resource = store
                .get(PrototypeGroup::Entity, selected)
                .and_then(|r| r.component::<ResourceEntityComponent>());
            choose(current, store, prefs, |record| {
                let drill = record.component::<MiningDrillComponent>()?;
                (drill.supports_resource(resource?) == Some(true)).then_some(0.)
            })
        }
        _ => None,
    }
}

pub(super) fn level(qualities: &[String], name: &str) -> usize {
    qualities.iter().position(|q| q == name).unwrap_or(0)
}

pub(super) fn flow_quality(flow: &DualVar) -> Option<&str> {
    match flow {
        DualVar::Item(id) | DualVar::Entity(id) => Some(&id.quality),
        _ => None,
    }
}

fn flow_level(qualities: &[String], flow: &DualVar) -> usize {
    flow_quality(flow).map_or(0, |id| level(qualities, id))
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

pub(super) mod quality;

// Compute the lower bound for each actual owner, not a maximum across
// unrelated scenarios. No allocation for a consistent, inherited project.
#[derive(Default)]
pub(super) struct Increases {
    pub shared: usize,
    pub local: Vec<(AnalysisScope, usize)>,
}

impl Increases {
    pub(super) fn is_empty(&self) -> bool {
        self.shared == 0 && self.local.is_empty()
    }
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
        self.world.resolve(project, scope, Some(store))
    }
}

impl ProjectDocument {
    fn increases(&self, store: &PrototypeStore) -> Increases {
        self.increases_with(store.quality_order(), None)
    }

    // Standalone callers can pass an edited scope next to its original
    // project. Replace the old rows for that ID, retaining siblings which
    // still share their quality setting. Never clone a candidate document.
    fn increases_with(
        &self,
        qualities: &[String],
        universe: Option<&crate::UniverseDocument>,
    ) -> Increases {
        if qualities.len() < 2 {
            return Increases::default();
        }
        let mut scan = quality::Scan::new(qualities, self);
        for f in &self.factories {
            scan.scope(AnalysisScope::Factory(f.id), &f.overrides, || {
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
            scan.scope(AnalysisScope::Universe(u.id), &u.overrides, || {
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
        scan.result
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

    pub(crate) fn for_universe_draft(
        &self,
        store: &PrototypeStore,
        universe: &crate::UniverseDocument,
    ) -> Self {
        self.settings_only(self.with_quality_floor(
            store,
            Some(AnalysisScope::Universe(universe.id)),
            &universe.overrides,
            self.increases_with(store.quality_order(), Some(universe)),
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
    pub(super) fn apply(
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
