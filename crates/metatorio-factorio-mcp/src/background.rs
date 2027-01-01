//! MCP creates a draft synchronously and polls the subsequent numerical run.
//! Publication, persistence and verification are independent outcomes. A file
//! conflict cannot turn a valid committed solution into a missing solution.
use super::{CommandOutcome, FactorioEditor, FactoryId, ProjectId, STALE_PLAN};
use metatorio_factorio_host::solve_jobs::SolveKey;
use metatorio_factorio_project::Diagnostic;
use metatorio_runtime::{EditGuard, ScopedSolution};
use std::sync::Arc;
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::watch;

/// Only the worker for this attempt can publish into this slot. Replacing
/// the receiver disconnects the old worker, even for a reused scope key.
type PlanSlot = watch::Receiver<Arc<PlanPoll>>;

#[derive(Default)]
pub(super) struct Plans(Mutex<HashMap<SolveKey, PlanSlot>>);

#[derive(Debug)]
pub(crate) enum AutoPlanState {
    Running,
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

impl Plans {
    pub(super) fn status(&self, project: ProjectId, target: FactoryId) -> Option<Arc<PlanPoll>> {
        let plans = self.0.lock().ok()?;
        let slot = plans.get(&(project, target))?;
        // After sender closure the last published value is final. Inspect
        // closure first so a concurrent completion cannot look cancelled.
        let closed = slot.has_changed().is_err();
        let poll = Arc::clone(&slot.borrow());
        if closed && matches!(poll.state, AutoPlanState::Running) {
            return Some(Arc::new(PlanPoll {
                session: poll.session.clone(),
                state: AutoPlanState::Failed(Diagnostic::new("cancelled", "自动规划任务已中止")),
                changed: false,
                diagnostics: vec![],
            }));
        }
        Some(poll)
    }
    pub(super) fn start(&self, host: Arc<FactorioEditor>, target: FactoryId, guard: EditGuard) {
        tokio::spawn(self.queue(host, target, guard));
    }

