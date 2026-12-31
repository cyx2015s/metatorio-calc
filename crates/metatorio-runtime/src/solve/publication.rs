//! Publication of worker results. Stamps and (only when required) a read
//! frame are taken together. Reports can finish a cold comparison outside
//! the host lock, while writes always finish it in the transaction.
use super::*;
use crate::{
    analysis::{AnalysisScope, AnalysisSnapshot, PlanColumn},
    state::read::ReadSnapshot,
};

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
    fn check(&self, scope: AnalysisScope, runtime: &Runtime, inspections: bool) -> Check {
        let snapshot = self;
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
}

impl<F: CapturedTable> ScopeSnapshot<F> {
    fn same_inputs(&self, view: &ReadSnapshot) -> bool {
        let scope = self.frame().scope();
        // A local edit can be display-only (e.g. reordering prices). Compare
        // just this scope and its effective inputs, never a whole workspace.
        let Some(live) = view.plan_scope(self.project, scope, &self.store, &self.selected) else {
            return false;
        };
        self.matches_header(live) && self.frame().matches_source(live)
    }
    pub fn current(&self, runtime: &Runtime) -> bool {
        match self.check(self.frame().scope(), runtime, false) {
            Check::Known(value) => value,
            Check::Read { view, .. } => self.same_inputs(&view),
        }
    }
}

impl AnalysisSnapshot {
    /// Installed game, resolved settings and scope form one publication.
    pub fn inputs(&self) -> (&ProjectSnapshot, AnalysisScope) {
        match self {
            Self::Factory(f) => (f, f.frame().scope()),
            Self::Universe(u) => (u, u.frame().scope()),
        }
    }

    pub fn current(&self, runtime: &Runtime) -> bool {
        self.report_check(runtime, false)()
    }

    /// Pin the report's read version in the critical section. Inspection
    /// fields may define expensive equality; compare after unlocking.
    pub fn report_check<'a>(
        &'a self,
        runtime: &Runtime,
        inspections: bool,
    ) -> impl FnOnce() -> bool + use<'a> {
        let (source, scope) = self.inputs();
        let check = source.check(scope, runtime, inspections);
        move || match check {
            Check::Known(valid) => valid,
            Check::Read {
                view,
                compare_table,
            } => {
                (!compare_table
                    || match self {
                        Self::Factory(f) => f.same_inputs(&view),
                        Self::Universe(u) => u.same_inputs(&view),
                    })
                    && (!inspections || self.inspections_match(&view))
            }
        }
    }

    /// Run the same installed provider as a publication job without writing.
    pub fn plan(
        &self,
        progress: impl FnMut(AutoPlanProgress),
    ) -> Result<(Vec<PlanColumn>, AutoPlanReport), RuntimeError> {
        planning::run(self, progress)
    }

    /// Explicit proposals are checked before installation. Registered
    /// providers use PreparedAutoPlan so verified rows and reports stay paired.
    pub fn publish(
        &self,
        runtime: &mut Runtime,
        rows: &[impl crate::analysis::PlanEntry],
    ) -> Result<DispatchResult, RuntimeError> {
        if !self.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "该工厂或项目设置在自动规划期间被修改，已放弃本次回写，请重试",
            ));
        }
        let (input, scope) = self.inputs();
        runtime
            .state
            .commit_plan(input.project, scope, rows, &input.store, None)
    }
}

/// The rows, planner diagnostics and exact input version travel as one value.
/// Only a frozen task can construct it. A host can neither switch its owner
/// nor pair a report with the rows of a different calculation.
pub struct PreparedAutoPlan {
    source: AnalysisSnapshot,
    rows: Vec<PlanColumn>,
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
            Some(provider) => planning::run_with(&self, provider, progress),
            None => self.plan(progress),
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
    pub(crate) fn into_result(self) -> (Vec<PlanColumn>, AutoPlanReport) {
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
    ) -> Result<(CommittedAutoPlan, Vec<PlanColumn>), RuntimeError> {
        let Self {
            source,
            rows,
            report,
        } = self;
        let (input, scope) = source.inputs();
        if !source.current(runtime) {
            return Err(RuntimeError::InvalidOperation(
                "规划期间工厂、项目设置或游戏数据已变化，已放弃本次回写，请重试",
            ));
        }
        runtime.cache_accessibility_if_current(input);
        let written = runtime
            .state
            .commit_plan(input.project, scope, &rows, &input.store, None)?;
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
        rows: Option<&'a [crate::analysis::PlanUsage]>,
    ) -> Result<
        impl FnOnce(&mut Runtime) -> Result<DispatchResult, RuntimeError> + use<'a>,
        RuntimeError,
    > {
        let (snapshot, scope) = self.inputs();
        let project = snapshot.project;
        if rows.is_some() {
            match self {
                Self::Factory(f) => f.check_replacement()?,
                Self::Universe(u) => u.check_replacement()?,
            }
        }
        Ok(move |runtime: &mut Runtime| {
            if !self.current(runtime) {
                return Err(RuntimeError::InvalidOperation(
                    "分析后工厂、项目或游戏数据已变化，请重新计算",
                ));
            }
            if let Some(plan) = rows {
                return runtime.state.commit_plan(
                    project,
                    scope,
                    plan,
                    &snapshot.store,
                    Some(edit),
                );
            }
            runtime.dispatch(AppMessage::edit(
                project,
                scope,
                crate::ScopeAction::SetBudgets(edit),
            ))
        })
    }
}
