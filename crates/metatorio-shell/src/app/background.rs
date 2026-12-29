//! MCP creates a draft synchronously and polls the subsequent numerical run.
//! Publication, persistence and verification are independent outcomes. A file
//! conflict cannot turn a valid committed solution into a missing solution.
use super::{AnalysisScope, AppState, CommandOutcome, Host, ProjectId, STALE_PLAN, production};
use crate::solve_jobs::SolveKey;
use metatorio_runtime::{Diagnostic, EditGuard, ScopedSolution};
use std::sync::{Arc, Weak};

#[derive(Debug)]
pub(crate) enum AutoPlanState {
    Running(Weak<()>),
    Done(Box<ScopedSolution>),
    Failed(Diagnostic),
}

#[derive(Debug)]
pub(crate) struct PlanPoll {
    pub session: String,
    pub state: AutoPlanState,
    pub changed: bool,
    pub diagnostics: Vec<Diagnostic>,
}

impl PlanPoll {
    fn finished(session: String, key: SolveKey, outcome: CommandOutcome) -> Self {
        let CommandOutcome {
            changed,
            effect,
            mut diagnostics,
            ..
        } = outcome;
        let state = if let Some(stale) = diagnostics.iter().position(|d| d.code == STALE_PLAN) {
            // The result was broadcast for its own numerical inputs. It
            // cannot describe the old plan the requester is polling.
            AutoPlanState::Failed(diagnostics.remove(stale))
        } else if let Some((result, source)) = effect
            && source.workspace.wire_session() == session
            && result.scope_key() == key
        {
            AutoPlanState::Done(Box::new(result))
        } else {
            // Verification runs after persistence, so keep its rejection as
            // the primary diagnostic. Retain earlier failures alongside it.
            AutoPlanState::Failed(
                diagnostics
                    .pop()
                    .unwrap_or_else(|| "自动规划没有产出求解结果".into()),
            )
        };
        Self {
            session,
            state,
            changed,
            diagnostics,
        }
    }
}

impl AppState {
    pub(crate) fn auto_plan_status(
        &self,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Option<Arc<PlanPoll>> {
        let plans = self.auto_plans.lock().ok()?;
        let poll = plans.get(&(project, target))?;
        // Never clone the potentially large numerical output under the mutex.
        // Completion replaces the slot before releasing the live ticket.
        if let AutoPlanState::Running(ticket) = &poll.state
            && ticket.strong_count() == 0
        {
            return Some(Arc::new(PlanPoll {
                session: poll.session.clone(),
                state: AutoPlanState::Failed(Diagnostic::new("cancelled", "自动规划任务已中止")),
                changed: false,
                diagnostics: vec![],
            }));
        }
        Some(Arc::clone(poll))
    }
}

pub(crate) fn spawn_auto_plan(host: Arc<dyn Host>, target: AnalysisScope, guard: EditGuard) {
    tokio::spawn(queued_auto_plan(host, target, guard));
}

// Reserve the slot before spawning. Never let a delayed caller from a retired
// workspace displace a newer job or publish events under its identity.
pub(super) fn queued_auto_plan(
    host: Arc<dyn Host>,
    target: AnalysisScope,
    guard: EditGuard,
) -> impl Future<Output = ()> + Send + 'static {
    let project = guard.project;
    let key = (project, target);
    let ticket = Arc::new(());
    let slot = Arc::new(PlanPoll {
        session: guard.session.clone(),
        state: AutoPlanState::Running(Arc::downgrade(&ticket)),
        changed: false,
        diagnostics: vec![],
    });
    let reserved = (|| {
        let r = host.state().runtime.lock().ok()?;
        if r.workspace_id().wire_session() != guard.session {
            return None;
        }
        Some(
            host.state()
                .auto_plans
                .lock()
                .ok()?
                .insert(key, slot.clone()),
        )
    })();
    let active = reserved.is_some();
    drop(reserved); // release any retired result after unlocking
    async move {
        if !active {
            return;
        }
        let outcome = production::plan(&host, host.state(), project, target, Some(&guard)).await;
        let next = Arc::new(PlanPoll::finished(guard.session, key, outcome));
        if let Ok(mut plans) = host.state().auto_plans.lock()
            && let Some(current) = plans.get_mut(&key)
            && Arc::ptr_eq(current, &slot)
        {
            *current = next;
        }
        drop(ticket);
    }
}
