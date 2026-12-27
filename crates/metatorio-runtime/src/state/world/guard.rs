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

// The documents store UI order. Compare by stable ID only on the cold
// path where an input list actually changed.
pub(in crate::state) fn ordered<T, K: Ord>(entries: &[T], key: impl Fn(&T) -> K) -> Vec<&T> {
    let mut refs: Vec<_> = entries.iter().collect();
    refs.sort_unstable_by_key(|v| key(v));
    refs
}

// Editing a name must not rebuild a possibly large target map. On a
// reorder, equal rows by ID are necessary but the sums can still differ.
pub(super) fn same_targets<F: metatorio_solver::ItemIdent>(
    a: &[crate::FlowTarget<F>],
    b: &[crate::FlowTarget<F>],
) -> bool {
    a == b
        || (a.len() == b.len()
            && ordered(a, |x| x.id) == ordered(b, |x| x.id)
            && crate::solve::inputs::targets(a) == crate::solve::inputs::targets(b))
}

pub(super) fn same_expressions<F: metatorio_solver::ItemIdent>(
    a: &[TargetExpression<F>],
    b: &[TargetExpression<F>],
) -> bool {
    a == b
        || (a.len() == b.len()
            && ordered(a, |x| x.id)
                .iter()
                .zip(ordered(b, |x| x.id))
                .all(|(a, b)| {
                    a.id == b.id
                        && a.constant == b.constant
                        && ordered(&a.terms, |x| x.id) == ordered(&b.terms, |x| x.id)
                        && crate::solve::inputs::expression(a).coefficients
                            == crate::solve::inputs::expression(b).coefficients
                }))
}

// Relative positions, bulk replacements, and operations that read
// several rows still require a guard spanning the entire scope.
fn factory(w: &World, scope: Entity, action: &FactoryAction) -> Option<Entity> {
    use crate::{
        ExternalInputAction as Price, TargetAction as Target, TargetExpressionAction as Expr,
    };
    Some(match action {
        FactoryAction::Mechanic { mechanic, .. }
        | FactoryAction::MechanicList(
            MechanicListAction::SetEnabled { mechanic, .. }
            | MechanicListAction::Clone { mechanic }
            | MechanicListAction::Remove { mechanic },
        ) => lookup(w, scope, *mechanic)?.1,
        FactoryAction::ExternalInput(
            Price::SetPenalty { input, .. }
            | Price::SetFlow { input, .. }
            | Price::Remove { input },
        ) => lookup(w, scope, *input)?.1,
        FactoryAction::Target(
            Target::SetAmount { target, .. }
            | Target::SetFlow { target, .. }
            | Target::Remove { target },
        ) => lookup(w, scope, *target)?.1,
        FactoryAction::TargetExpression(Expr::SetConstant { expression, .. }) => {
            lookup(w, scope, *expression)?.1
        }
        FactoryAction::TargetExpression(
            Expr::SetTermCoefficient {
                expression, term, ..
            }
            | Expr::SetTermFlow {
                expression, term, ..
            }
            | Expr::RemoveTerm { expression, term },
        ) => lookup(w, lookup(w, scope, *expression)?.1, *term)?.1,
        _ => return None,
    })
}

fn universe(w: &World, scope: Entity, action: &UniverseAction) -> Option<Entity> {
    use UniverseAction as U;
    Some(match action {
        U::Mechanic { mechanic, .. }
        | U::SetMechanicLocation { mechanic, .. }
        | U::SetMechanicEnabled { mechanic, .. }
        | U::SetLocalMechanic { mechanic, .. }
        | U::SetTransportItem { mechanic, .. }
        | U::RemoveMechanic { mechanic }
        | U::CloneMechanic { mechanic } => lookup(w, scope, *mechanic)?.1,
        U::SetExternalInputPenalty { input, .. }
        | U::SetExternalInputFlow { input, .. }
        | U::RemoveExternalInput { input } => lookup(w, scope, *input)?.1,
        U::SetTargetAmount { target, .. }
        | U::SetTargetFlow { target, .. }
        | U::RemoveTarget { target } => lookup(w, scope, *target)?.1,
        U::SetTargetExpressionConstant { expression, .. } => lookup(w, scope, *expression)?.1,
        U::SetTargetExpressionTermCoefficient {
            expression, term, ..
        }
        | U::SetTargetExpressionTermFlow {
            expression, term, ..
        }
        | U::RemoveTargetExpressionTerm { expression, term } => {
            lookup(w, lookup(w, scope, *expression)?.1, *term)?.1
        }
        _ => return None,
    })
}

