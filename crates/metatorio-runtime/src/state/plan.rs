//! Ordinary/located and optimizer/frontier writebacks all select the same
//! row identities. The allocation cursor remains with RuntimeState.
use super::*;
use crate::auto_plan::existing::{Configuration, additions, assignments};
use crate::{UniverseId, document::UniverseMechanicEntry};

#[derive(Default)]
pub(super) struct Applied {
    pub changed: bool,
    pub created: Vec<MechanicId>,
}

impl RuntimeState {
    pub(super) fn install_factory_plan(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        plan: Vec<Mechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<Applied, RuntimeError> {
        let preserve = self
            .project(project)?
            .resolved_settings(AnalysisScope::Factory(factory))?
            .planning
            .preserve_existing_mechanics;
        let doc = self.factory_mut(project, factory)?;
        if let Some(store) = store {
            crate::validate::factory_profile(store, doc, preserve, &plan)?;
        }
        let original = std::mem::take(&mut doc.mechanics);
        let mut applied = Applied::default();
        // Preserve the ordinary factory convention: if every payload was
        // selected in replacement mode, re-enable it without losing its ID.
        let reactivate = !preserve
            && original.len() == plan.len()
            && original.iter().any(|e| !e.enabled)
            && assignments(original.iter().map(|e| Some(&e.mechanic)), &plan)
                .iter()
                .all(Option::is_some);
        let (rows, changed) = if reactivate {
            let mut rows = original;
            for e in &mut rows {
                e.enabled = true;
            }
            (rows, true)
        } else {
            merge_plan(
                original,
                plan,
                preserve,
                |e| e.enabled.then_some(&e.mechanic),
                |mechanic| {
                    let id = self.allocate_id();
                    applied.created.push(id);
                    MechanicEntry {
                        id,
                        mechanic,
                        enabled: true,
                    }
                },
            )
        };
        let doc = self.factory_mut(project, factory)?;
        doc.mechanics = rows;
        applied.changed = changed || !doc.strict_source;
        doc.strict_source = true;
        Ok(applied)
    }

    pub(super) fn install_universe_plan(
        &mut self,
        project: ProjectId,
        universe: UniverseId,
        plan: Vec<LocatedMechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<Applied, RuntimeError> {
        let preserve = self
            .project(project)?
            .resolved_settings(AnalysisScope::Universe(universe))?
            .planning
            .preserve_existing_mechanics;
        let doc = self.universe_mut(project, universe)?;
        if let Some(store) = store {
            crate::validate::universe_profile(store, doc, preserve, &plan)?;
        }
        let original = std::mem::take(&mut doc.mechanics);
        let mut applied = Applied::default();
        let (rows, changed) = merge_plan(
            original,
            plan,
            preserve,
            |e| e.enabled.then_some(&e.mechanic),
            |mechanic| {
                let id = self.allocate_id();
                applied.created.push(id);
                UniverseMechanicEntry {
                    id,
                    mechanic,
                    enabled: true,
                }
            },
        );
        let doc = self.universe_mut(project, universe)?;
        doc.mechanics = rows;
        applied.changed = changed || !doc.strict_source;
        doc.strict_source = true;
        Ok(applied)
    }
}

fn merge_plan<T: Configuration + Clone, E>(
    original: Vec<E>,
    plan: Vec<T>,
    preserve: bool,
    enabled: impl Fn(&E) -> Option<&T>,
    mut create: impl FnMut(T) -> E,
) -> (Vec<E>, bool) {
    if preserve {
        let extra = additions(&plan, original.iter().filter_map(enabled));
        let changed = !extra.is_empty();
        let mut rows = original;
        rows.extend(extra.into_iter().cloned().map(create));
        return (rows, changed);
    }
    let assigned = assignments(original.iter().map(enabled), &plan);
    if plan.len() == original.len() && assigned.iter().all(Option::is_some) {
        return (original, false);
    }
    let mut old = original.into_iter().map(Some).collect::<Vec<_>>();
    let rows = plan
        .into_iter()
        .zip(assigned)
        .map(|(mechanic, index)| match index {
            Some(i) => old[i].take().expect("one assignment per original row"),
            None => create(mechanic),
        })
        .collect();
    (rows, true)
}
