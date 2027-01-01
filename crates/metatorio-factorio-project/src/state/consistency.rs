//! Dependent edits are part of the initiating transaction. A host must
//! never repair a newer document by executing an older command receipt.
use super::*;
use crate::settings::{Setting, fields};
use metatorio_core::{DualVar, IdWithQuality, mechanic::MechanicComponents};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord};
use metatorio_data::{MiningDrillComponent, RecipeComponent};
use metatorio_factorio_catalog::preset::SelectionEdit;

impl Edit<'_> {
    pub(super) fn edit_mechanic(
        &mut self,
        project: ProjectId,
        scope: FactoryId,
        mechanic: MechanicId,
        action: MechanicAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let key = (project, scope, mechanic);
        let changed = self.edit_production(key, |w, id, owner, _| {
            apply_field(w, id, owner, mechanic, action, store)
        })?;
        Ok(Outcome::solve_if(changed, project, scope))
    }
}

/// One configuration transaction for fresh entities and in-place
/// replacement. Establish the device before inlets, grades or modules so
/// its selection cannot erase the requested fields. Only infer a machine
/// from a recipe/resource when the caller has not supplied one.
pub(super) fn configure(
    w: &mut metatorio_ecs::World,
    id: Entity,
    owner: Entity,
    mechanic: MechanicId,
    fields: Vec<MechanicAction>,
    store: Option<&PrototypeStore>,
) -> Result<(), RuntimeError> {
    populate(w, id, owner, mechanic, fields, store)?;
    if let Some(store) = store {
        let row = mechanism::query(w, id).expect("configured production roles");
        metatorio_factorio_model::validate::draft_components(store, mechanic, row)?;
        mechanism::check_instance(store, w, owner, row, w.get::<Location>(id))?;
    }
    Ok(())
}

/// Apply all dependent fields without publishing an incomplete picker draft.
pub(super) fn populate(
    w: &mut metatorio_ecs::World,
    id: Entity,
    owner: Entity,
    mechanic: MechanicId,
    mut fields: Vec<MechanicAction>,
    store: Option<&PrototypeStore>,
) -> Result<(), RuntimeError> {
    use MechanicAction::*;
    let mut take = |matches: fn(&MechanicAction) -> bool| {
        let Some(index) = fields.iter().position(matches) else {
            return Ok(None);
        };
        if fields[index + 1..].iter().any(matches) {
            return Err(RuntimeError::InvalidValue(
                "一次配置只能选择一台设备和一项生产任务".into(),
            ));
        }
        Ok(Some(fields.remove(index)))
    };
    let device = take(|v| {
        matches!(
            v,
            Select(SelectionEdit::Machine(_)) | Select(SelectionEdit::Process(_))
        )
    })?;
    let work = take(|v| {
        matches!(
            v,
            Select(SelectionEdit::Recipe(_)) | Select(SelectionEdit::Resource(_))
        )
    })?;
    if let Some(device) = device {
        mechanism::apply(w, id, mechanic, device, store)?;
        if let Some(work) = work {
            // Keep the supplied pairing. An incompatible pair must fail.
            mechanism::apply(w, id, mechanic, work, store)?;
        }
    } else if let Some(work) = work {
        apply_field(w, id, owner, mechanic, work, store)?;
    }
    for field in fields {
        mechanism::apply(w, id, mechanic, field, store)?;
    }
    Ok(())
}

/// Run before a new row joins the quality index, or inside a scalar edit.
/// Recheck parameterized work only after all dependent edits are complete.
pub(super) fn apply_field(
    w: &mut metatorio_ecs::World,
    id: Entity,
    owner: Entity,
    mechanic: MechanicId,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    let grade_edit = matches!(
        &action,
        MechanicAction::SetTemperature(
            metatorio_factorio_catalog::preset::TemperatureEdit::Input(Some(_))
                | metatorio_factorio_catalog::preset::TemperatureEdit::Output(Some(_))
        )
    );
    let parameter_edit = matches!(
        action,
        MechanicAction::Select(SelectionEdit::Process(_) | SelectionEdit::Item(_))
            | MechanicAction::SetPeer(_)
            | MechanicAction::SetLaunch(_)
    );
    let selection = matches!(
        action,
        MechanicAction::Select(ref choice) if choice.role().selects_work()
    );
    if !mechanism::apply(w, id, mechanic, action, store)? {
        return Ok(false);
    }
    if grade_edit && let Some(store) = store {
        let local = mechanism::query(w, id).expect("working temperature on a local role");
        metatorio_factorio_model::validate::working_grade(store, mechanic, local, true)?;
        return Ok(true);
    }
    let Some(store) = store.filter(|_| selection || parameter_edit) else {
        return Ok(true);
    };
    if parameter_edit {
        let row = mechanism::query(w, id).expect("installed production roles");
        if row.process.is_some() {
            mechanism::check_instance(store, w, owner, row, w.get::<Location>(id))?;
        } else if let (Some(launch), Some(item)) = (row.launch, row.item) {
            metatorio_factorio_model::validate::check_launch(store, launch, item)?;
        }
        return Ok(true);
    }
    let current = mechanism::query(w, id).expect("edited local work");
    let prefs = Setting::<fields::MachinePreferences>::resolve(w, owner)?;
    if let Some(machine) = select_machine(mechanic, current, store, prefs) {
        mechanism::apply(
            w,
            id,
            mechanic,
            MechanicAction::Select(SelectionEdit::Machine(machine)),
            Some(store),
        )?;
    }
    Ok(true)
}