fn deps(w: &World, e: Entity) -> Dependencies {
    w.get::<Dependencies>(e).copied().unwrap_or_default()
}
fn changed(w: &World, e: Entity) -> u64 {
    w.get::<Changed>(e).map_or(0, |v| v.0)
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Frame {
    versions: Dependencies,
    rows: HashMap<MechanicId, u64>,
}

/// A point-in-time view for native readers. Never updated in parallel
/// with live mutations. Edit guards resolve against the World directly.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Generations(HashMap<(ProjectId, AnalysisScope), Frame>);
impl Generations {
    pub fn mechanic(
        &self,
        project: ProjectId,
        scope: AnalysisScope,
        id: MechanicId,
    ) -> Option<u64> {
        let frame = self.0.get(&(project, scope))?;
        Some(
            frame
                .versions
                .inputs
                .max(frame.rows.get(&id).copied().unwrap_or(0)),
        )
    }
    pub fn solve(&self, project: ProjectId, scope: AnalysisScope) -> Option<u64> {
        Some(self.0.get(&(project, scope))?.versions.solve)
    }
    pub fn planning(&self, project: ProjectId, scope: AnalysisScope) -> Option<u64> {
        Some(self.0.get(&(project, scope))?.versions.planning)
    }
}

impl DocumentWorld {
    fn dependencies(&self, project: Entity, scope: Entity) -> Dependencies {
        let base = deps(&self.w, project);
        let local = deps(&self.w, scope);
        let solve = base.solve.max(local.solve);
        Dependencies {
            inputs: base.inputs.max(local.inputs),
            solve,
            planning: solve.max(local.planning).max(base.planning),
        }
    }
    fn scopes(&self, mut visit: impl FnMut(ProjectId, AnalysisScope, Entity, Dependencies)) {
        let w = &self.w;
        for p in nodes::<ProjectId>(w, self.root) {
            let project = *part(w, p);
            for e in nodes::<FactoryId>(w, p) {
                visit(
                    project,
                    AnalysisScope::Factory(*part(w, e)),
                    e,
                    self.dependencies(p, e),
                );
            }
            for e in nodes::<UniverseId>(w, p) {
                visit(
                    project,
                    AnalysisScope::Universe(*part(w, e)),
                    e,
                    self.dependencies(p, e),
                );
            }
        }
    }
    pub(in crate::state) fn snapshot(&self) -> Arc<Generations> {
        self.frames
            .get_or_init(|| {
                let mut view = Generations::default();
                let mut scopes = HashMap::new();
                self.scopes(|p, s, e, versions| {
                    scopes.insert(e, (p, s));
                    view.0.insert(
                        (p, s),
                        Frame {
                            versions,
                            ..Default::default()
                        },
                    );
                });
                for (e, stamp) in self.w.iter::<Changed>() {
                    if let Some(id) = self.w.get::<MechanicId>(e)
                        && let Some(key) = scopes.get(&part::<ChildOf>(&self.w, e).0)
                        && let Some(frame) = view.0.get_mut(key)
                        && stamp.0 > frame.versions.inputs
                    {
                        frame.rows.insert(*id, stamp.0);
                    }
                }
                Arc::new(view)
            })
            .clone()
    }
    pub(in crate::state) fn solve_generations(&self) -> SolveGenerations {
        let mut result = SolveGenerations::default();
        self.scopes(|p, s, _, v| match s {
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
            AppMessage::Factory {
                factory: id,
                action,
                ..
            } => {
                let s = lookup(w, project, *id)?.1;
                (s, factory(w, s, action))
            }
            AppMessage::Universe {
                universe: id,
                action,
                ..
            } => {
                let s = lookup(w, project, *id)?.1;
                (s, universe(w, s, action))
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
        before: &ProjectDocument,
        after: &ProjectDocument,
        store: &metatorio_data::store::PrototypeStore,
        revision: u64,
    ) -> bool {
        let old = before.implicit_quality(store);
        let new = after.implicit_quality(store);
        if old == new {
            return false;
        }
        self.frames.take();
        let project = self.project(after.id).expect("published project");
        if old.shared != new.shared {
            set_default_revision(
                &mut self.w,
                project,
                fields::QualityLimit::KEY,
                revision,
            );
        }
        let mut changed = false;
        let mut observe = |scope| {
            let id = scope_id(&self.w, project, scope).expect("published scope");
            invalidate(&mut self.w, id, revision);
            changed = true;
        };
        for f in &after.factories {
            if old.factories.get(&f.id) != new.factories.get(&f.id) {
                observe(AnalysisScope::Factory(f.id));
            }
        }
        for u in &after.universes {
            if old.universes.get(&u.id) != new.universes.get(&u.id) {
                observe(AnalysisScope::Universe(u.id));
            }
        }
        changed
    }
}

impl RuntimeState {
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
