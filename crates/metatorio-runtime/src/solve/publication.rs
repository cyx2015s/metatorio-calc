//! Publication of worker results. Stamps and (only when required) a read
//! frame are taken together. Reports can finish a cold comparison outside
//! the host lock, while writes always finish it in the transaction.
use super::*;
use crate::{
    analysis::{AnalysisScope, AnalysisSnapshot},
    state::read::ReadSnapshot,
};

#[derive(Clone, Copy)]
pub(super) enum PlanSource<'a> {
    Factory(&'a SolveSnapshot),
    Universe(&'a UniverseSnapshot),
}

enum Check {
    Known(bool),
    Read {
        view: ReadSnapshot,
        compare_table: bool,
    },
}

impl<'a> PlanSource<'a> {
    fn inputs(self) -> (&'a ProjectSnapshot, AnalysisScope) {
        match self {
            Self::Factory(f) => (f, AnalysisScope::Factory(f.factory)),
            Self::Universe(u) => (u, AnalysisScope::Universe(u.universe_doc.id)),
        }
    }

    fn check(self, runtime: &Runtime, sealed: Option<InputVersion>, inspections: bool) -> Check {
        if sealed == Some(runtime.input_version()) {
            return Check::Known(true);
        }
        let (snapshot, scope) = self.inputs();
        let state = &runtime.state;
        let Some(live) = state.read_scope(snapshot.project, scope) else {
            return Check::Known(false);
        };
        let Some((_, installed, generation)) = state
            .project_context(snapshot.project)
            .ok()
            .and_then(|binding| runtime.installed(binding).ok())
        else {
            return Check::Known(false);
        };
        // Byte equality misses an input restored during the solve (ABA).
        if snapshot.target != Some(scope)
            || snapshot.session != runtime.workspace_id()
            || snapshot.revision > state.revision
            || live.planning_version() > snapshot.revision
            || generation != snapshot.context_generation
            || !Arc::ptr_eq(&installed.store, &snapshot.store)
        {
            return Check::Known(false);
        }
        // An extracted DTO can be edited without publishing a revision.
        let compare_table = sealed.is_none() || !live.unchanged_for_plan(snapshot.revision);
        if compare_table || inspections {
            Check::Read {
                view: state.read_snapshot(),
                compare_table,
            }
        } else {
            Check::Known(true)
        }
    }

    fn same_inputs(self, view: &ReadSnapshot) -> bool {
        let (snapshot, scope) = self.inputs();
        // A local edit can be display-only (e.g. reordering prices). Compare
        // just this scope and its effective inputs, never a whole workspace.
        let Some(live) =
            view.plan_scope(snapshot.project, scope, &snapshot.store, &snapshot.selected)
        else {
            return false;
        };
        match self {
            Self::Factory(f) => live.matches_factory(&f.factory_doc),
            Self::Universe(u) => live.matches_universe(&u.universe_doc),
        }
    }

    pub(super) fn current(self, runtime: &Runtime, sealed: Option<InputVersion>) -> bool {
        match self.check(runtime, sealed, false) {
            Check::Known(valid) => valid,
            Check::Read { view, .. } => self.same_inputs(&view),
        }
    }
}

impl AnalysisSnapshot {
    fn source(&self) -> PlanSource<'_> {
        match self {
            Self::Factory(f) => PlanSource::Factory(f),
            Self::Universe(u) => PlanSource::Universe(u),
        }
    }

    pub(crate) fn current_at(&self, runtime: &Runtime, sealed: Option<InputVersion>) -> bool {
        self.source().current(runtime, sealed)
    }

    pub(crate) fn check_at<'a>(
        &'a self,
        runtime: &Runtime,
        sealed: Option<InputVersion>,
        inspections: bool,
    ) -> impl FnOnce() -> bool + use<'a> {
        let source = self.source();
        let check = source.check(runtime, sealed, inspections);
        move || match check {
            Check::Known(valid) => valid,
            Check::Read {
                view,
                compare_table,
            } => {
                (!compare_table || source.same_inputs(&view))
                    && (!inspections || self.inspections_match(&view))
            }
        }
    }
}

impl FixedSnapshot<AnalysisSnapshot> {
    pub(crate) fn prepare_frontier<'a>(
        &'a self,
        edit: crate::BudgetEdit,
        rows: Option<&[crate::analysis::PlanUsage]>,
    ) -> Result<
        impl FnOnce(&mut Runtime) -> Result<DispatchResult, RuntimeError> + use<'a>,
        RuntimeError,
    > {
        use crate::{analysis::PlanColumn, state::ProductionPlan};
        let (snapshot, scope) = self.source().inputs();
        let project = snapshot.project;
        let mismatch = || RuntimeError::InvalidOperation("前沿折点包含其他类型工厂的候选");
        let plan = match (scope, rows) {
            (_, None) => None,
            (AnalysisScope::Factory(id), Some(rows)) => Some(ProductionPlan::Factory(
                id,
                rows.iter()
                    .map(|row| match &row.column {
                        PlanColumn::Factory(m) => Ok(m.clone()),
                        _ => Err(mismatch()),
                    })
                    .collect::<Result<_, _>>()?,
            )),
            (AnalysisScope::Universe(id), Some(rows)) => Some(ProductionPlan::Universe(
                id,
                rows.iter()
                    .map(|row| match &row.column {
                        PlanColumn::Universe(m) => Ok(m.clone()),
                        _ => Err(mismatch()),
                    })
                    .collect::<Result<_, _>>()?,
            )),
        };
        Ok(move |runtime: &mut Runtime| {
            if !self.current(runtime) {
                return Err(RuntimeError::InvalidOperation(
                    "分析后工厂、项目或游戏数据已变化，请重新计算",
                ));
            }
            if let Some(plan) = plan {
                return runtime
                    .state
                    .commit_plan(project, plan, &snapshot.store, Some(edit));
            }
            runtime.dispatch(match scope {
                AnalysisScope::Factory(factory) => AppMessage::Factory {
                    project,
                    factory,
                    action: crate::FactoryAction::SetBudgets(edit),
                },
                AnalysisScope::Universe(universe) => AppMessage::Universe {
                    project,
                    universe,
                    action: crate::UniverseAction::SetBudgets(edit),
                },
            })
        })
    }
}
