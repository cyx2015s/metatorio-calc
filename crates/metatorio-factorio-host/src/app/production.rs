//! Both editors, the desktop and MCP commit the same scoped calculation.
//! The write is single-shot. Numerical reads can follow newer World versions.
use super::*;
use metatorio_factorio_engine::AutoPlanReport;
use metatorio_factorio_model::Diagnostic;
use metatorio_factorio_project::message::CleanupAction;
use metatorio_runtime::{EditGuard, solve::FactoryTask};

impl SolveOrigin {
    // Background jobs can first be polled after another workspace took over.
    // Such a request must not acquire even a progress slot in the new world.
    fn begin_write(
        state: &FactorioEditor,
        project: ProjectId,
        expected: Option<&EditGuard>,
    ) -> Result<Self, Diagnostic> {
        let runtime = state.runtime.lock()?;
        let origin = Self::capture(&runtime, project);
        if expected.is_some_and(|guard| guard.session != origin.workspace.wire_session()) {
            return Err(Diagnostic::new(
                "stale-edit",
                "工作区已更换，请重新发起操作",
            ));
        }
        Ok(origin)
    }

    // A write owns the workspace from before loading. Unlike a refreshed
    // read it cannot adopt a same-numbered scope in a replacement workspace.
    async fn edit_task(
        &mut self,
        state: &FactorioEditor,
        project: ProjectId,
        target: FactoryId,
        action: ScopeAction,
        expected: Option<&EditGuard>,
    ) -> Result<FactoryTask, Diagnostic> {
        ensure_context_for_project_offlock(state, project).await?;
        let runtime = state.runtime.lock()?;
        if runtime.workspace_id() != self.workspace {
            return Err(Diagnostic::new(
                "stale-edit",
                "加载期间工作区已更换，请重新发起操作",
            ));
        }
        *self = Self::capture(&runtime, project);
        if let Some(guard) = expected {
            runtime.check_edit(guard, &AppMessage::edit(project, target, action))?;
        }
        Ok(runtime.factory_task(project, target)?)
    }
}

pub(super) fn solve_error(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    target: FactoryId,
    origin: Option<SolveOrigin>,
    diagnostic: Diagnostic,
) {
    let Some(SolveOrigin {
        workspace,
        revision,
        context_generation,
        ..
    }) = origin
    else {
        // No readable version (for example a poisoned lock). Return the
        // error to the requester without attributing it to an editor.
        return;
    };
    host.events.solve_error.publish(&crate::events::SolveError {
        session: workspace,
        project,
        target,
        revision,
        context_generation,
        diagnostic,
    });
}

/// A fresh read after a write can observe another catalog or workspace.
/// Planning survives metadata edits, cleanup witnesses describe one revision.
pub(super) enum Publication {
    Plan(SolveOrigin, AutoPlanReport),
    Cleanup(SolveOrigin, usize),
}

impl Publication {
    pub(super) fn attach(
        self,
        key: (ProjectId, FactoryId),
        read: SolveOrigin,
        solution: &mut ScopedSolution,
    ) -> Option<Diagnostic> {
        match self {
            Self::Plan(origin, report) => {
                if origin.covers_plan(read) && solution.scope_key() == key {
                    solution.attach_plan(report);
                } else {
                    let notice = stale_plan();
                    solution.push_notice(notice.message.clone());
                    return Some(notice);
                }
            }
            Self::Cleanup(origin, count) => {
                if origin.workspace == read.workspace
                    && origin.revision == read.revision
                    && origin.revision == solution.revision
                    && origin.context_generation.is_some()
                    && origin.context_generation == read.context_generation
                    && origin.context_generation == solution.report.context_generation
                    && solution.scope_key() == key
                {
                    solution.record_witnesses(count);
                }
            }
        }
        None
    }
}

pub(super) async fn recompute(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    target: FactoryId,
    publication: Option<Publication>,
) -> CommandOutcome {
    let mut origin = SolveOrigin::initial(host, project);
    let (mut solution, read) = match solve_tracked(host, project, target, &mut origin).await {
        Ok(s) => s,
        Err(error) => {
            solve_error(host, project, target, origin, error.clone().into());
            return CommandOutcome::failed(error);
        }
    };
    let stale =
        publication.and_then(|origin| origin.attach((project, target), read, &mut solution));
    let event = crate::events::SolutionEvent {
        session: read.workspace,
        result: solution,
    };
    host.events.solution.publish(&event);
    let mut outcome = CommandOutcome::done(event.result, read);
    outcome.diagnostics.extend(stale);
    outcome
}

