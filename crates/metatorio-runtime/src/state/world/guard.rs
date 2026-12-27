//! Edit lifetimes belong to the entities. A reader pinning a frame may
//! take a compact immutable snapshot of just the versions it can display.
use super::*;
use crate::settings::{SettingField as _, fields};
use crate::{Diagnostic, UniverseAction};

/// Last publication that changed the numerical inputs of each live scope.
/// A metadata edit or pure reorder keeps its previous solution. A round trip
/// via undo, including two changes a client did not see, still invalidates it.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct SolveGenerations {
    pub factories: Vec<(ProjectId, FactoryId, u64)>,
    pub universes: Vec<(ProjectId, UniverseId, u64)>,
}

fn expression_row(
    w: &World,
    scope: Entity,
    (expression, term): (TargetExpressionId, Option<TargetTermId>),
) -> Option<Entity> {
    let id = lookup(w, scope, expression)?.1;
    match term {
        Some(term) => Some(lookup(w, id, term)?.1),
        None => Some(id),
    }
}

// Relative positions, bulk replacements, and operations that read
// several rows still require a guard spanning the entire scope.
fn edit_row(w: &World, scope: Entity, action: &ScopeAction) -> Option<Entity> {
    let id = match action {
        ScopeAction::Mechanic { mechanic, .. }
        | ScopeAction::ReplaceMechanic(crate::MechanicReplacement { mechanic, .. }) => *mechanic,
        ScopeAction::MechanicList(action) => action.row()?,
        ScopeAction::SetName { .. }
        | ScopeAction::SetStrictSource { .. }
        | ScopeAction::SetStrictSink { .. }
        | ScopeAction::SetBudgets(_)
        | ScopeAction::Cleanup(_)
        | ScopeAction::Solve(_) => return None,
    };
    Some(lookup(w, scope, id)?.1)
}

fn table_row<F>(w: &World, scope: Entity, action: &TableAction<F>) -> Option<Entity> {
    match action {
        TableAction::ExternalInput(edit) => Some(lookup(w, scope, edit.row()?)?.1),
        TableAction::Target(edit) => Some(lookup(w, scope, edit.row()?)?.1),
        TableAction::TargetExpression(edit) => expression_row(w, scope, edit.row()?),
    }
}

fn deps(w: &World, e: Entity) -> Dependencies {
    w.get::<Dependencies>(e).copied().unwrap_or_default()
}
pub(super) fn changed(w: &World, e: Entity) -> u64 {
    w.get::<Changed>(e).map_or(0, |v| v.0)
}

impl DocumentWorld {
    pub(super) fn dependencies(&self, project: Entity, scope: Entity) -> Dependencies {
        let base = deps(&self.w, project);
        let local = deps(&self.w, scope);
        let solve = base.solve.max(local.solve);
        Dependencies {
            inputs: base.inputs.max(local.inputs),
            solve,
            planning: solve.max(local.planning).max(base.planning),
        }
    }
    fn scopes(&self, mut visit: impl FnMut(ProjectId, AnalysisScope, Dependencies)) {
        let w = &self.w;
        for p in nodes::<ProjectId>(w, self.root) {
            let project = *part(w, p);
            for e in nodes::<FactoryId>(w, p) {
                visit(
                    project,
                    AnalysisScope::Factory(*part(w, e)),
                    self.dependencies(p, e),
                );
            }
            for e in nodes::<UniverseId>(w, p) {
                visit(
                    project,
                    AnalysisScope::Universe(*part(w, e)),
                    self.dependencies(p, e),
                );
            }
        }
    }
    pub(in crate::state) fn solve_generations(&self) -> SolveGenerations {
        let mut result = SolveGenerations::default();
        self.scopes(|p, s, v| match s {
            AnalysisScope::Factory(f) => result.factories.push((p, f, v.solve)),
            AnalysisScope::Universe(u) => result.universes.push((p, u, v.solve)),
        });
        result
    }
    fn scope_versions(&self, p: ProjectId, scope: AnalysisScope) -> Option<Dependencies> {
        let project = self.project(p)?;
        Some(self.dependencies(project, scope_id(&self.w, project, scope)?))
    }
    pub(in crate::state) fn solve(&self, p: ProjectId, s: AnalysisScope) -> Option<u64> {
        Some(self.scope_versions(p, s)?.solve)
    }
    pub(in crate::state) fn planning(&self, p: ProjectId, s: AnalysisScope) -> Option<u64> {
        Some(self.scope_versions(p, s)?.planning)
    }

