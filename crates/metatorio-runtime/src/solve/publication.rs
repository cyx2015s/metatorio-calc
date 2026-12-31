//! Publication of worker results. Stamps and (only when required) a read
//! frame are taken together. Reports can finish a cold comparison outside
//! the host lock, while writes always finish it in the transaction.
use super::*;
use crate::{
    analysis::{AnalysisScope, AnalysisSnapshot},
    state::read::ReadSnapshot,
};

#[derive(Clone, Copy)]
pub enum PlanSource<'a> {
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

impl ProjectSnapshot {
    /// Publishing across unrelated edits requires the same effective installation.
    /// Activating providers can give multiple catalogs one generation, so include
    /// the resolved ID. Followers also observe a default switch away and back.
    pub(super) fn same_installation(&self, runtime: &Runtime) -> bool {
        self.session == runtime.workspace_id()
            && runtime
                .state
                .project_context(self.project)
                .ok()
                .and_then(|binding| runtime.installed(binding).ok())
                .is_some_and(|(id, _, generation)| {
                    id == self.resolved_context_id && generation == self.context_generation
                })
    }
}

impl<'a> PlanSource<'a> {
    pub fn inputs(self) -> (&'a ProjectSnapshot, AnalysisScope) {
        match self {
            Self::Factory(f) => (f, AnalysisScope::Factory(f.frame().id)),
            Self::Universe(u) => (u, AnalysisScope::Universe(u.frame().id)),
        }
    }

    fn check(self, runtime: &Runtime, inspections: bool) -> Check {
        let (snapshot, scope) = self.inputs();
        if snapshot.target != Some(scope) {
            return Check::Known(false);
        }
        if snapshot.version() == runtime.input_version() {
            return Check::Known(true);
        }
        let state = &runtime.state;
        let Some(live) = state.read_scope(snapshot.project, scope) else {
            return Check::Known(false);
        };
        // Byte equality misses an input restored during the solve (ABA).
        if !snapshot.same_installation(runtime)
            || snapshot.revision > state.revision()
            || live.planning_version() > snapshot.revision
        {
            return Check::Known(false);
        }
        // Only display edits to the same scope may need a comparison.
        let compare_table = !live.unchanged_for_plan(snapshot.revision);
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
            Self::Factory(f) => f.matches_header(live) && live.matches_factory(f.frame()),
            Self::Universe(u) => u.matches_header(live) && live.matches_universe(u.frame()),
        }
    }

    fn current(self, runtime: &Runtime) -> bool {
        match self.check(runtime, false) {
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

    /// Resolved settings, installed game and target share one publication.
    pub fn inputs(&self) -> (&ProjectSnapshot, AnalysisScope) {
        self.source().inputs()
    }

    pub fn current(&self, runtime: &Runtime) -> bool {
        self.source().current(runtime)
    }

    /// Pin the report's read version in the critical section. Inspection
    /// fields may define expensive equality; compare after unlocking.
    pub fn report_check<'a>(
        &'a self,
        runtime: &Runtime,
        inspections: bool,
    ) -> impl FnOnce() -> bool + use<'a> {
        let source = self.source();
        let check = source.check(runtime, inspections);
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

impl SolveSnapshot {
    pub fn current(&self, runtime: &Runtime) -> bool {
        PlanSource::Factory(self).current(runtime)
    }

    /// Apply an explicit replacement to this exact factory. Prefer
    /// PreparedAutoPlan::publish for plans made by a registered provider.
    pub fn publish(
        &self,
        runtime: &mut Runtime,
        rows: Vec<LocalActivity>,
    ) -> Result<DispatchResult, RuntimeError> {
        if !self.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "该工厂或项目设置在自动规划期间被修改，已放弃本次回写，请重试",
            ));
        }
        runtime.state.commit_plan(
            self.project,
            &crate::state::ProductionPlan::Factory(self.frame().id, rows),
            &self.store,
            None,
        )
    }
}

impl UniverseSnapshot {
    pub fn current(&self, runtime: &Runtime) -> bool {
        PlanSource::Universe(self).current(runtime)
    }

