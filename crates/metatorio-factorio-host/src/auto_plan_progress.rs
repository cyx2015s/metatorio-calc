//! GUI 与 MCP 自动规划入口共用的单次运行进度事件。
use crate::{FactorioHost, events::AutoPlanProgressEvent, host::WorkspaceId};
use metatorio_runtime::{ProjectId, analysis::AnalysisScope, solve::AutoPlanProgress};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// 命令结束（含错误、超时或取消）即关闭进度推送；
/// 已超时的阻塞工作线程即使继续跑完，也不得重新恢复该进度事件。
pub(crate) struct PlanningProgress {
    host: Arc<dyn FactorioHost>,
    event: Arc<Mutex<AutoPlanProgressEvent>>,
}

fn send(host: &dyn FactorioHost, event: &AutoPlanProgressEvent) {
    host.emit(
        "auto-plan-progress",
        serde_json::to_value(event).expect("progress event serialization"),
    );
}

impl PlanningProgress {
    pub(crate) fn start(
        host: Arc<dyn FactorioHost>,
        workspace: WorkspaceId,
        project: ProjectId,
        target: AnalysisScope,
    ) -> Self {
        let event = AutoPlanProgressEvent {
            session: workspace.wire_session(),
            project,
            target,
            run_id: NEXT_RUN.fetch_add(1, Ordering::Relaxed),
            running: true,
            progress: AutoPlanProgress::preparing(),
        };
        send(host.as_ref(), &event);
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
                send(host.as_ref(), &event);
            }
        })
    }
}

impl Drop for PlanningProgress {
    fn drop(&mut self) {
        if let Ok(mut event) = self.event.lock() {
            event.running = false;
            send(self.host.as_ref(), &event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FactorioEditor;
    use metatorio_runtime::{FactoryId, solve::AutoPlanStage};
    use std::path::PathBuf;

    #[derive(Default)]
    struct EventHost {
        state: FactorioEditor,
        events: Mutex<Vec<serde_json::Value>>,
    }
    impl FactorioHost for EventHost {
        fn state(&self) -> &FactorioEditor {
            &self.state
        }
        fn app_data_dir(&self) -> PathBuf {
            panic!("progress reporting accessed an application directory")
        }
        fn emit(&self, event: &str, payload: serde_json::Value) {
            if event == "auto-plan-progress" {
                self.events.lock().unwrap().push(payload);
            }
        }
    }

    #[test]
    fn closing_a_run_preserves_dimensions_and_blocks_late_worker_events() {
        let host = Arc::new(EventHost::default());
        let workspace = host.state.runtime.lock().unwrap().workspace_id();
        let run =
            PlanningProgress::start(host.clone(), workspace, ProjectId(1), FactoryId(2).into());
        let observe = run.observer();
        host.state
            .runtime
            .lock()
            .unwrap()
            .replace_workspace(Default::default())
            .unwrap();
        assert_ne!(workspace, host.state.runtime.lock().unwrap().workspace_id());
        observe(AutoPlanProgress {
            stage: AutoPlanStage::Solving,
            variables: Some(1_000_000),
            constraints: Some(10_000),
        });
        drop(run);
        observe(AutoPlanProgress::preparing());
        let events = host.events.lock().unwrap();
        assert_eq!(events.len(), 3);
        for event in events.iter() {
            assert_eq!(event["session"], workspace.wire_session());
        }
        assert_eq!(events[0]["variables"], serde_json::Value::Null);
        assert_eq!(events[1]["running"], true);
        assert_eq!(events[2]["running"], false);
        assert_eq!(events[2]["variables"], 1_000_000);
        assert_eq!(events[2]["constraints"], 10_000);
        assert_eq!(events[0]["run_id"], events[2]["run_id"]);
    }

    #[cfg(feature = "highs")]
    #[tokio::test]
    async fn auto_plan_failure_before_model_construction_closes_progress() {
        let concrete = Arc::new(EventHost::default());
        let host: Arc<dyn FactorioHost> = concrete.clone();
        crate::app::execute_command(
            &host,
            host.state(),
            &metatorio_runtime::message::RuntimeCommand::AutoPlan {
                project: ProjectId(999),
                target: FactoryId(999).into(),
            },
        )
        .await;
        let events = concrete.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["running"], true);
        assert_eq!(events[1]["running"], false);
    }
}
