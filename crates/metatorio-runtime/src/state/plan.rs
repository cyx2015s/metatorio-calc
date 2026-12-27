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

impl Edit<'_> {
    pub(super) fn install_factory_plan(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        plan: Vec<Mechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<Applied, RuntimeError> {
        let preserve = *self.setting::<crate::settings::fields::PreserveExistingMechanics>(
            project,
            Some(AnalysisScope::Factory(factory)),
        )?;
        let doc = self.state.factory(project, factory)?;
        if let Some(store) = store {
            crate::validate::factory_profile(store, doc, preserve, &plan)?;
        }
        let original = doc.mechanics.clone();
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
        let target = AnalysisScope::Factory(factory);
        if changed {
            let old = self.state.factory(project, factory)?.mechanics.clone();
            self.install_plan_rows(project, target, &old, &rows)?;
        }
        let strict =
            self.change_constraints(project, target, |c| replace(&mut c.strict_source, true))?;
        applied.changed = changed || strict;
        Ok(applied)
    }

    pub(super) fn install_universe_plan(
        &mut self,
        project: ProjectId,
        universe: UniverseId,
        plan: Vec<LocatedMechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<Applied, RuntimeError> {
        let preserve = *self.setting::<crate::settings::fields::PreserveExistingMechanics>(
            project,
            Some(AnalysisScope::Universe(universe)),
        )?;
        let doc = self.state.universe(project, universe)?;
        if let Some(store) = store {
            crate::validate::universe_profile(store, doc, preserve, &plan)?;
        }
        let original = doc.mechanics.clone();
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
        let target = AnalysisScope::Universe(universe);
        if changed {
            let old = self.state.universe(project, universe)?.mechanics.clone();
            self.install_plan_rows(project, target, &old, &rows)?;
        }
        let strict =
            self.change_constraints(project, target, |c| replace(&mut c.strict_source, true))?;
        applied.changed = changed || strict;
        Ok(applied)
    }
}

fn merge_plan<T: Configuration + Clone, E: Clone>(
    original: crate::MechanicRows<E>,
    plan: Vec<T>,
    preserve: bool,
    enabled: impl Fn(&E) -> Option<&T>,
    mut create: impl FnMut(T) -> E,
) -> (crate::MechanicRows<E>, bool) {
    if preserve {
        let extra = additions(&plan, original.iter().filter_map(enabled));
        let changed = !extra.is_empty();
        let mut rows = original;
        if changed {
            rows.extend(extra.into_iter().cloned().map(create));
        }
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