    pub fn publish(
        &self,
        runtime: &mut Runtime,
        rows: Vec<metatorio_core::LocatedMechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        if !self.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "该宇宙工厂或项目设置在规划期间被修改，已放弃回写，请重试",
            ));
        }
        runtime.state.commit_plan(
            self.project,
            &crate::state::ProductionPlan::Universe(self.frame().id, rows),
            &self.store,
            None,
        )
    }
}

/// The rows, planner diagnostics and exact input version travel as one value.
/// Only a frozen task can construct it. A host can neither switch its owner
/// nor pair a report with the rows of a different calculation.
pub struct PreparedAutoPlan {
    source: AnalysisSnapshot,
    rows: crate::state::ProductionPlan,
    report: AutoPlanReport,
}

/// Keep the original snapshot alive until the caller has released the write
/// lock. The host uses its identity to check the subsequent numerical solve.
pub struct CommittedAutoPlan {
    source: AnalysisSnapshot,
    pub written: DispatchResult,
    pub report: AutoPlanReport,
}

impl AnalysisSnapshot {
    /// Compute outside the runtime lock. Planning and the post-write solve
    /// use the same physical enumerators as the synchronous entry points.
    pub fn prepare_auto_plan(
        self,
        progress: impl FnMut(AutoPlanProgress),
    ) -> Result<PreparedAutoPlan, RuntimeError> {
        self.prepare_with(None, progress)
    }

    /// A game command already has a selected implementation. A workspace
    /// task resolves its default from the frozen installation instead.
    pub(crate) fn prepare_with(
        self,
        planner: Option<&dyn planning::Planner>,
        progress: impl FnMut(AutoPlanProgress),
    ) -> Result<PreparedAutoPlan, RuntimeError> {
        let (rows, report) = match planner {
            Some(provider) => planning::run_with(self.source(), provider, progress),
            None => planning::run(self.source(), progress),
        }?;
        Ok(PreparedAutoPlan {
            source: self,
            rows,
            report,
        })
    }
}

impl PreparedAutoPlan {
    /// A read-only caller can consume the verified rows without publishing.
    pub(crate) fn into_result(self) -> (crate::state::ProductionPlan, AutoPlanReport) {
        (self.rows, self.report)
    }

    /// Single use. Verify before warming caches or opening the World edit.
    pub fn publish(self, runtime: &mut Runtime) -> Result<CommittedAutoPlan, RuntimeError> {
        self.publish_with_rows(runtime).map(|(applied, _)| applied)
    }

    /// Private drafts also need to show the exact selected rows. World
    /// borrows them for matching and installation, so no second copy of
    /// module and beacon configurations is needed to produce the answer.
    pub(crate) fn publish_with_rows(
        self,
        runtime: &mut Runtime,
    ) -> Result<(CommittedAutoPlan, crate::state::ProductionPlan), RuntimeError> {
        let Self {
            source,
            rows,
            report,
        } = self;
        let (input, _) = source.inputs();
        if !source.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "规划期间工厂、项目设置或游戏数据已变化，已放弃本次回写，请重试",
            ));
        }
        runtime.cache_accessibility_if_current(input);
        let written = runtime
            .state
            .commit_plan(input.project, &rows, &input.store, None)?;
        Ok((
            CommittedAutoPlan {
                source,
                written,
                report,
            },
            rows,
        ))
    }
}

impl CommittedAutoPlan {
    pub fn inputs(&self) -> (&ProjectSnapshot, AnalysisScope) {
        self.source.inputs()
    }
}

impl AnalysisSnapshot {
    pub(crate) fn prepare_frontier<'a>(
        &'a self,
        edit: crate::BudgetEdit,
        rows: Option<&[crate::analysis::PlanUsage]>,
    ) -> Result<
        impl FnOnce(&mut Runtime) -> Result<DispatchResult, RuntimeError> + use<'a>,
        RuntimeError,
    > {
        use crate::{analysis::PlanColumn, state::ProductionPlan};
        let (snapshot, scope) = self.inputs();
        let project = snapshot.project;
        if rows.is_some() {
            self.source().check_replacement()?;
        }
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
                    .commit_plan(project, &plan, &snapshot.store, Some(edit));
            }
            runtime.dispatch(AppMessage::edit(
                project,
                scope,
                crate::ScopeAction::SetBudgets(edit),
            ))
        })
    }
}