// For a new machine, try preferences before the fastest candidate, breaking
// ties by prototype ID. Both paths need positive evidence of compatibility.
fn choose(
    current: &IdWithQuality,
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
    score: impl Fn(PrototypeRecord<'_>) -> Option<f64>,
) -> Option<IdWithQuality> {
    let compatible = prefs.iter().find(|p| {
        store
            .get(PrototypeGroup::Entity, &p.id)
            .and_then(&score)
            .is_some()
    });
    // An empty slot has no user-selected grade to protect. A saved preference
    // can outlive its catalog, so only use a grade this catalog still exposes.
    let grades = store.quality_order();
    let blank = current.id.is_empty()
        && (current.quality.is_empty() || current.quality == metatorio_core::NORMAL_QUALITY);
    if let Some(p) = compatible
        && blank
        && grades.contains(&p.quality)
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
    let quality = if blank || current.quality.is_empty() {
        grades
            .first()
            .map_or(metatorio_core::NORMAL_QUALITY, String::as_str)
    } else {
        &current.quality
    };
    Some(IdWithQuality::new(candidate?, quality))
}

fn select_machine(
    id: MechanicId,
    row: MechanicComponents<'_>,
    store: &PrototypeStore,
    prefs: &[IdWithQuality],
) -> Option<IdWithQuality> {
    let current = row.machine?;
    // Keep an existing machine under the same rules as a manual choice,
    // even if a reduced dump omits its categories. Ok(None) means we
    // couldn't resolve a physical pair, so still try to find a replacement.
    if !current.id.is_empty()
        && matches!(
            metatorio_factorio_model::validate::category::machine_pair(store, id, row, &current.id),
            Ok(Some(_))
        )
    {
        return None;
    }
    match (row.recipe, row.resource) {
        (Some(selected), _) => {
            let recipe = store
                .get(PrototypeGroup::Recipe, &selected.id)?
                .component::<RecipeComponent>()?;
            choose(current, store, prefs, |record| {
                record
                    .candidate_for_recipe(&selected.id, recipe)
                    .map(|m| m.crafting_speed)
            })
        }
        (_, Some(selected)) => {
            let resource = store.entity(selected)?.mining_resource(store)?;
            choose(current, store, prefs, |record| {
                let drill = record.component::<MiningDrillComponent>()?;
                resource.candidate(drill).then_some(0.)
            })
        }
        _ => None,
    }
}

pub(super) fn level(qualities: &[String], name: &str) -> usize {
    qualities.iter().position(|q| q == name).unwrap_or(0)
}

pub(super) fn flow_quality(flow: &DualVar) -> Option<&str> {
    flow.graded().map(|id| id.quality.as_str())
}

/// Include explicit references even when the current expansion doesn't
/// consume them (e.g. accumulator, fuel and beacon module quality).
pub fn mechanic_quality_level(qualities: &[String], mechanic: &LocalActivity) -> usize {
    mechanic
        .references()
        .quality_ids()
        .map(|i| level(qualities, &i.quality))
        .max()
        .unwrap_or(0)
}

// Compute the lower bound for each actual owner, not a maximum across
// unrelated scenarios. No allocation for a consistent, inherited project.
#[derive(Default)]
pub(super) struct Increases {
    pub shared: usize,
    pub local: Vec<(FactoryId, usize)>,
}

impl Increases {
    pub(super) fn is_empty(&self) -> bool {
        self.shared == 0 && self.local.is_empty()
    }

    pub(super) fn floor(&self, local: Option<FactoryId>) -> usize {
        let Some(scope) = local else {
            return self.shared;
        };
        self.local
            .iter()
            .find_map(|&(s, level)| (s == scope).then_some(level))
            .unwrap_or(0)
    }
}

// Sparse, transient dependencies for exact history replay. The generation
// index already compares the stored defaults and overrides by value.
#[derive(Default, PartialEq)]
pub(super) struct ImplicitQuality {
    pub shared: usize,
    pub levels: std::collections::HashMap<FactoryId, usize>,
}

impl RuntimeState {
    /// Resolve the live owner links before applying implicit bounds from
    /// the same committed generation of the project.
    pub fn resolved_inputs(
        &self,
        project: ProjectId,
        scope: Option<FactoryId>,
        store: &PrototypeStore,
    ) -> Result<crate::ResolvedSettings, RuntimeError> {
        self.world.resolve(project, scope, Some(store))
    }
}
