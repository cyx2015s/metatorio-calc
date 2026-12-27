//! Both editors, the desktop and MCP commit the same scoped calculation.
//! The write is single-shot. Numerical reads can follow newer World versions.
use super::*;
use metatorio_runtime::{CommandEffect, Diagnostic, EditGuard, solve::AutoPlanReport};

pub(super) fn solve_error(
    host: &Arc<dyn Host>,
    project: ProjectId,
    target: AnalysisScope,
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
    let session = workspace.wire_session();
    match target {
        AnalysisScope::Factory(factory) => emit(
            host,
            "solve-error",
            crate::events::FactorySolveError {
                session,
                project,
                factory,
                revision,
                context_generation,
                diagnostic,
            },
        ),
        AnalysisScope::Universe(universe) => emit(
            host,
            "universe-solve-error",
            crate::events::UniverseSolveError {
                session,
                project,
                universe,
                revision,
                context_generation,
                message: diagnostic.message,
            },
        ),
    }
}

/// A plan report describes the columns that were considered at publication.
/// Never decorate an unrelated solve, even if it has identical numeric IDs.
pub(super) async fn recompute(
    host: &Arc<dyn Host>,
    state: &AppState,
    project: ProjectId,
    target: AnalysisScope,
    plan: Option<(SolveOrigin, AutoPlanReport)>,
) -> CommandOutcome {
    let mut origin = SolveOrigin::initial(state, project);
    let solved = match target {
        AnalysisScope::Factory(f) => solve_factory_tracked(host, state, project, f, &mut origin)
            .await
            .map(|(s, r)| (CommandEffect::Solve(s), r)),
        AnalysisScope::Universe(u) => solve_universe_tracked(host, state, project, u, &mut origin)
            .await
            .map(|(s, r)| (CommandEffect::UniverseSolve(s), r)),
    };
    let (mut effect, read) = match solved {
        Ok(s) => s,
        Err(error) => {
            solve_error(host, project, target, origin, error.clone().into());
            return CommandOutcome::failed(error);
        }
    };
    let mut stale = None;
    let report = plan.and_then(|(publication, report)| {
        if publication.covers_plan(read) {
            Some(report)
        } else {
            stale = Some(stale_plan());
            None
        }
    });
    match &mut effect {
        CommandEffect::Solve(result) => {
            if let Some(report) = report {
                attach_auto_plan_report(result, report);
            }
            if let Some(d) = &stale {
                result.report.planning_notices.push(d.message.clone());
            }
            host.publish_solution(read.workspace, Solution::Factory(result));
        }
        CommandEffect::UniverseSolve(result) => {
            if let Some(report) = report {
                metatorio_runtime::solve::attach_universe_plan_report(result, report);
            }
            if let Some(d) = &stale {
                result.report.planning_notices.push(d.message.clone());
            }
            host.publish_solution(read.workspace, Solution::Universe(result));
        }
        _ => unreachable!("only numerical solutions are constructed above"),
    }
    let mut outcome = CommandOutcome::done(effect, read);
    outcome.diagnostics.extend(stale);
    outcome
}

pub(super) async fn plan(
    host: &Arc<dyn Host>,
    state: &AppState,
    project: ProjectId,
    target: AnalysisScope,
    expected: Option<&EditGuard>,
) -> CommandOutcome {
    let Some(initial) = SolveOrigin::initial(state, project) else {
        return CommandOutcome::failed("无法获取自动规划的工作区".to_owned());
    };
    // A background request can be polled for the very first time after
    // another workspace took over. It owns no progress slot in that world.
    if expected.is_some_and(|guard| guard.session != initial.workspace.wire_session()) {
        return CommandOutcome::failed(Diagnostic::new(
            "stale-edit",
            "工作区已更换，请重新发起规划",
        ));
    }
    let mut origin = Some(initial);
    let progress = crate::auto_plan_progress::PlanningProgress::start(
        host.clone(),
        initial.workspace,
        project,
        target,
    );
    let observe = progress.observer();
    let commit: Result<_, Diagnostic> = async {
        ensure_context_for_project_offlock(state, project).await?;
        let plan = state
            .autoplan_jobs
            .plan(
                (project, target),
                || {
                    let runtime = state
                        .runtime
                        .lock()
                        .map_err(|_| "runtime 锁已损坏（poisoned）".to_owned())?;
                    if runtime.workspace_id() != initial.workspace {
                        return Err(Diagnostic::new(
                            "stale-edit",
                            "加载期间工作区已更换，请重新发起规划",
                        ));
                    }
                    origin = Some(SolveOrigin::capture(&runtime, project));
                    if let Some(guard) = expected {
                        runtime.check_edit(
                            guard,
                            &AppMessage::edit(
                                project,
                                target,
                                ScopeAction::Solve(SolveAction::AutoPlan),
                            ),
                        )?;
                    }
                    Ok(runtime.analysis_task(project, target)?)
                },
                move |snapshot| Ok(snapshot.prepare_auto_plan(observe)?),
            )
            .await?;
        let mut runtime = state
            .runtime
            .lock()
            .map_err(|_| "runtime 锁已损坏（poisoned）".to_owned())?;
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
        Err(error) => {
            if matches!(target, AnalysisScope::Factory(_)) {
                solve_error(host, project, target, origin, error.clone());
            }
            return CommandOutcome::failed(error);
        }
    };
    let mut outcome = CommandOutcome::published(host, &written);
    // Save conflicts and sibling errors belong in the receipt, but must
    // neither swallow the requested solve nor replace it with a sibling.
    for command in &written.commands {
        if *command
            == (RuntimeCommand::Recompute {
                project,
                target: scope,
            })
        {
            continue;
        }
        let other = Box::pin(execute_command(host, state, command)).await;
        outcome.errors.extend(other.errors);
        outcome.diagnostics.extend(other.diagnostics);
    }
    outcome.absorb(recompute(host, state, project, scope, Some((publication, report))).await);
    outcome
}
