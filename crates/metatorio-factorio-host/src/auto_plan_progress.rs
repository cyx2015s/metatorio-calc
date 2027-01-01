//! GUI 与 MCP 自动规划入口共用的单次运行进度事件。
use crate::{FactorioEditor, events::AutoPlanProgressEvent};
use metatorio_factorio_engine::AutoPlanProgress;
use metatorio_factorio_model::{FactoryId, ProjectId};
use metatorio_runtime::solve::WorkspaceId;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// 命令结束（含错误、超时或取消）即关闭进度推送；
/// 已超时的阻塞工作线程即使继续跑完，也不得重新恢复该进度事件。
pub(crate) struct PlanningProgress {
    host: Arc<FactorioEditor>,
    event: Arc<Mutex<AutoPlanProgressEvent>>,
}

impl PlanningProgress {
    pub(crate) fn start(
        host: Arc<FactorioEditor>,
        workspace: WorkspaceId,
        project: ProjectId,
        target: FactoryId,
    ) -> Self {
        let event = AutoPlanProgressEvent {
            session: workspace,
            project,
            target,
            run_id: NEXT_RUN.fetch_add(1, Ordering::Relaxed),
            running: true,
            progress: AutoPlanProgress::preparing(),
        };
        host.events.planning.publish(&event);
        Self {
            host,
            event: Arc::new(Mutex::new(event)),
        }
    }

    pub(crate) fn observer(&self) -> Box<dyn Fn(AutoPlanProgress) + Send + Sync> {
        let (host, event) = (self.host.clone(), self.event.clone());
        Box::new(move |progress| {
            if let Ok(mut event) = event.lock()
                && event.running
            {
                event.progress = progress;
                host.events.planning.publish(&event);
            }
        })
    }
}

impl Drop for PlanningProgress {
    fn drop(&mut self) {
        if let Ok(mut event) = self.event.lock() {
            event.running = false;
            self.host.events.planning.publish(&event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_factorio_engine::AutoPlanStage;
    use metatorio_factorio_model::FactoryId;

    use crate::events::observe;
    #[test]
    fn closing_a_run_preserves_dimensions_and_blocks_late_worker_events() {
        let host = Arc::new(FactorioEditor::default());
        let (_watching, events) = observe(&host.events.planning);
        let workspace = host.runtime.lock().unwrap().workspace_id();
        let run =
            PlanningProgress::start(host.clone(), workspace, ProjectId(1), FactoryId(2).into());
        let observe = run.observer();
        host.runtime
            .lock()
            .unwrap()
            .replace_workspace(Default::default())
            .unwrap();
        assert_ne!(workspace, host.runtime.lock().unwrap().workspace_id());
        observe(AutoPlanProgress {
            stage: AutoPlanStage::Solving,
            variables: Some(1_000_000),
            constraints: Some(10_000),
        });
        drop(run);
        observe(AutoPlanProgress::preparing());
        let events: Vec<_> = events.try_iter().collect();
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|e| e.session == workspace && e.run_id == events[0].run_id)
        );
        assert!(events[0].running && events[1].running && !events[2].running);
        assert_eq!(events[2].progress.variables, Some(1_000_000));
        assert_eq!(events[2].progress.constraints, Some(10_000));
    }

    #[cfg(feature = "highs")]
    #[tokio::test]
    async fn auto_plan_failure_before_model_construction_closes_progress() {
        let host = Arc::new(FactorioEditor::default());
        let (_watching, events) = observe(&host.events.planning);
        crate::app::execute_command(
            &host,
            &metatorio_factorio_project::message::RuntimeCommand::AutoPlan {
                project: ProjectId(999),
                target: FactoryId(999).into(),
            },
        )
        .await;
        let events: Vec<_> = events.try_iter().collect();
        assert_eq!(events.len(), 2);
        assert!(events[0].running && !events[1].running);
    }
}