pub(super) async fn plan(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    target: FactoryId,
    expected: Option<&EditGuard>,
    cancellation: Option<&CancellationToken>,
) -> CommandOutcome {
    let mut origin = match SolveOrigin::begin_write(host, project, expected) {
        Ok(origin) => origin,
        Err(error) => return CommandOutcome::failed(error),
    };
    let progress = crate::auto_plan_progress::PlanningProgress::start(
        host.clone(),
        origin.workspace,
        project,
        target,
    );
    let observe = progress.observer();
    let prepare = async {
        let task = origin
            .edit_task(
                host,
                project,
                target,
                ScopeAction::Solve(SolveAction::AutoPlan),
                expected,
            )
            .await?;
        host.autoplan_jobs
            .prepare_write((project, target), task, move |snapshot| {
                snapshot.prepare_auto_plan(observe)
            })
            .await
    };
    let cancelled = || Diagnostic::new("cancelled", "已取消自动规划，未写入方案");
    let commit: Result<_, Diagnostic> = async {
        // Dropping preparation withdraws a queued waiter or signals only its
        // running worker. SolveJobs keeps the key until that worker exits.
        let plan = match cancellation {
            None => prepare.await?,
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => return Err(cancelled()),
                result = prepare => result?,
            },
        };
        let mut runtime = host.runtime.lock()?;
        // This is the commit decision. From here on, even a late cancellation
        // must let persistence and verification run for the accepted edit.
        if cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Err(cancelled());
        }
        Ok(plan.publish(&mut runtime)?)
    }
    .await;
    let (publication, project, scope, written, report) = match commit {
        Ok(committed) => {
            let (input, scope) = committed.inputs();
            let publication = SolveOrigin::written(input, committed.written.revision);
            (
                publication,
                input.project,
                scope,
                committed.written,
                committed.report,
            )
        } // Release the frozen input before doing any I/O or solving again.
        Err(error)
            if cancellation.is_some_and(CancellationToken::is_cancelled)
                && error.code == "cancelled" =>
        {
            return CommandOutcome::failed(error);
        }
        Err(error) => {
            solve_error(host, project, target, Some(origin), error.clone());
            return CommandOutcome::failed(error);
        }
    };
    after_write(
        host,
        project,
        scope,
        written,
        Some(Publication::Plan(publication, report)),
    )
    .await
}

pub(super) async fn cleanup(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    target: FactoryId,
    action: CleanupAction,
    expected: Option<&EditGuard>,
) -> CommandOutcome {
    let mut origin = match SolveOrigin::begin_write(host, project, expected) {
        Ok(origin) => origin,
        Err(error) => return CommandOutcome::failed(error),
    };
    let commit: Result<_, Diagnostic> = async {
        let task = origin
            .edit_task(
                host,
                project,
                target,
                ScopeAction::Cleanup(action),
                expected,
            )
            .await?;
        let plan = host
            .solve_jobs
            .prepare_write((project, target), task, move |view| {
                view.prepare_cleanup(action)
            })
            .await?;
        let mut runtime = host.runtime.lock()?;
        Ok(plan.apply(&mut runtime)?)
    }
    .await;
    let (written, witnesses) = match commit {
        Ok(committed) => committed,
        Err(error) => {
            solve_error(host, project, target, Some(origin), error.clone());
            return CommandOutcome::failed(error);
        }
    };
    origin.revision = written.revision;
    let publication = witnesses.map(|count| Publication::Cleanup(origin, count));
    after_write(host, project, target, written, publication).await
}

async fn after_write(
    host: &Arc<FactorioEditor>,
    project: ProjectId,
    scope: FactoryId,
    written: DispatchResult,
    publication: Option<Publication>,
) -> CommandOutcome {
    let mut outcome = CommandOutcome::published(host, &written).await;
    let mut requested = publication.is_some();
    // Save conflicts and sibling errors belong in the receipt, but must
    // neither swallow the requested solve nor replace it with a sibling.
    for command in &written.commands {
        if *command
            == (RuntimeCommand::Recompute {
                project,
                target: scope,
            })
        {
            requested = true;
            continue;
        }
        let other = Box::pin(execute_command(host, command)).await;
        outcome.changed |= other.changed;
        outcome.errors.extend(other.errors);
        outcome.diagnostics.extend(other.diagnostics);
    }
    if requested {
        outcome.absorb(recompute(host, project, scope, publication).await);
    }
    outcome
}

impl FactorioEditor {
    /// Commit a draft against the workspace and catalogue that prepared it.
    /// The guard returned under the same lock identifies exactly this project.
    pub fn publish_for_planning(
        &self,
        draft: metatorio_runtime::solve::PreparedProject,
    ) -> Result<(metatorio_factorio_project::DispatchResult, EditGuard), String> {
        let (receipt, guard) = {
            let mut runtime = self.runtime.lock()?;
            metatorio_factorio_engine::planning::check_available(runtime.games())?;
            let receipt = draft.publish(&mut runtime).map_err(|e| e.to_string())?;
            let guard = runtime
                .edit_guard(receipt.created.projects[0])
                .map_err(|e| e.to_string())?;
            (receipt, guard)
        };
        self.changed(Some(receipt.revision));
        Ok((receipt, guard))
    }
    pub async fn plan(self: &Arc<Self>, target: FactoryId, guard: &EditGuard) -> CommandOutcome {
        plan(self, guard.project, target, Some(guard), None).await
    }
}