    // Reserve the slot before spawning. Never let a delayed caller from a retired
    // workspace displace a newer job or publish events under its identity.
    fn queue(
        &self,
        host: Arc<FactorioEditor>,
        target: FactoryId,
        guard: EditGuard,
    ) -> impl Future<Output = ()> + Send + 'static {
        let project = guard.project;
        let key = (project, target);
        let (publish, slot) = watch::channel(Arc::new(PlanPoll {
            session: guard.session.clone(),
            state: AutoPlanState::Running,
            changed: false,
            diagnostics: vec![],
        }));
        let reserved = host
            .read(|r| {
                if r.workspace_id().wire_session() != guard.session {
                    return None;
                }
                Some(self.0.lock().ok()?.insert(key, slot))
            })
            .ok()
            .flatten();
        let active = reserved.is_some();
        drop(reserved); // release any retired result after unlocking
        async move {
            if !active {
                return;
            }
            let outcome = host.plan(target, &guard).await;
            let _ = publish.send(Arc::new(PlanPoll::finished(guard.session, key, outcome)));
        }
    }
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use crate::{
        AppMessage, DEMO_DUMP, DualVar, IdWithQuality, PrototypeStore, ScopeAction, SettingAction,
        fields,
    };
    use metatorio_factorio_project::{AppDocument, ApplicationAction};
    use metatorio_runtime::Runtime;
    use metatorio_workspace::Signal;
    fn observe<T: Clone + Send + 'static>(
        source: &Signal<T>,
    ) -> (
        metatorio_workspace::Subscription,
        std::sync::mpsc::Receiver<T>,
    ) {
        let (sink, received) = std::sync::mpsc::channel();
        (
            source.listen(move |event| {
                let _ = sink.send(event.clone());
            }),
            received,
        )
    }

    #[tokio::test]
    async fn a_delayed_failure_or_cancel_cannot_end_a_replacement_poll() {
        let mut runtime = Runtime::from_document(AppDocument::from_projects(
            serde_json::from_value(serde_json::json!([{
                "id":1, "context_id":"game", "scopes":[{"id":2},{"discover_sites":true,"id":3}]
            }]))
            .unwrap(),
        ))
        .unwrap();
        runtime
            .install_context(
                "game".into(),
                PrototypeStore::load(&serde_json::json!({})).unwrap(),
            )
            .unwrap();
        let host = Arc::new(crate::editor().with_workspace(runtime).unwrap());
        let (_errors, errors) = observe(&host.events.solve_error);
        let (_progress, progress) = observe(&host.events.planning);
        let (p, f) = (ProjectId(1), FactoryId(2));
        let plans = Plans::default();
        let queue = || {
            let guard = host.read(|r| r.edit_guard(p).unwrap()).unwrap();
            plans.queue(host.clone(), f.into(), guard)
        };
        let old = queue();
        {
            let mut runtime = host.test_runtime().lock().unwrap();
            let replacement = runtime.state().clone();
            runtime.replace_workspace(replacement).unwrap();
        }
        let abandoned = queue();
        let current = queue();
        let universe = FactoryId(3);
        let guard = host.read(|r| r.edit_guard(p).unwrap()).unwrap();
        let other = plans.queue(host.clone(), universe, guard);
        // Drive the old, now stale request to completion after the new one
        // reserved its slot. No scheduling or timer assumptions.
        drop(abandoned);
        old.await;
        assert!(
            errors.try_recv().is_err() && progress.try_recv().is_err(),
            "a delayed job attributed progress or failure to the replacement"
        );
        assert!(matches!(
            &plans.status(p, f.into()).unwrap().state,
            AutoPlanState::Running
        ));
        drop(current);
        assert!(
            matches!(&plans.status(p, f.into()).unwrap().state, AutoPlanState::Failed(error) if error.code == "cancelled")
        );
        assert!(matches!(
            &plans.status(p, universe).unwrap().state,
            AutoPlanState::Running
        ));
        drop(other);
        assert!(
            matches!(&plans.status(p, universe).unwrap().state, AutoPlanState::Failed(error) if error.code == "cancelled")
        );
    }

    #[tokio::test]
    async fn autoplan_failure_emits_structured_flow_diagnostic() {
        let plans = Plans::default();
        let concrete = Arc::new(crate::editor());
        let (_watch, failures) = observe(&concrete.events.solve_error);
        let (project, factory) = {
            let mut runtime = concrete.test_runtime().lock().unwrap();
            runtime
                .install_context(
                    "test".into(),
                    PrototypeStore::load(&serde_json::from_str(DEMO_DUMP).unwrap()).unwrap(),
                )
                .unwrap();
            runtime.set_active_context(Some("test".into()));
            runtime
                .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                    name: "p".into(),
                }))
                .unwrap();
            let owner = runtime.state().project_rows().next().unwrap();
            let project = owner.id();
            let (factory, _) = owner.factories().next().unwrap();
            runtime
                .dispatch(AppMessage::Settings {
                    project,
                    target: None,
                    action: SettingAction::replace::<fields::AllAccessible>(true),
                })
                .unwrap();
            runtime
                .dispatch(AppMessage::edit(
                    project,
                    factory,
                    ScopeAction::Target(metatorio_factorio_project::TargetAction::add(
                        DualVar::item(IdWithQuality::new("iron-gear-wheel", "normal")),
                        1.0,
                    )),
                ))
                .unwrap();
            (project, factory)
        };
        let host = concrete.clone();
        let guard = host.read(|r| r.edit_guard(project).unwrap()).unwrap();
        plans.start(host, factory.into(), guard);
        let diagnostic = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let poll = plans.status(project, factory.into()).unwrap();
                if let AutoPlanState::Failed(diagnostic) = &poll.state {
                    break diagnostic.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(diagnostic.code, "auto-plan-not-solved");
        assert!(
            diagnostic
                .no_provider
                .contains(&DualVar::item(IdWithQuality::new("iron-plate", "normal")).into())
        );
        let failure = failures.try_recv().unwrap();
        let runtime = concrete.test_runtime().lock().unwrap();
        assert_eq!(failure.session, runtime.workspace_id());
        assert_eq!(
            failure.context_generation,
            runtime.context_generation(project)
        );
        assert_eq!(failure.target, factory);
        assert_eq!(failure.diagnostic, diagnostic);
        assert!(!diagnostic.message.contains("Item("));
    }
}