    fn generation(&self, project: ProjectId, message: &AppMessage) -> Option<u64> {
        let w = &self.w;
        let project = self.project(project)?;
        let (scope, row) = match message {
            // A position is relative to the entire workspace, including
            // projects that may have appeared or moved since the drag began.
            AppMessage::Application(ApplicationAction::ReorderProject { .. }) => {
                return Some(changed(w, project).max(changed(w, self.root)));
            }
            AppMessage::Settings { target, .. }
            | AppMessage::DisableIncompatible { target, .. } => {
                (scope_id(w, project, *target)?, None)
            }
            AppMessage::Edit { target, action, .. } => {
                let scope = scope_id(w, project, *target)?;
                (scope, edit_row(w, scope, action))
            }
            AppMessage::Factory {
                factory, action, ..
            } => {
                let scope = lookup(w, project, *factory)?.1;
                let row = match action {
                    FactoryAction::Table(edit) => table_row(w, scope, edit),
                    FactoryAction::AddMechanic(_) | FactoryAction::Context(_) => None,
                };
                (scope, row)
            }
            AppMessage::Universe {
                universe, action, ..
            } => {
                let scope = lookup(w, project, *universe)?.1;
                let row = match action {
                    UniverseAction::Table(edit) => table_row(w, scope, edit),
                    UniverseAction::SetMechanicLocation { mechanic, .. } => {
                        lookup(w, scope, *mechanic).map(|(_, row)| row)
                    }
                    UniverseAction::AddMechanic { .. }
                    | UniverseAction::AddRocketExport { .. }
                    | UniverseAction::AddOrbitalDrop { .. } => None,
                };
                (scope, row)
            }
            _ => return Some(changed(w, project)),
        };
        let mut version = self
            .dependencies(project, scope)
            .inputs
            .max(changed(w, row.unwrap_or(scope)));
        if let AppMessage::Settings {
            action: crate::SettingAction::Inherit { fields },
            ..
        } = message
            && let Some(defaults) = w.get::<Defaults>(project)
        {
            for key in fields {
                if let Some(&rev) = defaults.0.get(key) {
                    version = version.max(rev);
                }
            }
        }
        Some(version)
    }

    // Imported and offline documents can be stricter on disk than the
    // effective shared ceiling. Undo/redo must not rewrite the document
    // to notify editors, planners and consumers of a numerical change.
    pub(in crate::state) fn publish_implicit_quality(
        &mut self,
        before: &Self,
        p: ProjectId,
        store: &metatorio_data::store::PrototypeStore,
        revision: u64,
    ) -> bool {
        let old = before.implicit_quality(p, store);
        let new = self.implicit_quality(p, store);
        if old == new {
            return false;
        }
        let project = self.project(p).expect("published project");
        if old.shared != new.shared {
            set_default_revision(&mut self.w, project, fields::QualityLimit::KEY, revision);
        }
        let affected = self
            .scope_ids(p)
            .filter(|scope| match scope {
                AnalysisScope::Factory(f) => old.factories.get(f) != new.factories.get(f),
                AnalysisScope::Universe(u) => old.universes.get(u) != new.universes.get(u),
            })
            .collect::<Vec<_>>();
        for &scope in &affected {
            let id = scope_id(&self.w, project, scope).expect("live scope");
            invalidate_inputs(&mut self.w, id, revision);
        }
        !affected.is_empty()
    }
}

impl RuntimeState {
    /// A settings-derived write must still own its destination. Local
    /// dependencies cover changes to effective *and* inherited fields.
    /// Project Changed would also include every sibling's production rows.
    pub(crate) fn settings_version(
        &self,
        project: ProjectId,
        scope: Option<AnalysisScope>,
    ) -> Option<u64> {
        let world = &self.world;
        if let Some(scope) = scope {
            return Some(world.scope_versions(project, scope)?.inputs);
        }
        let id = world.project(project)?;
        let mut version = deps(&world.w, id).inputs;
        if let Some(fields) = world.w.get::<Defaults>(id) {
            for &stamp in fields.0.values() {
                version = version.max(stamp);
            }
        }
        Some(version)
    }

    pub(crate) fn check_generation(
        &self,
        project: ProjectId,
        revision: u64,
        message: &AppMessage,
    ) -> Result<(), Diagnostic> {
        let owner = match message {
            AppMessage::Application(
                ApplicationAction::SaveProject { project }
                | ApplicationAction::SaveProjectAs { project, .. }
                | ApplicationAction::CloseProject { project, .. }
                | ApplicationAction::DeleteProject { project, .. }
                | ApplicationAction::ReorderProject { project, .. },
            ) => Some(*project),
            _ => message.project(),
        };
        if owner != Some(project)
            || revision > self.revision
            || self
                .world
                .generation(project, message)
                .is_none_or(|current| current > revision)
        {
            return Err(Diagnostic::new(
                "stale-edit",
                "编辑对象或依赖已更改，请核对最新内容后重试",
            ));
        }
        Ok(())
    }
}
